//! Assertions shared by the test files of this binary.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn config(format: Format) -> FormatConfig {
    FormatConfig {
        format,
        max_width: 0,
        ..Default::default()
    }
}

/// `input` formats to `want` at sentence breaks only, and `want` is stable.
///
/// Both hold with the production settings and for the planner alone, so a
/// rewrite that only the render check holds back fails too.
#[track_caller]
pub fn assert_format(format: Format, input: &str, want: &str) {
    for config in [config(format).without_safety_backstops(), config(format)] {
        let out = format_text(input, &config).unwrap();
        assert_eq!(out, want, "input:\n{input}");
        let again = format_text(&out, &config).unwrap();
        assert_eq!(again, want, "second pass, input:\n{input}");
    }
}

/// [`assert_format`] for Markdown.
#[track_caller]
pub fn assert_markdown(input: &str, want: &str) {
    assert_format(Format::Markdown, input, want);
}

/// [`assert_format`] for LaTeX.
#[track_caller]
pub fn assert_latex(input: &str, want: &str) {
    assert_format(Format::Latex, input, want);
}
