//! Blocks and lists where Org finds them. The expected texts were checked
//! with `org-element` of Emacs 29: the tree is the same before and after.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

/// The parser alone has to get these right, so the render check is off in
/// the first round.
fn assert_org(input: &str, expected: &str) {
    let cfg = || FormatConfig {
        format: Format::Org,
        quiet: true,
        ..Default::default()
    };
    for cfg in [cfg().without_safety_backstops(), cfg()] {
        let out = format_text(input, &cfg).unwrap();
        pretty_assertions::assert_eq!(out, expected, "input {input:?}");
        let again = format_text(&out, &cfg).unwrap();
        pretty_assertions::assert_eq!(again, out, "second run, input {input:?}");
    }
}

fn assert_org_unchanged(input: &str) {
    assert_org(input, input);
}

#[test]
fn a_blank_behind_begin_or_end_does_not_panic() {
    for text in [
        "#+END_ caf\u{e9}\n",
        "#+END_ \u{e9}\n",
        "#+END_\u{a0}A\n",
        "#+END_\u{3000}AB\n",
        "#+BEGIN_ caf\u{e9}\n",
        "#+BEGIN_ caf\u{e9}\ntext\n#+END_ caf\u{e9}\n",
        "#+BEGIN_SRC c\n#+END_ caf\u{e9}\n#+END_SRC\n",
        "#+BEGIN_\u{e9}\u{e9}\ntext\n#+END_\u{e9}\u{e9}\n",
    ] {
        for width in [0, 10] {
            let cfg = FormatConfig {
                format: Format::Org,
                max_width: width,
                quiet: true,
                ..Default::default()
            };
            let out = format_text(text, &cfg).unwrap();
            assert_eq!(format_text(&out, &cfg).unwrap(), out, "{text:?}");
        }
    }
    // The name is not cut, and none of it turns into text.
    assert_org(
        "#+BEGIN_ QUOTE hello\none\n#+END_QUOTE\n",
        "#+BEGIN_ QUOTE hello one\n#+END_QUOTE\n",
    );
}

#[test]
fn a_block_whose_name_goes_on_behind_src_is_not_a_source_block() {
    assert_org(
        concat!(
            "#+BEGIN_SRCX\nOne. Two.\n#+END_SRCX\n\n* Head\n\n",
            "Three. Four.\n\n#+BEGIN_SRC python\na = 1\nb = 2\n#+END_SRC\n",
        ),
        concat!(
            "#+BEGIN_SRCX\nOne.\nTwo.\n#+END_SRCX\n\n* Head\n\n",
            "Three.\nFour.\n\n#+BEGIN_SRC python\na = 1\nb = 2\n#+END_SRC\n",
        ),
    );
}

#[test]
fn text_behind_a_block_stays_in_its_item() {
    assert_org(
        "- item\n  #+BEGIN_SRC c\n  int a;\n  #+END_SRC\n  One. Two.\n",
        "- item\n  #+BEGIN_SRC c\n  int a;\n  #+END_SRC\n  One.\n  Two.\n",
    );
    assert_org(
        "- item\n  #+BEGIN_QUOTE\n  One. Two.\n  #+END_QUOTE\n  Three. Four.\n",
        "- item\n  #+BEGIN_QUOTE\n  One.\n  Two.\n  #+END_QUOTE\n  Three.\n  Four.\n",
    );
    assert_org(
        "- item\n\n  | a | b |\n\n  One. Two.\n",
        "- item\n\n  | a | b |\n\n  One.\n  Two.\n",
    );
}

#[test]
fn only_ascii_digits_and_blanks_make_a_marker() {
    // Emacs knows `1.` but not the digits of other scripts.
    assert_org("\u{0661}. One. Two.\n", "\u{0661}.\nOne.\nTwo.\n");
    assert_org(
        "- gr\u{f6}\u{df}e :: One. Two.\n",
        "- gr\u{f6}\u{df}e :: One.\n           Two.\n",
    );
}

#[test]
fn a_tab_in_front_of_a_bullet_keeps_the_item() {
    // Two blanks below the tab would be to the left of the bullet.
    assert_org_unchanged("- a\n\t- One. Two.\n");
}

#[test]
fn a_block_opener_inside_an_example_is_text() {
    assert_org(
        "#+BEGIN_EXAMPLE\n#+BEGIN_QUOTE\na\nb\n#+END_EXAMPLE\n\nOne. Two.\n",
        "#+BEGIN_EXAMPLE\n#+BEGIN_QUOTE\na\nb\n#+END_EXAMPLE\n\nOne.\nTwo.\n",
    );
}

#[test]
fn a_headline_ends_the_list() {
    assert_org(
        "- alpha\n* Head\n\n  One. Two.\n",
        "- alpha\n* Head\n\n  One.\n  Two.\n",
    );
}

#[test]
fn a_dynamic_block_needs_a_blank_behind_the_colon() {
    assert_org(
        "#+BEGIN:foo\nOne. Two.\n#+END:\n",
        "#+BEGIN:foo\nOne.\nTwo.\n#+END:\n",
    );
}

#[test]
fn a_tag_does_not_come_up_from_a_later_line() {
    assert_org_unchanged("- one two\n  three :: four\n");
}

#[test]
fn a_planning_line_stays_whole() {
    assert_org_unchanged(
        "* Head\nCLOSED: [2021-10-03 Sun 12:11] SCHEDULED: <2021-10-03 Sun>\nText below.\n",
    );
    assert_org_unchanged("* Head\nSCHEDULED: One. Two.\nText below.\n");
}

#[test]
fn a_break_alone_on_its_line_stays_there() {
    assert_org_unchanged("One two\n\\\\\nthree\n");
    assert_org_unchanged("One two  \\\\\nthree\n");
}

#[test]
fn a_blank_that_is_text_stays() {
    // `\_ ` is an entity for a blank of its own.
    assert_org_unchanged("One\\_ \ntwo\n");
    assert_org_unchanged("One.\u{3000}Two.\n");
    assert_org_unchanged("- \u{3000}One two\n");
}
