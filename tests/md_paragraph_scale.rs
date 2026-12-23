//! A Markdown paragraph with no blank line must not rescan itself per line.
//!
//! The parser reads each line once, and a search below a line that found
//! nothing is not repeated for the next one. Two thousand, eight thousand,
//! and thirty-two thousand sentences in one paragraph have to stay in a
//! linear band: four times the lines may take up to twelve times as long,
//! plus a short fixed slack so a busy machine does not fail the check.

use std::hint::black_box;
use std::time::{Duration, Instant};

use snapper_fmt::format::Format;
use snapper_fmt::parser::markdown::MarkdownParser;
use snapper_fmt::parser::{FormatParser, Region};
use snapper_fmt::{FormatConfig, format_text};

fn paragraph(sentences: usize) -> String {
    let line = "The quick brown fox jumps over the lazy dog near the riverbank.\n";
    line.repeat(sentences)
}

fn md_cfg() -> FormatConfig {
    FormatConfig {
        format: Format::Markdown,
        max_width: 0,
        ..Default::default()
    }
    .without_safety_backstops()
}

fn time_parse(input: &str) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let started = Instant::now();
        let spanned = MarkdownParser.parse_full(black_box(input));
        let elapsed = started.elapsed();
        let prose = spanned.iter().find_map(|region| match &region.region {
            Region::Prose(text) => Some(text.as_str()),
            _ => None,
        });
        let prose = prose.expect("paragraph is prose");
        assert_eq!(
            prose.matches("fox jumps").count(),
            input.matches("fox jumps").count(),
            "the paragraph must stay one prose region"
        );
        assert_eq!(
            spanned
                .iter()
                .filter(|region| matches!(region.region, Region::Prose(_)))
                .count(),
            1,
            "sentences with no blank line stay one paragraph"
        );
        best = best.min(elapsed);
    }
    best
}

fn assert_linear_step(smaller: Duration, larger: Duration) {
    // Four times the lines. A linear pass lands near four times the time.
    // Twelve times plus 150ms still rejects a full rescan of the tail
    // (about sixteen times) and leaves room for scheduling noise.
    let limit = smaller.as_secs_f64() * 12.0 + 0.15;
    assert!(
        larger.as_secs_f64() < limit,
        "{larger:?} exceeded the linear band {limit:.3}s after {smaller:?}"
    );
}

#[test]
fn long_markdown_paragraph_scales_linearly() {
    let cfg = md_cfg();
    let _ = MarkdownParser.parse_full("Warm the parsers.\n");
    let mut samples = Vec::with_capacity(3);
    for sentences in [2_000usize, 8_000, 32_000] {
        let input = paragraph(sentences);
        let parse_time = time_parse(&input);
        let started = Instant::now();
        let out = format_text(&input, &cfg).expect("format paragraph");
        let format_time = started.elapsed();
        assert_eq!(
            out, input,
            "one sentence per line is already broken; formatting must keep the bytes"
        );
        eprintln!("paragraph sentences={sentences} parse={parse_time:?} format={format_time:?}");
        samples.push(parse_time);
    }
    assert_linear_step(samples[0], samples[1]);
    assert_linear_step(samples[1], samples[2]);
}

/// The start of a paragraph and the lines that follow it over and over. Each
/// of them starts something that ends further down, and nothing does.
const UNCLOSED: &[(&str, &str)] = &[
    ("", "text\n    ```a\n"),
    ("", "a \\[ b\n"),
    ("", "> \\[ a\n"),
    ("", "text\n<b>\n"),
    ("Term\n: definition\n", "text\n"),
];

#[test]
fn unclosed_openers_parse_in_linear_time() {
    for (start, lines) in UNCLOSED {
        let time = |count: usize| {
            let input = format!("{start}{}", lines.repeat(count));
            let started = Instant::now();
            black_box(MarkdownParser.parse_full(black_box(&input)));
            started.elapsed()
        };
        let _ = time(64);
        let (smaller, larger) = (time(4_000), time(16_000));
        eprintln!("lines={lines:?} smaller={smaller:?} larger={larger:?}");
        assert_linear_step(smaller, larger);
    }
}

/// Text that made the splitter read the rest of the paragraph again for
/// every sentence in it.
const REPEATED: &[&str] = &["foo bar. ", "See. iCloud ", "**Bold.** Next "];

#[test]
fn repeated_text_formats_in_linear_time() {
    let cfg = FormatConfig {
        format: Format::Markdown,
        max_width: 0,
        ..Default::default()
    };
    for pattern in REPEATED {
        let time = |bytes: usize| {
            let input = pattern.repeat(bytes / pattern.len());
            let started = Instant::now();
            format_text(black_box(&input), &cfg).expect("format repeated text");
            started.elapsed()
        };
        let _ = time(256);
        let (smaller, larger) = (time(8_000), time(32_000));
        eprintln!("pattern={pattern:?} smaller={smaller:?} larger={larger:?}");
        assert_linear_step(smaller, larger);
    }
}
