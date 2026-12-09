use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::config::ProjectConfig;
use crate::format::Format;
use crate::{FormatConfig, format_text};

/// Run the file watcher, reformatting files on change.
pub fn run_watch(
    patterns: &[String],
    format_override: Option<Format>,
    config_path: Option<&std::path::Path>,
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

    // Resolve patterns to actual file paths
    let files = resolve_patterns(patterns)?;
    if files.is_empty() {
        anyhow::bail!("no files matched the given patterns");
    }

    eprintln!(
        "Watching {} file(s) for changes (Ctrl+C to stop):",
        files.len()
    );
    for f in &files {
        eprintln!("  {}", f.display());
    }

    let (tx, rx) = mpsc::channel();
    let mut watcher = RecommendedWatcher::new(tx, notify::Config::default())
        .context("failed to create file watcher")?;

    // Watch each file's parent directory
    let mut watched_dirs = std::collections::HashSet::new();
    for file in &files {
        let dir = watch_dir_for(file);
        if watched_dirs.insert(dir.clone()) {
            watcher
                .watch(&dir, RecursiveMode::NonRecursive)
                .with_context(|| format!("failed to watch {}", dir.display()))?;
        }
    }

    let debounce = Duration::from_millis(200);
    let mut last_format: std::collections::HashMap<PathBuf, Instant> =
        std::collections::HashMap::new();

    loop {
        match rx.recv() {
            Ok(Ok(event)) => {
                if !matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_)) {
                    continue;
                }

                for path in &event.paths {
                    let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());

                    // Check if this file is in our watch list
                    let is_watched = files
                        .iter()
                        .any(|f| f.canonicalize().unwrap_or_else(|_| f.clone()) == canonical);
                    if !is_watched {
                        continue;
                    }

                    // Debounce
                    let now = Instant::now();
                    if let Some(last) = last_format.get(&canonical)
                        && now.duration_since(*last) < debounce
                    {
                        continue;
                    }
                    last_format.insert(canonical.clone(), now);

                    // Format
                    match format_file_in_place(path, format_override, &project_config, use_pandoc) {
                        Err(e) => eprintln!("  error formatting {}: {e}", path.display()),
                        Ok(true) => {
                            eprintln!("  formatted: {}", path.display());
                        }
                        Ok(false) => {}
                    }
                }
            }
            Ok(Err(e)) => eprintln!("  watch error: {e}"),
            Err(e) => {
                eprintln!("  channel error: {e}");
                break;
            }
        }
    }

    Ok(())
}

fn watch_dir_for(path: &std::path::Path) -> PathBuf {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf())
}

fn format_file_in_place(
    path: &std::path::Path,
    format_override: Option<Format>,
    project_config: &ProjectConfig,
    use_pandoc: bool,
) -> Result<bool> {
    if project_config.file_skipped(path) {
        return Ok(false);
    }

    let input = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;

    let format = if let Some(format) = format_override {
        format
    } else if let Some(name) = project_config
        .matching_rule(path)
        .and_then(|rule| rule.format.as_deref())
    {
        match Format::from_config_key(name) {
            Some(format) => format,
            None => return Ok(false),
        }
    } else {
        match Format::recognized_from_path(path) {
            Some(format) => format,
            None => return Ok(false),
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
    if output != input {
        crate::changed::replace_file(path, &output, crate::changed::HardlinkPolicy::Refuse)
            .with_context(|| format!("failed to write {}", path.display()))?;
        return Ok(true);
    }

    Ok(false)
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

        let err = run_watch(
            &[file.display().to_string()],
            None,
            Some(&cfg),
            true,
            false,
        )
        .expect_err("malformed config must fail run_watch");
        assert!(
            err.to_string().contains("max_wdith") || err.to_string().contains("unknown field"),
            "got: {err:#}"
        );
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
