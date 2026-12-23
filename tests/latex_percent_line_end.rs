//! A `%` at the end of a LaTeX line drops the line end, not the blank in
//! front of it. `One word %` and `next` are three words, `One wo%` and `rd`
//! are two. The formatter may move line ends, but TeX has to read the same
//! words before and after.

use crate::support::assert_latex;
use snapper_fmt::format::Format;
use snapper_fmt::parser::{FormatParser, latex::LatexParser, tex_reading};
use snapper_fmt::{FormatConfig, format_text, oracle};

#[test]
fn text_that_tex_separates_stays_separated() {
    for (input, want) in [
        (
            "One word %\nnext word. Two.\n",
            "One word next word.\nTwo.\n",
        ),
        (
            "One word %\n   next word. Two.\n",
            "One word next word.\nTwo.\n",
        ),
        (
            "One word\t%\nnext word. Two.\n",
            "One word next word.\nTwo.\n",
        ),
        (
            "One word %  \nnext word. Two.\n",
            "One word next word.\nTwo.\n",
        ),
        ("One. %\nTwo. Three.\n", "One.\nTwo.\nThree.\n"),
        ("\\LaTeX{} %\nis nice. Two.\n", "\\LaTeX{} is nice.\nTwo.\n"),
        ("One\\ %\nword here. Two.\n", "One\\ word here.\nTwo.\n"),
        (
            "\\cite[see %\nalso]{key} here. Two.\n",
            "\\cite[see also]{key} here.\nTwo.\n",
        ),
        (
            "\\item One word %\nnext. Two.\n",
            "\\item One word next.\n      Two.\n",
        ),
    ] {
        assert_latex(input, want);
    }
}

#[test]
fn text_that_tex_joins_stays_joined() {
    for (input, want) in [
        ("One wo%\nrd here. Two.\n", "One word here.\nTwo.\n"),
        ("One wo%\n   rd here. Two.\n", "One word here.\nTwo.\n"),
        ("One.%\nTwo words. Three.\n", "One.Two words.\nThree.\n"),
        ("\\LaTeX{}%\nis nice. Two.\n", "\\LaTeX{}is nice.\nTwo.\n"),
        ("One\\\\%\nword here. Two.\n", "One\\\\word here.\nTwo.\n"),
        ("One~%\nword here. Two.\n", "One~word here.\nTwo.\n"),
        ("one\\_%\nword here. Two.\n", "one\\_word here.\nTwo.\n"),
        (
            "\\textbf{%\n   bold text}%\n here. Two.\n",
            "\\textbf{bold text}here.\nTwo.\n",
        ),
        (
            "One\\footnote{Two.%\n} three. Four.\n",
            "One\\footnote{Two.} three.\nFour.\n",
        ),
    ] {
        assert_latex(input, want);
    }
}

/// The blank that ends a command name is not printed. Without it the name
/// and the next word would be one undefined command.
#[test]
fn a_command_name_does_not_grow() {
    for input in [
        "\\LaTeX%\nis nice. Two.\n",
        "\\LaTeX %\nis nice. Two.\n",
        "\\LaTeX%\n   is nice. Two.\n",
    ] {
        assert_latex(input, "\\LaTeX is nice.\nTwo.\n");
    }
    assert_latex(
        "One \\alert%\n{word} here. Two.\n",
        "One \\alert{word} here.\nTwo.\n",
    );
    // Whether `@` is part of a name depends on `\makeatletter`.
    let internal = "\\makeatletter\\foo@%\nbar here.\nTwo.\n";
    assert_latex(internal, internal);
}

#[test]
fn a_percent_with_nothing_to_join_stays() {
    for text in [
        "One word %\n",
        "One word%",
        "One word %\n\nNext words.\n",
        "One word%\n\nNext words.\n",
        "One word %\n%\nnext word.\nTwo.\n",
        "One word%\n%\nnext word.\nTwo.\n",
        "One word %\n % note\nnext word.\nTwo.\n",
        "One word %\n\\begin{itemize}\n\\item Two.\n\\end{itemize}\n",
        "One word%\n\\section{Two}\nThree.\n",
    ] {
        assert_latex(text, text);
    }
}

#[test]
fn a_comment_stays_behind_the_words_it_follows() {
    for (input, want) in [
        (
            "One. Two % note\nthree. Four.\n",
            "One.\nTwo % note\nthree.\nFour.\n",
        ),
        (
            "One. Two% note\nthree. Four.\n",
            "One.\nTwo% note\nthree.\nFour.\n",
        ),
        (
            "One. Two.  % note\nThree. Four.\n",
            "One.\nTwo.  % note\nThree.\nFour.\n",
        ),
        (
            "\\begin{figure}\n\\caption{One. Two %\nthree. Four.}\n\\end{figure}\n",
            "\\begin{figure}\n\\caption{One.\nTwo %\nthree.\nFour.}\n\\end{figure}\n",
        ),
        (
            "\\begin{figure}\n\\caption{\nOne. Two % note\nthree. Four.}\n\\end{figure}\n",
            "\\begin{figure}\n\\caption{\nOne.\nTwo % note\nthree.\nFour.}\n\\end{figure}\n",
        ),
    ] {
        assert_latex(input, want);
    }
}

/// A line end in front of any of these is a blank the source does not have.
#[test]
fn what_follows_text_on_a_line_stays_on_that_line() {
    for (input, want) in [
        (
            "\\begin{abstract}One here. Two.\\end{abstract}\n",
            "\\begin{abstract}One here.\nTwo.\\end{abstract}\n",
        ),
        (
            "\\begin{abstract}One here. Two. \\end{abstract}\n",
            "\\begin{abstract}One here.\nTwo. \\end{abstract}\n",
        ),
        (
            "One \\begin{em}here. Two\\end{em}, three. Four.\n",
            "One \\begin{em}here.\nTwo\\end{em}, three.\nFour.\n",
        ),
        (
            "One here. Two:\\[x\\]\nthree. Four.\n",
            "One here.\nTwo:\\[x\\]\nthree.\nFour.\n",
        ),
        (
            "One here. Two\\iffalse x\\fi three. Four.\n",
            "One here.\nTwo\\iffalse x\\fi three.\nFour.\n",
        ),
    ] {
        assert_latex(input, want);
    }
}

#[test]
fn a_no_break_space_at_a_line_end_is_kept() {
    assert_latex(
        "One\u{a0}\nword here. Two.\n",
        "One\u{a0} word here.\nTwo.\n",
    );
    assert_latex(
        "One\u{a0}%\nword here. Two.\n",
        "One\u{a0}word here.\nTwo.\n",
    );
    assert_latex(
        "One. Two\u{a0} \\begin{equation}x\\end{equation}\n",
        "One.\nTwo\u{a0} \\begin{equation}x\\end{equation}\n",
    );
}

/// Every way to end a line, between every kind of text on both sides.
#[test]
fn tex_reads_the_same_words_before_and_after() {
    let heads = [
        "Zero. One word",
        "Zero. One.",
        "Zero. \\LaTeX",
        "Zero. \\LaTeX{}",
        "Zero. One \\textbf{bold",
        "Zero. One\\\\",
        "Zero. One\\ ",
        "Zero. One~",
        "Zero. \\foo@",
        "Zero. one\\_",
        "Zero. $x$",
        "Zero. caf\u{e9}",
        "Zero. \\begin{em}One\\end{em}",
        "\\item Zero. One",
        "\\item",
    ];
    let line_ends = [
        "\n",
        " \n",
        "\n   ",
        "%\n",
        " %\n",
        "\t%\n",
        "%\n   ",
        " %  \n   ",
        "% note\n",
        " % note\n",
        "  % note\n   ",
        "%\n%\n",
        " %\n % note\n",
        "%\n\n",
        " %\n\n",
    ];
    let tails = [
        "next word. Two.\n",
        "Is it. Two.\n",
        "{x} here. Two.\n",
        "} here. Two.\n",
        "\\bar here. Two.\n",
        "@bar here. Two.\n",
        "_bar here. Two.\n",
        "[b] here. Two.\n",
        "\u{e9}t\u{e9} here. Two.\n",
        "12 here. Two.\n",
        ", then. Two.\n",
        ". Then. Two.\n",
        "\\item Then. Two.\n",
        "\\[ x \\] Then. Two.\n",
        "$$ x $$\nThen. Two.\n",
        "\\begin{itemize}\n\\item Then. Two.\n\\end{itemize}\n",
        "\\end{center} Then. Two.\n",
        "\\begin{verbatim}\nx  y\n\\end{verbatim}\nThen. Two.\n",
        "",
    ];
    let checked = || FormatConfig {
        format: Format::Latex,
        ..Default::default()
    };
    let (checked, planner) = (checked(), checked().without_safety_backstops());
    let reading = |text: &str| tex_reading(text, &LatexParser::default().parse_full(text), &[]);
    for (h, head) in heads.iter().enumerate() {
        for (l, line_end) in line_ends.iter().enumerate() {
            for (t, tail) in tails.iter().enumerate() {
                // Any two entries of different lists meet; all of the grid takes minutes.
                if !(h + l + t).is_multiple_of(7) {
                    continue;
                }
                let input = format!("{head}{line_end}{tail}");
                let out = format_text(&input, &planner).unwrap();
                assert_eq!(reading(&out), reading(&input), "{input:?} -> {out:?}");
                let again = format_text(&out, &planner).unwrap();
                assert_eq!(again, out, "second pass of {input:?}");
                let shipped = format_text(&input, &checked).unwrap();
                assert_eq!(shipped, out, "the render check held {input:?} back");
            }
        }
    }
}

#[test]
fn the_render_check_sees_a_blank_come_or_go() {
    let same = |a: &str, b: &str| oracle::matches(Format::Latex, a, b);
    assert!(same("One word %\nnext.\n", "One word next.\n"));
    assert!(same("One wo%\nrd.\n", "One word.\n"));
    assert!(same("\\LaTeX%\nis.\n", "\\LaTeX is.\n"));
    assert!(!same("One word %\nnext.\n", "One wordnext.\n"));
    assert!(!same("One wo%\nrd.\n", "One wo rd.\n"));
    assert!(!same("\\LaTeX%\nis.\n", "\\LaTeXis.\n"));
    assert!(!same("Two\\end{em}, three.\n", "Two\n\\end{em}, three.\n"));
}
