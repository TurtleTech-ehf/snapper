//! Random paragraphs must not gain a line-start construct.

use std::collections::BTreeMap;

use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, RngSeed};
use snapper_fmt::format::Format;
use snapper_fmt::line_start::{aligned_token_text, line_starts_preserved};
use snapper_fmt::oracle;
use snapper_fmt::{FormatConfig, format_text};

const PLAIN: &[&str] = &["alpha", "beta", "gamma", "delta.", "end."];

const ORG: &[&str] = &[
    "[fn:label]",
    "[fn:: inline note]",
    "[fn:name: inline note]",
    "* head",
    "- item",
    "+ item",
    "1. item",
    "1) item",
    "a. item",
    "A. item",
    "#+BEGIN_SRC",
    ":LOGBOOK:",
    ":END:",
    "| a |",
    "-----",
    "[[https://example.com]]",
    "<<target>>",
    "12345",
    "\\\\ later",
    "%%(diary)",
];

const MARKDOWN: &[&str] = &[
    "# Title",
    "> quote",
    "- item",
    "* item",
    "+ item",
    "- [ ] task",
    "- [x] task",
    "1. item",
    "1) item",
    "[^x]: note",
    "[id]: https://example.com",
    "---",
    "===",
    "```",
    "~~~",
    ":::",
    "<div>",
    "$$",
];

const LATEX: &[&str] = &[
    "% comment",
    "\\begin{quote}",
    "\\end{quote}",
    "\\item one",
    "\\section{T}",
    "\\[",
    "$$",
];

const RST: &[&str] = &[
    ".. note::",
    ":field: x",
    "===",
    "---",
    "~~~",
    "* item",
    "- item",
    "+ item",
    "1. item",
    "#. item",
    "| line",
    ">>>",
    "::",
];

const TYPST: &[&str] = &[
    "= Title",
    "- item",
    "+ item",
    "#let x = 1",
    "// comment",
    "$$",
    "```",
];

const ADOC: &[&str] = &[
    "====",
    "----",
    "NOTE: look",
    "// comment",
    "= Title",
    "* item",
];

fn prop_cfg() -> Config {
    let cases = std::env::var("SNAPPER_LINE_START_CASES")
        .ok()
        .and_then(|text| text.parse::<u32>().ok())
        .unwrap_or(2000);
    let mut cfg = Config::with_cases(cases);
    if let Some(seed) = std::env::var("SNAPPER_LINE_START_SEED")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
    {
        cfg.rng_seed = RngSeed::Fixed(seed);
    }
    cfg.failure_persistence = Some(Box::new(FileFailurePersistence::Off));
    cfg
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

fn check(format: Format, text: &str, width: usize) -> Result<(), String> {
    let open = FormatConfig {
        format,
        max_width: width,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(text, &open).map_err(|err| err.to_string())?;
    let guarded = FormatConfig {
        format,
        max_width: width,
        ..Default::default()
    };
    let kept = format_text(text, &guarded).map_err(|err| err.to_string())?;
    if format == Format::Org && !line_starts_preserved(format, text, &out) {
        return Err(format!("line start\n in={text:?}\n out={out:?}"));
    }
    // A raw miss on another format is a rejected region. Salvage may
    // keep other regions. The file that is returned must not open a
    // construct the source token did not open.
    if !line_starts_preserved(format, text, &kept) {
        return Err(format!(
            "accepted line start\n in={text:?}\n out={out:?}\n kept={kept:?}"
        ));
    }
    let tokens_ok = aligned_token_text(format, text) == aligned_token_text(format, &out);
    // Markdown block events are the structure count. Other formats use
    // the line-start class above; a hang changes region shape without a
    // new line start, and the render check already accepted `kept`.
    let structure_ok = format != Format::Markdown || md_block_counts(text) == md_block_counts(&out);
    if (!tokens_ok || !structure_ok) && kept != text {
        return Err(format!(
            "accepted change\n in={text:?}\n out={out:?}\n kept={kept:?}"
        ));
    }
    if !line_starts_preserved(format, text, &kept) {
        return Err(format!("guarded line start\n in={text:?}\n kept={kept:?}"));
    }
    Ok(())
}

fn paragraph(words: &[&str], idxs: &[usize]) -> String {
    let mut parts = Vec::with_capacity(idxs.len());
    for idx in idxs {
        parts.push(words[*idx]);
    }
    format!("{}\n", parts.join(" "))
}

fn pool<'a>(extra: &'a [&'a str]) -> Vec<&'a str> {
    let mut words = PLAIN.to_vec();
    words.extend_from_slice(extra);
    words
}

proptest! {
    #![proptest_config(prop_cfg())]

    #[test]
    fn prop_org_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + ORG.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(ORG);
        prop_assert_eq!(check(Format::Org, &paragraph(&words, &idxs), width), Ok(()));
    }

    #[test]
    fn prop_markdown_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + MARKDOWN.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(MARKDOWN);
        prop_assert_eq!(check(Format::Markdown, &paragraph(&words, &idxs), width), Ok(()));
    }

    #[test]
    fn prop_latex_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + LATEX.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(LATEX);
        prop_assert_eq!(check(Format::Latex, &paragraph(&words, &idxs), width), Ok(()));
    }

    #[test]
    fn prop_rst_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + RST.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(RST);
        prop_assert_eq!(check(Format::Rst, &paragraph(&words, &idxs), width), Ok(()));
    }

    #[test]
    fn prop_typst_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + TYPST.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(TYPST);
        prop_assert_eq!(check(Format::Typst, &paragraph(&words, &idxs), width), Ok(()));
    }

    #[test]
    fn prop_asciidoc_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + ADOC.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(ADOC);
        prop_assert_eq!(check(Format::AsciiDoc, &paragraph(&words, &idxs), width), Ok(()));
    }

    #[test]
    fn prop_plaintext_line_starts(
        idxs in proptest::collection::vec(0..PLAIN.len() + ORG.len(), 4..16),
        width in 20usize..101
    ) {
        let words = pool(ORG);
        prop_assert_eq!(check(Format::Plaintext, &paragraph(&words, &idxs), width), Ok(()));
    }
}

/// A paragraph whose first line is one marker word must stay idempotent.
///
/// Typst and AsciiDoc read `-` plus a following word as a list. The
/// other marker words are the same class. Width 0, a normal wrap, and
/// clause breaks all have to keep the source tokens.
#[test]
fn lone_marker_first_line_stays_prose() {
    const MARKERS: &[&str] = &["-", "%", "+", "1.", "#", "="];
    const FORMATS: &[Format] = &[
        Format::Plaintext,
        Format::Markdown,
        Format::Org,
        Format::Latex,
        Format::Rst,
        Format::Typst,
        Format::AsciiDoc,
    ];
    let bodies = ["word", "%", "hello, there"];
    for format in FORMATS {
        for marker in MARKERS {
            for body in bodies {
                for width in [0usize, 40, 80] {
                    for clause_breaks in [false, true] {
                        let input = format!("{marker}\n{body}\n");
                        let cfg = FormatConfig {
                            format: *format,
                            max_width: width,
                            clause_breaks,
                            ..Default::default()
                        }
                        .without_safety_backstops();
                        let out = format_text(&input, &cfg).unwrap_or_else(|err| {
                            panic!("format {format:?} w={width} clause={clause_breaks} {input:?}: {err}")
                        });
                        let again = format_text(&out, &cfg)
                            .unwrap_or_else(|err| panic!("second {format:?} {input:?}: {err}"));
                        assert_eq!(
                            again, out,
                            "idempotence format={format:?} w={width} clause={clause_breaks}\n in={input:?}\n out={out:?}"
                        );
                        assert!(
                            oracle::matches(*format, &input, &out),
                            "oracle format={format:?} w={width} clause={clause_breaks}\n in={input:?}\n out={out:?}"
                        );
                        assert_eq!(
                            aligned_token_text(*format, &input),
                            aligned_token_text(*format, &out),
                            "tokens format={format:?} w={width} clause={clause_breaks}\n in={input:?}\n out={out:?}"
                        );
                        assert!(
                            line_starts_preserved(*format, &input, &out),
                            "line start format={format:?}\n in={input:?}\n out={out:?}"
                        );
                    }
                }
            }
        }
    }
}
