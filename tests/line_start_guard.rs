//! Column-0 constructs stay on the line that already opened them.
//!
//! Site excerpts are from HaoZeke/haozeke.github.io ca14f9c3, branch
//! src, content-org before reflow.

use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

use snapper_fmt::format::Format;
use snapper_fmt::line_start::line_starts_preserved;
use snapper_fmt::parser::{Region, parser_for_format};
use snapper_fmt::{FormatConfig, format_text};

fn cfg(format: Format, width: usize) -> FormatConfig {
    FormatConfig {
        format,
        max_width: width,
        ..Default::default()
    }
    .without_safety_backstops()
}

fn tokens(format: Format, text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            if format == Format::Markdown {
                snapper_fmt::oracle::md_unescape_ascii_punct(word)
            } else {
                word.to_string()
            }
        })
        .collect()
}

fn region_key_counts(format: Format, text: &str) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for region in parser_for_format(format).parse(text) {
        let key = match region {
            Region::Prose(_) => "prose",
            Region::Structure(_) => "structure",
            Region::BlankLines(_) => "blank",
            Region::Code { .. } => "code",
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

fn md_block_counts(text: &str) -> BTreeMap<&'static str, usize> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_FOOTNOTES);
    let mut counts = BTreeMap::new();
    for event in Parser::new_ext(text, opts) {
        let key = match event {
            Event::Start(Tag::Heading { .. }) => "heading",
            Event::Start(Tag::List(_)) => "list",
            Event::Start(Tag::Item) => "item",
            Event::Start(Tag::BlockQuote(_)) => "quote",
            Event::Start(Tag::CodeBlock(_)) => "code",
            Event::Start(Tag::Table(_)) => "table",
            Event::Start(Tag::FootnoteDefinition(_)) => "footnote",
            Event::Rule => "rule",
            _ => continue,
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

fn column0_fn(text: &str) -> usize {
    text.lines().filter(|line| line.starts_with("[fn:")).count()
}

fn assert_reflow(input: &str, format: Format, width: usize) {
    let out = format_text(input, &cfg(format, width)).unwrap();
    assert_eq!(
        tokens(format, input),
        tokens(format, &out),
        "tokens changed\n{out}"
    );
    assert!(
        line_starts_preserved(format, input, &out),
        "new line start\n{out}"
    );
    if format == Format::Markdown {
        assert_eq!(
            md_block_counts(input),
            md_block_counts(&out),
            "pulldown blocks changed\n{out}"
        );
    } else {
        assert_eq!(
            region_key_counts(format, input),
            region_key_counts(format, &out),
            "regions changed\n{out}"
        );
    }
    assert_eq!(format_text(&out, &cfg(format, width)).unwrap(), out);
}

#[test]
fn site_footnote_fixtures_stay_off_column0() {
    for name in ["chezmoi-fn.org", "slack-fn.org", "back-to-bash-fn.org"] {
        let input = match name {
            "chezmoi-fn.org" => include_str!("fixtures/line-start/chezmoi-fn.org"),
            "slack-fn.org" => include_str!("fixtures/line-start/slack-fn.org"),
            "back-to-bash-fn.org" => include_str!("fixtures/line-start/back-to-bash-fn.org"),
            _ => unreachable!(),
        };
        assert_eq!(column0_fn(input), 0, "{name}");
        let out = format_text(input, &cfg(Format::Org, 80)).unwrap();
        assert_eq!(
            tokens(Format::Org, input),
            tokens(Format::Org, &out),
            "{name}\n{out}"
        );
        assert_eq!(
            region_key_counts(Format::Org, input),
            region_key_counts(Format::Org, &out),
            "{name}\n{out}"
        );
        assert!(
            line_starts_preserved(Format::Org, input, &out),
            "{name}\n{out}"
        );
        assert_eq!(column0_fn(&out), 0, "{name}\n{out}");
        let guarded = FormatConfig {
            format: Format::Org,
            max_width: 80,
            ..Default::default()
        };
        assert_eq!(format_text(input, &guarded).unwrap(), out, "{name}");
        assert_eq!(
            format_text(&out, &cfg(Format::Org, 80)).unwrap(),
            out,
            "{name}"
        );
    }
}

#[test]
fn org_inline_fn_wrap_stays_on_the_previous_line() {
    let input = concat!(
        "The footnote sits after enough words that a width of eighty ",
        "columns breaks before the marker [fn:: the chezmoi note stays inline].\n"
    );
    assert_reflow(input, Format::Org, 80);
    let out = format_text(input, &cfg(Format::Org, 80)).unwrap();
    assert_eq!(column0_fn(&out), 0, "{out}");
    assert!(out.lines().all(|line| !line.starts_with("[fn:")), "{out}");
}

#[test]
fn org_fn_sentence_break_does_not_open_a_definition() {
    let input = "See the claim in the notes. [fn:1] continues in the same paragraph.\n";
    assert_reflow(input, Format::Org, 0);
    let out = format_text(input, &cfg(Format::Org, 0)).unwrap();
    assert_eq!(column0_fn(&out), 0, "{out}");
}

#[test]
fn org_named_inline_fn_sentence_stays_inline() {
    let input = "See the claim in the notes. [fn:name: the inline note] continues here.\n";
    assert_reflow(input, Format::Org, 0);
    let out = format_text(input, &cfg(Format::Org, 0)).unwrap();
    assert_eq!(column0_fn(&out), 0, "{out}");
}

#[test]
fn org_ordered_sentence_stays_on_the_previous() {
    let input = "The sentence is done. 1. item stays on the sentence\n";
    assert_reflow(input, Format::Org, 0);
    let out = format_text(input, &cfg(Format::Org, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with("1.")), "{out}");
}

#[test]
fn org_bracket_link_sentence_stays_on_the_previous() {
    let input = "The sentence is done. [[https://example.com][name]]\n";
    assert_reflow(input, Format::Org, 0);
    let out = format_text(input, &cfg(Format::Org, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with("[[")), "{out}");
    let bare = "The sentence is done. [[https://example.com]]\n";
    assert_reflow(bare, Format::Org, 0);
    let bare_out = format_text(bare, &cfg(Format::Org, 0)).unwrap();
    assert!(
        bare_out.lines().all(|line| !line.starts_with("[[")),
        "{bare_out}"
    );
}

/// Two lines from readme_src.org before 621f3dce, copied from that parent.
const README_LINK_SENTENCE: &str = concat!(
    "See the [[https://snapper.turtletech.us/docs/howto/web-reader-toggle][Web Reader Toggle guide]] for Hugo, Jekyll, Sphinx, SvelteKit, and strict-CSP recipes.\n",
    "[[https://snapper.turtletech.us/community/][Try the switch]], [[https://snapper.turtletech.us/community/sites/][browse sites using Snapper]] or [[https://snapper.turtletech.us/community/#badge][get the optional turtle badge]].\n",
);

fn assert_org_unchanged(input: &str) {
    let out = format_text(input, &cfg(Format::Org, 0)).unwrap();
    assert_eq!(out, input, "{out}");
    assert_eq!(format_text(&out, &cfg(Format::Org, 0)).unwrap(), input);
    let guarded = FormatConfig {
        format: Format::Org,
        max_width: 0,
        ..Default::default()
    };
    assert_eq!(format_text(input, &guarded).unwrap(), input);
    let check = snapper_org(input, &["--check", "-w", "0", "--format", "org"]);
    let stderr = String::from_utf8(check.stderr).expect("stderr utf8");
    assert!(
        check.status.success(),
        "check exit {:?}\n{stderr}",
        check.status.code()
    );
    assert!(
        !stderr.to_ascii_lowercase().contains("warning") && !stderr.contains("would reformat"),
        "{stderr}"
    );
    let again = snapper_org(&out, &["-w", "0", "--format", "org"]);
    let stdout = String::from_utf8(again.stdout).expect("stdout utf8");
    let again_err = String::from_utf8(again.stderr).expect("stderr utf8");
    assert!(again.status.success(), "{again_err}");
    assert_eq!(stdout, input);
}

fn snapper_org(input: &str, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_snapper"));
    cmd.arg("--native");
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("failed to spawn snapper");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("failed to wait")
}

#[test]
fn org_sentence_opening_with_a_bracket_link_keeps_its_line() {
    let single = concat!(
        "The sentence is done.\n",
        "[[https://example.com]] covers the rest of this sentence.\n",
    );
    let described = concat!(
        "The sentence is done.\n",
        "[[https://example.com][name]] covers the rest of this sentence.\n",
    );
    let two = concat!(
        "The sentence is done.\n",
        "[[https://example.com/a]] and [[https://example.com/b][bee]] stay on this line.\n",
    );
    let plain = concat!(
        "The sentence is done.\n",
        "file:README holds the rest of this sentence.\n",
    );
    for input in [single, described, two, README_LINK_SENTENCE, plain] {
        assert_org_unchanged(input);
    }
    let fused = "The sentence is done. [[https://example.com][name]] stays here\n";
    let out = format_text(fused, &cfg(Format::Org, 0)).unwrap();
    assert_eq!(
        out,
        "The sentence is done.\n[[https://example.com][name]] stays here\n"
    );
    let fused_plain = "The sentence is done. file:README holds the rest of this sentence.\n";
    let plain_out = format_text(fused_plain, &cfg(Format::Org, 0)).unwrap();
    assert!(
        plain_out.lines().all(|line| !line.starts_with("file:")),
        "{plain_out}"
    );
}

#[test]
fn org_wrap_keeps_a_word_after_a_lone_bracket_link() {
    let link = "[[https://example.com]]";
    let input = format!("alpha beta gamma {link} delta epsilon zeta eta.\n");
    for width in 12..=48 {
        assert_reflow(&input, Format::Org, width);
        let out = format_text(&input, &cfg(Format::Org, width)).unwrap();
        assert!(
            out.lines()
                .filter(|line| line.contains(link))
                .all(|line| line.split_whitespace().count() > 1),
            "width {width}\n{out}"
        );
    }
}

#[test]
fn org_definition_line_stays_a_definition() {
    let input = "[fn:1] This is the definition body and it stays a definition.\n";
    let out = format_text(input, &cfg(Format::Org, 40)).unwrap();
    assert!(out.lines().next().unwrap().starts_with("[fn:1]"), "{out}");
    assert!(line_starts_preserved(Format::Org, input, &out), "{out}");
}

#[test]
fn org_wrap_does_not_end_a_line_on_a_line_break() {
    let input = "aaaa bbbb cccc \\\\ dddd eeee ffff gggg hhhh\n";
    for width in 17..=20 {
        assert_reflow(input, Format::Org, width);
        let out = format_text(input, &cfg(Format::Org, width)).unwrap();
        assert!(
            out.lines().all(|line| !line.trim_end().ends_with("\\\\")),
            "width {width}\n{out}"
        );
    }
}

#[test]
fn rst_wrap_does_not_end_a_line_on_a_literal_marker() {
    for input in [
        "aaaa bbbb cccc:: dddd eeee ffff gggg hhhh\n",
        "aaaa bbbb cccc :: dddd eeee ffff gggg hhhh\n",
    ] {
        for width in 16..=20 {
            assert_reflow(input, Format::Rst, width);
            let out = format_text(input, &cfg(Format::Rst, width)).unwrap();
            assert!(
                out.lines().all(|line| !line.trim_end().ends_with("::")),
                "width {width}\n{out}"
            );
        }
    }
}

#[test]
fn org_wrap_does_not_leave_a_dash_run_alone() {
    for input in [
        "[fn:label] delta. ----- <<target>>\n",
        "[fn:label] [fn:label] ----- <<target>>\n",
        "alpha beta ----- gamma delta epsilon\n",
        "alpha beta gamma delta -----\n",
    ] {
        for width in 8..=40 {
            assert_reflow(input, Format::Org, width);
            let out = format_text(input, &cfg(Format::Org, width)).unwrap();
            assert!(
                out.lines()
                    .all(|line| line.trim().len() < 5 || line.trim().bytes().any(|b| b != b'-')),
                "width {width}\n{out}"
            );
        }
    }
}

#[test]
fn markdown_div_sentence_stays_with_the_previous() {
    let input = "The sentence is done. ::: {#box}\n";
    assert_reflow(input, Format::Markdown, 0);
    let out = format_text(input, &cfg(Format::Markdown, 0)).unwrap();
    assert!(
        out.lines()
            .all(|line| !line.trim_start().starts_with(":::")),
        "{out}"
    );
}

#[test]
fn latex_item_sentence_stays_with_the_previous() {
    let input = "The sentence is done. \\item stays on the sentence\n";
    assert_reflow(input, Format::Latex, 0);
    let out = format_text(input, &cfg(Format::Latex, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with("\\item")), "{out}");
}

#[test]
fn rst_directive_sentence_stays_with_the_previous() {
    let input = "The sentence is done. .. note:: stays on the sentence\n";
    assert_reflow(input, Format::Rst, 0);
    let out = format_text(input, &cfg(Format::Rst, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with("..")), "{out}");
}

#[test]
fn typst_heading_sentence_stays_with_the_previous() {
    let input = "The sentence is done. = Title stays on the sentence\n";
    assert_reflow(input, Format::Typst, 0);
    let out = format_text(input, &cfg(Format::Typst, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with('=')), "{out}");
}

#[test]
fn asciidoc_note_sentence_stays_with_the_previous() {
    let input = "The sentence is done. NOTE: look at this note now\n";
    assert_reflow(input, Format::AsciiDoc, 0);
    let out = format_text(input, &cfg(Format::AsciiDoc, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with("NOTE:")), "{out}");
}

#[test]
fn lone_marker_word_keeps_its_own_line() {
    for format in [Format::Typst, Format::AsciiDoc] {
        for input in ["-\n%\n", "-\nword and more words here.\n"] {
            for width in [0, 40, 80] {
                assert_reflow(input, format, width);
                let out = format_text(input, &cfg(format, width)).unwrap();
                assert_eq!(out, input, "{format:?} width {width}");
            }
            let clauses = FormatConfig {
                clause_breaks: true,
                ..cfg(format, 0)
            };
            let out = format_text(input, &clauses).unwrap();
            assert_eq!(out, input, "{format:?} clause breaks");
            assert!(
                snapper_fmt::oracle::matches(format, input, &out),
                "{format:?} {out:?}"
            );
        }
    }
}

#[test]
fn marker_word_with_text_on_its_line_is_not_split() {
    // A source line of "- x" is a list item, not prose. A prose line
    // that merely starts with a dash word keeps its words together.
    for format in [Format::Typst, Format::AsciiDoc] {
        let input = "A dash - then words.\n";
        assert_reflow(input, format, 0);
        let out = format_text(input, &cfg(format, 0)).unwrap();
        assert_eq!(out, input, "{format:?}");
    }
}
