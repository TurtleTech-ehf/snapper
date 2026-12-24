//! Inputs that have to keep their reading, stay idempotent, and still split.

use super::latex::{LatexParser, take_env_bytes};
use super::{FormatParser, tex_reading};
use crate::format::Format;
use crate::{FormatConfig, format_text};

fn cfg(format: Format) -> FormatConfig {
    FormatConfig {
        format,
        ..Default::default()
    }
    .without_safety_backstops()
}

fn formatted(format: Format, input: &str) -> String {
    let cfg = cfg(format);
    let out = format_text(input, &cfg).unwrap_or_else(|err| panic!("{format:?} failed: {err}"));
    let again = format_text(&out, &cfg).unwrap();
    assert_eq!(again, out, "{format:?} changed on the second run:\n{out}");
    out
}

fn latex_reading(text: &str) -> String {
    let regions = LatexParser::default().parse_full(text);
    tex_reading(text, &regions, &[])
}

#[test]
fn spaced_latex_commands_stay_commands() {
    let env = "\\begin {itemize}\nOne sentence. Two sentences.\n\\end {itemize}\n";
    let out = formatted(Format::Latex, env);
    assert!(
        out.contains("\\begin {itemize}\n"),
        "the spaced begin has to stay one command:\n{out}"
    );
    assert!(
        out.contains("\\end {itemize}\n"),
        "the spaced end has to stay one command:\n{out}"
    );
    assert!(
        out.contains("One sentence.\nTwo sentences.\n"),
        "the item text can split:\n{out}"
    );
    assert_eq!(latex_reading(env), latex_reading(&out));

    let section = "\\section {First title. Second title.}\nBody text. More body.\n";
    let out = formatted(Format::Latex, section);
    assert!(
        out.contains("\\section {First title. Second title.}\n"),
        "a spaced section title stays one line:\n{out}"
    );
    assert!(
        out.contains("Body text.\nMore body.\n"),
        "the paragraph under the section splits:\n{out}"
    );
}

#[test]
fn display_math_keeps_the_text_around_it() {
    let same = "$$ x = 1 $$ note. Another one.\n";
    let out = formatted(Format::Latex, same);
    assert!(
        out.contains("$$ x = 1 $$"),
        "the same-line display stays display:\n{out}"
    );
    assert!(
        out.contains("note.\nAnother one.\n"),
        "the note after $$ splits:\n{out}"
    );
    assert_eq!(latex_reading(same), latex_reading(&out));

    let open = "$$ % comment\nx = 1\n$$\nAfter math. Next one.\n";
    let out = formatted(Format::Latex, open);
    assert!(
        out.contains("$$ % comment\n"),
        "a comment after $$ does not close the display:\n{out}"
    );
    assert!(
        out.contains("x = 1\n"),
        "the formula stays inside the display:\n{out}"
    );
    assert!(
        out.contains("After math.\nNext one.\n"),
        "the paragraph after the display splits:\n{out}"
    );

    let ended = "\\[\na = 1\\\\\\]\nAfter math. Next one.\n";
    let out = formatted(Format::Latex, ended);
    assert!(
        out.contains("After math.\nNext one.\n"),
        "a line that ends in \\\\\\] closes the display:\n{out}"
    );
    assert!(
        !out.contains("a = 1\n"),
        "the formula is not a paragraph of its own:\n{out}"
    );

    let commented = "\\[\na = 1 % \\]\nb = 2\n\\]\nAfter math. Next one.\n";
    let out = formatted(Format::Latex, commented);
    let regions = LatexParser::default().parse(&out);
    assert!(
        regions.iter().any(|region| {
            matches!(region, super::Region::Structure(text) if text.contains("b = 2"))
        }),
        "a commented \\\\ ] does not close the display:\n{out}\n{regions:?}"
    );
    assert!(
        out.contains("After math.\nNext one.\n"),
        "the paragraph after the real closer splits:\n{out}"
    );
}

#[test]
fn document_begins_at_the_real_begin() {
    let input = concat!(
        "\\documentclass{article}\n",
        "% \\begin{document}\n",
        "\\begin{filecontents}{x.tex}\n",
        "\\begin{document}\n",
        "hidden. Still hidden.\n",
        "\\end{filecontents}\n",
        "Preamble text. More preamble.\n",
        "\\begin{document}\n",
        "Body text. More body.\n",
        "\\end{document}\n",
    );
    let out = formatted(Format::Latex, input);
    assert!(
        out.contains("Preamble text. More preamble.\n"),
        "a begin in a comment or filecontents is not the document:\n{out}"
    );
    assert!(
        out.contains("Body text.\nMore body.\n"),
        "the body after the real begin splits:\n{out}"
    );
    assert_eq!(latex_reading(input), latex_reading(&out));
}

#[test]
fn percent_keeps_the_blank_in_front_of_it() {
    let input = concat!(
        "\\begin{document}\n",
        "One word %\n",
        "next word. Another one.\n",
        "\\end{document}\n",
    );
    let out = formatted(Format::Latex, input);
    assert_eq!(latex_reading(input), latex_reading(&out), "{out}");
    assert!(
        out.contains("next word.\nAnother one.\n") || out.contains("next word.\nAnother one."),
        "the sentence after the comment splits:\n{out}"
    );
    assert!(!out.contains("wordnext"), "{out}");

    let indented = concat!(
        "\\begin{document}\n",
        "One word %\n",
        "   next word. Another one.\n",
        "\\end{document}\n",
    );
    let out = formatted(Format::Latex, indented);
    assert_eq!(
        latex_reading(indented),
        latex_reading(&out),
        "leading blanks on the next line are not a TeX space:\n{out}"
    );

    let cite = concat!(
        "\\begin{document}\n",
        "\\cite[see %\n",
        "also]{key} ends here. Next sentence.\n",
        "\\end{document}\n",
    );
    let out = formatted(Format::Latex, cite);
    assert_eq!(latex_reading(cite), latex_reading(&out), "{out}");
    assert!(!out.contains("seealso"), "{out}");
    assert!(
        out.contains("Next sentence."),
        "the sentence after the citation splits:\n{out}"
    );
}

#[test]
fn repeated_figures_are_read_in_proportion_to_their_length() {
    let pair = "\\begin{figure}{}\\end{figure}";
    let mut small_n = 0u64;
    let mut large_n = 0u64;
    for (n, slot) in [(250usize, &mut small_n), (1_000, &mut large_n)] {
        let line = pair.repeat(n);
        let _ = take_env_bytes();
        let _ = LatexParser::default().parse(&line);
        *slot = take_env_bytes();
    }
    assert!(small_n > 0, "the scan looked at nothing");
    assert!(
        large_n < small_n.saturating_mul(8),
        "1,000 figures looked at {large_n} bytes after 250 looked at {small_n}"
    );
}

#[test]
fn markdown_hard_break_with_a_leading_space_still_splits() {
    let input = "First sentence. Second sentence \\\nThird line. Fourth line.\n";
    let out = formatted(Format::Markdown, input);
    assert!(
        out.contains("First sentence.\n"),
        "the first sentence splits:\n{out}"
    );
    assert!(
        out.contains("Second sentence \\"),
        "the space in front of the break stays:\n{out}"
    );
    assert!(
        out.contains("Third line.\nFourth line.\n") || out.contains("Third line.\nFourth line."),
        "the paragraph after the break splits:\n{out}"
    );
}

#[test]
fn markdown_wide_indent_after_a_blank_item_does_not_panic() {
    for gap in ['\u{00a0}', '\u{3000}'] {
        let input = format!("- item\n\n{gap}{gap}still here. Next line.\n");
        let out = formatted(Format::Markdown, &input);
        assert!(
            out.contains("still here") && out.contains("Next line"),
            "{gap:?} lost the paragraph:\n{out}"
        );
    }
}

#[test]
fn markdown_display_on_the_same_line_leaves_the_paragraph() {
    let input = "$$ x = 1 $$ note. Another one.\n\nHello there. Next paragraph.\n";
    let out = formatted(Format::Markdown, input);
    assert!(
        out.contains("$$ x = 1 $$"),
        "the display stays on its line:\n{out}"
    );
    assert!(
        out.contains("note.\nAnother one.\n"),
        "the note after the display splits:\n{out}"
    );
    assert!(
        out.contains("Hello there.\nNext paragraph.\n"),
        "the next paragraph splits:\n{out}"
    );
}

#[test]
fn org_item_holds_a_footnote_a_drawer_and_an_example() {
    let footnote = "- Item text.\n  [fn:1] First sentence. Second sentence.\n";
    let out = formatted(Format::Org, footnote);
    assert!(out.contains("[fn:1]"), "the footnote marker stays:\n{out}");
    assert!(
        out.lines()
            .find(|line| line.contains("Second sentence."))
            .is_some_and(|line| line.starts_with(' ')),
        "the second sentence stays inside the item:\n{out}"
    );
    assert!(
        out.contains("First sentence."),
        "the footnote body splits:\n{out}"
    );

    let drawer = "- Item text.\n  :DRAWER:\n  First sentence. Second sentence.\n  :END:\n";
    let out = formatted(Format::Org, drawer);
    assert!(out.contains(":DRAWER:") && out.contains(":END:"), "{out}");
    assert!(
        out.lines()
            .find(|line| line.contains("Second sentence."))
            .is_some_and(|line| line.starts_with(' ')),
        "the drawer body stays in the item:\n{out}"
    );

    let example = concat!(
        "- Item text.\n",
        "  #+begin_example\n",
        "  not split. still one.\n",
        "  #+end_example\n",
        "  First sentence. Second sentence.\n",
    );
    let out = formatted(Format::Org, example);
    assert!(
        out.contains("not split. still one.\n"),
        "the example body stays one line:\n{out}"
    );
    assert!(
        out.contains("First sentence.\n"),
        "the paragraph under the example splits:\n{out}"
    );
    assert!(
        out.lines()
            .find(|line| line.contains("Second sentence."))
            .is_some_and(|line| line.starts_with(' ')),
        "that paragraph stays at the item indent:\n{out}"
    );
}

#[test]
fn asciidoc_titles_need_a_matching_underline() {
    let listing = "See the listing. Another sentence.\n----\ncode line\n----\n";
    let out = formatted(Format::AsciiDoc, listing);
    assert!(
        out.contains("See the listing.\nAnother sentence.\n"),
        "a paragraph above a listing stays a paragraph:\n{out}"
    );
    assert!(
        out.contains("----\ncode line\n----\n"),
        "the listing stays a listing:\n{out}"
    );

    for mark in ['~', '^', '+'] {
        let title = format!("Title\n{mark}{mark}{mark}{mark}{mark}\n\nAfter title. Next one.\n");
        let out = formatted(Format::AsciiDoc, &title);
        assert!(
            out.starts_with(&format!("Title\n{mark}{mark}{mark}{mark}{mark}\n")),
            "{mark} is a title underline:\n{out}"
        );
        assert!(
            out.contains("After title.\nNext one.\n"),
            "the paragraph under a {mark} title splits:\n{out}"
        );
        let prose = format!("Not a title. Really not.\n{mark}{mark}{mark}{mark}{mark}\n");
        let out = formatted(Format::AsciiDoc, &prose);
        assert!(
            out.contains("Not a title.\nReally not.\n"),
            "a longer line above {mark} stays a paragraph:\n{out}"
        );
    }

    let nested = concat!(
        "|===\n",
        "| Cell text. More cell.\n",
        "\n",
        "!===\n",
        "| Inner text. More inner.\n",
        "!===\n",
        "\n",
        "| After inner. More after.\n",
        "|===\n",
    );
    let out = formatted(Format::AsciiDoc, nested);
    assert!(
        out.contains("| After inner. More after.\n"),
        "the inner table does not close the outer one:\n{out}"
    );
    assert!(
        out.matches("|===").count() == 2 && out.matches("!===").count() == 2,
        "both tables keep their delimiters:\n{out}"
    );
}

#[test]
fn placeholder_text_comes_back_unchanged() {
    let mark = "\x00PH0\x00";
    let other = "\x00PH12\x00";
    for format in [
        Format::Org,
        Format::Latex,
        Format::Markdown,
        Format::Rst,
        Format::Plaintext,
        Format::Typst,
        Format::AsciiDoc,
    ] {
        let input = format!("See {mark} and {other} here. Next sentence.\n");
        let out = formatted(format, &input);
        assert!(
            out.contains(mark) && out.contains(other),
            "{format:?} changed a placeholder:\n{out:?}"
        );
        assert!(
            out.contains("Next sentence."),
            "{format:?} did not split the next sentence:\n{out}"
        );
        let with_code = match format {
            Format::Markdown | Format::AsciiDoc => {
                format!("See `code` and {mark} here. Next sentence.\n")
            }
            Format::Org => format!("See =code= and {mark} here. Next sentence.\n"),
            Format::Rst => format!("See ``code`` and {mark} here. Next sentence.\n"),
            Format::Typst => format!("See `code` and {mark} here. Next sentence.\n"),
            Format::Latex => format!("See \\verb|code| and {mark} here. Next sentence.\n"),
            Format::Plaintext => format!("See `code` and {mark} here. Next sentence.\n"),
        };
        let out = formatted(format, &with_code);
        assert!(
            out.contains(mark),
            "{format:?} replaced a placeholder with a protected token:\n{out:?}"
        );
        assert!(
            out.contains("Next sentence."),
            "{format:?} did not split beside a protected token:\n{out}"
        );
    }
}
