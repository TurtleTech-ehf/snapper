//! A no-break space, an ideographic space and every other space that is not
//! a blank, a tab or a line end is text. It comes back where it was written,
//! and a line break never takes its place.

use crate::support::assert_format;
use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text, oracle};

const FORMATS: [Format; 7] = [
    Format::Markdown,
    Format::Latex,
    Format::Org,
    Format::Rst,
    Format::Typst,
    Format::AsciiDoc,
    Format::Plaintext,
];

/// The characters of `text` that a line break cannot stand for.
fn text_characters(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n'))
        .collect()
}

#[test]
fn a_wide_space_stays_with_its_words() {
    for (input, want) in [
        ("One a.\u{a0} Two b.\n", "One a.\u{a0}\nTwo b.\n"),
        (
            "One a.\u{a0}Two b. Three.\n",
            "One a.\u{a0}Two b.\nThree.\n",
        ),
        ("One a\u{a0}\nb c. Two.\n", "One a\u{a0} b c.\nTwo.\n"),
        (
            "One a. Two.\u{a0}\n\nNext. Par.\n",
            "One a.\nTwo.\u{a0}\n\nNext.\nPar.\n",
        ),
        (
            "Bonjour\u{a0}! Ça va\u{202f}? Oui.\n",
            "Bonjour\u{a0}!\nÇa va\u{202f}?\nOui.\n",
        ),
        ("One\u{2003}a. Two.\n", "One\u{2003}a.\nTwo.\n"),
    ] {
        for format in FORMATS {
            assert_format(format, input, want);
        }
    }
    // The ordinary space in front of "Three" is the break. Typst leaves the
    // line whole: a break there meets CJK text, and Typst does not treat
    // that break as the space. The ideographic space stays either way.
    let cjk = "一。\u{3000}二。 Three.\n";
    assert_format(Format::Typst, cjk, cjk);
    for format in FORMATS {
        if format != Format::Typst {
            assert_format(format, cjk, "一。\u{3000}二。\nThree.\n");
        }
    }
}

#[test]
fn a_wide_space_can_start_a_line() {
    for (input, want) in [
        (
            "\u{3000}\u{3000}One a. Two.\n",
            "\u{3000}\u{3000}One a.\nTwo.\n",
        ),
        ("One a. \u{a0}Two b.\n", "One a.\n\u{a0}Two b.\n"),
        ("One a\n\u{a0}b c. Two.\n", "One a \u{a0}b c.\nTwo.\n"),
    ] {
        for format in [
            Format::Markdown,
            Format::Latex,
            Format::Typst,
            Format::AsciiDoc,
            Format::Plaintext,
        ] {
            assert_format(format, input, want);
        }
    }
    assert_format(
        Format::Markdown,
        "- \u{a0}One a. Two.\n",
        "- \u{a0}One a.\n  Two.\n",
    );
    assert_format(
        Format::Markdown,
        "One.\n\n\u{a0}\n\nTwo.\n",
        "One.\n\n\u{a0}\n\nTwo.\n",
    );
}

#[test]
fn a_blank_in_front_of_a_latex_comment_survives_a_wide_space() {
    assert_format(
        Format::Latex,
        "One. Two\u{a0} % note\nthree. Four.\n",
        "One.\nTwo\u{a0} % note\nthree.\nFour.\n",
    );
}

#[test]
fn a_narrow_width_does_not_break_at_a_wide_space() {
    for format in FORMATS {
        let config = FormatConfig {
            format,
            max_width: 8,
            ..Default::default()
        }
        .without_safety_backstops();
        for (input, want) in [
            ("Bonjour\u{a0}! Oui.\n", "Bonjour\u{a0}!\nOui.\n"),
            ("aaaa bbbb\u{3000}c dd.\n", "aaaa\nbbbb\u{3000}c\ndd.\n"),
            ("aaaa bbb \u{a0} cccc.\n", "aaaa\nbbb \u{a0}\ncccc.\n"),
        ] {
            let out = format_text(input, &config).unwrap();
            assert_eq!(out, want, "{format:?}, input: {input:?}");
            assert_eq!(format_text(&out, &config).unwrap(), want, "{format:?}");
        }
    }
}

#[test]
fn no_setting_loses_a_wide_space() {
    for format in FORMATS {
        for input in [
            "\u{a0}One a. Two b.\u{a0}\n\u{a0}Three c.\n",
            "One a. \u{a0} Two b.\n\u{a0}\u{3000}Three c.\u{2009}\n\n\u{a0}\n",
            "- One a.\u{a0} Two\u{202f}: b.\n- \u{3000}Three. \u{a0}Four.\n",
        ] {
            for max_width in [0, 8, 80] {
                let config = |max_width| FormatConfig {
                    format,
                    max_width,
                    ..Default::default()
                };
                for config in [
                    config(max_width).without_safety_backstops(),
                    config(max_width),
                ] {
                    let out = format_text(input, &config).unwrap();
                    assert_eq!(
                        text_characters(&out),
                        text_characters(input),
                        "{format:?}, width {max_width}, input: {input:?}, output: {out:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_render_check_sees_a_lost_wide_space() {
    for format in FORMATS {
        assert!(oracle::matches(
            format,
            "One\u{a0}two three.\n",
            "One\u{a0}two\nthree.\n"
        ));
        for lost in [
            "One two three.\n",
            "One\ntwo three.\n",
            "One\u{a0} two three.\n",
        ] {
            assert!(
                !oracle::matches(format, "One\u{a0}two three.\n", lost),
                "{format:?}: {lost:?}"
            );
        }
    }
}
