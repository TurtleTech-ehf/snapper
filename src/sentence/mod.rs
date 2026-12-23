#[cfg(any(feature = "neural", feature = "wasm-neural"))]
pub mod neural;
pub mod unicode;

use crate::parser::span::is_break_space;

/// Trait for sentence boundary detection.
///
/// `Send + Sync` so large documents can reflow independent regions in parallel
/// (cli feature / rayon) without cloning the splitter.
pub trait SentenceSplitter: Send + Sync {
    /// Split a prose string into individual sentences.
    fn split(&self, text: &str) -> Vec<String>;

    /// Split `text`, and let the quote probe read `tail`.
    ///
    /// `tail` is the document after this paragraph. A blank line is not
    /// part of `text`, and the probe still has to see a closer there.
    /// The default ignores `tail`.
    fn split_with_tail(&self, text: &str, tail: &str) -> Vec<String> {
        let _ = tail;
        self.split(text)
    }
}

/// Put the wide spaces of `text` back into its `sentences`.
///
/// The rules that split a paragraph, and those that join parts of it again,
/// cut the ends of a sentence with [`str::trim`]. That also takes a no-break
/// space or an ideographic space, which is text. Every gap that holds such a
/// space is read from `text` again:
///
/// - inside a sentence it comes back as it was written;
/// - between two sentences its last blank or line end is the break, and the
///   parts in front of it and behind it stay with their sentence;
/// - with no blank and no line end in it there is no break, and the two
///   sentences are one.
///
/// Sentences whose words are not the words of `text` come back as they are.
pub(crate) fn keep_wide_spaces(text: &str, sentences: Vec<String>) -> Vec<String> {
    if !text.contains(is_wide_space) {
        return sentences;
    }
    with_gaps_of(text, &sentences).unwrap_or(sentences)
}

/// White space that a line break cannot stand for.
fn is_wide_space(c: char) -> bool {
    c.is_whitespace() && !is_break_space(c)
}

fn with_gaps_of(text: &str, sentences: &[String]) -> Option<Vec<String>> {
    let mut lines: Vec<String> = Vec::with_capacity(sentences.len());
    let mut rest = text;
    for sentence in sentences {
        let mut line = String::new();
        let mut unread = sentence.as_str();
        while !unread.trim_start().is_empty() {
            let (own_gap, words) = split_gap(unread);
            let word_end = words.find(char::is_whitespace).unwrap_or(words.len());
            let (word, behind) = words.split_at(word_end);
            unread = behind;
            let (gap, after) = split_gap(rest);
            rest = after.strip_prefix(word)?;
            if line.is_empty() {
                line = begin_sentence(gap, &mut lines);
            } else if !gap.contains(is_wide_space) {
                line.push_str(own_gap);
            } else if own_gap.contains('\n') {
                line.push_str(gap);
            } else {
                line.extend(gap.chars().map(|c| if is_break_space(c) { ' ' } else { c }));
            }
            line.push_str(word);
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    if !rest.trim().is_empty() {
        return None;
    }
    if rest.contains(is_wide_space) {
        let mut last = lines.pop().unwrap_or_default();
        last.push_str(rest.trim_end_matches(is_break_space));
        lines.push(last);
    }
    Some(lines)
}

/// The white space at the start of `text`, and what follows it.
fn split_gap(text: &str) -> (&str, &str) {
    text.split_at(text.len() - text.trim_start().len())
}

/// The start of a sentence that stands behind `gap`. The part of the gap in
/// front of the break goes to the sentence before it.
fn begin_sentence(gap: &str, done: &mut Vec<String>) -> String {
    if !gap.contains(is_wide_space) {
        return String::new();
    }
    let Some(mut above) = done.pop() else {
        return gap.trim_start_matches(is_break_space).to_string();
    };
    let Some(at) = gap.rfind(is_break_space) else {
        above.push_str(gap);
        return above;
    };
    above.push_str(gap[..at].trim_end_matches(is_break_space));
    done.push(above);
    gap[at..].trim_start_matches(is_break_space).to_string()
}
