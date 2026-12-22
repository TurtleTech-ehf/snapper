//! A closer escaped with a backslash (`\*`) reads like the bare one: the
//! full stop in front of it ends the sentence.

use crate::support::assert_markdown;
use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

#[test]
fn sentence_ends_before_escaped_closers() {
    for closer in [
        r"\*", r"\*\*", r"\*\*\*", r"\_", r"\`", r"\~", r#"\""#, r"\'", r"*\*",
    ] {
        assert_markdown(
            &format!("One.{closer} Two.\n"),
            &format!("One.{closer}\nTwo.\n"),
        );
    }
    assert_markdown("**One.\\*** Two.\n", "**One.\\***\nTwo.\n");
    assert_markdown("- One.\\*\\* Two.\n", "- One.\\*\\*\n  Two.\n");
    assert_markdown("One \\*\\* two. Three.\n", "One \\*\\* two.\nThree.\n");
}

#[test]
fn escaped_closer_does_not_make_a_sentence_end() {
    for line in [
        // The full stop is escaped, or belongs to an abbreviation.
        "See 1\\.\\* Foo bar.\n",
        "See e.g.\\* Foo bar.\n",
        // The backslash is the escaped character.
        "One.\\\\ Two.\n",
        // Not a closer.
        "One.\\- Two.\n",
        // A lowercase word goes on with the sentence.
        "One.\\*\\* two.\n",
        // A backslash in a code span is part of the code.
        "Use `a.\\*` For this.\n",
    ] {
        assert_markdown(line, line);
    }
    assert_markdown(
        "The pattern `a.\\*`\nmatches all. Next.\n",
        "The pattern `a.\\*` matches all.\nNext.\n",
    );
}

#[test]
fn org_space_entity_keeps_its_blank() {
    let config = FormatConfig {
        format: Format::Org,
        max_width: 0,
        ..Default::default()
    }
    .without_safety_backstops();
    let input = "One.\\_ Two.\n";
    assert_eq!(format_text(input, &config).unwrap(), input);
}

#[test]
fn version_number_with_a_letter_is_one_word() {
    assert_markdown(
        "The 1.2.3.Ab4 update. Next.\n",
        "The 1.2.3.Ab4 update.\nNext.\n",
    );
    assert_markdown("Version 1.2.Ab here.\n", "Version 1.2.Ab here.\n");
    assert_markdown(
        "Version 1.2.ab here. Next.\n",
        "Version 1.2.ab here.\nNext.\n",
    );
    assert_markdown("Version a.Bc here. Next.\n", "Version a.Bc here.\nNext.\n");
}
