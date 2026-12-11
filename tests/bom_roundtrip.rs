//! A leading U+FEFF must not hide markup, and it must come back.

use snapper_fmt::check::{DiagnosticKind, collect_diagnostics};
use snapper_fmt::format::Format;
use snapper_fmt::sentence::unicode::UnicodeSentenceSplitter;
use snapper_fmt::{FormatConfig, format_text};

fn markdown() -> FormatConfig {
    FormatConfig {
        format: Format::Markdown,
        ..FormatConfig::default()
    }
}

#[test]
fn bom_markdown_heading_still_splits_and_bom_returns() {
    let input = "\u{feff}# Title\n\nHello world. This is a test.\n";
    let config = markdown();
    let out = format_text(input, &config).unwrap();
    assert!(out.starts_with('\u{feff}'), "got {out:?}");
    assert!(out.contains("# Title\n"), "heading stayed, got {out:?}");
    assert!(
        out.contains("Hello world.\nThis is a test.\n"),
        "prose split, got {out:?}"
    );
    assert_eq!(format_text(&out, &config).unwrap(), out);
}

#[test]
fn bom_crlf_round_trip() {
    let input = "\u{feff}Hello world. This is a test.\r\n";
    let config = FormatConfig {
        format: Format::Plaintext,
        ..FormatConfig::default()
    };
    let out = format_text(input, &config).unwrap();
    assert!(out.starts_with('\u{feff}'), "got {out:?}");
    assert!(out.contains("\r\n"), "got {out:?}");
    assert!(!out.contains("\u{feff}\u{feff}"), "got {out:?}");
    assert_eq!(format_text(&out, &config).unwrap(), out);
}

#[test]
fn check_sees_prose_behind_a_bom() {
    let input = "\u{feff}# Title\n\nHello world. This is a test.\n";
    let config = markdown();
    let splitter = UnicodeSentenceSplitter::new();
    let diags = collect_diagnostics(input, Format::Markdown, &splitter, 80, Some(&config));
    assert!(
        diags
            .iter()
            .any(|d| d.kind == DiagnosticKind::Fused && d.line == 3),
        "fused prose should be line 3, got {diags:?}"
    );
    assert!(
        diags.iter().all(|d| !d.excerpt.starts_with('\u{feff}')),
        "BOM must not be part of the excerpt, got {diags:?}"
    );
}

#[test]
fn detect_sees_markup_behind_a_bom() {
    assert_eq!(
        Format::detect(None, "\u{feff}# Title\n\nHello world.\n"),
        Format::Markdown
    );
    assert_eq!(
        Format::detect(
            None,
            "\u{feff}\\documentclass{article}\n\\begin{document}\nHi.\n\\end{document}\n"
        ),
        Format::Latex
    );
}
