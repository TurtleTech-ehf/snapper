//! Column-0 constructs stay on the line that already opened them.
//!
//! Site excerpts are from HaoZeke/haozeke.github.io ca14f9c3, branch
//! src, content-org before reflow.

use std::collections::BTreeMap;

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
    let input = "The sentence is done. [[https://example.com][name]] stays here\n";
    assert_reflow(input, Format::Org, 0);
    let out = format_text(input, &cfg(Format::Org, 0)).unwrap();
    assert!(out.lines().all(|line| !line.starts_with("[[")), "{out}");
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
