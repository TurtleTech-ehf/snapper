//! `--range` splits the lines it is given and changes nothing else. What those
//! lines are depends on the rest of the document.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_range, format_text};

fn cfg(format: Format) -> FormatConfig {
    FormatConfig {
        format,
        ..Default::default()
    }
}

fn range(format: Format, input: &str, start: usize, end: usize) -> String {
    format_range(input, &cfg(format), start, end).unwrap()
}

#[test]
fn a_blank_line_at_the_end_of_the_range_stays() {
    let input = "One a. Two.\n\nThree b. Four.\n\n\nFive c. Six.\n";
    for format in [
        Format::Markdown,
        Format::Plaintext,
        Format::Org,
        Format::Rst,
    ] {
        for (start, end, want) in [
            (1, 2, "One a.\nTwo.\n\nThree b. Four.\n\n\nFive c. Six.\n"),
            (3, 4, "One a. Two.\n\nThree b.\nFour.\n\n\nFive c. Six.\n"),
            (2, 5, "One a. Two.\n\nThree b.\nFour.\n\n\nFive c. Six.\n"),
            (4, 5, input),
            (5, 6, "One a. Two.\n\nThree b. Four.\n\n\nFive c.\nSix.\n"),
        ] {
            assert_eq!(range(format, input, start, end), want, "{format:?}");
        }
    }
}

#[test]
fn a_blank_line_keeps_its_ending_in_a_range() {
    assert_eq!(
        range(Format::Markdown, "One a. Two.\r\n\r\nThree.\r\n", 1, 2),
        "One a.\r\nTwo.\r\n\r\nThree.\r\n"
    );
    assert_eq!(
        range(Format::Markdown, "One a. Two.\r\n\nThree.\n", 1, 2),
        "One a.\r\nTwo.\r\n\nThree.\n"
    );
}

#[test]
fn blank_lines_at_the_end_of_the_document_stay() {
    assert_eq!(
        range(Format::Markdown, "Zero. A.\n\nOne a. Two.\n\n\n", 3, 5),
        "Zero. A.\n\nOne a.\nTwo.\n\n\n"
    );
    assert_eq!(
        range(Format::Markdown, "One a. Two.\n\n", 1, 2),
        "One a.\nTwo.\n\n"
    );
    assert_eq!(
        range(Format::Markdown, "Zero. A.\nOne a. Two.", 2, 2),
        "Zero. A.\nOne a.\nTwo."
    );
}

#[test]
fn a_last_line_without_an_ending_takes_the_one_above_it() {
    let input = "One.\r\nTwo a. Three.";
    assert_eq!(range(Format::Markdown, input, 1, 1), input);
    assert_eq!(
        range(Format::Markdown, input, 2, 2),
        "One.\r\nTwo a.\r\nThree."
    );
}

#[test]
fn a_line_that_ends_in_a_comment_sign_is_not_joined() {
    let input = "Zero.\nOne a. Two%\nthree. Four b. Five.\nSix.\n";
    assert_eq!(
        range(Format::Latex, input, 2, 2),
        "Zero.\nOne a.\nTwo%\nthree. Four b. Five.\nSix.\n"
    );
    assert_eq!(
        range(Format::Latex, input, 2, 3),
        "Zero.\nOne a.\nTwo%\nthree.\nFour b.\nFive.\nSix.\n"
    );
}

#[test]
fn a_line_inside_code_stays_as_it_is() {
    for (format, input) in [
        (Format::Markdown, "Text.\n\n```\na. Two b. Three\n```\n"),
        (
            Format::Markdown,
            "- x\n\n      a. Two\n      a. Two b. Three\n",
        ),
        (
            Format::Markdown,
            "| A | B |\n|---|---|\n| a. Two | b |\n| c. Two | d |\n",
        ),
        (
            Format::Org,
            "Text.\n\n#+begin_src c\na. Two b. Three\n#+end_src\n",
        ),
        (Format::Rst, "Text::\n\n  a. Two\n  a. Two b. Three\n"),
        (
            Format::Latex,
            "\\begin{verbatim}\na. Two\na. Two b. Three\n\\end{verbatim}\n",
        ),
        (
            Format::Markdown,
            "<!-- snapper:off -->\n\nText\na. Two b. Three\n",
        ),
    ] {
        assert_eq!(range(format, input, 4, 4), input, "{format:?}");
    }
}

#[test]
fn a_later_line_of_an_item_or_a_quote_keeps_its_prefix() {
    for (first, later) in [
        ("- ", "  "),
        ("> ", "> "),
        ("> - ", ">   "),
        ("12. ", "    "),
    ] {
        let input = format!("{first}One a. Two\n{later}three b. Four.\n{later}Five c. Six.\n");
        assert_eq!(
            range(Format::Markdown, &input, 2, 2),
            format!("{first}One a. Two\n{later}three b.\n{later}Four.\n{later}Five c. Six.\n")
        );
        assert_eq!(
            range(Format::Markdown, &input, 1, 2),
            format!("{first}One a.\n{later}Two three b.\n{later}Four.\n{later}Five c. Six.\n")
        );
    }
    assert_eq!(
        range(Format::Org, "- One a. Two\n  three b. Four.\n", 2, 2),
        "- One a. Two\n  three b.\n  Four.\n"
    );
}

#[test]
fn a_hard_break_stays_in_a_range() {
    for hard in ["  ", "\\"] {
        let input = format!("Zero a. Zero b.\nOne a. One b.{hard}\nTwo a. Two b.\n");
        assert_eq!(
            range(Format::Markdown, &input, 2, 2),
            format!("Zero a. Zero b.\nOne a.\nOne b.{hard}\nTwo a. Two b.\n")
        );
        assert_eq!(
            range(Format::Markdown, &input, 2, 3),
            format!("Zero a. Zero b.\nOne a.\nOne b.{hard}\nTwo a.\nTwo b.\n")
        );
    }
}

#[test]
fn every_range_gives_the_lines_of_the_whole_format() {
    let blocks = [
        "One a. Two b.\n",
        "\n",
        "- Item a. Item b.\n  More c. More d.\n",
        "\n",
        "```\nx. Y\n```\n",
        "> Quote a. Quote b.\n",
        "\n",
        "# Head a. Head b\n",
        "\n",
        "Hard a. Hard b.  \nBreak a. Break b.\n",
        "\n",
        "> - Deep a. Deep b.\n>   More a. More b.\n",
        "\n",
        "| A | B |\n|---|---|\n| a. X | b. Y |\n",
        "\n",
        "<div>\nx. Y z. W\n</div>\n",
        "\n",
        "[^1]: Note a. Note b.\n",
        "\n",
        "Last a. Last b.\n",
    ];
    let cfg = cfg(Format::Markdown);
    let input = blocks.concat();
    let lines = |upto: usize| blocks[..upto].concat().lines().count();
    let whole: Vec<String> = blocks
        .iter()
        .map(|b| format_text(b, &cfg).unwrap())
        .collect();
    for from in 0..blocks.len() {
        for to in from + 1..=blocks.len() {
            let want = [
                blocks[..from].concat(),
                whole[from..to].concat(),
                blocks[to..].concat(),
            ]
            .concat();
            let first = lines(from) + 1;
            let got = format_range(&input, &cfg, first, lines(to)).unwrap();
            assert_eq!(got, want, "blocks {from}..{to}");
            let last = lines(from) + whole[from..to].concat().lines().count();
            let again = format_range(&got, &cfg, first, last).unwrap();
            assert_eq!(again, want, "blocks {from}..{to} twice");
        }
    }
}
