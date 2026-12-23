//! A `*`, `_`, `~`, or backtick with a blank on both sides closes nothing.
//! It keeps the blank in front of it when the sentence before it ends.

use crate::support::assert_markdown;
use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn assert_format(format: Format, input: &str, want: &str) {
    let config = FormatConfig {
        format,
        max_width: 0,
        ..Default::default()
    };
    let out = format_text(input, &config).unwrap();
    assert_eq!(out, want, "{format:?}: {input}");
    assert_eq!(format_text(&out, &config).unwrap(), out, "{format:?}");
}

#[test]
fn marker_between_blanks_does_not_hold_the_line_back() {
    assert_markdown("One. ** Two.\n", "One.\n** Two.\n");
    assert_markdown("One. _ Two.\n", "One.\n_ Two.\n");
    assert_markdown("One. ` Two.\n", "One.\n` Two.\n");
    // `* Two.` at the start of a line would be a list item.
    assert_markdown("One. * Two.\n", "One. *\nTwo.\n");
    assert_markdown("- One. * Two.\n", "- One. *\n  Two.\n");
    assert_markdown(
        "See. iCloud works. * Two.\n",
        "See.\niCloud works. *\nTwo.\n",
    );
}

#[test]
fn marker_behind_the_full_stop_still_closes_the_sentence() {
    assert_markdown("**It works.** Next.\n", "**It works.**\nNext.\n");
    assert_markdown("Took 2 s.~ Five more.\n", "Took 2 s.~\nFive more.\n");
}

#[test]
fn every_format_keeps_the_blank() {
    for format in [Format::Plaintext, Format::Latex] {
        assert_format(format, "One. * Two.\n", "One.\n* Two.\n");
        assert_format(format, "One. ** Two.\n", "One.\n** Two.\n");
    }
    // The marker would be a list item or a heading at the start of a line.
    for format in [Format::Org, Format::Rst, Format::AsciiDoc] {
        assert_format(format, "One. * Two.\n", "One. * Two.\n");
    }
    for format in [
        Format::Plaintext,
        Format::Latex,
        Format::Org,
        Format::Rst,
        Format::AsciiDoc,
    ] {
        assert_format(format, "One. ~ Two.\n", "One.\n~ Two.\n");
        assert_format(format, "One. _ Two.\n", "One.\n_ Two.\n");
    }
}
