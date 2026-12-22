//! A sentence break must not start a block that the source does not have.
//! Such a sentence stays on the line before it, and the rest still splits.

use crate::support::assert_markdown;
use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn assert_format(format: Format, input: &str, want: &str) {
    let production = || FormatConfig {
        format,
        max_width: 0,
        ..Default::default()
    };
    for config in [production().without_safety_backstops(), production()] {
        let out = format_text(input, &config).unwrap();
        assert_eq!(out, want, "{format:?}: {input}");
        assert_eq!(format_text(&out, &config).unwrap(), out, "{format:?}");
    }
}

#[test]
fn markdown_opener_stays_behind_the_sentence_before_it() {
    for sentence in [
        "| Two.",
        "$$x$$ Two.",
        "[^1]: Two.",
        "[A]: b.",
        ">Two.",
        "*** Two.",
        "=== Two.",
        "<!-- x --> Two.",
        "~ 5 GB free.",
        "~~~ opens a block.",
        "``` Opens a block.",
        "```code span``` works.",
    ] {
        assert_markdown(
            &format!("One. {sentence} Three.\n"),
            &format!("One. {sentence}\nThree.\n"),
        );
    }
    assert_markdown("- One. | Two. Three.\n", "- One. | Two.\n  Three.\n");
    assert_markdown("> One. | Two. Three.\n", "> One. | Two.\n> Three.\n");
}

#[test]
fn opener_that_starts_a_source_line_keeps_its_line() {
    // A link definition cannot interrupt a paragraph, so this line is text.
    assert_markdown("One.\n[A]: b. Three.\n", "One.\n[A]: b.\nThree.\n");
    assert_format(
        Format::Rst,
        "in.\n3) more. Three.\n",
        "in.\n3) more.\nThree.\n",
    );
}

#[test]
fn rst_and_latex_openers_stay_too() {
    for sentence in ["** Two.", "| Two.", ">>> Two.", "3) more."] {
        assert_format(
            Format::Rst,
            &format!("One. {sentence} Three.\n"),
            &format!("One. {sentence}\nThree.\n"),
        );
    }
    assert_format(
        Format::Latex,
        "One. \\section{Two} Three. Four.\n",
        "One. \\section{Two} Three.\nFour.\n",
    );
}
