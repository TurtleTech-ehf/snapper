use crate::parser::{
    ByteSpan, FormatParser, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    push_prose_line,
};

/// A wide space at the edge of a line is text, not layout. True for a line
/// that has one, and for a line without any text.
pub(crate) fn has_edge_blank(line: &str) -> bool {
    let text = line.trim_matches([' ', '\t']);
    text.is_empty() || text.len() != text.trim().len()
}

/// A sentence of `text` ends in front of a blank that is not a space or a
/// tab: a no-break space, U+3000, or another wide space.
///
/// Those are characters of the text. The line break that ends a sentence
/// takes the place of the blanks around it, so a line with such a sentence
/// end has to stay as it is.
pub(crate) fn sentence_ends_in_wide_blank(text: &str) -> bool {
    if text.is_ascii() {
        return false;
    }
    let mut ended = false;
    for c in text.chars() {
        match c {
            '.' | '!' | '?' | '\u{2026}' | '\u{3002}' | '\u{ff01}' | '\u{ff0e}' | '\u{ff1f}'
            | '\u{ff61}' => ended = true,
            '"' | '\\' | '\'' | ')' | ']' | '}' | '*' | '_' | '`' | '~' | '/' | '=' | '+'
            | '\u{bb}' | '\u{2019}' | '\u{201d}' | '\u{300d}' | '\u{300f}' | '\u{ff09}' | ' '
            | '\t' => {}
            _ if c.is_whitespace() => {
                if ended {
                    return true;
                }
            }
            _ => ended = false,
        }
    }
    false
}

/// Trivial parser: everything is prose, blank lines are preserved.
pub struct PlaintextParser;

impl FormatParser for PlaintextParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let mut regions = Vec::new();
        let mut current_prose = ProseBuf::default();
        let mut prose_span: Option<ByteSpan> = None;
        let mut pragma_off = false;

        for line in iter_lines(input) {
            // Check for snapper:off/on pragmas
            if let Some(on) = super::check_pragma(line.text) {
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                pragma_off = !on;
                regions.push(SpannedRegion::structure(input, line.span()));
                continue;
            }

            if pragma_off {
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::structure(input, line.span()));
                continue;
            }

            if line.text.trim().is_empty() {
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::blank(input, line.span()));
            } else {
                push_prose_line(&mut current_prose, &mut prose_span, &line, true, true);
            }
        }

        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
        regions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Region;

    #[test]
    fn simple_paragraph() {
        let input = "Hello world. This is a test.\nAnother line here.";
        let regions = PlaintextParser.parse(input);
        assert_eq!(
            regions,
            vec![Region::Prose(
                "Hello world. This is a test.\nAnother line here.".to_string()
            )]
        );
    }

    #[test]
    fn two_paragraphs() {
        let input = "First paragraph.\n\nSecond paragraph.";
        let regions = PlaintextParser.parse(input);
        assert_eq!(
            regions,
            vec![
                Region::Prose("First paragraph.".to_string()),
                Region::BlankLines("\n".to_string()),
                Region::Prose("Second paragraph.".to_string()),
            ]
        );
    }

    #[test]
    fn empty_input() {
        let regions = PlaintextParser.parse("");
        assert!(regions.is_empty());
    }
}
