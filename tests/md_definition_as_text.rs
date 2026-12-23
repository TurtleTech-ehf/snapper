//! Most renderers have no definition lists. For them a line that starts with
//! `:` goes on with the paragraph above it.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn fmt(input: &str) -> String {
    let cfg = FormatConfig {
        format: Format::Markdown,
        ..Default::default()
    };
    let out = format_text(input, &cfg).unwrap();
    assert_eq!(format_text(&out, &cfg).unwrap(), out, "not idempotent");
    out
}

#[test]
fn a_quote_in_a_definition_gets_no_line_that_opens_a_quote() {
    for (first, later) in [("", ""), ("- ", "  "), ("> ", "> ")] {
        let input = format!("{first}Title\n{later}: > Quote one. Quote two.\n");
        assert_eq!(fmt(&input), input);
    }
}

#[test]
fn definitions_around_it_still_split() {
    assert_eq!(
        fmt("Title\n: > Quote one. Quote two.\n\nTerm\n: One. Two.\n"),
        "Title\n: > Quote one. Quote two.\n\nTerm\n: One.\n  Two.\n"
    );
}
