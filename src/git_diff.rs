use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::changed::{exists_at_ref, git, git_name, null_split, toplevel};
use crate::diff::header_path;
use crate::format::Format;
use crate::sdiff::diff_texts;

fn validate_git_ref(git_ref: &str) -> Result<()> {
    if git_ref.is_empty() || git_ref.starts_with('-') {
        anyhow::bail!("invalid git ref {git_ref:?}: ref must be non-empty and not start with '-'");
    }
    Ok(())
}

/// Repo-relative name git has for `path`, as given on the command line.
///
/// The file itself may be gone, so its directory is what gets resolved.
fn repo_relative_path(top: &Path, cwd: &Path, path: &Path) -> Result<OsString> {
    let abs = cwd.join(path);
    let resolved = abs
        .canonicalize()
        .or_else(|err| match (abs.parent(), abs.file_name()) {
            (Some(dir), Some(name)) => dir.canonicalize().map(|dir| dir.join(name)),
            _ => Err(err),
        });
    let resolved = resolved.with_context(|| format!("failed to resolve {}", path.display()))?;
    git_name(&resolved, top)
}

/// Get the list of changed files (repo-relative) between a git ref and the working tree.
fn changed_files(top: &Path, git_ref: &str) -> Result<Vec<OsString>> {
    validate_git_ref(git_ref)?;
    let args = ["diff", "-z", "--name-only", "--no-ext-diff", git_ref, "--"];
    null_split(&git(top, args)?)
}

/// Get the contents of a file at a specific git ref. `None` when it is not there.
fn file_at_ref(top: &Path, git_ref: &str, repo_rel: &OsStr) -> Result<Option<String>> {
    validate_git_ref(git_ref)?;
    if !exists_at_ref(top, git_ref, repo_rel)? {
        return Ok(None);
    }
    let mut spec = OsString::from(format!("{git_ref}:"));
    spec.push(repo_rel);
    let bytes = git(top, [OsStr::new("cat-file"), OsStr::new("blob"), &spec])?;
    String::from_utf8(bytes)
        .map(Some)
        .with_context(|| format!("{} is not UTF-8", spec.display()))
}

/// Run sentence-level diff against a git ref for one or more files.
pub fn run_git_diff(
    git_ref: &str,
    files: &[PathBuf],
    format: Option<Format>,
    color: bool,
) -> Result<bool> {
    let cwd = std::env::current_dir().context("failed to read current directory")?;
    run_git_diff_in(&cwd, git_ref, files, format, color)
}

fn run_git_diff_in(
    cwd: &Path,
    git_ref: &str,
    files: &[PathBuf],
    format: Option<Format>,
    color: bool,
) -> Result<bool> {
    validate_git_ref(git_ref)?;
    let top = toplevel(cwd)?;

    // Tuples of (disk_path, repo_relative_path, display_label).
    let targets: Vec<(PathBuf, OsString, PathBuf)> = if files.is_empty() {
        changed_files(&top, git_ref)?
            .into_iter()
            .filter(|rel| Format::recognized_from_path(Path::new(rel)).is_some())
            .map(|rel| (top.join(&rel), rel.clone(), PathBuf::from(rel)))
            .collect()
    } else {
        files
            .iter()
            .map(|p| Ok((cwd.join(p), repo_relative_path(&top, cwd, p)?, p.clone())))
            .collect::<Result<_>>()?
    };

    if targets.is_empty() {
        eprintln!("No prose files changed.");
        return Ok(false);
    }

    let mut any_diff = false;

    for (disk_path, repo_rel, label) in &targets {
        let Some(old_content) = file_at_ref(&top, git_ref, repo_rel)? else {
            continue;
        };
        let new_content = match std::fs::read_to_string(disk_path) {
            Ok(content) => content,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("{} is not in the working tree", label.display());
                continue;
            }
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", label.display()));
            }
        };
        let Some(fmt) = format.or_else(|| Format::recognized_from_path(disk_path)) else {
            anyhow::bail!(
                "{}: not a prose format; pass --format or use .org/.tex/.md/.rst/.typ/.adoc/.txt",
                label.display()
            );
        };
        let mut old_label = label.clone().into_os_string();
        old_label.push(format!(" ({git_ref})"));
        let names = [
            header_path("a/", Path::new(&old_label)),
            header_path("b/", label),
        ];
        let diff_output = diff_texts(&names, &old_content, &new_content, fmt, color);
        if !diff_output.is_empty() {
            print!("{diff_output}");
            any_diff = true;
        }
    }

    if !any_diff {
        eprintln!("No sentence-level differences.");
    }

    Ok(any_diff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn rejects_flag_like_git_ref() {
        let dir = tempfile::tempdir().unwrap();
        let err = run_git_diff_in(dir.path(), "--output=/tmp/pwn", &[], None, false).unwrap_err();
        assert!(err.to_string().contains("invalid git ref"), "got {err}");
        let err = run_git_diff_in(dir.path(), "", &[], None, false).unwrap_err();
        assert!(err.to_string().contains("invalid git ref"), "got {err}");
    }

    #[test]
    fn resolves_paths_from_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let run_git = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/guide.md"), "First sentence.\n").unwrap();
        run_git(&["add", "docs/guide.md"]);
        run_git(&["commit", "-q", "-m", "initial"]);

        std::fs::write(
            root.join("docs/guide.md"),
            "First sentence.\nSecond sentence.\n",
        )
        .unwrap();

        let sub = root.join("docs");
        assert!(
            run_git_diff_in(&sub, "HEAD", &[], None, false).unwrap(),
            "auto-detected changed file from subdirectory must report a diff"
        );
        assert!(
            run_git_diff_in(&sub, "HEAD", &[PathBuf::from("guide.md")], None, false).unwrap(),
            "explicit relative path from subdirectory must report a diff"
        );
    }

    #[test]
    fn nul_delimited_diff_names_keep_raw_bytes() {
        let raw = b"docs/a\"b.md\0docs/caf\xc3\xa9.md\0";
        let names = null_split(raw).unwrap();
        assert_eq!(names, vec!["docs/a\"b.md", "docs/café.md"]);
    }

    fn git_ok(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn non_ascii_and_quoted_paths_are_not_reported_clean() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git_ok(root, &["init", "-q"]);
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let cafe = "docs/café.md";
        let quoted = "docs/a\"b.md";
        std::fs::write(root.join(cafe), "First sentence.\n").unwrap();
        std::fs::write(root.join(quoted), "First sentence.\n").unwrap();
        git_ok(root, &["add", cafe, quoted]);
        git_ok(root, &["commit", "-q", "-m", "initial"]);
        std::fs::write(root.join(cafe), "First sentence.\nSecond sentence.\n").unwrap();
        std::fs::write(root.join(quoted), "First sentence.\nSecond sentence.\n").unwrap();
        assert!(
            run_git_diff_in(root, "HEAD", &[], None, false).unwrap(),
            "quoted and non-ascii prose paths must be diffed"
        );
    }

    #[test]
    fn added_file_absent_from_head_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git_ok(root, &["init", "-q"]);
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/guide.md"), "First sentence.\n").unwrap();
        git_ok(root, &["add", "docs/guide.md"]);
        git_ok(root, &["commit", "-q", "-m", "initial"]);
        std::fs::write(root.join("docs/new.md"), "Brand new sentence.\n").unwrap();
        git_ok(root, &["add", "docs/new.md"]);
        let result = run_git_diff_in(root, "HEAD", &[], None, false);
        assert!(result.is_ok(), "{result:?}");
        assert!(!result.unwrap());
    }
}
