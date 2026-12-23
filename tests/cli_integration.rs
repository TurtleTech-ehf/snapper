use std::fs;
use std::path::Path;
use std::process::Command;

fn snapper_binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_snapper"))
}

fn run_format(format: &str, input_path: &str) -> String {
    let output = snapper_binary()
        .args(["--native", "--format", format, input_path])
        .output()
        .expect("failed to run snapper");
    assert!(
        output.status.success(),
        "snapper failed: {:?}",
        output.stderr
    );
    String::from_utf8(output.stdout).expect("invalid utf8")
}

fn pipe_stdin(input: &str, args: &[&str]) -> std::process::Output {
    let mut cmd = snapper_binary();
    cmd.arg("--native");
    cmd.args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("failed to spawn snapper");
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().expect("failed to wait")
}

fn pipe_stdin_in_dir(input: &str, args: &[&str], dir: &Path) -> std::process::Output {
    let mut cmd = snapper_binary();
    cmd.arg("--native");
    cmd.args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("failed to spawn snapper");
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().expect("failed to wait")
}

fn fixture_path(name: &str) -> String {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    base.join(name).to_string_lossy().to_string()
}

// ---- EXISTING TESTS ----

#[test]
fn org_format() {
    let actual = run_format("org", &fixture_path("sample.org"));
    let expected = fs::read_to_string(fixture_path("expected.org")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn plaintext_format() {
    let actual = run_format("plaintext", &fixture_path("sample.txt"));
    let expected = fs::read_to_string(fixture_path("expected.txt")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_format() {
    let actual = run_format("latex", &fixture_path("sample.tex"));
    let expected = fs::read_to_string(fixture_path("expected.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_filecontents_fixture_stays_verbatim() {
    let actual = run_format("latex", &fixture_path("filecontents.tex"));
    let expected = fs::read_to_string(fixture_path("filecontents.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_pycode_fixture_stays_verbatim() {
    let actual = run_format("latex", &fixture_path("pycode.tex"));
    let expected = fs::read_to_string(fixture_path("pycode.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_verbatim_fixture_stays_verbatim() {
    let actual = run_format("latex", &fixture_path("verbatim.tex"));
    let expected = fs::read_to_string(fixture_path("verbatim.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_tikzcd_fixture_stays_structure() {
    let actual = run_format("latex", &fixture_path("tikzcd.tex"));
    let expected = fs::read_to_string(fixture_path("tikzcd.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_comment_fixture_stays_verbatim() {
    let actual = run_format("latex", &fixture_path("comment.tex"));
    let expected = fs::read_to_string(fixture_path("comment.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn latex_iffalse_fixture_stays_verbatim() {
    let actual = run_format("latex", &fixture_path("iffalse.tex"));
    let expected = fs::read_to_string(fixture_path("iffalse.tex")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn markdown_format() {
    let actual = run_format("markdown", &fixture_path("sample.md"));
    let expected = fs::read_to_string(fixture_path("expected.md")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn idempotent_org() {
    let first = run_format("org", &fixture_path("sample.org"));
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("org", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "org reflow must be idempotent");
}

#[test]
fn mixed_list_org_hangs_and_is_idempotent() {
    let first = run_format("org", &fixture_path("mixed_list.org"));
    assert!(
        first.contains("- One.\n  Two.\n"),
        "org dash continuation must hang: {first}"
    );
    assert!(
        first.contains(
            "1. Numbered one.\n   Numbered two.\n   - Nested dash.\n     Nested second.\n"
        ),
        "org nested list must hang and stay two items: {first}"
    );
    assert!(
        first.contains("  1. Nested numbered.\n     Nested numbered two.\n"),
        "org nested ordered continuation must hang: {first}"
    );
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("org", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "mixed_list.org must be idempotent");
}

#[test]
fn mixed_list_markdown_hangs_and_is_idempotent() {
    let first = run_format("markdown", &fixture_path("mixed_list.md"));
    assert!(
        first.contains("- One.\n  Two.\n"),
        "markdown dash continuation must hang: {first}"
    );
    assert!(
        first.contains(
            "1. Numbered one.\n   Numbered two.\n   - Nested dash.\n     Nested second.\n"
        ),
        "markdown nested list must hang and stay two items: {first}"
    );
    assert!(
        first.contains("> Quoted one.\n> Quoted two.\n"),
        "markdown quote continuation must repeat the prefix: {first}"
    );
    assert!(
        first.contains("> > Nested one.\n> > Nested two.\n"),
        "nested markdown quote must keep the full prefix: {first}"
    );
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("markdown", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "mixed_list.md must be idempotent");
}

#[test]
fn idempotent_plaintext() {
    let first = run_format("plaintext", &fixture_path("sample.txt"));
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("plaintext", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "plaintext reflow must be idempotent");
}

#[test]
fn idempotent_latex() {
    let first = run_format("latex", &fixture_path("sample.tex"));
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("latex", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "latex reflow must be idempotent");
}

#[test]
fn idempotent_markdown() {
    let first = run_format("markdown", &fixture_path("sample.md"));
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("markdown", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "markdown reflow must be idempotent");
}

#[test]
fn check_mode_passes_on_formatted() {
    let output = snapper_binary()
        .args([
            "--native",
            "--check",
            "--format",
            "org",
            &fixture_path("expected.org"),
        ])
        .output()
        .expect("failed to run snapper");
    assert!(
        output.status.success(),
        "--check should pass on already-formatted file"
    );
}

#[test]
fn check_mode_fails_on_unformatted() {
    let output = snapper_binary()
        .args([
            "--native",
            "--check",
            "--format",
            "org",
            &fixture_path("sample.org"),
        ])
        .output()
        .expect("failed to run snapper");
    assert!(
        !output.status.success(),
        "--check should fail on unformatted file"
    );
}

#[test]
fn stdin_stdout() {
    let input = "Hello world. This is a test. Another sentence.";
    let out = pipe_stdin(input, &[]);
    let result = String::from_utf8(out.stdout).unwrap();
    assert_eq!(result, "Hello world.\nThis is a test.\nAnother sentence.");
}

// ---- FEATURE 1: --stdin-filepath ----

#[test]
fn stdin_filepath_auto_detects_org() {
    let input = "#+TITLE: Test\n\nFirst sentence. Second sentence.\n";
    let out = pipe_stdin(input, &["--stdin-filepath", "paper.org"]);
    assert!(out.status.success());
    let result = String::from_utf8(out.stdout).unwrap();
    // Should detect org format and preserve #+TITLE as structure
    assert!(result.starts_with("#+TITLE: Test\n"));
    assert!(result.contains("First sentence.\n"));
    assert!(result.contains("Second sentence.\n"));
}

#[test]
fn stdin_filepath_detects_latex() {
    // .tex extension should trigger LaTeX parser (preamble preserved)
    let input =
        "\\documentclass{article}\n\\begin{document}\nHello world. Second.\n\\end{document}\n";
    let out = pipe_stdin(input, &["--stdin-filepath", "paper.tex"]);
    assert!(out.status.success());
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(result.contains("\\documentclass{article}"));
    assert!(result.contains("Hello world.\n"));
}

#[test]
fn check_and_diff_name_the_stdin_filepath() {
    let input = "A one. B two.\n";
    let check = pipe_stdin(input, &["--check", "--stdin-filepath", "docs/a.md"]);
    let stderr = String::from_utf8(check.stderr).unwrap();
    assert!(!check.status.success(), "{stderr}");
    assert!(stderr.contains("would reformat: docs/a.md"), "{stderr}");
    assert!(stderr.contains("docs/a.md:1:fused:"), "{stderr}");

    let diff = pipe_stdin(
        input,
        &[
            "--diff",
            "--color",
            "never",
            "--stdin-filepath",
            "docs/a.md",
        ],
    );
    let stdout = String::from_utf8(diff.stdout).unwrap();
    assert!(!diff.status.success(), "{stdout}");
    assert!(
        stdout.starts_with("--- a/docs/a.md\n+++ b/docs/a.md\n"),
        "{stdout}"
    );
}

#[test]
fn format_flag_overrides_stdin_filepath() {
    // --format should take priority over --stdin-filepath
    let input = "Hello world. Second sentence.\n";
    let out = pipe_stdin(
        input,
        &["--format", "plaintext", "--stdin-filepath", "paper.org"],
    );
    assert!(out.status.success());
    let result = String::from_utf8(out.stdout).unwrap();
    assert_eq!(result, "Hello world.\nSecond sentence.\n");
}

// ---- FEATURE 2: snapper:off / snapper:on pragmas ----

#[test]
fn pragma_off_on_org() {
    let input =
        "First. Second.\n# snapper:off\nDo not. Touch this.\n# snapper:on\nThird. Fourth.\n";
    let out = pipe_stdin(input, &["--format", "org"]);
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(result.contains("First.\nSecond.\n"));
    assert!(result.contains("Do not. Touch this.\n")); // untouched
    assert!(result.contains("Third.\nFourth.\n"));
}

#[test]
fn pragma_off_on_latex() {
    let input = "\\begin{document}\nHello world. Goodbye world.\n% snapper:off\nKeep this. Exactly here.\n% snapper:on\nFinal thing. Last sentence.\n\\end{document}\n";
    let out = pipe_stdin(input, &["--format", "latex"]);
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(result.contains("Hello world.\nGoodbye world.\n"));
    assert!(result.contains("Keep this. Exactly here.\n")); // untouched
    assert!(result.contains("Final thing.\nLast sentence.\n"));
}

#[test]
fn pragma_off_on_markdown() {
    let input = "Hello world. Goodbye world.\n<!-- snapper:off -->\nKeep this. Exactly here.\n<!-- snapper:on -->\nFinal thing. Last sentence.\n";
    let out = pipe_stdin(input, &["--format", "markdown"]);
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(result.contains("Hello world.\nGoodbye world.\n"));
    assert!(result.contains("Keep this. Exactly here.\n"));
    assert!(result.contains("Final thing.\nLast sentence."));
}

#[test]
fn pragma_off_on_plaintext() {
    let input = "Hello world. Goodbye world.\nsnapper:off\nKeep this. Exactly here.\nsnapper:on\nFinal thing. Last sentence.\n";
    let out = pipe_stdin(input, &["--format", "plaintext"]);
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(result.contains("Hello world.\nGoodbye world.\n"));
    assert!(result.contains("Keep this. Exactly here.\n"));
    assert!(result.contains("Final thing.\nLast sentence.\n"));
}

// ---- FEATURE 5: --range ----

#[test]
fn range_formats_only_specified_lines() {
    let input = "Line one. Stay same.\nLine two. Should split. Into two.\nLine three. Stay same.\n";
    let out = pipe_stdin(input, &["--range", "2:2"]);
    let result = String::from_utf8(out.stdout).unwrap();
    // Line 1 unchanged
    assert!(result.starts_with("Line one. Stay same.\n"));
    // Line 2 split
    assert!(result.contains("Line two.\nShould split.\nInto two.\n"));
    // Line 3 unchanged
    assert!(result.ends_with("Line three. Stay same.\n"));
}

#[test]
fn range_preserves_outside_lines_exactly() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(
        tmp.path(),
        "Keep. This line.\nReformat. This line. Please.\nKeep. This too.\n",
    )
    .unwrap();
    let output = snapper_binary()
        .args([
            "--native",
            "--format",
            "plaintext",
            "--range",
            "2:2",
            &tmp.path().to_string_lossy(),
        ])
        .output()
        .expect("failed to run");
    let result = String::from_utf8(output.stdout).unwrap();
    assert!(result.starts_with("Keep. This line.\n"));
    assert!(result.contains("Reformat.\nThis line.\nPlease.\n"));
    assert!(result.ends_with("Keep. This too.\n"));
}

// ---- FEATURE 6: --output-format json/sarif ----

#[test]
fn check_json_output() {
    let output = snapper_binary()
        .args([
            "--native",
            "--check",
            "--output-format",
            "json",
            "--format",
            "org",
            &fixture_path("sample.org"),
        ])
        .output()
        .expect("failed to run");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("invalid JSON");
    assert!(parsed.is_array());
    let arr = parsed.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert!(arr[0]["file"].as_str().unwrap().contains("sample.org"));
}

#[test]
fn check_sarif_output() {
    let output = snapper_binary()
        .args([
            "--native",
            "--check",
            "--output-format",
            "sarif",
            "--format",
            "org",
            &fixture_path("sample.org"),
        ])
        .output()
        .expect("failed to run");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("invalid SARIF");
    assert_eq!(parsed["version"], "2.1.0");
    let results = &parsed["runs"][0]["results"];
    assert!(results.is_array());
    assert!(!results.as_array().unwrap().is_empty());
}

// ---- Golden master: edge cases ----

#[test]
fn edge_cases_org() {
    let actual = run_format("org", &fixture_path("edge_cases.org"));
    let expected = fs::read_to_string(fixture_path("expected_edge_cases.org")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn edge_cases_plaintext() {
    let actual = run_format("plaintext", &fixture_path("edge_cases.txt"));
    let expected = fs::read_to_string(fixture_path("expected_edge_cases.txt")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn idempotent_edge_cases_org() {
    let first = run_format("org", &fixture_path("edge_cases.org"));
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("org", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(first, second, "edge cases org reflow must be idempotent");
}

#[test]
fn idempotent_edge_cases_plaintext() {
    let first = run_format("plaintext", &fixture_path("edge_cases.txt"));
    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), &first).unwrap();
    let second = run_format("plaintext", &tmp.path().to_string_lossy());
    pretty_assertions::assert_eq!(
        first,
        second,
        "edge cases plaintext reflow must be idempotent"
    );
}

/// GitHub #538: `printf -- '- One. Two.' | snapper --stdin-filepath x.md`
#[test]
fn list_item_at_eof_without_final_newline_splits() {
    let cases = [
        ("- One. Two.", "- One.\n  Two."),
        ("- outer\n  - One. Two.", "- outer\n  - One.\n    Two."),
        ("> One. Two.", "> One.\n> Two."),
        ("- One. Two.\n", "- One.\n  Two.\n"),
        ("- outer\n  - One. Two.\n", "- outer\n  - One.\n    Two.\n"),
        ("> One. Two.\n", "> One.\n> Two.\n"),
    ];
    for (input, expected) in cases {
        let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
        assert!(
            out.status.success(),
            "input {input:?} stderr {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout, expected, "input {input:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            !err.contains("render check failed"),
            "input {input:?} stderr {err}"
        );
    }
}

/// A hard break at end of file is still a list item. Two trailing spaces
/// or a backslash must not make the render check keep the line fused.
#[test]
fn list_hard_break_at_eof_without_final_newline_splits() {
    let cases = [
        ("- One. Two.  ", "- One.\n  Two.  "),
        ("> One. Two.  ", "> One.\n> Two.  "),
        ("- One. Two.\\", "- One.\n  Two.\\"),
        ("- One. Two.  \n", "- One.\n  Two.  \n"),
    ];
    for (input, expected) in cases {
        let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
        assert!(
            out.status.success(),
            "input {input:?} stderr {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout, expected, "input {input:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            !err.contains("render check failed"),
            "input {input:?} stderr {err}"
        );
    }
}

/// A last line holding only a hard break keeps the newline that ends the
/// line before it, so the paragraph still splits and the check stays quiet.
#[test]
fn lone_hard_break_line_at_eof_still_splits() {
    let cases = [
        ("One. Two.\n\\", "One.\nTwo.\n\\"),
        ("Alpha. Beta. Gamma.\n\\", "Alpha.\nBeta.\nGamma.\n\\"),
        ("A. B.\n    x. y.\n\\", "A. B.\nx. y.\n\\"),
        ("One. Two.\n\\\n", "One.\nTwo.\n\\\n"),
    ];
    for (input, expected) in cases {
        let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
        assert!(
            out.status.success(),
            "input {input:?} stderr {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout, expected, "input {input:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            !err.contains("render check failed"),
            "input {input:?} stderr {err}"
        );
    }
}

/// A lone hard-break line after an indented list-item continuation keeps
/// that continuation's terminator, so the item still splits and the check
/// stays quiet.
#[test]
fn lone_hard_break_line_after_an_indented_item_line_still_splits() {
    let cases = [
        (
            "- One only.    \n    indented. code.\n\\\n",
            "- One only.    \n  indented. code.\n\\\n",
        ),
        (
            "- One. Two.  \n    Three. Four.\n\\\n",
            "- One.\n  Two.  \n  Three.\n  Four.\n\\\n",
        ),
        (
            "1. One. Two.  \n    Three. Four.\n\\\n",
            "1. One.\n   Two.  \n   Three.\n   Four.\n\\\n",
        ),
        (
            "- a. b.\n  - One only.  \n      Three. Four.\n\\\n",
            "- a. b.\n  - One only.  \n    Three.\n    Four.\n\\\n",
        ),
        (
            "- One. Two.  \n    Three. Four.\n\\",
            "- One.\n  Two.  \n  Three.\n  Four.\n\\",
        ),
    ];
    for (input, expected) in cases {
        let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
        assert!(
            out.status.success(),
            "input {input:?} stderr {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout, expected, "input {input:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            !err.contains("render check failed"),
            "input {input:?} stderr {err}"
        );
    }
}

/// Every end-of-file hard-break shape must clear the render check. A
/// warning here means the formatter gave up on the last block.
#[test]
fn eof_hard_break_never_fails_the_render_check() {
    let inputs = [
        "1. One. Two.  ",
        "1. One. Two.\\",
        "* One. Two.  ",
        "+ One. Two.\\",
        "> One. Two.\\",
        "One. Two.\\",
        "> > One. Two.  ",
        "> - One. Two.  ",
        "- outer\n  - One. Two.  ",
        "- a\n  - b\n    - One. Two.  ",
        "- One. Two. Three.  ",
        "- One.\n\n  Two. Three.  ",
        "x\r\n- One. Two.\\",
        "- One.  ",
        "- One. Two.\\\\",
        "- One. Two.\\\\\\",
        "- One. Two. ",
        "- One. Two.\t\t",
        "- One. Two.    ",
        "- One. Two is `a\\b`.  ",
        "```\nOne. Two.\\\n```",
        "```\nOne. Two.\\",
        "    One. Two.\\",
        "One. Two.  \nThree. Four.  ",
        "One. Two.  \r\nThree. Four.  ",
        "One. Two.\n\\",
        "One. Two.\n\\\n",
        "A. B.\n    x. y.\n\\",
    ];
    for input in inputs {
        let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
        assert!(
            out.status.success(),
            "input {input:?} stderr {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            !err.contains("render check failed"),
            "input {input:?} stderr {err}"
        );
        // Formatting the output again must be a no-op.
        let first = String::from_utf8(out.stdout).unwrap();
        let again = pipe_stdin(&first, &["--stdin-filepath", "x.md"]);
        assert!(again.status.success(), "input {input:?}");
        assert_eq!(
            String::from_utf8(again.stdout).unwrap(),
            first,
            "input {input:?}"
        );
    }
}

/// A real render change at end of file still fails the check.
#[test]
fn render_check_still_rejects_eof_list_word_change() {
    let input = "- (. aA.)A.";
    let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), input);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("render check failed") && err.contains("left file unchanged"),
        "stderr must say the file stayed, got: {err}"
    );
    assert_eq!(
        err.lines().filter(|l| l.contains("render check")).count(),
        1,
        "{err}"
    );
}

/// The whole-file warning is one line that still names the lines.
#[test]
fn render_check_unchanged_file_warns_in_one_line() {
    let input = "- (. aA.)A.";
    let out = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), input);
    let err = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<_> = err.lines().filter(|l| l.contains("render check")).collect();
    assert_eq!(
        lines,
        ["snapper: render check failed; left file unchanged (lines 1-1)"]
    );
}

/// One bad paragraph in an already formatted file leaves the file as it
/// was. The warning must still say where that paragraph is.
#[test]
fn render_check_unchanged_file_names_the_bad_lines() {
    let mut paragraphs: Vec<String> = (0..12)
        .map(|i| format!("Paragraph {i} is fine.\nIt has two sentences.\n"))
        .collect();
    paragraphs[7] = "Bad paragraph here. (. aA.)A.\n".to_string();
    let input = paragraphs.join("\n");
    for path in ["x.org", "x.md"] {
        let out = pipe_stdin(&input, &["--stdin-filepath", path]);
        assert!(out.status.success(), "{path}: {:?}", out.stderr);
        assert_eq!(String::from_utf8(out.stdout).unwrap(), input, "{path}");
        let err = String::from_utf8(out.stderr).unwrap();
        let lines: Vec<_> = err.lines().filter(|l| l.contains("render check")).collect();
        assert_eq!(
            lines,
            ["snapper: render check failed; left file unchanged (lines 22-22)"],
            "{path}"
        );
    }
}

/// `--quiet` drops the render-check line and nothing else.
#[test]
fn quiet_flag_silences_the_render_check_warning() {
    for input in [
        "- (. aA.)A.",
        "**Note.** Next sentence here. Third one.\n\n(. aA.)A.\n",
    ] {
        let loud = pipe_stdin(input, &["--stdin-filepath", "x.md"]);
        let quiet = pipe_stdin(input, &["--stdin-filepath", "x.md", "--quiet"]);
        assert!(quiet.status.success(), "{:?}", quiet.stderr);
        assert_eq!(quiet.status.code(), loud.status.code(), "{input:?}");
        assert_eq!(quiet.stdout, loud.stdout, "{input:?}");
        assert!(
            String::from_utf8(loud.stderr)
                .unwrap()
                .contains("render check failed"),
            "{input:?}"
        );
        let err = String::from_utf8(quiet.stderr).unwrap();
        assert!(!err.contains("render check"), "{input:?}: {err}");
        let short = pipe_stdin(input, &["--stdin-filepath", "x.md", "-q"]);
        assert_eq!(short.stdout, loud.stdout, "{input:?}");
        assert!(short.stderr.is_empty(), "{input:?}");
    }
}

/// `--no-salvage-window` is accepted and keeps the same output.
#[test]
fn no_salvage_window_flag_keeps_the_output() {
    let mut input = String::from("(. aA.)A.\n\n");
    for i in 0..6 {
        input.push_str(&format!(
            "Paragraph {i} opens with a claim. The second sentence adds a detail.\n\n"
        ));
    }
    let window = pipe_stdin(&input, &["--format", "org"]);
    let full = pipe_stdin(&input, &["--format", "org", "--no-salvage-window"]);
    assert!(full.status.success(), "{:?}", full.stderr);
    assert_eq!(full.stdout, window.stdout);
    assert_eq!(full.stderr, window.stderr);
    assert!(
        String::from_utf8(full.stdout)
            .unwrap()
            .contains("Paragraph 3 opens with a claim.\nThe second sentence"),
        "the good paragraphs must still be formatted"
    );
}

/// `One sentence here. [[long link]]` used to fail the render check.
#[test]
fn trailing_org_bracket_link_does_not_fail_the_render_check() {
    let link = "[[long link that is wider than the measure by a lot]]";
    let input = format!("One sentence here. {link}\n");
    let out = pipe_stdin(&input, &["--format", "org", "-w", "40"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        !err.contains("render check failed"),
        "stderr must stay quiet on this input, got: {err}"
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("One sentence here.") && line.contains(link)),
        "{stdout}"
    );
    assert!(!stdout.lines().any(|line| line.trim() == link), "{stdout}");
    let again = pipe_stdin(&stdout, &["--format", "org", "-w", "40"]);
    assert!(again.status.success(), "{:?}", again.stderr);
    assert_eq!(String::from_utf8(again.stdout).unwrap(), stdout);
}

#[test]
fn render_mismatch_warns_and_keeps_the_good_paragraph() {
    let input = "**Note.** Next sentence here. Third one.\n\n(. aA.)A.\n";
    let out = pipe_stdin(input, &["--format", "markdown"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("**Note.**\nNext sentence here.\nThird one.\n\n"),
        "{stdout}"
    );
    assert!(stdout.ends_with("(. aA.)A.\n"), "{stdout}");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("render check failed") && err.contains("left lines") && err.contains("3-3"),
        "stderr must name the unchanged line range, got: {err}"
    );
}

#[test]
fn lowercase_starts_flag_and_config_split_tool_names() {
    let input = "There are two. setup-python moved to PyPy 8.0.0.\n";
    let off = pipe_stdin(input, &["--format", "markdown"]);
    assert!(off.status.success(), "{:?}", off.stderr);
    assert_eq!(String::from_utf8(off.stdout).unwrap(), input);
    let on = pipe_stdin(input, &["--format", "markdown", "--lowercase-starts"]);
    assert!(on.status.success(), "{:?}", on.stderr);
    assert_eq!(
        String::from_utf8(on.stdout).unwrap(),
        "There are two.\nsetup-python moved to PyPy 8.0.0.\n"
    );

    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".snapperrc.toml"),
        "lowercase_starts = false\n[markdown]\nlowercase_starts = true\n",
    )
    .unwrap();
    let configured = pipe_stdin_in_dir(input, &["--format", "markdown"], dir.path());
    assert!(configured.status.success(), "{:?}", configured.stderr);
    assert_eq!(
        String::from_utf8(configured.stdout).unwrap(),
        "There are two.\nsetup-python moved to PyPy 8.0.0.\n"
    );
}

#[test]
fn default_cli_keeps_gfm_table_list_and_splits_prose() {
    let dir = tempfile::tempdir().unwrap();
    let input = "Intro. Second sentence.\n\n| Col | Value |\n|---|---|\n| a | 1. Next |\n\n- item one\n- item two\n";
    let expected = "Intro.\nSecond sentence.\n\n| Col | Value |\n|---|---|\n| a | 1. Next |\n\n- item one\n- item two\n";
    let mut child = snapper_binary();
    child
        .args(["--format", "markdown"])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut spawned = child.spawn().expect("spawn snapper");
    {
        use std::io::Write;
        spawned
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let out = spawned.wait_with_output().expect("wait");
    assert!(
        out.status.success(),
        "default must stay native; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, expected);
    assert!(
        String::from_utf8_lossy(&out.stderr).is_empty(),
        "native default must not warn"
    );
}

#[test]
fn snapperrc_use_pandoc_matches_flag() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".snapperrc.toml"), "use_pandoc = true\n").unwrap();
    let input = "Hello world. Second sentence.\n";
    let run = |args: &[&str]| {
        let mut child = snapper_binary();
        child
            .args(args)
            .current_dir(dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut spawned = child.spawn().expect("spawn snapper");
        {
            use std::io::Write;
            spawned
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        spawned.wait_with_output().expect("wait")
    };
    let from_config = run(&["--format", "markdown"]);
    let from_flag = run(&["--use-pandoc", "--format", "markdown"]);
    assert_eq!(from_config.status.success(), from_flag.status.success());
    if from_flag.status.success() {
        assert_eq!(
            String::from_utf8_lossy(&from_config.stdout),
            String::from_utf8_lossy(&from_flag.stdout)
        );
        let stdout = String::from_utf8_lossy(&from_config.stdout);
        assert!(
            stdout.contains("Hello world.\n") && stdout.contains("Second sentence"),
            "config use_pandoc must split prose:\n{stdout}"
        );
    }
}

// ---- FEATURE 7: snapper init ----

#[test]
fn init_dry_run_shows_config() {
    let output = snapper_binary()
        .args(["init", "--dry-run"])
        .output()
        .expect("failed to run");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(".snapperrc.toml"));
    assert!(stderr.contains("format ="));
    assert!(stderr.contains("pre-commit"));
    assert!(stderr.contains("apheleia"));
}

#[test]
fn config_lang_applies_to_stdin() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".snapperrc.toml"), "lang = \"de\"\n").unwrap();
    let out = pipe_stdin_in_dir("z.B. Das ist ein Satz. Noch einer.\n", &[], dir.path());
    assert!(out.status.success());
    let result = String::from_utf8(out.stdout).unwrap();
    assert_eq!(result, "z.B. Das ist ein Satz.\nNoch einer.\n");
}

#[test]
fn config_default_format_applies_to_stdin() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".snapperrc.toml"), "format = \"org\"\n").unwrap();
    let out = pipe_stdin_in_dir("* Heading\nSentence one. Sentence two.\n", &[], dir.path());
    assert!(out.status.success());
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(result.starts_with("* Heading\n"));
    assert!(result.contains("Sentence one.\n"));
    assert!(result.contains("Sentence two.\n"));
}

#[test]
fn config_ignore_skips_check_mode() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".snapperrc.toml"), "ignore = [\"*.md\"]\n").unwrap();
    fs::write(dir.path().join("draft.md"), "Sentence one. Sentence two.\n").unwrap();
    let output = snapper_binary()
        .current_dir(dir.path())
        .args(["--native", "--check", "draft.md"])
        .output()
        .expect("failed to run snapper");
    assert!(output.status.success());
    assert!(String::from_utf8(output.stderr).unwrap().is_empty());
}

#[test]
fn config_per_format_width_applies() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".snapperrc.toml"),
        "max_width = 80\n[plaintext]\nmax_width = 12\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("draft.txt"),
        "Alpha beta gamma delta epsilon zeta.\n",
    )
    .unwrap();
    let output = snapper_binary()
        .current_dir(dir.path())
        .args(["--native", "draft.txt"])
        .output()
        .expect("failed to run snapper");
    assert!(output.status.success());
    let result = String::from_utf8(output.stdout).unwrap();
    assert_eq!(result, "Alpha beta\ngamma delta\nepsilon\nzeta.\n");
}

#[test]
fn config_latex_envs_and_commands_apply() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".snapperrc.toml"),
        "[latex]\nverbatim_envs = [\"Verbatim\"]\nstructure_envs = [\"algorithm\", \"comment\"]\nverbatim_commands = [\"Verb\"]\n",
    )
    .unwrap();
    let input = "\\begin{document}\n\\begin{algorithm}\nFirst step. Second step.\n\\end{algorithm}\nUse \\Verb|a.b! c| here. Next sentence.\n\\end{document}\n";
    let out = pipe_stdin_in_dir(input, &["--format", "latex"], dir.path());
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(
        result.contains("First step. Second step."),
        "algorithm body must not reflow, got:\n{result}"
    );
    assert!(
        !result.contains("First step.\nSecond step."),
        "algorithm must stay one source line, got:\n{result}"
    );
    assert!(
        result.contains("Use \\Verb|a.b! c| here.\nNext sentence."),
        "configured Verb must tokenize like verb, got:\n{result}"
    );
}

#[test]
fn markdown_numbered_atx_heading_not_split() {
    // snapper-25kc / rtrash README regression
    let input =
        "### 1. `cargo binstall` (preferred binary install)\n\nBody one. Body two more words.\n";
    let out = pipe_stdin(input, &["--format", "markdown"]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(
        result.starts_with("### 1. `cargo binstall` (preferred binary install)\n"),
        "heading must stay one line, got:\n{result}"
    );
    assert!(
        !result.contains("### 1.\n`"),
        "must not orphan ### 1. before title:\n{result}"
    );
}

#[test]
fn markdown_setext_heading_not_collapsed() {
    let input = "Setext Title With Period. Still Title\n=====================================\n\nBody after. Second body.\n";
    let out = pipe_stdin(input, &["--format", "markdown"]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(
        result.starts_with(
            "Setext Title With Period. Still Title\n=====================================\n"
        ),
        "setext title+underline must stay intact, got:\n{result}"
    );
    assert!(
        !result.contains("Still Title ====="),
        "must not glue underline onto title:\n{result}"
    );
}

#[test]
fn reference_list_journal_abbreviations_stay_on_one_line() {
    let input = "1. R. Goswami, J. Chem. Phys. 150, 154105 (2019). Next entry.\n\
                 2. A. B. Author, SIAM J. Sci. Comput. 4, 5 (1983).\n\
                 3. C. D. Author, ACM Trans. Math. Softw. 1, 2 (1975).\n";
    // Plaintext has no list items, so `1.` stays a line of its own there;
    // the journal title is what this test is about.
    for format in ["markdown", "org"] {
        let out = pipe_stdin(input, &["--format", format]);
        assert!(
            out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result = String::from_utf8(out.stdout).unwrap();
        for line in [
            "1. R. Goswami, J. Chem. Phys. 150, 154105 (2019).\n",
            "2. A. B. Author, SIAM J. Sci. Comput. 4, 5 (1983).\n",
            "3. C. D. Author, ACM Trans. Math. Softw. 1, 2 (1975).\n",
        ] {
            assert!(
                result.contains(line),
                "{format}: journal title split, got:\n{result}"
            );
        }
    }
}

#[test]
fn plaintext_journal_abbreviations_stay_in_the_sentence() {
    let input = "Smith showed it in Front. Chem. 8, 589 (2020). \
                 Jones followed in Modelling Simul. Mater. Sci. Eng. 12, 3 (2004). Done.\n";
    let out = pipe_stdin(input, &["--format", "plaintext"]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        result,
        "Smith showed it in Front. Chem. 8, 589 (2020).\n\
         Jones followed in Modelling Simul. Mater. Sci. Eng. 12, 3 (2004).\n\
         Done.\n"
    );
}

#[test]
fn output_file_gets_every_input_like_stdout() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.md"), "A one. A two.\n").unwrap();
    fs::write(dir.path().join("b.md"), "B one. B two.\n").unwrap();

    let stdout = snapper_binary()
        .args(["--native", "a.md", "b.md"])
        .current_dir(dir.path())
        .output()
        .expect("run snapper");
    assert!(
        stdout.status.success(),
        "{}",
        String::from_utf8_lossy(&stdout.stderr)
    );
    let to_file = snapper_binary()
        .args(["--native", "a.md", "b.md", "-o", "out.md"])
        .current_dir(dir.path())
        .output()
        .expect("run snapper");
    assert!(
        to_file.status.success(),
        "{}",
        String::from_utf8_lossy(&to_file.stderr)
    );

    let written = fs::read_to_string(dir.path().join("out.md")).unwrap();
    assert_eq!(written, String::from_utf8(stdout.stdout).unwrap());
    assert_eq!(written, "A one.\nA two.\nB one.\nB two.\n");
}

/// Some editors save while snapper runs. The formatter of a code block stands
/// in for one here, because it runs between the read and the write.
#[cfg(unix)]
#[test]
fn in_place_keeps_what_was_saved_while_it_formatted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join(".snapperrc.toml"),
        "[code.rust]\nformatter = [\"sh\", \"-c\", \"echo 'Saved. Meanwhile.' > a.md; cat\"]\n",
    )
    .unwrap();
    fs::write(root.join("a.md"), "One. Two.\n\n```rust\nfn a() {}\n```\n").unwrap();
    fs::write(root.join("b.md"), "One. Two.\n").unwrap();
    let out = snapper_binary()
        .args(["--in-place", "--format-code", "a.md", "b.md"])
        .current_dir(root)
        .output()
        .expect("run snapper");
    assert_eq!(
        fs::read_to_string(root.join("a.md")).unwrap(),
        "Saved. Meanwhile.\n"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && stderr.contains("a.md was changed"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(root.join("b.md")).unwrap(),
        "One.\nTwo.\n",
        "the other file is still formatted"
    );
}

#[cfg(unix)]
#[test]
fn in_place_leaves_a_link_alone_and_writes_through_a_linked_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("real")).unwrap();
    for name in ["real/a.md", "target.md"] {
        fs::write(root.join(name), "One. Two.\n").unwrap();
    }
    std::os::unix::fs::symlink("real", root.join("linked")).unwrap();
    std::os::unix::fs::symlink("target.md", root.join("link.md")).unwrap();
    let out = snapper_binary()
        .args(["--in-place", "link.md", "linked/a.md"])
        .current_dir(root)
        .output()
        .expect("run snapper");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        fs::read_link(root.join("link.md")).ok().as_deref(),
        Some(Path::new("target.md")),
        "the link must not become a copy of its target: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(root.join("target.md")).unwrap(),
        "One. Two.\n"
    );
    assert!(
        !out.status.success() && stderr.contains("link.md is a symbolic link"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(root.join("real/a.md")).unwrap(),
        "One.\nTwo.\n",
        "{stderr}"
    );
}

/// The size limit stands in for a full disk. It stops the write in the middle.
#[cfg(unix)]
#[test]
fn a_failed_output_write_keeps_the_old_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let old = "Old text.\n";
    fs::write(root.join("out.md"), old).unwrap();
    fs::write(root.join("in.md"), "One. Two.\n\n".repeat(2000)).unwrap();
    let out = Command::new("sh")
        .args(["-c", "ulimit -f 1; exec \"$0\" in.md -o out.md"])
        .arg(env!("CARGO_BIN_EXE_snapper"))
        .current_dir(root)
        .output()
        .expect("run snapper");
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(root.join("out.md")).unwrap(), old);
}

/// There is nothing to replace in a pipe or a device.
#[cfg(unix)]
#[test]
fn output_to_a_device_goes_to_the_device() {
    let out = pipe_stdin(
        "One. Two.\n",
        &["--format", "markdown", "-o", "/dev/stdout"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"One.\nTwo.\n");
}

/// `snapper watch` in `dir`. Stopped when dropped.
#[cfg(unix)]
struct Watch(std::process::Child);

#[cfg(unix)]
impl Watch {
    fn start(dir: &Path, args: &[&str], path: Option<&std::ffi::OsStr>) -> Self {
        use std::io::BufRead;
        let mut cmd = snapper_binary();
        cmd.args(args)
            .current_dir(dir)
            .env("SNAPPER_PANDOC_CACHE", "0")
            .stderr(std::process::Stdio::piped());
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        let mut child = cmd.spawn().expect("run snapper watch");
        let mut lines = std::io::BufReader::new(child.stderr.take().unwrap()).lines();
        lines
            .by_ref()
            .map_while(Result::ok)
            .find(|line| line.contains("Watching"))
            .expect("the watcher must start");
        std::thread::spawn(move || lines.for_each(drop));
        std::thread::sleep(std::time::Duration::from_millis(300));
        Self(child)
    }
}

#[cfg(unix)]
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Wait until `path` holds `expected`, and return what it holds at the end.
#[cfg(unix)]
fn settle(path: &Path, expected: &str) -> String {
    let start = std::time::Instant::now();
    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        if text == expected || start.elapsed().as_secs() >= 10 {
            return text;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[test]
fn watch_formats_a_save_right_after_another() {
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("a.md");
    fs::write(&note, "").unwrap();
    let _watch = Watch::start(dir.path(), &["watch", "a.md"], None);
    fs::write(&note, "One. Two.\n").unwrap();
    assert_eq!(settle(&note, "One.\nTwo.\n"), "One.\nTwo.\n");
    fs::write(&note, "Three. Four.\n").unwrap();
    assert_eq!(settle(&note, "Three.\nFour.\n"), "Three.\nFour.\n");
}

/// The stand-in for pandoc saves the file when it is asked for the text, which
/// is after snapper read the file and before it writes it.
#[cfg(all(unix, feature = "pandoc"))]
#[test]
fn watch_keeps_what_was_saved_while_it_formatted() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("a.rst");
    let pandoc = dir.path().join("pandoc");
    fs::write(
        &pandoc,
        r#"#!/bin/sh
case "$*" in
--version) echo 'pandoc 3.8'; exit ;;
*'-f json'*) ;;
*) cat >/dev/null
   echo '{"pandoc-api-version":[1,23,1],"meta":{},"blocks":[]}'; exit ;;
esac
cat >/dev/null
if [ -e saved ]; then printf 'Saved.\nMeanwhile.\n'; exit; fi
touch saved
echo 'Saved. Meanwhile.' > a.rst
echo 'Old text.'
"#,
    )
    .unwrap();
    fs::set_permissions(&pandoc, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&note, "").unwrap();
    let old = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(dir.path().to_path_buf()).chain(std::env::split_paths(&old)),
    )
    .unwrap();
    let args = ["--use-pandoc", "--pandoc-backend", "cli", "watch", "a.rst"];
    let _watch = Watch::start(dir.path(), &args, Some(&path));
    fs::write(&note, "Old text. Here.\n").unwrap();
    let expected = "Saved.\nMeanwhile.\n";
    assert_eq!(settle(&note, expected), expected);
}

#[cfg(unix)]
#[test]
fn watch_does_not_write_to_a_link_beside_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let alias = dir.path().join("alias.md");
    let other = dir.path().join("b.md");
    fs::write(dir.path().join("a.md"), "One. Two.\n").unwrap();
    fs::write(&other, "").unwrap();
    let _watch = Watch::start(dir.path(), &["watch", "a.md", "b.md"], None);
    std::os::unix::fs::symlink("a.md", &alias).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    fs::write(&other, "Three. Four.\n").unwrap();
    assert_eq!(settle(&other, "Three.\nFour.\n"), "Three.\nFour.\n");
    assert_eq!(
        fs::read_link(&alias).ok().as_deref(),
        Some(Path::new("a.md"))
    );
}

/// One line of the report belongs to one file, whatever the file is called.
#[cfg(unix)]
#[test]
fn a_line_break_in_a_name_does_not_add_a_line_to_the_report() {
    let dir = tempfile::tempdir().unwrap();
    let name = "a.md\nwould reformat: other.md";
    fs::write(dir.path().join(name), "One. Two.\n").unwrap();
    let out = snapper_binary()
        .args(["--check", "--format", "markdown", name])
        .current_dir(dir.path())
        .output()
        .expect("run snapper");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let reported = stderr
        .lines()
        .filter(|line| line.starts_with("would reformat:"))
        .count();
    assert_eq!(reported, 1, "{stderr}");
}
