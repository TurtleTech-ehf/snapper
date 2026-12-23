//! CLI coverage for native Typst: extension detection, `--check`, and fixtures.

use std::fs;
use std::path::Path;
use std::process::Command;

fn snapper() -> Command {
    Command::new(env!("CARGO_BIN_EXE_snapper"))
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .to_string()
}

#[test]
fn typst_fixture_matches_expected() {
    let output = snapper()
        .args(["--native", "--format", "typst", &fixture("sample.typ")])
        .output()
        .expect("failed to run snapper");
    assert!(
        output.status.success(),
        "snapper failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual = String::from_utf8(output.stdout).expect("invalid utf8");
    let expected = fs::read_to_string(fixture("expected.typ")).unwrap();
    pretty_assertions::assert_eq!(actual, expected);
}

#[test]
fn typst_extension_is_detected() {
    let output = snapper()
        .args(["--native", &fixture("sample.typ")])
        .output()
        .expect("failed to run snapper");
    assert!(
        output.status.success(),
        "detection failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let with_flag = snapper()
        .args(["--native", "--format", "typst", &fixture("sample.typ")])
        .output()
        .expect("failed to run snapper");
    assert_eq!(output.stdout, with_flag.stdout);
}

#[test]
fn typst_check_fails_then_passes() {
    let unformatted = fs::read_to_string(fixture("sample.typ")).unwrap();
    let formatted = fs::read_to_string(fixture("expected.typ")).unwrap();
    let bad = pipe(&unformatted, &["--check", "--format", "typst"]);
    assert_eq!(
        bad.status.code(),
        Some(1),
        "unformatted Typst must fail --check"
    );
    let good = pipe(&formatted, &["--check", "--format", "typst"]);
    assert!(
        good.status.success(),
        "formatted Typst must pass --check: {}",
        String::from_utf8_lossy(&good.stderr)
    );
}

fn pipe(input: &str, args: &[&str]) -> std::process::Output {
    let mut cmd = snapper();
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

/// The parser alone has to get these right, so the render check is off.
fn assert_typst(input: &str, expected: &str) {
    use snapper_fmt::format::Format;
    use snapper_fmt::{FormatConfig, format_text};
    for (backstops, quiet) in [(false, true), (true, true)] {
        let cfg = FormatConfig {
            format: Format::Typst,
            quiet,
            ..Default::default()
        };
        let cfg = if backstops {
            cfg
        } else {
            cfg.without_safety_backstops()
        };
        let out = format_text(input, &cfg).unwrap();
        pretty_assertions::assert_eq!(out, expected, "backstops {backstops}, input {input:?}");
        let again = format_text(&out, &cfg).unwrap();
        pretty_assertions::assert_eq!(again, out, "second run, input {input:?}");
    }
}

fn assert_typst_unchanged(input: &str) {
    assert_typst(input, input);
}

#[test]
fn numbered_items_are_list_items() {
    assert_typst(
        "1. First step. It is short.\n2. Second step.\n10. Last step. Done.\n",
        "1. First step.\n   It is short.\n2. Second step.\n10. Last step.\n    Done.\n",
    );
    assert_typst_unchanged("The year was\n2020. That is an item.\n");
}

#[test]
fn an_indented_heading_or_nested_item_keeps_its_line() {
    assert_typst_unchanged("  = Title\n  Text below it.\n");
    assert_typst_unchanged("=// note\nText below it.\n");
    assert_typst_unchanged("- = Title in an item\n  Text below it.\n");
    assert_typst_unchanged("- - inner item\n  - second inner item\n");
}

#[test]
fn a_colon_inside_a_term_does_not_end_the_term() {
    assert_typst(
        "/ `a: b`: First. Second.\n",
        "/ `a: b`: First.\n          Second.\n",
    );
    assert_typst(
        "/ #arg(x: 1): First. Second.\n",
        "/ #arg(x: 1): First.\n              Second.\n",
    );
}

#[test]
fn code_below_an_operand_in_brackets_stays_code() {
    assert_typst_unchanged(
        "#if body != [] {\n  let a = 1\n  let b = 2\n  a + b\n}\nText behind it.\n",
    );
    assert_typst_unchanged("#context{\n  let a = 1\n  let b = 2\n}\n");
    assert_typst_unchanged("#if a [\n  Text.\n] else {\n  let b = 1\n  let c = 2\n}\n");
}

#[test]
fn text_that_closes_its_content_block_is_not_joined_with_the_code_below() {
    assert_typst(
        "#table(\n  [First cell. Still the\n   first cell.],\n  [Second], [Third],\n)\n",
        "#table(\n  [First cell. Still the\n   first cell.],\n  [Second], [Third],\n)\n",
    );
    assert_typst(
        "#note[\nOne sentence. Another one.\n]\nBehind it.\n",
        "#note[\nOne sentence.\nAnother one.\n]\nBehind it.\n",
    );
    assert_typst(
        "#let a = [\n  One. Two.]\n#let b = 1\n",
        "#let a = [\n  One.\n  Two.]\n#let b = 1\n",
    );
}

#[test]
fn an_equation_is_one_piece() {
    assert_typst("See $a. B$ today. Next.\n", "See $a. B$ today.\nNext.\n");
    assert_typst(
        "A sum $a +\nb$ here. Next.\n",
        "A sum $a + b$ here.\nNext.\n",
    );
    assert_typst_unchanged("Text before\n$ a + b $ <sum>\nText behind.\n");
    assert_typst_unchanged("$ a &= b \\\n  c &= d $\nText behind.\n");
    assert_typst_unchanged("A sum $a + // one\nb$ here.\n");
}

#[test]
fn a_hard_break_keeps_its_line() {
    assert_typst_unchanged("First line \\\nsecond line \\\nthird line\n");
}

#[test]
fn a_link_in_a_call_does_not_open_a_comment() {
    assert_typst(
        "One. #emph[see https://a.b/c] now.\nThird.\n",
        "One.\n#emph[see https://a.b/c] now.\nThird.\n",
    );
    assert_typst_unchanged("#note[see https://a.b/c]\nSecond line.\n");
}

#[test]
fn escapes_and_raw_text_hide_markup() {
    assert_typst_unchanged("A tick \\` here.\nB tick \\` there.\n");
    assert_typst(
        "Dir C:\\\u{e1} here. Next.\n",
        "Dir C:\\\u{e1} here.\nNext.\n",
    );
    assert_typst(
        "Code \\u{1f600} here. Next.\n",
        "Code \\u{1f600} here.\nNext.\n",
    );
    assert_typst_unchanged("```\na ``` b\nc\n```\nd\n```\n");
}

#[test]
fn tabs_in_front_of_text_stay() {
    assert_typst_unchanged("#note[\n\tOne line.\n\tAnother line.\n]\n");
}

#[test]
fn a_line_end_next_to_cjk_text_is_not_a_blank() {
    assert_typst_unchanged("第一行\n第二行。\n");
    assert_typst_unchanged("第一句。第二句。 第三句。\n");
    assert_typst_unchanged("One sentence. 第二句。 Third one.\n");
    assert_typst("One. Two 句 three. Four.\n", "One.\nTwo 句 three.\nFour.\n");
}

#[test]
fn a_wide_space_is_text() {
    assert_typst_unchanged("だろうか？\u{3000}何のために！\u{3000}私は、\n");
    // A no-break space stays on the sentence it belongs to. The blank behind
    // it is an ordinary space, so the next sentence starts on the next line.
    assert_typst(
        "One sentence.\u{a0} Another one.\n",
        "One sentence.\u{a0}\nAnother one.\n",
    );
    assert_typst_unchanged("\u{3000}\u{3000}Text one.\n+ \u{3000}item\n");
}

#[test]
fn a_full_stop_in_front_of_a_tie_or_an_operator_does_not_break() {
    assert_typst(
        "See prof.~dr.~Smith and a != b here. Next.\n",
        "See prof.~dr.~Smith and a != b here.\nNext.\n",
    );
}

#[test]
fn a_list_item_of_very_many_lines_ends_in_time() {
    // Each line end of a hung paragraph costs a walk over the paragraph.
    let input = format!("- a\n{}", "  etc.\n".repeat(60_000));
    let started = std::time::Instant::now();
    assert_typst_unchanged(&input);
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}
