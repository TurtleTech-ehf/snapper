use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::config::ProjectConfig;
use crate::format::Format;
use crate::{FormatConfig, format_text};

/// Run the file watcher, reformatting files on change.
pub fn run_watch(
    patterns: &[String],
    format_override: Option<Format>,
    config_path: Option<&Path>,
    native: bool,
    use_pandoc_flag: bool,
) -> Result<()> {
    let project_config = ProjectConfig::resolve(config_path)?;
    let use_pandoc = if native {
        false
    } else if use_pandoc_flag {
        true
    } else {
        project_config.use_pandoc.unwrap_or(false)
    };

    let files = watched_files(resolve_patterns(patterns)?);
    if files.is_empty() {
        anyhow::bail!("no files matched the given patterns");
    }

    let (tx, rx) = mpsc::channel();
    let mut watcher = RecommendedWatcher::new(tx, notify::Config::default())
        .context("failed to create file watcher")?;

    // Watch each file's parent directory
    let mut watched_dirs = std::collections::HashSet::new();
    for file in files.values() {
        let dir = watch_dir_for(file);
        if watched_dirs.insert(dir.clone()) {
            watcher
                .watch(&dir, RecursiveMode::NonRecursive)
                .with_context(|| format!("failed to watch {}", dir.display()))?;
        }
    }

    eprintln!(
        "Watching {} file(s) for changes (Ctrl+C to stop):",
        files.len()
    );
    let mut names: Vec<_> = files.values().collect();
    names.sort();
    for f in names {
        eprintln!("  {}", f.display());
    }

    // What this process wrote last. The write is an event too, and a file that
    // still holds it needs no second look.
    let mut written: HashMap<PathBuf, String> = HashMap::new();
    format_on_change(&rx, &files, |path| {
        let last = written.get(path).map(String::as_str);
        let output = format_text_of(path, format_override, &project_config, use_pandoc, last)?;
        let changed = output.is_some();
        if let Some(output) = output {
            written.insert(path.to_path_buf(), output);
        }
        Ok(changed)
    })
}

/// How long a file has to rest after its last event before it is formatted.
const DEBOUNCE: Duration = Duration::from_millis(200);

/// Format each of `files` once it has been quiet for [`DEBOUNCE`].
///
/// `files` maps the path an event carries to the path the user gave. Only
/// returns when the watcher is gone, which is an error.
fn format_on_change(
    events: &mpsc::Receiver<notify::Result<Event>>,
    files: &HashMap<PathBuf, PathBuf>,
    mut format: impl FnMut(&Path) -> Result<bool>,
) -> Result<()> {
    let mut due: HashMap<&Path, Instant> = HashMap::new();
    loop {
        let event = match due.values().min() {
            Some(next) => events.recv_timeout(next.saturating_duration_since(Instant::now())),
            None => events.recv().map_err(RecvTimeoutError::from),
        };
        match event {
            Ok(Ok(event)) => {
                let at = Instant::now() + DEBOUNCE;
                if event.need_rescan() {
                    // Events were dropped, so any file may have changed.
                    due.extend(files.values().map(|file| (file.as_path(), at)));
                } else if is_save(&event.kind) {
                    let changed = event.paths.iter().filter_map(|path| files.get(path));
                    due.extend(changed.map(|file| (file.as_path(), at)));
                }
            }
            Ok(Err(e)) => eprintln!("  watch error: {e}"),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                anyhow::bail!("the file watcher stopped; no more changes are seen");
            }
        }
        let now = Instant::now();
        let ready: Vec<&Path> = due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(file, _)| *file)
            .collect();
        for file in ready {
            due.remove(file);
            match format(file) {
                Ok(true) => eprintln!("  formatted: {}", file.display()),
                Ok(false) => {}
                Err(e) if e.is::<crate::changed::ChangedSinceRead>() => {
                    due.insert(file, Instant::now() + DEBOUNCE);
                }
                Err(e) => eprintln!("  error formatting {}: {e:#}", file.display()),
            }
        }
    }
}

fn is_save(kind: &EventKind) -> bool {
    match kind {
        EventKind::Access(access) => *access == AccessKind::Close(AccessMode::Write),
        EventKind::Remove(_) => false,
        EventKind::Any | EventKind::Create(_) | EventKind::Modify(_) | EventKind::Other => true,
    }
}

/// The files to format, by the path the watcher reports for them.
///
/// That path is the real directory and the name in it. Resolving the path of
/// an event instead would make a new link next to a watched file look like
/// that file. A link itself is left out: a formatted copy in its place is not
/// what anyone asked for.
fn watched_files(paths: Vec<PathBuf>) -> HashMap<PathBuf, PathBuf> {
    let mut files = HashMap::new();
    for path in paths {
        let is_link = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink());
        if is_link {
            eprintln!(
                "  {} is a symbolic link; name the file it points to instead",
                path.display()
            );
            continue;
        }
        let real = path.canonicalize().unwrap_or_else(|_| path.clone());
        files.entry(real).or_insert(path);
    }
    files
}

fn watch_dir_for(path: &Path) -> PathBuf {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf())
}

#[cfg(test)]
fn format_file_in_place(
    path: &Path,
    format_override: Option<Format>,
    project_config: &ProjectConfig,
    use_pandoc: bool,
) -> Result<bool> {
    format_text_of(path, format_override, project_config, use_pandoc, None)
        .map(|output| output.is_some())
}

/// Format `path` in place. Returns the new text when the file was written.
///
/// A file that still holds `last`, the text written here before, is not
/// formatted again.
fn format_text_of(
    path: &Path,
    format_override: Option<Format>,
    project_config: &ProjectConfig,
    use_pandoc: bool,
    last: Option<&str>,
) -> Result<Option<String>> {
    if project_config.file_skipped(path) {
        return Ok(None);
    }

    let input = match std::fs::read_to_string(path) {
        Ok(input) => input,
        // Some editors move the old file away first. The new one is an event.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    if last == Some(input.as_str()) {
        return Ok(None);
    }

    let format = if let Some(format) = format_override {
        format
    } else if let Some(name) = project_config
        .matching_rule(path)
        .and_then(|rule| rule.format.as_deref())
    {
        match Format::from_config_key(name) {
            Some(format) => format,
            None => return Ok(None),
        }
    } else {
        match Format::recognized_from_path(path) {
            Some(format) => format,
            None => return Ok(None),
        }
    };
    let format_key = format.config_key();

    let config = FormatConfig {
        format,
        max_width: project_config
            .max_width_for_path(format_key, Some(path))
            .unwrap_or(0),
        neural_lang: project_config
            .lang
            .clone()
            .unwrap_or_else(|| "en".to_string()),
        extra_abbreviations: project_config.abbreviations_for_path(format_key, Some(path)),
        code: project_config.code.clone(),
        latex_verbatim_envs: project_config.latex_verbatim_envs(),
        latex_structure_envs: project_config.latex_structure_envs(),
        latex_verbatim_commands: project_config.latex_verbatim_commands(),
        clause_breaks: project_config.clause_breaks_for_path(Some(path)),
        lowercase_starts: project_config.lowercase_starts_for_path(format_key, Some(path)),
        use_pandoc,
        ..Default::default()
    };

    let output = format_text(&input, &config)?;
    if output == input {
        return Ok(None);
    }
    let refuse = crate::changed::HardlinkPolicy::Refuse;
    crate::changed::replace_read_file(path, &input, &output, refuse)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(Some(output))
}

/// Resolve glob patterns to file paths.
fn resolve_patterns(patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for pattern in patterns {
        let path = PathBuf::from(pattern);
        if path.exists() && path.is_file() {
            files.push(path);
        } else {
            // Try glob expansion
            for p in glob::glob(pattern)
                .with_context(|| format!("invalid pattern: {pattern}"))?
                .flatten()
            {
                if p.is_file() {
                    files.push(p);
                }
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_dir_for_bare_filename_uses_current_dir() {
        let expected = std::path::Path::new(".")
            .canonicalize()
            .expect("canonical cwd");
        assert_eq!(watch_dir_for(std::path::Path::new("notes.md")), expected);
    }

    #[test]
    fn run_watch_surfaces_malformed_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join(".snapperrc.toml");
        std::fs::write(&cfg, "max_wdith = 72\n").unwrap();
        let file = dir.path().join("doc.md");
        std::fs::write(&file, "One. Two.\n").unwrap();

        let err = run_watch(&[file.display().to_string()], None, Some(&cfg), true, false)
            .expect_err("malformed config must fail run_watch");
        assert!(
            err.to_string().contains("max_wdith") || err.to_string().contains("unknown field"),
            "got: {err:#}"
        );
    }

    fn event(kind: EventKind, path: &Path) -> notify::Result<Event> {
        Ok(Event::new(kind).add_path(path.to_path_buf()))
    }

    /// Run the loop over `events`, then let the watcher go away.
    fn formatted_files(
        files: &[&str],
        events: Vec<notify::Result<Event>>,
        rest: Duration,
    ) -> (Vec<PathBuf>, String) {
        let files = files.iter().map(|f| (f.into(), f.into())).collect();
        let (tx, rx) = mpsc::channel();
        for event in events {
            tx.send(event).unwrap();
        }
        let sender = std::thread::spawn(move || {
            std::thread::sleep(rest);
            drop(tx);
        });
        let mut seen = Vec::new();
        let err = format_on_change(&rx, &files, |path| {
            seen.push(path.to_path_buf());
            if seen.len() == 1 {
                let path = path.to_path_buf();
                return Err(crate::changed::ChangedSinceRead { path }.into());
            }
            Ok(true)
        })
        .unwrap_err();
        sender.join().unwrap();
        (seen, err.to_string())
    }

    #[test]
    fn a_file_that_changed_while_it_was_formatted_gets_another_turn() {
        let write = EventKind::Modify(notify::event::ModifyKind::Any);
        let path = Path::new("/d/a.md");
        let (seen, err) = formatted_files(
            &["/d/a.md"],
            vec![event(write, path), event(write, path)],
            DEBOUNCE * 5,
        );
        assert_eq!(seen, [path, path], "two events, one turn, and one more");
        assert!(err.contains("watcher stopped"), "{err}");
    }

    #[test]
    fn dropped_events_mean_every_file() {
        let rescan = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        let (mut seen, _) =
            formatted_files(&["/d/a.md", "/d/b.md"], vec![Ok(rescan)], DEBOUNCE * 5);
        seen.sort();
        seen.dedup();
        assert_eq!(seen, [Path::new("/d/a.md"), Path::new("/d/b.md")]);
    }

    #[test]
    fn a_link_next_to_a_watched_file_is_another_file() {
        let write = EventKind::Create(notify::event::CreateKind::Any);
        let (seen, _) = formatted_files(
            &["/d/a.md"],
            vec![event(write, Path::new("/d/alias.md"))],
            DEBOUNCE * 2,
        );
        assert!(seen.is_empty(), "{seen:?}");
    }

    #[test]
    fn format_file_in_place_wires_code_config_and_refuses_hardlink() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join(".snapperrc.toml");
        std::fs::write(&cfg_path, "[code.rust]\nline_comment = \"//\"\n").unwrap();
        let config = ProjectConfig::load(&cfg_path).unwrap();

        let file = dir.path().join("doc.md");
        std::fs::write(&file, "```rust\n// First sentence. Second sentence.\n```\n").unwrap();
        let changed = format_file_in_place(&file, None, &config, false).unwrap();
        assert!(changed, "code-block comment config must be wired in watch");
        let updated = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            updated,
            "```rust\n// First sentence.\n// Second sentence.\n```\n"
        );

        #[cfg(unix)]
        {
            let target = dir.path().join("linked.md");
            let alias = dir.path().join("alias.md");
            std::fs::write(&target, "One. Two.\n").unwrap();
            std::fs::hard_link(&target, &alias).unwrap();
            let err = format_file_in_place(&target, None, &config, false)
                .expect_err("watch must refuse to replace hardlinked file");
            assert!(
                err.to_string().contains("failed to write")
                    || format!("{err:#}").contains("hard link"),
                "got: {err:#}"
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "One. Two.\n");
        }
    }
}
