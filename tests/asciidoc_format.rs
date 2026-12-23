//! CLI coverage for native AsciiDoc: extension detection and `--check`.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn snapper() -> Command {
    Command::new(env!("CARGO_BIN_EXE_snapper"))
}

fn pipe(input: &str, args: &[&str]) -> std::process::Output {
    let mut cmd = snapper();
    cmd.arg("--native");
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("failed to spawn snapper");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        stdin.write_all(input.as_bytes()).expect("write stdin");
    }
    child.wait_with_output().expect("wait")
}

#[test]
fn adoc_extension_splits_without_a_format_flag() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.adoc");
    fs::write(&path, "Hello world. This is a test.\n").unwrap();
    let output = snapper()
        .arg(&path)
        .output()
        .expect("failed to run snapper");
    assert!(
        output.status.success(),
        "snapper failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Hello world.\nThis is a test.\n"
    );
}

#[test]
fn adoc_check_fails_on_a_fused_paragraph_and_passes_after() {
    let bad = pipe(
        "The method is stable. It converges.\n",
        &["--check", "--format", "asciidoc"],
    );
    assert_eq!(
        bad.status.code(),
        Some(1),
        "fused AsciiDoc must fail --check"
    );
    let good = pipe(
        "The method is stable.\nIt converges.\n",
        &["--check", "--format", "asciidoc"],
    );
    assert!(
        good.status.success(),
        "formatted AsciiDoc must pass --check: {}",
        String::from_utf8_lossy(&good.stderr)
    );
}

#[test]
fn asc_armor_is_not_a_prose_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.asc");
    fs::write(
        &path,
        "-----BEGIN PGP MESSAGE-----\nKeep this. Together.\n-----END PGP MESSAGE-----\n",
    )
    .unwrap();
    let output = snapper()
        .arg(&path)
        .output()
        .expect("failed to run snapper");
    assert!(
        !output.status.success(),
        "a .asc file must be refused, got stdout {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("not a prose format"),
        "expected a format error, got {stderr}"
    );
}

#[test]
fn adoc_listing_is_left_alone() {
    let input = "----\nKeep this. Together.\n----\n";
    let output = pipe(input, &["--format", "asciidoc"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), input);
}

/// The parser alone has to get these right, so the render check is off in
/// the first round.
fn assert_adoc(input: &str, expected: &str) {
    use snapper_fmt::format::Format;
    use snapper_fmt::{FormatConfig, format_text};
    let cfg = || FormatConfig {
        format: Format::AsciiDoc,
        quiet: true,
        ..Default::default()
    };
    for cfg in [cfg().without_safety_backstops(), cfg()] {
        let out = format_text(input, &cfg).unwrap();
        pretty_assertions::assert_eq!(out, expected, "input {input:?}");
        let again = format_text(&out, &cfg).unwrap();
        pretty_assertions::assert_eq!(again, out, "second run, input {input:?}");
    }
}

fn assert_adoc_unchanged(input: &str) {
    assert_adoc(input, input);
}

#[test]
fn a_paragraph_above_a_listing_is_not_a_heading() {
    assert_adoc(
        "See the listing\n----\nlet x = 1\nlet y = 2\n----\nText. More.\n",
        "See the listing\n----\nlet x = 1\nlet y = 2\n----\nText.\nMore.\n",
    );
    // Joined into one line these two would be as long as the delimiter.
    assert_adoc_unchanged("aaa\nbb\n------\nlet x = 1\n------\n");
}

#[test]
fn every_setext_underline_makes_a_heading() {
    for mark in ['=', '-', '~', '^', '+'] {
        let line = mark.to_string().repeat(10);
        assert_adoc(
            &format!("Text.\n\nSection ab\n{line}\nOne. Two.\n"),
            &format!("Text.\n\nSection ab\n{line}\nOne.\nTwo.\n"),
        );
    }
}

#[test]
fn a_block_ends_at_the_line_that_opened_it() {
    assert_adoc_unchanged("|====\n| outer\n\n|===\n| inner. Two.\n|===\n\n| Three. Four.\n|====\n");
    assert_adoc_unchanged(":===\none: two. Three.\nfour: five\n:===\n");
    assert_adoc_unchanged("```\n````\none\ntwo\n```\n");
    assert_adoc_unchanged("```rust, linenums\none\ntwo\n```\n");
    // Indented, the line is not a delimiter but the start of literal text.
    assert_adoc(
        "  ----\n  one\n\nOne. Two.\n",
        "  ----\n  one\n\nOne.\nTwo.\n",
    );
    // The outer block ends, with the listing in it still open.
    assert_adoc(
        "====\n----\none\ntwo\n====\nThree. Four.\n",
        "====\n----\none\ntwo\n====\nThree.\nFour.\n",
    );
}

#[test]
fn a_literal_paragraph_runs_to_the_next_blank_line() {
    assert_adoc_unchanged(" literal one\nliteral two\nliteral three. Four.\n");
}

#[test]
fn the_lines_of_the_document_header_stay_apart() {
    assert_adoc(
        "= Title\nJane Doe <jane@example.org>\nv1.0, 2026-01-01\n:toc:\n\nOne. Two.\n",
        "= Title\nJane Doe <jane@example.org>\nv1.0, 2026-01-01\n:toc:\n\nOne.\nTwo.\n",
    );
    assert_adoc_unchanged("[[top]]\n= Title\nJane Doe\nv1.0\n");
}

#[test]
fn a_long_attribute_value_keeps_its_lines() {
    assert_adoc_unchanged(":description: one two \\\nthree. Four. \\\nfive\n");
}

#[test]
fn hard_breaks_of_the_document_are_kept() {
    assert_adoc_unchanged("= Title\n:hardbreaks:\n\nOne two\nthree. Four.\n");
    assert_adoc_unchanged("[.lead%hardbreaks]\nOne two\nthree. Four.\n");
    assert_adoc_unchanged("[options=\"hardbreaks\"]\nOne two\nthree. Four.\n");
}

#[test]
fn styles_that_are_not_prose_keep_their_lines() {
    for style in [
        "verse, Author",
        "stem",
        "plantuml, name, svg",
        "source%linenums,c",
        "pass",
    ] {
        assert_adoc_unchanged(&format!("[{style}]\none two\nthree. Four.\n"));
    }
    assert_adoc_unchanged("[verse]\n____\none two\nthree. Four.\n____\n");
    assert_adoc_unchanged("[plantuml]\n--\none -> two\nthree -> four\n--\n");
    // The style also holds across a blank line and a title.
    assert_adoc_unchanged("[source,c]\n.Title\n\none two\nthree. Four.\n");
    assert_adoc(
        "[quote, Author]\nOne two\nthree. Four.\n",
        "[quote, Author]\nOne two three.\nFour.\n",
    );
}

#[test]
fn list_markers_are_those_of_asciidoctor() {
    assert_adoc(
        "a. One. Two.\n<.> Three. Four.\n\u{2022} Five. Six.\n",
        "a. One.\n   Two.\n<.> Three.\n    Four.\n\u{2022} Five.\n  Six.\n",
    );
    assert_adoc(
        "`--all[=<n>]`:: One. Two.\nterm;; Three. Four.\n",
        "`--all[=<n>]`:: One.\n                Two.\nterm;; Three.\n       Four.\n",
    );
    assert_adoc("* One\ntwo. Three.\n", "* One two.\n  Three.\n");
    assert_adoc_unchanged("* One.\nTwo.\nThree.\n");
}

#[test]
fn quotations_and_breaks_keep_their_lines() {
    assert_adoc_unchanged("> one two\n> three four\n");
    assert_adoc_unchanged("\"One two.\"\n-- Author\n");
    assert_adoc_unchanged("One two\n***\nThree four\n");
    assert_adoc_unchanged("## Markdown title\nOne two.\n");
}

#[test]
fn lines_that_would_form_a_block_are_not_joined() {
    assert_adoc_unchanged("[one two\nthree four]\n");
    assert_adoc_unchanged("term\n:: text\n");
}

#[test]
fn a_comment_below_a_definition_stays_a_comment() {
    // Asciidoctor prints the comment when an indented line is above it.
    assert_adoc_unchanged("term:: One. Two.\n// comment\n");
    assert_adoc("* One. Two.\n// comment\n", "* One.\n  Two.\n// comment\n");
}

#[test]
fn blanks_in_front_of_a_hard_break_stay() {
    assert_adoc("One. Two  +\nthree.\n", "One.\nTwo  +\nthree.\n");
}

#[test]
fn a_wide_space_is_text() {
    assert_adoc_unchanged("One.\u{3000}Two.\n");
    // The ideographic spaces are text, so they stay in front of the words
    // when the two lines of the paragraph are joined.
    assert_adoc(
        "\u{3000}\u{3000}One two\nthree four\n",
        "\u{3000}\u{3000}One two three four\n",
    );
}
