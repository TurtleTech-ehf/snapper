//! Blocks where Docutils finds them. The expected texts were checked with
//! Docutils 0.22: the document tree is the same before and after.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

/// The parser alone has to get these right, so the render check is off in
/// the first round.
fn assert_rst(input: &str, expected: &str) {
    let cfg = || FormatConfig {
        format: Format::Rst,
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

fn assert_rst_unchanged(input: &str) {
    assert_rst(input, input);
}

#[test]
fn a_blank_behind_the_colons_does_not_hide_a_literal_block() {
    for blank in [" ", "  ", "\t"] {
        assert_rst_unchanged(&format!("Example::{blank}\n\n   one\n   two\n"));
        assert_rst_unchanged(&format!("::{blank}\n\n   one\n   two\n"));
    }
    assert_rst(
        "Two lines of text\nabove the code:\n::\n\n   one\n   two\n",
        "Two lines of text above the code:\n::\n\n   one\n   two\n",
    );
}

#[test]
fn code_indented_with_a_tab_or_one_blank_is_code() {
    for indent in ["\t", " ", "  "] {
        assert_rst_unchanged(&format!(
            ".. code-block:: c\n\n{indent}one\n{indent}two\n\nText.\n"
        ));
        assert_rst_unchanged(&format!(
            ".. image:: a.png\n{indent}:alt: one two\n{indent}:width: 3\n\nText.\n"
        ));
        assert_rst_unchanged(&format!("Example::\n\n{indent}one\n{indent}two\n"));
    }
}

#[test]
fn two_colons_in_a_comment_or_a_note_are_no_directive() {
    assert_rst(
        ".. TODO: use std::vector here\n\nOne. Two.\n",
        ".. TODO: use std::vector here\n\nOne.\nTwo.\n",
    );
    assert_rst(
        ".. [1] See std::vector. It is fast.\n",
        ".. [1] See std::vector.\n       It is fast.\n",
    );
    assert_rst(
        ".. comment with a::b\n\n   Quoted text. More.\n",
        ".. comment with a::b\n\n   Quoted text.\n   More.\n",
    );
    // A name may hold a colon, as the domains of Sphinx do.
    assert_rst_unchanged(".. c:function:: int f(void)\n\n   One. Two.\n   Three.\n");
    assert_rst_unchanged("..\tfunction:: f(x)\n\n\tOne. Two.\n\tThree.\n");
}

#[test]
fn a_literal_block_in_a_list_or_a_definition_keeps_its_lines() {
    assert_rst_unchanged("- item::\n\n    one\n    two\n\n  more\n");
    assert_rst_unchanged("Term\n    Definition::\n\n        one\n        two\n");
    assert_rst_unchanged(".. note::\n\n   Example::\n\n      one\n      two\n");
}

#[test]
fn a_table_title_behind_a_list_is_text() {
    assert_rst(
        "- item\n\n.. table::\n\n  The title. It is long.\n",
        "- item\n\n.. table::\n\n  The title.\n  It is long.\n",
    );
    assert_rst(
        ".. table:: One. Two.\n\n   ==  ==\n   a   b\n   ==  ==\n",
        ".. table:: One.\n           Two.\n\n   ==  ==\n   a   b\n   ==  ==\n",
    );
}

#[test]
fn tables_with_tabs_and_nested_borders_are_tables() {
    assert_rst_unchanged("====\t====\na\tb\nc\td\n====\t====\n");
    assert_rst_unchanged(
        "====  =========\na     one two\n      == ==\n      x  y\n      == ==\nb     three\n====  =========\n",
    );
}

#[test]
fn a_number_above_more_text_is_text() {
    // Joined into one line, this would turn into a list.
    assert_rst_unchanged("3. Saves memory. On a build\ntwo attributes take less.\n");
    assert_rst(
        "3. Saves memory. On a build.\n4. Next.\n",
        "3. Saves memory.\n   On a build.\n4. Next.\n",
    );
}

#[test]
fn text_above_an_indented_line_is_not_joined() {
    // One line above an indented one is a term.
    assert_rst_unchanged("import itertools\ndef f(it):\n     return it\n");
    assert_rst_unchanged("one two\nthree four\n-----------\n");
}

#[test]
fn the_indent_of_a_later_paragraph_sets_the_column() {
    // `Two.` below `One.` would be a block quote.
    assert_rst_unchanged(".. [1] One. Two.\n\n   Three.\n");
    assert_rst(
        ".. [1] One. Two.\n\n       Three.\n",
        ".. [1] One.\n       Two.\n\n       Three.\n",
    );
}

#[test]
fn a_field_behind_a_meta_directive_stays_whole() {
    assert_rst_unchanged(".. meta::\n   :keywords: a\n\nTitle\n=====\n\n:Author: Jane Doe. Dr.\n");
}

#[test]
fn a_name_behind_a_title_is_not_a_mail_header() {
    assert_rst(
        "Title\n=====\n\nDate: tomorrow we ship. Then we rest.\n",
        "Title\n=====\n\nDate: tomorrow we ship.\nThen we rest.\n",
    );
}

#[test]
fn a_parsed_literal_of_several_lines_keeps_them() {
    assert_rst_unchanged(".. parsed-literal::\n\n   $ one\n   $ two |version|\n");
}

#[test]
fn no_line_grows_past_the_limit_of_docutils() {
    // Docutils refuses a file with a line of more than 10,000 characters.
    let names = "Jane Doe, John Roe,\n".repeat(700);
    assert_rst_unchanged(&names);
}

#[test]
fn a_wide_space_is_text() {
    assert_rst_unchanged("One.\u{3000}Two.\n");
    assert_rst_unchanged("\u{3000}\u{3000}One two\n\nThree.\n");
}
