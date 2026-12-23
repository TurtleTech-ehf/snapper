//! Rows that the formatter keeps, such as a line block or a link definition,
//! are text of a paragraph for a renderer. What cannot end a paragraph does
//! not start a block below them.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text, oracle};

fn cfg() -> FormatConfig {
    FormatConfig {
        format: Format::Markdown,
        ..Default::default()
    }
    .without_safety_backstops()
}

fn fmt(input: &str) -> String {
    let out = format_text(input, &cfg()).unwrap();
    assert_eq!(format_text(&out, &cfg()).unwrap(), out, "not idempotent");
    assert!(
        oracle::matches(Format::Markdown, input, &out),
        "renders differently:\n{out}"
    );
    out
}

const KEPT: &[&str] = &[
    "| a line",
    "[a]: /url",
    "$$ x $$",
    "::: {.note}",
    "\\[ x \\]",
    "\\begin{equation}x\\end{equation}",
];

#[test]
fn code_behind_a_number_below_kept_text_stays_as_it_is() {
    for kept in KEPT {
        for item in ["3. item", "0) item", "3.", "-"] {
            let input = format!("{kept}\n{item}\n\n      code one. Two and > three.\n");
            assert_eq!(fmt(&input), input);
        }
    }
}

#[test]
fn code_in_a_quote_or_an_item_stays_as_it_is() {
    for (first, later) in [("> ", "> "), ("- ", "  "), ("> - ", ">   ")] {
        for kept in ["| a line", "[a]: /url", "::: {.note}"] {
            let input = format!(
                "{first}{kept}\n{later}3. item\n{}\n{later}      code one. Two.\n",
                later.trim_end()
            );
            assert_eq!(fmt(&input), input);
        }
    }
    let alert = "> [!NOTE]\n> 3. item\n>\n>       code one. Two.\n";
    assert_eq!(fmt(alert), alert);
}

#[test]
fn a_first_item_still_ends_kept_text() {
    assert_eq!(
        fmt("| a line\n1. Item one. Two.\n\n      More one. Two.\n"),
        "| a line\n1. Item one.\n   Two.\n\n      More one.\n      Two.\n"
    );
    assert_eq!(
        fmt("> | a line\n3. Item one. Two.\n"),
        "> | a line\n3. Item one.\n   Two.\n"
    );
}

#[test]
fn an_underline_below_kept_text_stays_on_its_line() {
    for kept in KEPT {
        let input = format!("{kept}\n===\nOne here. Two.\n");
        assert_eq!(fmt(&input), format!("{kept}\n===\nOne here.\nTwo.\n"));
    }
}

#[test]
fn definitions_below_each_other_stay_as_they_are() {
    for input in [
        "[one two]: /a.b?c=d\n[three. Four]: /url \"T. U\"\n[^1]: Note.\n",
        "> [one two]: /url\n[three. Four]: /url\n",
        "| a line\n[three. Four]: /url\n",
    ] {
        assert_eq!(fmt(input), input);
    }
}

#[test]
fn the_render_check_sees_a_break_in_code_below_kept_text() {
    let input = "| a line\n3. item\n\n      code one. Two.\n";
    let output = "| a line\n3. item\n\n      code one.\n      Two.\n";
    assert!(!oracle::matches(Format::Markdown, input, output));
}

#[test]
fn a_tag_below_a_quote_or_an_item_stays_on_its_line() {
    for input in ["> Note.\n<b>\n", "- Item.\n<br>\n", "> - Item.\n> <b>\n"] {
        assert_eq!(fmt(input), input);
    }
}

#[test]
fn a_line_below_the_title_of_a_callout_stays_apart() {
    let input = "> [!NOTE] One, two.\n{% else %}\n> [!NOTE] Three.\n";
    assert_eq!(fmt(input), input);
}

#[test]
fn code_behind_a_number_below_a_definition_stays_as_it_is() {
    for definition in [":", ": Text."] {
        let input = format!("Title\n{definition}\n12) item\n\n       code one. Two.\n");
        assert_eq!(fmt(&input), input);
    }
}
