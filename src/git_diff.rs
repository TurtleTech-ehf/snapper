use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::format::Format;
use crate::sdiff::sentence_diff;

fn validate_git_ref(git_ref: &str) -> Result<()> {
    if git_ref.is_empty() || git_ref.starts_with('-') {
        anyhow::bail!("invalid git ref {git_ref:?}: ref must be non-empty and not start with '-'");
    }
    Ok(())
}

fn git_toplevel(dir: &Path) -> Result<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .context("failed to run git rev-parse --show-toplevel")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git rev-parse --show-toplevel failed: {}", stderr.trim());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let top = stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .context("git rev-parse --show-toplevel returned empty path")?;
    Ok(PathBuf::from(top))
}

fn repo_relative_path(top: &Path, cwd: &Path, path: &Path) -> Result<String> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let abs = std::path::absolute(&joined)
        .with_context(|| format!("failed to resolve {}", path.display()))?;
    if let Ok(rel) = abs.strip_prefix(top) {
        return Ok(rel.to_string_lossy().replace('\\', "/"));
    }
    let abs_c = abs
        .canonicalize()
        .with_context(|| format!("failed to canonicalize {}", path.display()))?;
    let top_c = top
        .canonicalize()
        .with_context(|| format!("failed to canonicalize {}", top.display()))?;
    let rel = abs_c
        .strip_prefix(&top_c)
        .with_context(|| format!("{} is outside {}", path.display(), top.display()))?;
    Ok(rel.to_string_lossy().replace('\\', "/"))
}

/// Split `git diff -z --name-only` records. Paths stay raw bytes, so a name
/// such as `docs/café.md` is not octal-quoted.
fn diff_name_records(stdout: &[u8]) -> Vec<String> {
    stdout
        .split(|byte| *byte == 0)
        .filter(|chunk| !chunk.is_empty())
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect()
}

/// Get the list of changed files (repo-relative) between a git ref and the working tree.
fn changed_files(top: &Path, git_ref: &str) -> Result<Vec<String>> {
    validate_git_ref(git_ref)?;
    let output = Command::new("git")
        .arg("-C")
        .arg(top)
        .args([
            "-c",
            "core.quotePath=false",
            "diff",
            "-z",
            "--name-only",
            "--no-ext-diff",
            git_ref,
            "--",
        ])
        .output()
        .context("failed to run git diff --name-only -z")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git diff failed: {stderr}");
    }
    Ok(diff_name_records(&output.stdout))
}

fn git_show_missing_path(stderr: &str) -> bool {
    stderr.contains("does not exist in") || stderr.contains("exists on disk, but not in")
}

/// Get the contents of a file at a specific git ref.
fn file_at_ref(top: &Path, git_ref: &str, repo_rel: &str) -> Result<String> {
    validate_git_ref(git_ref)?;
    let spec = format!("{git_ref}:{repo_rel}");
    let output = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["show", &spec])
        .output()
        .with_context(|| format!("failed to run git show {spec}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git show {spec} failed: {stderr}");
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
    let top = git_toplevel(cwd)?;

    // Tuples of (disk_path, repo_relative_path, display_label).
    let targets: Vec<(PathBuf, String, String)> = if files.is_empty() {
        let changed = changed_files(&top, git_ref)?;
        changed
            .into_iter()
            .filter(|rel| Format::recognized_from_path(Path::new(rel)).is_some())
            .map(|rel| {
                let disk = top.join(&rel);
                (disk, rel.clone(), rel)
            })
            .collect()
    } else {
        files
            .iter()
            .map(|p| {
                let disk = if p.is_absolute() {
                    p.clone()
                } else {
                    cwd.join(p)
                };
                let rel = repo_relative_path(&top, cwd, p)
                    .unwrap_or_else(|_| p.to_string_lossy().replace('\\', "/"));
                let label = p.display().to_string();
                (disk, rel, label)
            })
            .collect()
    };

    if targets.is_empty() {
        eprintln!("No prose files changed.");
        return Ok(false);
    }

    let mut any_diff = false;

    for (disk_path, repo_rel, label) in &targets {
        // Get the old version from git
        let old_content = match file_at_ref(&top, git_ref, repo_rel) {
            Ok(content) => content,
            Err(err) if git_show_missing_path(&err.to_string()) => continue,
            Err(err) => return Err(err),
        };

        // Write old content to a temp file for sdiff
        let tmp = tempfile::NamedTempFile::new().context("failed to create temp file")?;
        std::fs::write(tmp.path(), &old_content)?;

        let fmt = format.or_else(|| Format::recognized_from_path(disk_path));
        let diff_output = sentence_diff(tmp.path(), disk_path, fmt, color)?;

        if !diff_output.is_empty() {
            // Replace temp path with git ref in the header
            let display = diff_output
                .replace(
                    &format!("a/{}", tmp.path().display()),
                    &format!("a/{label} ({git_ref})"),
                )
                .replace(&format!("b/{}", disk_path.display()), &format!("b/{label}"));
            print!("{display}");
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
        let names = diff_name_records(raw);
        assert_eq!(
            names,
            vec!["docs/a\"b.md".to_string(), "docs/café.md".to_string(),]
        );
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
