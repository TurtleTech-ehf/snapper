//! What TeX reads from a LaTeX source.
//!
//! Where a line ends means little to TeX. It skips the blanks at both ends
//! of a line and behind a command name, reads a line end as one blank and an
//! empty line as a new paragraph, and drops a comment together with the line
//! end behind it. A formatter that moves line ends has to leave this reading
//! alone: `One word %` in front of `next` is `One word next`, and `One wo%`
//! in front of `rd` is `One word`.

use super::latex::{is_blank, unescaped_percent_with};
use super::{RegionOrigin, SpannedRegion, iter_lines};
use crate::sentence::unicode::latex_verb_span_end_with;

/// Stands for a code block, which has rules of its own.
const CODE: char = '\0';

/// `text` the way TeX reads it, with one blank where TeX reads a blank and
/// one newline between paragraphs.
///
/// `regions` are the regions of `text`. Code blocks are left out.
/// `verbatim_commands` are the configured commands that work like `\verb`.
pub fn tex_reading(text: &str, regions: &[SpannedRegion], verbatim_commands: &[String]) -> String {
    let mut reader = Reader {
        verbatim_commands,
        place: Place::LineStart,
        read: String::with_capacity(text.len()),
    };
    let mut at = 0;
    for region in regions {
        let Some(code @ RegionOrigin::Code { .. }) = region.origin else {
            continue;
        };
        let code = code.whole();
        reader.read_lines(&text[at..code.start]);
        reader.skip_code(&text[code.start..code.end]);
        at = code.end;
    }
    reader.read_lines(&text[at..]);
    let end = reader.read.trim_end_matches([' ', '\n']).len();
    reader.read.truncate(end);
    reader.read
}

/// Where TeX is in the line it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Blanks are skipped. A line end is an empty line.
    LineStart,
    /// The next blank counts.
    Text,
    /// Behind a blank or a command name. Blanks and the line end are skipped.
    Skipping,
}

struct Reader<'a> {
    verbatim_commands: &'a [String],
    place: Place,
    read: String,
}

impl Reader<'_> {
    fn read_lines(&mut self, piece: &str) {
        for line in iter_lines(piece) {
            let ended = line.end > line.start + line.text.len();
            self.read_line(line.text, ended);
        }
    }

    /// `ended` is false when a code block goes on behind `line`, and at the
    /// end of a file without a last newline.
    fn read_line(&mut self, line: &str, ended: bool) {
        if let Some(percent) = unescaped_percent_with(line, self.verbatim_commands) {
            self.read_text(&line[..percent]);
            self.place = Place::LineStart;
            return;
        }
        if !ended {
            self.read_text(line);
            return;
        }
        self.read_text(line.trim_end_matches(is_blank));
        match self.place {
            Place::LineStart => self.end_paragraph(),
            Place::Text => self.read.push(' '),
            Place::Skipping => {}
        }
        self.place = Place::LineStart;
    }

    fn read_text(&mut self, text: &str) {
        let mut at = 0;
        while let Some(c) = text[at..].chars().next() {
            at += match c {
                '\\' => self.read_command(text, at),
                ' ' | '\t' => {
                    self.read_blank();
                    1
                }
                _ => {
                    self.read.push(c);
                    self.place = Place::Text;
                    c.len_utf8()
                }
            };
        }
    }

    fn read_blank(&mut self) {
        if self.place == Place::Text {
            self.read.push(' ');
            self.place = Place::Skipping;
        }
    }

    /// Read the command that starts at `at`. Returns its length in bytes.
    fn read_command(&mut self, text: &str, at: usize) -> usize {
        if let Some(end) = latex_verb_span_end_with(text, at, self.verbatim_commands) {
            self.read.push_str(&text[at..end]);
            self.place = Place::Text;
            return end - at;
        }
        let behind = &text[at + 1..];
        let after_name = behind.trim_start_matches(char::is_alphabetic);
        let name = &behind[..behind.len() - after_name.len()];
        self.read.push('\\');
        if !name.is_empty() {
            self.read.push_str(name);
            // One blank behind every name, so `\LaTeX is` and `\LaTeX%` with
            // `is` on the next line read alike. `@`, `:` and `_` can belong to
            // the name, so there it matters whether they touch it.
            if after_name.starts_with(['@', ':', '_']) {
                self.place = Place::Text;
            } else {
                self.read.push(' ');
                self.place = Place::Skipping;
            }
            return 1 + name.len();
        }
        match behind.chars().next() {
            Some(c) if !is_blank(c) => {
                self.read.push(c);
                self.place = Place::Text;
                1 + c.len_utf8()
            }
            // `\` in front of a blank or of the line end is one blank.
            blank => {
                self.read.push(' ');
                self.place = Place::Skipping;
                1 + blank.map_or(0, char::len_utf8)
            }
        }
    }

    fn end_paragraph(&mut self) {
        let end = self.read.trim_end_matches([' ', '\n']).len();
        self.read.truncate(end);
        self.read.push('\n');
    }

    fn skip_code(&mut self, code: &str) {
        self.read.push(CODE);
        self.place = if code.ends_with('\n') {
            Place::LineStart
        } else {
            Place::Text
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::FormatParser;
    use crate::parser::latex::LatexParser;

    fn reading(text: &str) -> String {
        tex_reading(text, &LatexParser::default().parse_full(text), &[])
    }

    #[test]
    fn a_line_end_is_one_blank() {
        for text in [
            "One word next.",
            "One word\nnext.\n",
            "One word  \n\t next.\n",
            "One \t word next.",
            "One word %\nnext.\n",
            "One word % note\n   next.\n",
            "One word %\n%\n % note\nnext.\n",
        ] {
            assert_eq!(reading(text), "One word next.", "{text:?}");
        }
    }

    #[test]
    fn a_comment_takes_its_line_end() {
        for text in [
            "One word.",
            "One wo%\nrd.\n",
            "One wo%\n   rd.\n",
            "One wo% note\nrd.\n",
            "One wo%\n% note\nrd.\n",
        ] {
            assert_eq!(reading(text), "One word.", "{text:?}");
        }
        assert_eq!(reading("50\\% more\n"), "50\\% more");
    }

    #[test]
    fn an_empty_line_ends_the_paragraph() {
        for text in ["One.\n\nTwo.\n", "One.\n \t\n\nTwo.\n", "One.%\n\nTwo.\n"] {
            assert_eq!(reading(text), "One.\nTwo.", "{text:?}");
        }
        assert_eq!(reading("One.%\n%\nTwo.\n"), "One.Two.");
    }

    #[test]
    fn the_blank_behind_a_command_name_is_skipped() {
        for text in [
            "\\LaTeX is",
            "\\LaTeX   is",
            "\\LaTeX\nis",
            "\\LaTeX%\nis",
            "\\LaTeX %\nis",
        ] {
            assert_eq!(reading(text), "\\LaTeX is", "{text:?}");
        }
        assert_ne!(reading("\\LaTeX{} is"), reading("\\LaTeX{}is"));
        assert_ne!(reading("\\LaTeX is"), reading("\\LaTeXis"));
        assert_ne!(reading("\\foo@bar"), reading("\\foo @bar"));
    }

    #[test]
    fn a_backslash_in_front_of_a_blank_is_a_blank() {
        for text in ["a\\ b", "a\\\nb", "a\\ \nb", "a\\ %\nb", "a\\   b"] {
            assert_eq!(reading(text), "a\\ b", "{text:?}");
        }
        assert_ne!(reading("a\\\\ b"), reading("a\\\\b"));
        assert_eq!(reading("a\\\\%\nb"), "a\\\\b");
        assert_eq!(reading("a~%\nb"), "a~b");
        assert_eq!(reading("a~\nb"), "a~ b");
    }

    #[test]
    fn a_no_break_space_is_text() {
        assert_eq!(reading("a\u{a0}\nb"), "a\u{a0} b");
        assert_ne!(reading("a\u{a0}b"), reading("a b"));
    }

    #[test]
    fn verbatim_text_is_read_as_it_stands() {
        assert_eq!(reading("\\verb|a  %  b|  c"), "\\verb|a  %  b| c");
        let block = |body: &str| format!("a\n\\begin{{verbatim}}\n{body}\n\\end{{verbatim}}\nb\n");
        assert_eq!(reading(&block("x  % y")), "a \0b");
    }
}
