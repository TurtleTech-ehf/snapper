//! A setext heading may have a line that starts with `:`. That line looks
//! like a definition, but its underline makes it a heading.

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
fn heading_with_a_line_that_starts_with_a_colon_keeps_its_lines() {
    for title in [
        "Title here\n: more. Text",
        "Title here\n:more. Text",
        "Title here\n: more. Text\n: and more. Text",
        "Title here\n: more. Text\nlast. Line",
        "Title here\n~ more. Text",
        ": more. Text",
    ] {
        for underline in ["===", "---", "=", "-"] {
            let heading = format!("{title}\n{underline}\n");
            assert_eq!(
                fmt(&format!("One. Two.\n\n{heading}One. Two.\n")),
                format!("One.\nTwo.\n\n{heading}One.\nTwo.\n")
            );
        }
    }
}

#[test]
fn heading_with_a_colon_inside_containers_keeps_its_lines() {
    for (first, later) in [("> ", "> "), ("- ", "  "), ("> - ", ">   ")] {
        let input = format!("{first}Title here\n{later}: more. Text\n{later}===\n");
        assert_eq!(fmt(&input), input);
    }
}

#[test]
fn definitions_without_an_underline_still_split() {
    assert_eq!(
        fmt("Term\n: One. Two.\n: Three. Four.\n\nText.\n"),
        "Term\n: One.\n  Two.\n: Three.\n  Four.\n\nText.\n"
    );
}
