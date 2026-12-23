//! Property / matrix regression tests for delimiter-aware sentence splitting.
//!
//! Invariants (must hold for every generated case):
//! 1. `format_text` is idempotent on plaintext.
//! 2. Formatted output never places a `\n` while [`DelimState`] is still
//!    inside a quote/paren/bracket/brace span (shared with production code).
//! 3. Hand-built “must not fracture” fixtures never gain a line break that
//!    sits strictly between a known opener and its closer.

use proptest::prelude::*;
use snapper_fmt::format::Format;
use snapper_fmt::oracle;
use snapper_fmt::sentence::unicode::newlines_respect_delimiter_spans;
use snapper_fmt::{FormatConfig, format_text};

fn plaintext_cfg() -> FormatConfig {
    FormatConfig {
        format: Format::Plaintext,
        ..Default::default()
    }
    .without_safety_backstops()
}

/// Proptest seed `cc 5f357a3a…` (`PROPTEST_CASES=20000`,
/// `PROPTEST_RNG_SEED=20261220`). Shrunk input is 14 characters.
///
/// A period is not an Org pre-character, so the `~` is not code. A
/// newline is a pre-character. Breaking before that `~` makes the next
/// pass read `~…~` as code, hide the `[`, and split before the leftover
/// ticks. The period stays on the same line.
#[test]
fn plaintext_period_tilde_backtick_run_is_idempotent() {
    let input: String = [
        '.', '~', '`', 'A', '`', '[', ' ', '0', '~', '.', '`', '`', ' ', '`',
    ]
    .into_iter()
    .collect();
    assert_eq!(input.chars().count(), 14);
    let out = format_plain(&input);
    let again = format_plain(&out);
    assert_eq!(
        out, ".~`A`[ 0~.`` `\n",
        "must not break before a tilde the newline would arm\n out={out:?}"
    );
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    // A tilde that already follows a space is code on the first pass.
    // The sentence break before it stays.
    let spaced = "End. ~Code~ Next.";
    let spaced_out = format_plain(spaced);
    assert_eq!(spaced_out, "End.\n~Code~ Next.\n", "out={spaced_out:?}");
    assert_eq!(format_plain(&spaced_out), spaced_out);
    // The closing `~` sits inside a shortcut-reference placeholder, so
    // the arming check has to use the original text.
    let sibling: String = [
        '.', '~', '`', 'A', '`', '[', '~', '.', '`', '`', ' ', '`', ']',
    ]
    .into_iter()
    .collect();
    let sibling_out = format_plain(&sibling);
    assert_eq!(sibling_out, ".~`A`[~.`` `]\n", "out={sibling_out:?}");
    assert_eq!(format_plain(&sibling_out), sibling_out);
}

/// PR #52 CI seed: period before backticks, then quote-backtick.
/// Markup closer-split must not invent a newline inside a DelimState span.
#[test]
fn plaintext_setext_looking_bang_letter_is_idempotent() {
    let input = ".=A[=!!a";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
}

/// macOS proptest `cc f9376f6b…`. `^{}` is an org superscript on `]`.
/// A placeholder that looked like an uppercase letter made the first
/// pass split after `"]`; the next pass joined those lines with a space.
#[test]
fn plaintext_period_bracket_superscript_is_idempotent() {
    let input = r#"".["]^{}a"#;
    let out = format_plain(input);
    let again = format_plain(&out);
    assert_eq!(
        out, "\".[\"]^{}a\n",
        "must not invent a break or a space before the superscript\n out={out:?}"
    );
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
}

/// macOS proptest `cc d779f657…` on 764688f. `"]'0!!a\A"` is one balanced
/// double-quoted span. `!!` then a letter must not break inside it.
#[test]
fn plaintext_quoted_bang_letter_after_bracket_is_span_safe() {
    let input = "\"]'0!!a\\A\"";
    assert!(
        delimiters_balanced(input),
        "seed must be balanced so the property would fire\n in={input:?}"
    );
    let out = format_plain(input);
    let again = format_plain(&out);
    assert_eq!(
        out, "\"]'0!!a\\A\"\n",
        "must not split !! inside the quotes\n in={input:?}\n out={out:?}"
    );
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
}

/// macOS proptest `cc 3d241f00…` on 17474b4. `(!!A'"""")` keeps the bang
/// inside the parens. The extra closer in `(!!A'""""))` is the same shape.
#[test]
fn plaintext_paren_bang_mixed_quotes_is_span_safe() {
    for input in ["(!!A'\"\"\"\")", "(!!A'\"\"\"\"))"] {
        assert!(
            delimiters_balanced(input),
            "seed must be balanced so the property would fire\n in={input:?}"
        );
        let out = format_plain(input);
        let again = format_plain(&out);
        assert_eq!(
            out,
            format!("{input}\n"),
            "must not split !! inside the parens\n in={input:?}\n out={out:?}"
        );
        assert_eq!(
            again, out,
            "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
        );
        assert!(
            newlines_respect_delimiter_spans(&out),
            "span newline\n in={input:?}\n out={out:?}"
        );
    }
}

/// Raised-case proptest `cc ba6f9a9c…`. Two `!!a` runs share still-open
/// outer delimiters. A newline between `!!` and the letter is a new word,
/// so both runs stay on one line and the next pass does too.
#[test]
fn plaintext_two_bang_runs_under_open_delims_are_idempotent() {
    let input = "\"\"\"(!!a(')!!a'";
    let out = format_plain(input);
    let again = format_plain(&out);
    assert_eq!(out, "\"\"\"(!!a(')!!a'\n", "out={out:?}");
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
}

/// Fuzzer oracle class. `?` is a sentence end even before a lowercase
/// letter. `lttps://example.com/path?q=search` is one word. A newline
/// after `?` invents a second word. The query stays on its line.
/// `https` still ends the sentence at the following period.
#[test]
fn plaintext_query_inside_a_word_stays_one_token() {
    use snapper_fmt::oracle;
    let input = "See lttps://example.com/path?q=search. Done.\n";
    let out = format_plain(input);
    assert!(
        !out.contains("path?\n"),
        "split inside the word\n in={input:?}\n out={out:?}"
    );
    assert!(
        out.contains("lttps://example.com/path?q=search."),
        "out={out:?}"
    );
    assert_eq!(format_plain(&out), out, "idempotence out={out:?}");
    assert!(
        oracle::matches(Format::Plaintext, input, &out),
        "oracle\n in={input:?}\n out={out:?}"
    );

    let bare = "Wow?next stays. Done.\n";
    let bare_out = format_plain(bare);
    assert!(bare_out.contains("Wow?next stays."), "out={bare_out:?}");
    assert_eq!(format_plain(&bare_out), bare_out);
    assert!(oracle::matches(Format::Plaintext, bare, &bare_out));

    let https = "See https://example.com/path?q=1. Next.\n";
    let https_out = format_plain(https);
    assert_eq!(
        https_out, "See https://example.com/path?q=1.\nNext.\n",
        "out={https_out:?}"
    );
    assert!(oracle::matches(Format::Plaintext, https, &https_out));
}

/// Fuzzer idempotence class. A bare carriage return is a sentence break
/// for UAX #29 and not a line break for the parser. The first pass emits
/// a newline. The next pass joins that newline with a space (`t\rs`).
/// U+0085, U+2028, and U+2029 are the same class. A carriage return
/// before a real sentence end stays a break (`Done.\rNext`).
#[test]
fn bare_carriage_return_is_idempotent() {
    use snapper_fmt::oracle;
    let formats = [
        Format::Plaintext,
        Format::Markdown,
        Format::Org,
        Format::Latex,
        Format::Rst,
        Format::Typst,
    ];
    for input in ["t\rs", "t\u{85}s", "t\u{2028}s", "t\u{2029}s", "t\r\ns"] {
        for format in formats {
            let cfg = FormatConfig {
                format,
                ..Default::default()
            }
            .without_safety_backstops();
            let out = format_text(input, &cfg).unwrap_or_else(|e| panic!("{format:?} {e}"));
            let again = format_text(&out, &cfg).unwrap();
            assert_eq!(again, out, "{format:?}\n in={input:?}\n out={out:?}");
            assert_eq!(out, "t s", "{format:?} in={input:?} out={out:?}");
            assert!(
                oracle::matches(format, input, &out),
                "{format:?}\n in={input:?}\n out={out:?}"
            );
        }
    }
    let kept = "t\rs\n";
    assert_eq!(format_plain(kept), "t s\n");
    let sentence = "Done.\rNext";
    let sentence_out = format_plain(sentence);
    assert_eq!(sentence_out, "Done.\nNext\n");
    assert_eq!(format_plain(&sentence_out), sentence_out);
}

/// Fuzzer oracle class. A list marker keeps the line break as its own
/// structure. That break may be a carriage return, U+0085, U+2028, or
/// U+2029. A newline in front of the break is a blank line (`- r\rs`).
#[test]
fn list_line_break_stays_the_terminator() {
    use snapper_fmt::oracle;
    let cases = [
        (Format::Markdown, "- r\r"),
        (Format::Org, "- r\r"),
        (Format::Org, "- r\rs"),
        (Format::Typst, "- r\r"),
        (Format::Typst, "- r\rs"),
        (Format::Typst, " r\r"),
        (Format::Org, "- r\u{85}s"),
        (Format::Org, "- r\u{2028}s"),
        (Format::Org, "- r\u{2029}s"),
        (Format::Typst, "- r\u{85}s"),
        (Format::Typst, "- r\u{2028}s"),
        (Format::Typst, "- r\u{2029}s"),
        (Format::Org, "- Alpha.\rBeta\n"),
        (Format::Typst, "- Alpha.\rBeta\n"),
    ];
    for (format, input) in cases {
        let cfg = FormatConfig {
            format,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap_or_else(|e| panic!("{format:?} {e}"));
        let again = format_text(&out, &cfg).unwrap();
        assert_eq!(again, out, "{format:?}\n in={input:?}\n out={out:?}");
        assert!(
            oracle::matches(format, input, &out),
            "{format:?}\n in={input:?}\n out={out:?}"
        );
        assert!(
            !out.contains("\n\r")
                && !out.contains("\n\u{85}")
                && !out.contains("\n\u{2028}")
                && !out.contains("\n\u{2029}"),
            "{format:?}\n in={input:?}\n out={out:?}"
        );
    }
}

/// A trailing U+0085, U+2028, or U+2029 stays in the Markdown paragraph.
/// The line trim drops it, and the render check still sees the byte
/// (`a\u{85}`). A separator between two words stays a break (`t\u{85}s`).
#[test]
fn markdown_trailing_separator_stays_in_the_paragraph() {
    use snapper_fmt::oracle;
    let cfg = FormatConfig {
        format: Format::Markdown,
        ..Default::default()
    }
    .without_safety_backstops();
    for input in ["a\u{85}", "a\u{2028}", "a\u{2029}", " r\u{85}", "a\u{85}\n"] {
        let out = format_text(input, &cfg).unwrap_or_else(|e| panic!("{e}"));
        let again = format_text(&out, &cfg).unwrap();
        assert_eq!(again, out, "in={input:?}\n out={out:?}");
        assert!(
            oracle::matches(Format::Markdown, input, &out),
            "in={input:?}\n out={out:?}"
        );
        let sep = input
            .chars()
            .find(|c| matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}'));
        assert!(
            sep.is_some_and(|c| out.contains(c)),
            "in={input:?}\n out={out:?}"
        );
    }
}

/// Fuzzer idempotence class. One space before a newline sits inside the
/// list item (`- n. P al. \n}`). The first pass keeps the space. The next
/// parse trims a line ending, so the space has to go on the first pass.
#[test]
fn markdown_space_before_newline_in_a_list_is_idempotent() {
    use snapper_fmt::oracle;
    let input = "- n. P al. \n}";
    let cfg = FormatConfig {
        format: Format::Markdown,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(input, &cfg).unwrap();
    let again = format_text(&out, &cfg).unwrap();
    assert_eq!(again, out, "in={input:?}\n out={out:?}\n again={again:?}");
    assert_eq!(out, "- n.\n  P al.\n  }", "out={out:?}");
    assert!(oracle::matches(Format::Markdown, input, &out));
    assert!(out.lines().all(|line| !line.ends_with(' ')));
}

/// Fuzzer oracle class. `d'` is a name apostrophe, so the quote stays
/// open. Breaking `!!` before `A` invents a word the render oracle
/// rejects. The fragment stays one word.
#[test]
fn plaintext_bang_letter_under_name_apostrophe_matches_oracle() {
    use snapper_fmt::oracle;
    let input = "'a!!A.d'A\n";
    let out = format_plain(input);
    assert_eq!(out, "'a!!A.d'A\n", "out={out:?}");
    assert_eq!(format_plain(&out), out);
    assert!(
        oracle::matches(Format::Plaintext, input, &out),
        "oracle\n in={input:?}\n out={out:?}"
    );
}

/// Quoted `!!a` is one DelimState span. Splitting `!!` then the letter
/// parks a newline inside the quotes and fails proptest_balanced_wrappers.
#[test]
fn plaintext_single_quoted_bang_capital_is_span_safe() {
    let input = "'!!A'A";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
    assert!(
        !out.contains("!!\n"),
        "must not split !!A inside quotes\n in={input:?}\n out={out:?}"
    );
}

/// proptest_balanced_wrappers shrinks to `'?!!a'a` (single quotes, empty
/// prefix, interior `?!!a`, suffix `a`). The closer is glued to a lowercase
/// letter. `!!` must not break inside that span.
#[test]
fn plaintext_quoted_bang_lowercase_closer_is_span_safe() {
    let input = "'?!!a'a";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
    assert!(
        !out.contains("!!\n"),
        "must not split !! inside quotes\n in={input:?}\n out={out:?}"
    );
}

/// Quoted `!!a` is one DelimState span. Splitting `!!` then the letter
/// parks a newline inside the quotes and fails proptest_balanced_wrappers.
#[test]
fn plaintext_latex_quoted_bang_letter_is_span_safe() {
    let input = "``!!a''";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
    assert!(
        !out.contains("!!\n"),
        "must not split !!a inside latex quotes\n in={input:?}\n out={out:?}"
    );
}

#[test]
fn plaintext_period_backtick_capital_is_idempotent() {
    // ubuntu CI seed: ` `!=(a=.`Aa
    // first pass splits after `.`; gluing without a space loses the newline.
    let input = "` `!=(a=.`Aa";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
}

#[test]
fn plaintext_period_then_latex_quotes_is_idempotent() {
    // ubuntu CI seed: first pass keeps `.`` `; second pass invents `. `` `.
    let input = ".^{`}`.`` A0`";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
}

#[test]
fn plaintext_nested_quoted_bang_letter_is_span_safe() {
    // ubuntu CI seed: `"!!a"` nested in a delimiter soup.
    let input = "\"\"\"`A`]]\"`A`']']]\"!!a\"])]]'''}";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
    assert!(
        !out.contains("!!\n"),
        "must not split !!a inside quotes\n in={input:?}\n out={out:?}"
    );
}

#[test]
fn plaintext_quoted_bang_letter_is_span_safe() {
    let input = "\"!!a\"";
    let out = format_plain(input);
    assert_eq!(
        format_plain(&out),
        out,
        "idempotence\n in={input:?}\n out={out:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
    assert!(
        !out.contains("!!\n"),
        "must not split !!a inside quotes\n in={input:?}\n out={out:?}"
    );
}

#[test]
fn plaintext_period_before_backticks_quote_is_span_safe() {
    let input = ".`` \"`";
    let out = format_plain(input);
    assert_eq!(format_plain(&out), out, "idempotence");
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
}

/// macOS proptest seed. `""`A`"`a`.`A"` is delimiters_balanced.
/// The period before `` `A" `` must not become a line break inside the quote.
#[test]
fn plaintext_balanced_quote_period_backtick_is_span_safe() {
    let input = "\"\"`A`\"`a`.`A\"";
    assert!(
        delimiters_balanced(input),
        "seed must be balanced so the property would fire\n in={input:?}"
    );
    let out = format_plain(input);
    let again = format_plain(&out);
    assert_eq!(
        out, "\"\"`A`\"`a`.`A\"\n",
        "must not split after the period\n in={input:?}\n out={out:?}"
    );
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
}

/// GitHub #374. `".` A`'``aaa0`"0` is delimiters_balanced; format_text
/// used to insert a newline after `.` so newlines_respect_delimiter_spans
/// failed. Markup closer-split must not break the still-open quote.
#[test]
fn plaintext_quote_backtick_capital_seed_is_span_safe() {
    let input: String = [
        '"', '.', '`', ' ', 'A', '`', '\'', '`', '`', 'a', 'a', 'a', '0', '`', '"', '0',
    ]
    .into_iter()
    .collect();
    assert!(
        delimiters_balanced(&input),
        "seed must be balanced so the property would fire\n in={input:?}"
    );
    let out = format_plain(&input);
    let again = format_plain(&out);
    assert!(
        !out.contains(".`\n"),
        "must not split after .` inside the quote\n in={input:?}\n out={out:?}"
    );
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
}

/// GitHub #266. The first pass over `(. aA. )A` once dropped the space
/// (`(. aA.)A\n`) and the second one split it (`(. aA.)\nA\n`). The
/// space stays, and format_text twice must be identity.
#[test]
fn plaintext_paren_space_before_closer_then_capital_is_idempotent() {
    let input = "(. aA. )A";
    let out = format_plain(input);
    let again = format_plain(&out);
    assert_eq!(out, "(. aA. )\nA\n");
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
}

/// snapper-rgxt / GitHub #266 leftover. `(. aA. )"A` is not
/// idempotent on 32934c2: first pass `(. aA.)"A\n`, second
/// `(. aA.)" A\n`. format_text twice must be identity.
#[test]
fn plaintext_paren_quote_after_closer_then_capital_is_idempotent() {
    let input = r#"(. aA. )"A"#;
    let out = format_plain(input);
    let again = format_plain(&out);
    assert_eq!(out, "(. aA. )\n\"A\n");
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
}

/// GitHub #96 / macos proptest seed: `!` inside `` `=!a` `` is not a
/// sentence end. The iCloud keep-break must not split that span.
#[test]
fn plaintext_bang_inside_backtick_span_is_idempotent() {
    let input: String = ['?', '=', '"', '`', '=', '!', 'a', '`']
        .into_iter()
        .collect();
    let out = format_plain(&input);
    let again = format_plain(&out);
    assert!(
        !out.contains("=!\n"),
        "must not split inside `=!a`\n in={input:?}\n out={out:?}"
    );
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    assert!(
        newlines_respect_delimiter_spans(&out),
        "span newline\n in={input:?}\n out={out:?}"
    );
}

fn assert_idempotent_oracle(format: Format, input: &str) -> String {
    use snapper_fmt::oracle;
    let cfg = FormatConfig {
        format,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(input, &cfg).unwrap();
    let again = format_text(&out, &cfg).unwrap();
    assert_eq!(
        again, out,
        "idempotence\n in={input:?}\n out={out:?}\n again={again:?}"
    );
    assert!(
        oracle::matches(format, input, &out),
        "oracle\n in={input:?}\n out={out:?}"
    );
    out
}

/// A list item that ends with one space splits, then hangs the rest.
/// The space is not a hard break. The second pass must keep the same bytes.
#[test]
fn list_item_trailing_space_is_idempotent() {
    use snapper_fmt::oracle;
    let input = "- Alpha. Beta \n";
    for format in [Format::Markdown, Format::Org] {
        let cfg = FormatConfig {
            format,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "{format:?} out={out:?}"
        );
        assert!(
            oracle::matches(format, input, &out),
            "{format:?} out={out:?}"
        );
        assert!(
            !out.lines().any(|line| line.ends_with(' ')),
            "{format:?} out={out:?}"
        );
    }
}

/// A Markdown line that starts with `:` is a definition.
/// Joining it to the line above with a space makes one paragraph.
#[test]
fn markdown_definition_marker_stays_on_its_line() {
    use snapper_fmt::oracle;
    let cases = [
        ":PROPERTIES:\n:ID: bg-section\n",
        "Term\n: definition stays.\n",
    ];
    for input in cases {
        for width in [0usize, 40, 80] {
            for clause_breaks in [false, true] {
                let cfg = FormatConfig {
                    format: Format::Markdown,
                    max_width: width,
                    clause_breaks,
                    ..Default::default()
                }
                .without_safety_backstops();
                let out = format_text(input, &cfg).unwrap();
                assert_eq!(format_text(&out, &cfg).unwrap(), out);
                assert!(
                    oracle::matches(Format::Markdown, input, &out),
                    "w={width} clause={clause_breaks} out={out:?}"
                );
                if !clause_breaks {
                    assert_eq!(out, input, "w={width} out={out:?}");
                }
            }
        }
    }
    let wrapped = "This line is\nwrapped prose.\n";
    let cfg = FormatConfig {
        format: Format::Markdown,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(wrapped, &cfg).unwrap();
    assert_eq!(out, "This line is wrapped prose.\n", "out={out:?}");
    assert!(oracle::matches(Format::Markdown, wrapped, &out));
}

/// A bare `-` is not a Typst or AsciiDoc list. Joining the next line with
/// a space makes `- %`, which is a list. The newline stays, including
/// when a wrap or a clause break would otherwise join the two words.
#[test]
fn bare_dash_percent_stays_two_lines() {
    use snapper_fmt::line_start::line_starts_preserved;
    use snapper_fmt::oracle;
    for format in [Format::Typst, Format::AsciiDoc] {
        for input in ["-\n%\n", "-\nword and more words here.\n"] {
            for width in [0usize, 40, 80] {
                for clause_breaks in [false, true] {
                    let cfg = FormatConfig {
                        format,
                        max_width: width,
                        clause_breaks,
                        ..Default::default()
                    }
                    .without_safety_backstops();
                    let out = format_text(input, &cfg).unwrap();
                    assert_eq!(
                        out, input,
                        "{format:?} w={width} clause={clause_breaks} out={out:?}"
                    );
                    assert_eq!(format_text(&out, &cfg).unwrap(), out);
                    assert!(
                        oracle::matches(format, input, &out),
                        "{format:?} w={width} clause={clause_breaks}"
                    );
                    assert!(
                        line_starts_preserved(format, input, &out),
                        "{format:?} w={width} clause={clause_breaks} out={out:?}"
                    );
                }
            }
        }
    }
}

/// AsciiDoc front matter and a joined table row. Recorded so a cycle
/// in either shape fails this file instead of only the fuzzer.
#[test]
fn asciidoc_front_matter_and_table_row_are_idempotent() {
    let cases = [
        "---\ntitle: Sample Document\nauthor: Dr. Smith\n---\n\n# Introduction\n\nThis is fine. Really.\n",
        "---\n",
        "| Status  |\n|---\n",
        "|===\n| A | B\n| C | D\n|===\n",
        "---\ntitle: Sample Document\nauthor: Dr. Smith\n---\n\n",
    ];
    for input in cases {
        let out = assert_idempotent_oracle(Format::AsciiDoc, input);
        let _ = out;
    }
}

/// Fuzzer oracle class. `\u{5}-A%'` has a mid-line LaTeX comment. A
/// newline before `%` is a line-start comment the source did not have.
#[test]
fn latex_midline_percent_stays_on_its_line() {
    let input = "\u{5}-A%'";
    let out = assert_idempotent_oracle(Format::Latex, input);
    assert_eq!(out, input, "out={out:?}");
    let kept = "Words.\n% a comment\n";
    let kept_out = assert_idempotent_oracle(Format::Latex, kept);
    assert_eq!(kept_out, kept, "out={kept_out:?}");
}

/// An RST enumerator that shares a line must not become its own line.
///
/// `in. 3)` is one paragraph. A sentence break puts `3)` at column 0.
/// That column is an enumerator. A newline that is already there stays.
#[test]
fn rst_inline_enumerator_stays_on_its_line() {
    let out = assert_idempotent_oracle(Format::Rst, "in. 3) ");
    assert_eq!(out, "in. 3)", "out={out:?}");
    let bare = assert_idempotent_oracle(Format::Rst, "in. 3)");
    assert_eq!(bare, "in. 3)", "out={bare:?}");
    let more = assert_idempotent_oracle(Format::Rst, "in. 3) more");
    assert_eq!(more, "in. 3) more", "out={more:?}");
    let numbered = assert_idempotent_oracle(Format::Rst, "See. 1. Next.");
    assert_eq!(numbered, "See. 1.\nNext.", "out={numbered:?}");
    let already = assert_idempotent_oracle(Format::Rst, "in.\n3)\n");
    assert_eq!(already, "in.\n3)\n", "out={already:?}");
    let item = assert_idempotent_oracle(Format::Rst, "See.\n1. Next.\n");
    assert_eq!(item, "See.\n1.\nNext.\n", "out={item:?}");
}

/// A period with no letter before it is still one token.
///
/// `-\t.S` is a list marker and then `.S`. A sentence break puts `S`
/// on the next line. The source has no space there. A newline that is
/// already present stays.
#[test]
fn org_bare_period_before_a_capital_stays_one_token() {
    let out = assert_idempotent_oracle(Format::Org, "-\t.S");
    assert_eq!(out, "-\t.S", "out={out:?}");
    let bare = assert_idempotent_oracle(Format::Plaintext, ".S");
    assert_eq!(bare, ".S", "out={bare:?}");
    let digit = assert_idempotent_oracle(Format::Org, "1.S");
    assert_eq!(digit, "1.S", "out={digit:?}");
    let kept = assert_idempotent_oracle(Format::Org, ".\nS\n");
    assert_eq!(kept, ".\nS\n", "out={kept:?}");
    let spaced = assert_idempotent_oracle(Format::Org, ". S");
    assert_eq!(spaced, ".\nS", "out={spaced:?}");
}

/// A bang and a following control byte are one token.
///
/// `!` then NUL then `s` has no space. A sentence break would split
/// that token.
#[test]
fn bang_then_control_byte_stays_one_token() {
    let out = assert_idempotent_oracle(Format::Plaintext, "!\0s");
    assert_eq!(out, "!\0s", "out={out:?}");
    let at = assert_idempotent_oracle(Format::Plaintext, "!@s");
    assert_eq!(at, "!@s", "out={at:?}");
}

/// A period and a following control byte are one token.
///
/// `.` then U+000E then `W` has no space. A sentence break would
/// split that token.
#[test]
fn period_then_control_byte_stays_one_token() {
    let out = assert_idempotent_oracle(Format::Plaintext, ".\u{e}W");
    assert_eq!(out, ".\u{e}W", "out={out:?}");
    let at = assert_idempotent_oracle(Format::Plaintext, ".@W");
    assert_eq!(at, ".@W", "out={at:?}");
}

/// A begin glued to the previous byte stays in that paragraph.
///
/// `n` then `\begin{equation}` has no space. A new line there is a
/// soft break.
#[test]
fn markdown_glued_begin_stays_in_the_paragraph() {
    let out = assert_idempotent_oracle(Format::Markdown, "n\\begin{equation}");
    assert_eq!(out, "n\\begin{equation}", "out={out:?}");
    let kept = assert_idempotent_oracle(Format::Markdown, "Before.\n\\begin{equation}\n");
    assert!(
        kept.contains("Before.\n\\begin{equation}\n"),
        "out={kept:?}"
    );
}

/// A begin glued to the previous byte stays on that line.
///
/// `n` then `\begin{n}` has no space. A new line there starts an
/// environment the source did not start. A space before the begin
/// stays a space.
#[test]
fn latex_glued_begin_stays_on_its_line() {
    let out = assert_idempotent_oracle(Format::Latex, "n\\begin{n}");
    assert_eq!(out, "n\\begin{n}", "out={out:?}");
    let spaced = assert_idempotent_oracle(Format::Latex, "inducing \\begin{equation}");
    assert_eq!(spaced, "inducing \\begin{equation}", "out={spaced:?}");
    let kept = assert_idempotent_oracle(
        Format::Latex,
        "Before.\n\\begin{equation}\nE = mc^2\n\\end{equation}\n",
    );
    assert!(
        kept.contains("Before.\n\\begin{equation}\n"),
        "out={kept:?}"
    );
}

/// A bare line feed beside a CRLF pair keeps its own bytes.
///
/// `\n\r\n` is two blank lines. Turning every line feed into CRLF
/// rewrites the first one.
#[test]
fn mixed_blank_line_endings_keep_their_bytes() {
    let out = assert_idempotent_oracle(Format::Plaintext, "\n\r\n");
    assert_eq!(out, "\n\r\n", "out={out:?}");
    let swapped = assert_idempotent_oracle(Format::Plaintext, "\r\n\n");
    assert_eq!(swapped, "\r\n\n", "out={swapped:?}");
    let pure = assert_idempotent_oracle(Format::Plaintext, "\r\n\r\n");
    assert_eq!(pure, "\r\n\r\n", "out={pure:?}");
}

/// A tight equals sign is the same class as a tight tilde.
///
/// `Yes.=Y=[ z` has no space before `=`. A break there would arm an
/// Org span on the next pass.
#[test]
fn plaintext_tight_equals_stays_on_its_line() {
    let input = "Yes.=Y=[ z";
    let out = format_plain(input);
    assert!(
        !out.contains(".\n="),
        "must not break before a tight equals\n out={out:?}"
    );
    assert_eq!(format_plain(&out), out, "out={out:?}");
}

/// Org width 40 must not invent a strike and then wrap a different way.
///
/// `+it's ... "+it's` has no border after the second plus.
/// A newline between the pluses hides that. Joining the lines with a
/// space used to make one atomic word, so the second pass broke earlier.
#[test]
fn org_width_forty_false_strike_is_idempotent() {
    let input = "on't '+it's d'Artagnan today.\nit's \"+it's";
    let cfg = FormatConfig {
        format: Format::Org,
        max_width: 40,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(input, &cfg).unwrap();
    let again = format_text(&out, &cfg).unwrap();
    assert_eq!(
        out, "on't '+it's d'Artagnan today. it's\n\"+it's",
        "out={out:?}"
    );
    assert_eq!(again, out, "out={out:?}\nagain={again:?}");
    assert!(oracle::matches(Format::Org, input, &out), "out={out:?}");
}

/// A real Org strike can sit on both sides of a kept newline.
///
/// The closer has a space after it, so the span is one word once the
/// newline is read as a space. Width 40 must keep that word whole.
#[test]
fn org_width_forty_real_strike_across_a_newline_is_idempotent() {
    let input = "on't '+kept today and several extra words.\nmore+ next";
    let cfg = FormatConfig {
        format: Format::Org,
        max_width: 40,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(input, &cfg).unwrap();
    let again = format_text(&out, &cfg).unwrap();
    assert_eq!(again, out, "out={out:?}");
    assert!(
        out.lines()
            .any(|line| line.contains("+kept today and several extra words. more+")),
        "the span stays on one line, got:\n{out}"
    );
    assert!(oracle::matches(Format::Org, input, &out), "out={out:?}");
}

/// A backslash before a curly quote is one escape, not two bytes.
///
/// U+201D is three bytes. Skipping two of them lands inside the
/// character and the next slice panics.
#[test]
fn typst_backslash_before_a_curly_quote_does_not_panic() {
    let input = "\\\u{201D}";
    let out = assert_idempotent_oracle(Format::Typst, input);
    assert_eq!(out, input, "out={out:?}");
}

/// Shape e is this unit at width 72. Each line stays inside the width,
/// and a second pass keeps the bytes.
#[test]
fn apostrophe_unit_wraps_inside_the_width() {
    let input = "'d'A ".repeat(400);
    let cfg = FormatConfig {
        format: Format::Plaintext,
        max_width: 72,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(&input, &cfg).unwrap();
    let again = format_text(&out, &cfg).unwrap();
    assert_eq!(again, out);
    for line in out.lines() {
        assert!(line.chars().count() <= 72, "{line}");
    }
}

/// A tab after an Org bullet is the item gap.
///
/// `-\t. S` is one item. The next sentence must stay in that item.
/// A line that is only `S` has left the item.
#[test]
fn org_tab_after_a_bullet_keeps_the_next_sentence() {
    let out = assert_idempotent_oracle(Format::Org, "-\t. S");
    assert_eq!(out, "-\t.\n  S", "out={out:?}");
}

fn format_plain(input: &str) -> String {
    let mut s = input.to_string();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    format_text(&s, &plaintext_cfg()).unwrap()
}

/// Deterministic matrix: combinations of wrappers × interiors × trails.
#[test]
fn matrix_wrappers_never_break_inside() {
    let interiors = [
        "Hello world. How are you?",
        "Fig. 3 is wrong. Really.",
        "note. One",
        "A. B. C. Done.",
        "Stop!",
        "Go. Now.",
    ];
    let wrappers: &[(&str, &str)] = &[
        ("\"", "\""),
        ("'", "'"),
        ("\u{201C}", "\u{201D}"),
        ("\u{2018}", "\u{2019}"),
        ("\u{00AB}", "\u{00BB}"),
        ("``", "''"),
        ("(", ")"),
        ("[", "]"),
        ("{", "}"),
    ];
    let prefixes = ["", "He said ", "See ", "Read "];
    let suffixes = ["", " Then he left.", " Next.", " Done."];

    for (open, close) in wrappers {
        for interior in &interiors {
            for prefix in &prefixes {
                for suffix in &suffixes {
                    let input = format!("{prefix}{open}{interior}{close}{suffix}");
                    let out = format_plain(&input);
                    assert!(
                        newlines_respect_delimiter_spans(&out),
                        "invariant failed\n input: {input:?}\n output:\n{out}"
                    );
                    let again = format_plain(&out);
                    assert_eq!(again, out, "idempotence\n input: {input:?}\n out:\n{out}");
                    // Must not place a newline between open and close markers.
                    if let (Some(a), Some(b)) = (out.find(open), out.rfind(close))
                        && a < b
                    {
                        let between = out.get(a..b + close.len()).unwrap_or("");
                        assert!(
                            !between.contains('\n'),
                            "broke inside {open}...{close}\n input: {input:?}\n slice: {between:?}\n full:\n{out}"
                        );
                    }
                }
            }
        }
    }
}

/// Apostrophe-heavy prose must still allow normal sentence breaks.
#[test]
fn contractions_still_break_between_sentences() {
    let out = format_plain("Don't stop here. It's fine. We're done.");
    assert!(out.contains("here.\n"), "got:\n{out}");
    assert!(
        out.contains("fine.\n") || out.ends_with("fine.\n"),
        "got:\n{out}"
    );
    assert!(newlines_respect_delimiter_spans(&out), "{out}");
}

/// Markup formats share `UnicodeSentenceSplitter` via `format_text` / reflow;
/// dialogue and paren spans must not fracture in extracted prose regions.
#[test]
fn multi_format_prose_respects_delimiter_spans() {
    let samples = [
        (
            Format::Org,
            "He said \"Hello world. How are you?\" Then left.\n",
        ),
        (Format::Org, "He said 'Go. Now.' Done.\n"),
        (
            Format::Markdown,
            "He said \"Hello world. How are you?\" Then left.\n",
        ),
        (Format::Markdown, "See (Fig. 3 is wrong. Really.) Next.\n"),
        (
            Format::Rst,
            "He said \"Hello world. How are you?\" Then left.\n",
        ),
        (Format::Rst, "See [note. One] more. Trailing.\n"),
        // LaTeX body only after \begin{document}; otherwise preamble is structure.
        (
            Format::Latex,
            "\\begin{document}\nHe said \"Hello world. How are you?\" Then left.\n\\end{document}\n",
        ),
    ];
    for (format, input) in samples {
        let cfg = FormatConfig {
            format,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            newlines_respect_delimiter_spans(&out),
            "format={format:?} input={input:?} out:\n{out}"
        );
        let again = format_text(&out, &cfg).unwrap();
        assert_eq!(again, out, "idempotence format={format:?}");
        assert!(
            !out.contains("world.\nHow"),
            "fractured double-quote dialogue format={format:?} out:\n{out}"
        );
    }
}

/// Code-block *comments* also use the unicode splitter; configured rust
/// comments must keep quoted spans together.
#[test]
fn code_block_comment_respects_quotes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".snapperrc.toml"),
        "[code.rust]\nline_comment = \"//\"\n",
    )
    .unwrap();
    let input = "```rust\n// He said \"Hello. World.\" Outside.\nfn x() {}\n```\n";
    let cfg = FormatConfig {
        format: Format::Markdown,
        code: {
            let mut m = std::collections::HashMap::new();
            m.insert(
                "rust".into(),
                snapper_fmt::config::CodeLang {
                    line_comment: Some("//".into()),
                    block_comment: None,
                    ..Default::default()
                },
            );
            m
        },
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(input, &cfg).unwrap();
    assert!(
        !out.contains("Hello.\n// World") && !out.contains("Hello.\nWorld"),
        "comment quote fractured:\n{out}"
    );
    assert!(newlines_respect_delimiter_spans(&out), "{out}");
}

/// True when `DelimState` ends outside all spans (balanced delimiters).
///
/// Matches production: protect inline code/links first so brackets inside
/// `` `[` `` do not count as real nesting.
fn delimiters_balanced(text: &str) -> bool {
    use snapper_fmt::sentence::unicode::{DelimState, protect_inline_tokens};
    let (protected, _) = protect_inline_tokens(text);
    let mut state = DelimState::default();
    state.feed(&protected);
    !state.is_inside()
}

/// `PROPTEST_CASES` wins. The built-in count stays 256 when it is unset.
fn prop_config(default_cases: u32) -> ProptestConfig {
    let mut cfg = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        cfg.cases = default_cases;
    }
    cfg
}

proptest! {
    #![proptest_config(prop_config(256))]
    // CI seed: nested backticks inside a `[...](...)` match leaked
    // `\x00PHn\x00` when restore ran inner-first.

    /// Random printable ASCII must stay idempotent. When delimiters are
    /// balanced, output must also never break mid-span (unbalanced input is
    /// allowed to leave spans open across a trailing line).
    #[test]
    fn proptest_plaintext_idempotent_and_span_safe(
        s in proptest::collection::vec(
            prop_oneof![
                proptest::char::range(' ', '~'),
                Just('"'),
                Just('\''),
                Just('('),
                Just(')'),
                Just('['),
                Just(']'),
                Just('{'),
                Just('}'),
                Just('.'),
                Just('!'),
                Just('?'),
                Just('`'),
            ],
            0..120,
        )
    ) {
        let input: String = s.into_iter().collect();
        // Skip inputs that are only whitespace — pipeline trims to empty.
        prop_assume!(!input.trim().is_empty());
        let out = format_plain(&input);
        let again = format_plain(&out);
        prop_assert_eq!(&again, &out, "idempotence failed");
        if delimiters_balanced(&input) {
            prop_assert!(
                newlines_respect_delimiter_spans(&out),
                "span newline on balanced input\n in={input:?}\n out={out:?}"
            );
        }
    }

    /// Explicit balanced dialogue/paren shapes (generator enforces matching closers).
    #[test]
    fn proptest_balanced_wrappers(
        prefix in "([A-Za-z ]{0,20})",
        interior in "([A-Za-z0-9 .!?]{1,40})",
        suffix in "([A-Za-z .]{0,20})",
        which in 0usize..6
    ) {
        let (open, close) = match which {
            0 => ("\"", "\""),
            1 => ("'", "'"),
            2 => ("(", ")"),
            3 => ("[", "]"),
            4 => ("{", "}"),
            _ => ("``", "''"),
        };
        let input = format!("{prefix}{open}{interior}{close}{suffix}");
        prop_assume!(!input.trim().is_empty());
        let out = format_plain(&input);
        prop_assert!(
            newlines_respect_delimiter_spans(&out),
            "in={input:?} out={out:?}"
        );
        prop_assert_eq!(format_plain(&out), out);
    }
}

/// Regression seed: a single-quoted span
/// with a bang pair before a letter and a closer glued to a capital.
/// The closer after d, o or l was read as a name apostrophe, so the
/// span stayed open and the bang split put a newline inside it.
#[test]
fn plaintext_quote_bang_before_a_name_letter_closer_stays_one_line() {
    for input in [
        "'a!!A.d'A",
        "'a!!!A.d'A",
        "'Go!!Now.d'A",
        "Read 'Go!!Now.d'A",
        "'x!!A d'A",
    ] {
        let out = format_plain(input);
        assert!(
            newlines_respect_delimiter_spans(&out),
            "span newline\n in={input:?}\n out={out:?}"
        );
        assert!(
            !out.trim_end_matches('\n').contains('\n'),
            "split inside the span\n in={input:?}\n out={out:?}"
        );
        assert_eq!(format_plain(&out), out, "idempotence\n in={input:?}");
    }
}

/// A name letter before a quote (d'Artagnan, o'clock, l'Homme) is an
/// apostrophe when the quotation closes in a later sentence. The splitter
/// feeds one sentence at a time, so the probe has to read the next one.
/// The 0.13.1 release keeps each of these quotations on one line.
#[test]
fn plaintext_name_letter_apostrophe_with_a_closer_in_the_next_sentence_stays_one_line() {
    for input in [
        "'See d'Artagnan today. He left.'",
        "'Come at six o'clock sharp. He left.'",
        "'Ask l'Homme once. He left.'",
        "'He said d'Artagnan left. He returned. Then he slept.'",
        "'I don't know. He left.'",
        "Read 'See d'Artagnan today. He left.'",
    ] {
        let out = format_plain(input);
        assert_eq!(out, format!("{input}\n"), "one line\n in={input:?}");
        assert!(
            newlines_respect_delimiter_spans(&out),
            "span newline\n in={input:?}\n out={out:?}"
        );
        assert_eq!(format_plain(&out), out, "idempotence\n in={input:?}");
    }
}

/// Counterpart: with no closer anywhere after it, the apostrophe closes
/// the quote, so the sentence break stays (docs: a quote after d, o or l
/// closes only when no closer follows).
#[test]
fn plaintext_name_letter_apostrophe_without_a_later_closer_still_breaks() {
    let out = format_plain("'Come at six o'clock sharp. He left.");
    assert_eq!(out, "'Come at six o'clock sharp.\nHe left.\n");
    assert_eq!(format_plain(&out), out, "idempotence");
}

/// The span check reads the text after each line, as the splitter does.
#[test]
fn span_check_rejects_a_break_after_a_name_letter_apostrophe_inside_a_quote() {
    assert!(!newlines_respect_delimiter_spans(
        "'See d'Artagnan today.\nHe left.'\n"
    ));
    assert!(newlines_respect_delimiter_spans(
        "'See d'Artagnan today. He left.'\n"
    ));
    assert!(!newlines_respect_delimiter_spans(
        "'Come at six o'clock sharp.\nHe left.'\n"
    ));
    assert!(!newlines_respect_delimiter_spans(
        "'Ask l'Homme once.\nHe left.'\n"
    ));
}

#[test]
fn plaintext_name_letter_before_closer_keeps_bang_pair() {
    for letter in ['d', 'o', 'l', 'D', 'O', 'L'] {
        for after in ['A', 'a'] {
            for input in [
                format!("'a!!A.{letter}'{after}"),
                format!("'x!!A {letter}'{after}"),
                format!("Read 'Go!!Now.{letter}'{after}"),
            ] {
                let out = format_plain(&input);
                assert_eq!(
                    format_plain(&out),
                    out,
                    "idempotence\n in={input:?}\n out={out:?}"
                );
                assert!(
                    newlines_respect_delimiter_spans(&out),
                    "span newline\n in={input:?}\n out={out:?}"
                );
                assert!(
                    !out.contains("!!\n"),
                    "must not split !! inside quotes\n in={input:?}\n out={out:?}"
                );
            }
        }
    }
}

fn format_at(input: &str, format: Format, width: usize, backstop: bool) -> String {
    let mut cfg = FormatConfig {
        format,
        max_width: width,
        ..Default::default()
    };
    if !backstop {
        cfg = cfg.without_safety_backstops();
    }
    let mut s = input.to_string();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    format_text(&s, &cfg).expect("format")
}

fn ensure_nl(input: &str) -> String {
    let mut s = input.to_string();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Width 0, 40, and 80, with the render check on and off.
#[test]
fn plaintext_name_in_the_next_sentence_stays_one_line() {
    for input in [
        "'See d'Artagnan today. He left.'",
        "'Come at six o'clock sharp. He left.'",
        "'Ask l'Homme once. He left.'",
        "'See D'Artagnan today. He left.'",
        "'Ask L'Homme once. He left.'",
        "'Please don't stop. He left.'",
        "'Say it's fine. He left.'",
    ] {
        for width in [0usize, 40, 80] {
            for backstop in [false, true] {
                let out = format_at(input, Format::Plaintext, width, backstop);
                assert_eq!(
                    out,
                    format!("{input}\n"),
                    "width {width} backstop {backstop} in {input:?}"
                );
                assert_eq!(
                    format_at(&out, Format::Plaintext, width, backstop),
                    out,
                    "idempotence width {width}"
                );
            }
        }
    }
}

/// A markup closer after the name letter must not split the quotation.
#[test]
fn plaintext_quoted_name_before_markup_stays_one_line() {
    let input = "'See d'Artagnan today.** Next he left.'";
    let out = format_plain(input);
    assert_eq!(out, format!("{input}\n"), "{out:?}");
    assert_eq!(format_plain(&out), out);
}

#[test]
fn name_letter_quote_matrix_across_formats() {
    let names = [
        "See d'Artagnan today.",
        "Come at six o'clock sharp.",
        "Ask l'Homme once.",
        "See D'Artagnan today.",
        "Meet O'Brien early.",
        "Ask L'Homme once.",
        "Please don't stop.",
        "Say it's fine.",
    ];
    let tails = [
        &["He left."][..],
        &["He left.", "She stayed."][..],
        &["He left.", "She stayed.", "They met."][..],
    ];
    let formats = [
        Format::Plaintext,
        Format::Markdown,
        Format::Org,
        Format::Latex,
        Format::Rst,
        Format::Typst,
        Format::AsciiDoc,
    ];
    for name in names {
        for tail in tails {
            let mut open = format!("'{name}");
            for sentence in tail {
                open.push(' ');
                open.push_str(sentence);
            }
            let closed = format!("{open}'");
            for format in formats {
                for width in [0usize, 40, 80] {
                    let out = format_at(&closed, format, width, false);
                    assert_eq!(
                        format_at(&out, format, width, false),
                        out,
                        "idempotence {format:?} w {width} {closed:?} -> {out:?}"
                    );
                    assert!(
                        oracle::matches(format, &ensure_nl(&closed), &out),
                        "oracle {format:?} w {width} {closed:?} -> {out:?}"
                    );
                    if width == 0 {
                        let body = out.trim_end_matches('\n');
                        assert!(
                            !body.contains('\n'),
                            "split inside the quote {format:?} {closed:?} -> {out:?}"
                        );
                        assert!(
                            newlines_respect_delimiter_spans(&out),
                            "span {format:?} {closed:?} -> {out:?}"
                        );
                    }
                    let bare = format_at(&open, format, width, false);
                    assert_eq!(
                        format_at(&bare, format, width, false),
                        bare,
                        "idempotence open {format:?} {open:?} -> {bare:?}"
                    );
                    if width == 0 {
                        assert!(
                            bare.contains('\n'),
                            "no closer must break {format:?} {open:?} -> {bare:?}"
                        );
                        let first = bare.lines().next().unwrap_or("");
                        assert!(
                            first.contains("today.")
                                || first.contains("sharp.")
                                || first.contains("once.")
                                || first.contains("early.")
                                || first.contains("stop.")
                                || first.contains("fine."),
                            "first sentence {format:?} {open:?} -> {bare:?}"
                        );
                        assert!(
                            !first.contains("He left"),
                            "second sentence stayed {format:?} {open:?} -> {bare:?}"
                        );
                        assert!(
                            newlines_respect_delimiter_spans(&bare),
                            "span open {format:?} {open:?} -> {bare:?}"
                        );
                    }
                }
            }
        }
    }
}

/// A name letter on the last byte the 8192-byte probe may read, with the
/// letter after the apostrophe on the first byte it may not. No closer
/// follows. Develop keeps the quotation on one line, so the cap must not
/// close the quote.
#[test]
fn plaintext_apostrophe_on_the_probe_cap_keeps_one_line() {
    let head = "'See d'Artagnan today. ";
    let lead = "He left. ";
    let unit = "Note this well. ";
    for (before, after, glued) in [
        ("d", "Z", false),
        ("o", "B", false),
        ("l", "Q", false),
        ("n", "t", false),
        ("n", "t", true),
    ] {
        let sep = if glued { "" } else { " " };
        let pad = 8191 - lead.len() - sep.len() - before.len();
        let mut input = String::from(head);
        input.push_str(lead);
        input.push_str(&unit.repeat(pad / unit.len()));
        input.push_str(&"Z".repeat(pad % unit.len()));
        input.push_str(sep);
        input.push_str(before);
        assert_eq!(input.len() - head.len(), 8191);
        input.push('\'');
        input.push_str(after);
        input.push_str(" and so on.");
        for width in [0usize, 40, 80] {
            for backstop in [false, true] {
                let out = format_at(&input, Format::Plaintext, width, backstop);
                let again = format_at(&out, Format::Plaintext, width, backstop);
                assert_eq!(
                    again, out,
                    "{before}'{after} glued={glued} width={width} backstop={backstop}"
                );
                let nl = out.matches('\n').count();
                let first = out.lines().next().unwrap_or("").len();
                let (want_nl, want_first) = match width {
                    0 => (1, 8227),
                    40 => (221, 36),
                    80 => (103, 79),
                    _ => unreachable!("width is 0, 40, or 80"),
                };
                // format_at keeps a trailing newline, so width 0 has one
                // more newline than the CLI's one-line result.
                assert_eq!(
                    nl, want_nl,
                    "{before}'{after} glued={glued} width={width} backstop={backstop}"
                );
                assert_eq!(
                    first, want_first,
                    "{before}'{after} glued={glued} width={width} backstop={backstop}"
                );
                if width == 0 {
                    assert_eq!(out.trim_end().matches('\n').count(), 0);
                }
            }
        }
    }
}

/// A blank line hides the closer from the paragraph that holds the name
/// letter. Develop keeps `today. He left.` on one line. The two shapes
/// with the closer before the blank line also stay as written.
#[test]
fn blank_line_inside_the_quotation_keeps_today_with_he_left() {
    let input = "'See d'Artagnan today. He left.\n\nTail sentence.'\n";
    let closed = "'See d'Artagnan today. He left.'\n\nTail sentence.\n";
    let closer_after = "'See d'Artagnan today.'\n\nHe left.'\n";
    let one_newline = "'See d'Artagnan today. He left.\nTail sentence.'\n";
    let no_name = "'See the town today. He left.\n\nTail sentence.'\n";
    for sample in [input, closed, closer_after, one_newline, no_name] {
        for width in [0usize, 40, 80] {
            for backstop in [false, true] {
                let out = format_at(sample, Format::Plaintext, width, backstop);
                assert_eq!(
                    format_at(&out, Format::Plaintext, width, backstop),
                    out,
                    "second pass width {width} backstop {backstop} {sample:?}"
                );
                if width == 0 {
                    assert_eq!(out, sample, "width 0 backstop {backstop} {sample:?}");
                }
                if sample == input {
                    assert!(
                        out.contains("today. He left."),
                        "split after today\n width {width} backstop {backstop}\n {out:?}"
                    );
                }
            }
        }
    }
}

/// A blank line between a closed quotation and the next sentence ends the
/// paragraph, so each side is formatted alone and a newline in its place
/// puts the sentences in one paragraph. A quotation that the blank line
/// splits in two is only held to the second pass, because the first pass
/// has to match develop and the builder pins that output.
#[test]
fn blank_line_near_the_closer_is_stable_and_independent() {
    // (first paragraph, second paragraph, first paragraph is a whole quotation)
    let pairs = [
        ("'See d'Artagnan today.", "He left.'", false),
        ("'See d'Artagnan today. He left.'", "Tail sentence.", true),
        ("'See o'clock today. He left.'", "Tail sentence.", true),
        ("'Ask l'Homme once. He left.'", "Tail sentence.", true),
    ];
    let formats = [
        Format::Plaintext,
        Format::Markdown,
        Format::Org,
        Format::Latex,
        Format::Rst,
        Format::Typst,
        Format::AsciiDoc,
    ];
    for (first, second, whole) in pairs {
        for format in formats {
            for width in [0usize, 40, 80] {
                let joined = format!("{first}\n\n{second}\n");
                let out = format_at(&joined, format, width, false);
                assert_eq!(
                    format_at(&out, format, width, false),
                    out,
                    "second pass {format:?} w {width} {first:?} / {second:?}"
                );
                if !whole {
                    continue;
                }
                let alone = format!(
                    "{}\n{}",
                    format_at(first, format, width, false),
                    format_at(second, format, width, false)
                );
                assert_eq!(out, alone, "{format:?} w {width} {first:?} / {second:?}");
                if width == 0 && matches!(format, Format::Plaintext | Format::Markdown) {
                    // At width 0 each sentence is a line, so the blank
                    // line is the only difference.
                    let one_newline = format!("{first}\n{second}\n");
                    assert_eq!(
                        out.replacen("\n\n", "\n", 1),
                        format_at(&one_newline, format, width, false),
                        "one newline {format:?} {first:?} / {second:?}"
                    );
                }
            }
        }
    }
}
