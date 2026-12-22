//! Assertions shared by the test files of this binary.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn markdown() -> FormatConfig {
    FormatConfig {
        format: Format::Markdown,
        max_width: 0,
        ..Default::default()
    }
}

/// `input` formats to `want` at sentence breaks only, and `want` is stable.
///
/// Both hold with the production settings and for the planner alone, so a
/// rewrite that only the render check holds back fails too.
#[track_caller]
pub fn assert_markdown(input: &str, want: &str) {
    for config in [markdown().without_safety_backstops(), markdown()] {
        let out = format_text(input, &config).unwrap();
        assert_eq!(out, want, "input:\n{input}");
        let again = format_text(&out, &config).unwrap();
        assert_eq!(again, want, "second pass, input:\n{input}");
    }
}
