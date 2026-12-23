//! The git pre-commit hook that `snapper init` writes.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const STAGED: &str = "# Notes\n\nFirst line. Staged change.\n\nSecond part.\n";
const WORKTREE: &str = "# Notes\n\nFirst line. Staged change.\n\nSecond part. Unstaged work.\n";

fn path_with_snapper() -> OsString {
    let bin_dir = Path::new(env!("CARGO_BIN_EXE_snapper"))
        .parent()
        .expect("snapper bin dir")
        .to_path_buf();
    let mut paths = vec![bin_dir];
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(paths).expect("PATH join")
}

fn spawn(program: &Path, args: &[&str], dir: &Path) -> Output {
    Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("PATH", path_with_snapper())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("spawn")
}

fn run(program: &Path, args: &[&str], dir: &Path) -> Output {
    let out = spawn(program, args, dir);
    assert!(
        out.status.success(),
        "{} {args:?} failed: {}",
        program.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn git(dir: &Path, args: &[&str]) -> String {
    String::from_utf8(run(Path::new("git"), args, dir).stdout).unwrap()
}

/// `git init` plus `snapper init`. Returns the hook path.
fn init_repo(root: &Path) -> PathBuf {
    git(root, &["-c", "init.templateDir=", "init", "-q"]);
    run(Path::new(env!("CARGO_BIN_EXE_snapper")), &["init"], root);
    root.join(git(root, &["rev-parse", "--git-path", "hooks/pre-commit"]).trim())
}

/// A repo with STAGED in the index and WORKTREE on disk.
fn partly_staged_repo(root: &Path) -> PathBuf {
    let hook = init_repo(root);
    fs::write(root.join("notes.md"), STAGED).unwrap();
    git(root, &["-c", "filter.snapper.clean=cat", "add", "notes.md"]);
    fs::write(root.join("notes.md"), WORKTREE).unwrap();
    hook
}

#[test]
fn hook_formats_the_staged_part_and_keeps_unstaged_work_out() {
    let dir = tempfile::tempdir().unwrap();
    let hook = partly_staged_repo(dir.path());
    run(&hook, &[], dir.path());

    assert_eq!(
        git(dir.path(), &["show", ":notes.md"]),
        "# Notes\n\nFirst line.\nStaged change.\n\nSecond part.\n",
        "the index must hold the formatted staged text and nothing unstaged"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        WORKTREE,
        "the unstaged edit must stay in the working tree"
    );
}

#[test]
fn hook_failure_on_a_partly_staged_file_leaves_the_index_alone() {
    let dir = tempfile::tempdir().unwrap();
    let hook = partly_staged_repo(dir.path());
    fs::write(dir.path().join(".snapperrc.toml"), "max_width = [\n").unwrap();

    let out = spawn(&hook, &[], dir.path());
    assert!(
        !out.status.success(),
        "a failed format must stop the commit, stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(git(dir.path(), &["show", ":notes.md"]), STAGED);
}

#[test]
fn hook_formats_the_working_copy_of_a_file_the_filter_staged() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("notes.md"), "One. Two.\n").unwrap();
    let hook = init_repo(dir.path());
    git(dir.path(), &["add", "notes.md"]);
    assert_eq!(
        git(dir.path(), &["show", ":notes.md"]),
        "One.\nTwo.\n",
        "the clean filter from snapper init must format on add"
    );

    run(&hook, &[], dir.path());
    assert_eq!(
        fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        "One.\nTwo.\n"
    );
    assert_eq!(git(dir.path(), &["show", ":notes.md"]), "One.\nTwo.\n");
}

#[test]
fn hook_formats_prose_txt_and_skips_build_txt() {
    let dir = tempfile::tempdir().unwrap();
    let hook = init_repo(dir.path());
    fs::create_dir_all(dir.path().join("docs")).unwrap();
    fs::create_dir_all(dir.path().join("requirements")).unwrap();
    fs::create_dir_all(dir.path().join("sub")).unwrap();
    fs::create_dir_all(dir.path().join("vendor/pkg")).unwrap();
    let prose = "One. Two.\n";
    let formatted = "One.\nTwo.\n";
    let prose_paths = [
        "notes.txt",
        "docs/essay.txt",
        "requirements/notes.txt",
        "my_requirements.txt",
    ];
    let kept = [
        "requirements.txt",
        "docs/requirements-dev.txt",
        "CMakeLists.txt",
        "sub/CMakeLists.txt",
        "LICENSE.txt",
        "vendor/pkg/LICENSE.txt",
        "vendor/pkg/requirements.txt",
    ];
    for name in prose_paths {
        fs::write(dir.path().join(name), prose).unwrap();
    }
    for name in kept {
        fs::write(dir.path().join(name), prose).unwrap();
    }
    let mut add_args = vec!["-c", "filter.snapper.clean=cat", "add"];
    add_args.extend(prose_paths);
    add_args.extend(kept);
    git(dir.path(), &add_args);
    run(&hook, &[], dir.path());

    for name in prose_paths {
        assert_eq!(
            git(dir.path(), &["show", &format!(":{name}")]),
            formatted,
            "{name} is prose and must be formatted"
        );
    }
    for name in kept {
        assert_eq!(
            git(dir.path(), &["show", &format!(":{name}")]),
            prose,
            "{name} is not prose and must stay unformatted"
        );
    }
}

// Windows file names cannot hold a colon.
#[cfg(unix)]
#[test]
fn hook_stages_a_file_whose_name_starts_like_an_index_stage() {
    let dir = tempfile::tempdir().unwrap();
    let hook = init_repo(dir.path());
    fs::write(dir.path().join("x.md"), "X one. X two.\n").unwrap();
    fs::write(dir.path().join("0:x.md"), "Zero one. Zero two.\n").unwrap();
    git(
        dir.path(),
        &["-c", "filter.snapper.clean=cat", "add", "x.md", "0:x.md"],
    );
    run(&hook, &[], dir.path());

    assert_eq!(
        git(dir.path(), &["show", ":0:0:x.md"]),
        "Zero one.\nZero two.\n",
        "git reads :0:x.md as stage 0 of x.md"
    );
    assert_eq!(git(dir.path(), &["show", ":x.md"]), "X one.\nX two.\n");
}

/// Give `*.md` files that `rule` names a filter that "encrypts" them.
fn use_secret_filter(root: &Path, rule: &str) {
    git(root, &["-c", "init.templateDir=", "init", "-q"]);
    git(root, &["config", "filter.secret.clean", "sed s/.*/CIPHER/"]);
    git(root, &["config", "filter.secret.smudge", "cat"]);
    fs::write(root.join(".gitattributes"), rule).unwrap();
}

fn filter_of(root: &Path, path: &str) -> String {
    let line = git(root, &["check-attr", "filter", "--", path]);
    line.trim().rsplit(": ").next().unwrap().to_string()
}

#[test]
fn init_keeps_the_filter_that_encrypts_a_file() {
    for rule in [
        "docs/secret.md filter=secret\n",
        "*.md filter=secret\n",
        "[attr]hidden filter=secret\ndocs/** hidden\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        use_secret_filter(root, rule);
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(root.join("docs/secret.md"), "The code is 1234.\n").unwrap();
        fs::write(root.join("notes.org"), "One. Two.\n").unwrap();
        run(Path::new(env!("CARGO_BIN_EXE_snapper")), &["init"], root);
        assert_eq!(filter_of(root, "docs/secret.md"), "secret", "{rule}");
        git(root, &["add", "docs/secret.md"]);
        assert_eq!(
            git(root, &["show", ":docs/secret.md"]),
            "CIPHER\n",
            "{rule}"
        );
        assert_eq!(filter_of(root, "notes.org"), "snapper", "{rule}");
    }
}

/// The directory has no file yet when `snapper init` runs.
#[test]
fn init_keeps_a_filter_for_files_that_come_later() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    use_secret_filter(root, "private/** filter=secret\n");
    fs::write(root.join("README.md"), "One. Two.\n").unwrap();
    run(Path::new(env!("CARGO_BIN_EXE_snapper")), &["init"], root);
    assert_eq!(filter_of(root, "private/new.md"), "secret");
    assert_eq!(filter_of(root, "README.md"), "snapper");
}

/// The rule may come from a place other than this file.
#[test]
fn init_sees_a_filter_from_the_users_own_attributes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    use_secret_filter(root, "");
    fs::write(root.join("README.md"), "One. Two.\n").unwrap();
    let own = dir.path().join("own-attributes");
    fs::write(&own, "*.md filter=secret\n").unwrap();
    git(
        root,
        &["config", "core.attributesFile", own.to_str().unwrap()],
    );
    run(Path::new(env!("CARGO_BIN_EXE_snapper")), &["init"], root);
    assert_eq!(filter_of(root, "README.md"), "secret");
}

#[cfg(unix)]
#[test]
fn init_does_not_look_for_formats_through_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(dir.path().join("elsewhere")).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(dir.path().join("elsewhere/a.org"), "One.\n").unwrap();
    fs::write(root.join("a.md"), "One.\n").unwrap();
    std::os::unix::fs::symlink("../elsewhere", root.join("out")).unwrap();
    // Two links back to the start double the number of paths on every level.
    std::os::unix::fs::symlink(".", root.join("up")).unwrap();
    let out = run(
        Path::new(env!("CARGO_BIN_EXE_snapper")),
        &["init", "--dry-run"],
        &root,
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Detected formats: markdown\n"), "{stderr}");
}

// Windows file names cannot hold these characters.
#[cfg(unix)]
#[test]
fn hook_stages_only_the_file_when_its_name_looks_like_a_pattern() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = init_repo(root);
    let draft = "Draft. Not for this commit.\n";
    let names = ["n*.md", "report[1].md", "wha?.md"];
    let others = ["notes.md", "report1.md", "what.md"];
    for name in names.iter().chain(&others) {
        fs::write(root.join(name), "One. Two.\n").unwrap();
    }
    let mut add = vec!["-c", "filter.snapper.clean=cat", "add", "--"];
    add.extend(others);
    git(root, &add);
    git(
        root,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qnm",
            "x",
        ],
    );
    for name in others {
        fs::write(root.join(name), draft).unwrap();
    }
    let staged: Vec<String> = names.iter().map(|n| format!(":(literal){n}")).collect();
    let mut add = vec!["-c", "filter.snapper.clean=cat", "add", "--"];
    add.extend(staged.iter().map(String::as_str));
    git(root, &add);
    run(&hook, &[], root);
    for name in names {
        assert_eq!(git(root, &["show", &format!(":{name}")]), "One.\nTwo.\n");
    }
    for name in others {
        assert_ne!(
            git(root, &["show", &format!(":{name}")]),
            draft,
            "{name} was not part of the commit"
        );
    }
}

#[cfg(unix)]
#[test]
fn hook_does_not_write_to_a_link_in_place_of_the_staged_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = init_repo(root);
    let note = root.join("notes.md");
    fs::write(&note, "One. Two.\n").unwrap();
    git(root, &["-c", "filter.snapper.clean=cat", "add", "notes.md"]);
    fs::rename(&note, root.join("target.md")).unwrap();
    std::os::unix::fs::symlink("target.md", &note).unwrap();
    run(&hook, &[], root);
    assert_eq!(fs::read_link(&note).unwrap(), Path::new("target.md"));
    assert_eq!(fs::read_to_string(&note).unwrap(), "One. Two.\n");
    assert_eq!(git(root, &["show", ":notes.md"]), "One.\nTwo.\n");
    assert!(git(root, &["ls-files", "-s", "notes.md"]).starts_with("100644 "));
}

#[test]
fn hook_formats_a_renamed_file_that_was_edited() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = init_repo(root);
    let long = "This line is here to make the two files alike.\n".repeat(20);
    fs::write(root.join("old.md"), &long).unwrap();
    git(root, &["add", "old.md"]);
    git(
        root,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qnm",
            "x",
        ],
    );
    git(root, &["mv", "old.md", "new.md"]);
    fs::write(root.join("new.md"), format!("{long}\nOne. Two.\n")).unwrap();
    git(root, &["-c", "filter.snapper.clean=cat", "add", "new.md"]);
    run(&hook, &[], root);
    assert!(git(root, &["show", ":new.md"]).ends_with("\nOne.\nTwo.\n"));
}

/// The clean filter makes the working tree hash to the index. The index
/// still holds that filter's bytes, and the hook must not rewrite them.
#[test]
fn hook_leaves_a_staged_file_another_filter_owns() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = init_repo(root);
    use_secret_filter(root, "*.md filter=secret\n");
    git(root, &["config", "filter.secret.clean", "tr a-z A-Z"]);
    git(root, &["config", "filter.secret.smudge", "tr A-Z a-z"]);
    let note = root.join("notes.md");
    let original = "One. Two.\n";
    fs::write(&note, original).unwrap();
    git(root, &["add", "notes.md"]);
    let staged = git(root, &["show", ":notes.md"]);
    let out = run(&hook, &[], root);
    assert_eq!(
        fs::read_to_string(&note).unwrap(),
        original,
        "the working tree of a file another filter owns must stay"
    );
    assert_eq!(
        git(root, &["show", ":notes.md"]),
        staged,
        "the index must keep the other filter's bytes"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("filter=secret"), "{stderr}");
}

/// The staged blob of such a file is not its text.
#[test]
fn hook_leaves_a_partly_staged_encrypted_file_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = init_repo(root);
    use_secret_filter(root, "*.md filter=secret\n");
    git(root, &["config", "filter.secret.clean", "tr a-z. n-za-m,"]);
    let note = root.join("notes.md");
    fs::write(&note, "One line. Two.\n").unwrap();
    git(root, &["add", "notes.md"]);
    let staged = git(root, &["show", ":notes.md"]);
    fs::write(&note, "One line. Two. Three.\n").unwrap();
    git(root, &["config", "filter.secret.clean", "sed s/.*/A.B./"]);
    let out = run(&hook, &[], root);
    assert_eq!(git(root, &["show", ":notes.md"]), staged);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("filter=secret"), "{stderr}");
}
