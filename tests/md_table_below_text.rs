//! A GFM table may start right below a line of text. Its header is the last
//! line of the paragraph then, whether or not the rows start with a pipe.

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
fn table_with_colons_below_a_line_of_text_keeps_its_rows() {
    let input = "\
{{< table caption=\"Fields\" >}}
Field | Description
:-----|:-----------
`a` | One thing. Another.
{{< /table >}}
";
    assert_eq!(fmt(input), input);
}

#[test]
fn text_above_the_table_still_splits() {
    for (left, right) in [
        (":--", ":--"),
        ("---", "---"),
        ("--:", ":-:"),
        (" :--", "--: "),
    ] {
        let table = format!("A | B\n{left}|{right}\nx. Y | z\n");
        let input = format!("One here. Two\nthere.\n{table}\nAfter one. After two.\n");
        let want = format!("One here.\nTwo there.\n{table}\nAfter one.\nAfter two.\n");
        assert_eq!(fmt(&input), want);
    }
}

#[test]
fn table_below_text_inside_containers_keeps_its_rows() {
    for (first, later) in [("> ", "> "), ("- ", "  "), ("3. ", "   "), ("> - ", ">   ")] {
        let input = format!("{first}Text here.\n{later}A | B\n{later}:--|:--\n{later}x. Y | z\n");
        assert_eq!(fmt(&input), input);
    }
}

#[test]
fn one_column_table_without_pipes_keeps_its_rows() {
    let input = "Some text.\nHead. Line\n:-:\nCell one. Cell two.\n";
    assert_eq!(fmt(input), input);
    let first = "Head. Line\n|:-|\nCell one. Cell two.\n";
    assert_eq!(fmt(first), first);
}

#[test]
fn rows_with_another_number_of_cells_are_text() {
    assert_eq!(
        fmt("Text here.\nA | B\n--|--|--\nMore. End.\n"),
        "Text here.\nA | B --|--|-- More.\nEnd.\n"
    );
}

#[test]
fn rows_without_colons_below_text_stay_apart() {
    let table = "A | B\n---|---\nx. Y | z\nq | r\n";
    assert_eq!(
        fmt(&format!("One here. Two\nthere.\n{table}\nMore. End.\n")),
        format!("One here.\nTwo there.\n{table}\nMore.\nEnd.\n")
    );
    let item = "- Text.\n  A | B\n  ---|---\n  x. Y | z\n";
    assert_eq!(fmt(item), item);
}
