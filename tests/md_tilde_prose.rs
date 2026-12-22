//! A `~` with no blank behind it means "about" and is text. Pandoc's
//! definition marker needs the blank.

use crate::support::assert_markdown;

#[test]
fn sentence_that_starts_with_a_tilde_gets_its_own_line() {
    assert_markdown("Took 2 s. ~5 GB free.\n", "Took 2 s.\n~5 GB free.\n");
    assert_markdown("- Took 2 s. ~5 GB free.\n", "- Took 2 s.\n  ~5 GB free.\n");
    assert_markdown("> Took 2 s. ~5 GB free.\n", "> Took 2 s.\n> ~5 GB free.\n");
}

#[test]
fn line_that_starts_with_a_tilde_belongs_to_the_paragraph() {
    assert_markdown("One two\n~60 s. Four.\n", "One two ~60 s.\nFour.\n");
    assert_markdown("One two\n\\~60 s. Four.\n", "One two \\~60 s.\nFour.\n");
    assert_markdown("One ~60 s two\nthree.\n", "One ~60 s two three.\n");
}

#[test]
fn tilde_and_a_blank_still_define_a_term() {
    assert_markdown(
        "Term\n~ First part. Second part.\n",
        "Term\n~ First part.\n  Second part.\n",
    );
}
