//! Text inside lists, quotes, definitions and footnotes. A sentence that moves
//! to a line of its own stays in its container, and a sentence that is broken
//! in the middle is joined there as in any other paragraph.

use crate::support::assert_markdown;

/// `text` is formatted already.
#[track_caller]
fn assert_unchanged(text: &str) {
    assert_markdown(text, text);
}

#[test]
fn sentence_in_a_third_level_item_hangs_under_its_text() {
    let split = "- Item.\n  - Sub.\n    - One.\n      Two.\n    - Three.\n";
    assert_markdown("- Item.\n  - Sub.\n    - One. Two.\n    - Three.\n", split);
    assert_unchanged(split);
    assert_markdown(
        "1. a\n   - b\n     1. c\n        - One. Two.\n",
        "1. a\n   - b\n     1. c\n        - One.\n          Two.\n",
    );
}

#[test]
fn paragraph_after_a_nested_list_stays_in_the_outer_item() {
    let split = "- Item.\n  - Sub.\n  - Sub two.\n\n  One.\n  Two.\n";
    assert_markdown("- Item.\n  - Sub.\n  - Sub two.\n\n  One. Two.\n", split);
    assert_unchanged(split);
    assert_markdown(
        "1. One. Two.\n   - Sub. Item.\n\n   Back. Next.\n",
        "1. One.\n   Two.\n   - Sub.\n     Item.\n\n   Back.\n   Next.\n",
    );
}

#[test]
fn paragraph_after_a_code_block_stays_in_the_item() {
    let split = "- Item.\n  ```sh\n  echo hi\n  ```\n  One.\n  Two.\n";
    assert_markdown("- Item.\n  ```sh\n  echo hi\n  ```\n  One. Two.\n", split);
    assert_unchanged(split);
    assert_markdown(
        "- a\n\n      code. code.\n  para. Next.\n",
        "- a\n\n      code. code.\n  para.\n  Next.\n",
    );
}

#[test]
fn nested_list_in_a_quote_hangs_behind_the_quote_marker() {
    let split = "> - Item.\n>   - One.\n>     Two.\n";
    assert_markdown("> - Item.\n>   - One. Two.\n", split);
    assert_unchanged(split);
}

#[test]
fn sentence_in_a_quoted_item_hangs_under_its_text() {
    assert_unchanged("> - One.\n>   Two.\n");
    assert_markdown("> - One. Two.\n", "> - One.\n>   Two.\n");
    assert_markdown("> 1. One. Two.\n", "> 1. One.\n>    Two.\n");
    assert_markdown("> - One.\n> Two.\n", "> - One.\n>   Two.\n");
    assert_markdown(">- One. Two.\n", ">- One.\n>   Two.\n");
    assert_markdown("> One. Two.\n", "> One.\n> Two.\n");
}

#[test]
fn broken_sentence_in_a_quote_is_joined() {
    assert_markdown("> One two\n> three. Four.\n", "> One two three.\n> Four.\n");
    assert_markdown("> One two\n> three.\n", "> One two three.\n");
    assert_markdown("> > One two\n> > three.\n", "> > One two three.\n");
    assert_markdown("> - One two\n>   three.\n", "> - One two three.\n");
    assert_markdown(
        "- Item:\n\n  > One two\n  > three.\n",
        "- Item:\n\n  > One two three.\n",
    );
    assert_markdown(
        "- a\n  - b\n\n    > One two\n    > three. Four.\n",
        "- a\n  - b\n\n    > One two three.\n    > Four.\n",
    );
    // Only an item with the number one may end a paragraph.
    assert_markdown(
        "> One two\n> 2. three. Four.\n",
        "> One two 2. three.\n> Four.\n",
    );
}

#[test]
fn quote_behind_a_list_marker_repeats_only_its_own_marker() {
    assert_markdown(
        "- > One. Two.\n  > Three. Four.\n",
        "- > One.\n  > Two.\n  > Three.\n  > Four.\n",
    );
    assert_markdown(
        "- a\n\n  > One. Two.\n\n  After. Next.\n",
        "- a\n\n  > One.\n  > Two.\n\n  After.\n  Next.\n",
    );
}

#[test]
fn line_without_the_prefix_goes_on_with_the_paragraph() {
    assert_markdown(
        "> One. Two.\nThree. Four.\n",
        "> One.\n> Two.\n> Three.\n> Four.\n",
    );
    assert_markdown(
        "- One. Two.\nThree. Four.\n",
        "- One.\n  Two.\n  Three.\n  Four.\n",
    );
    assert_markdown("- One\n    two. Three.\n", "- One two.\n  Three.\n");
}

#[test]
fn line_with_fewer_quote_markers_keeps_them() {
    assert_unchanged("> > One\n> two\n");
    assert_markdown(
        "> > One\n> two three\n> four. Five.\n",
        "> > One\n> two three four.\n> Five.\n",
    );
    assert_markdown(
        "> > One\n> two\n> > three. Four.\n",
        "> > One\n> two\n> > three.\n> > Four.\n",
    );
}

#[test]
fn title_of_a_callout_ends_with_its_line() {
    assert_markdown(
        "> [!tip] Title here\n> Body one two\n> three. Four.\n",
        "> [!tip] Title here\n> Body one two three.\n> Four.\n",
    );
    assert_markdown(
        "> [!NOTE]\n> One two\n> three. Four.\n",
        "> [!NOTE]\n> One two three.\n> Four.\n",
    );
}

#[test]
fn blanks_behind_a_marker_count_for_the_indentation() {
    assert_markdown("-   One. Two.\n", "-   One.\n    Two.\n");
    assert_markdown("1.  One. Two.\n", "1.  One.\n    Two.\n");
    assert_markdown(
        "-   Item.\n\n    One. Two.\n",
        "-   Item.\n\n    One.\n    Two.\n",
    );
}

/// Python-Markdown and the definition lists of Pandoc want four columns, also
/// where the text of the item starts earlier.
#[test]
fn deeper_indentation_of_a_paragraph_in_an_item_is_kept() {
    assert_markdown(
        "- Item.\n\n    One. Two.\n    Three. Four.\n",
        "- Item.\n\n    One.\n    Two.\n    Three.\n    Four.\n",
    );
    assert_markdown(
        "1. Item.\n\n    One.  \n    Two. Three.\n",
        "1. Item.\n\n    One.  \n    Two.\n    Three.\n",
    );
    assert_markdown(
        "> - Item.\n>\n>     One. Two.\n",
        "> - Item.\n>\n>     One.\n>     Two.\n",
    );
    assert_markdown(
        "Term\n: Item.\n\n    One. Two.\n",
        "Term\n: Item.\n\n    One.\n    Two.\n",
    );
}

#[test]
fn four_blanks_after_an_empty_line_nest_an_item() {
    assert_markdown(
        "- Item.\n\n    - One. Two.\n",
        "- Item.\n\n    - One.\n      Two.\n",
    );
}

#[test]
fn indentation_of_a_footnote_is_kept() {
    assert_markdown(
        "[^1]: One. Two.\n    Three. Four.\nAfter. Next.\n",
        "[^1]: One.\n    Two.\n    Three.\n    Four.\nAfter.\nNext.\n",
    );
    assert_markdown(
        "[^1]: One. Two.\n\n    Three. Four.\n",
        "[^1]: One.\nTwo.\n\n    Three.\n    Four.\n",
    );
    assert_markdown(
        "> [^1]: One. Two.\n>     Three. Four.\n",
        "> [^1]: One.\n>     Two.\n>     Three.\n>     Four.\n",
    );
}

#[test]
fn paragraphs_of_a_definition_hang_under_its_text() {
    assert_markdown(
        "Term\n:   One. Two.\n\n    Three. Four.\n",
        "Term\n:   One.\n    Two.\n\n    Three.\n    Four.\n",
    );
}

#[test]
fn text_behind_a_hard_break_stays_in_its_item() {
    assert_markdown("- One  \n  two. Three.\n", "- One  \n  two.\n  Three.\n");
    assert_markdown("> One  \n> two. Three.\n", "> One  \n> two.\n> Three.\n");
}
