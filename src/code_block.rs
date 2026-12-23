//! Comment-aware reflow inside a `Region::Code`.
//!
//! The contract: take the raw `body` of a code block (between the fence
//! lines), reflow any prose carried inside comments per the language's
//! configured comment markers, and optionally pipe the result through an
//! external formatter. Lines that are not comments pass through unchanged
//! unless the formatter rewrites them.
//!
//! Indentation is preserved exactly. For a line that matches the
//! `line_comment` marker, the leading whitespace + marker + (optional one
//! space) are stripped, the remainder runs through the sentence splitter
//! with `Format::Plaintext` semantics, and each output sentence is re-emitted
//! with the original prefix.
//!
//! Block comments (`block_comment = ["open", "close"]`) keep both markers as
//! written and reflow the prose between them, one paragraph at a time. A
//! comment with nothing to split, and one that shares its closing line with
//! code, stays as written.
//!
//! The `// snapper:off` / `// snapper:on` pragma applies inside code blocks:
//! lines between the markers (inclusive of the pragma lines) emit verbatim.
//! The pragma matcher accepts the language's `line_comment` marker in
//! addition to the format-specific prefixes already recognised by
//! `parser::check_pragma`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::CodeLang;
use crate::parser::check_pragma;
use crate::parser::span::{Line, is_break_space, trim_line_text};
use crate::sentence::SentenceSplitter;

/// Wall-clock budget for the external formatter, in seconds.
pub const FORMATTER_TIMEOUT_SECS: u64 = 30;

/// Reflow the `body` of a `Region::Code`.
///
/// `cfg` carries the per-language marker configuration. `splitter` is the
/// active sentence splitter (used for comment prose). When `format_code`
/// is `true` and `cfg.formatter` is set, the post-comment-reflow body is
/// piped through that formatter; failures degrade gracefully by returning
/// the pre-formatter body and emitting a diagnostic on stderr.
pub fn reflow_code_body(
    lang: &str,
    body: &str,
    cfg: &CodeLang,
    splitter: &dyn SentenceSplitter,
    format_code: bool,
) -> String {
    // A grammar, where one exists, catches the comments the line-start rule
    // below cannot see. Its output feeds the scanner unchanged: re-splitting
    // a single sentence yields that sentence, so the second pass is a no-op
    // on anything the first already shaped.
    #[cfg(feature = "treesitter")]
    let body: &str = &{
        let frozen = frozen_lines(body, cfg);
        crate::ts_comments::reflow_grammar_comments(lang, body, cfg, splitter, &frozen)
            .unwrap_or_else(|| body.to_string())
    };
    #[cfg(not(feature = "treesitter"))]
    let _ = lang;

    let after_comment_reflow = reflow_comments(body, cfg, splitter);
    if format_code && let Some(ref argv) = cfg.formatter {
        match run_formatter(&after_comment_reflow, argv) {
            Ok(out) => return out,
            Err(diag) => {
                eprintln!("snapper: {diag}");
                return after_comment_reflow;
            }
        }
    }
    after_comment_reflow
}

/// Run the comment-reflow pass. Non-comment lines stay original slices;
/// only comment spans are rewritten.
fn reflow_comments(body: &str, cfg: &CodeLang, splitter: &dyn SentenceSplitter) -> String {
    let lines = crate::parser::iter_lines(body);
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    let mut pragma_off = false;

    while i < lines.len() {
        let line = lines[i];
        let slice = &body[line.start..line.end];

        if let Some(on) = check_pragma_for(line.text, cfg) {
            pragma_off = !on;
            out.push_str(slice);
            i += 1;
            continue;
        }
        if pragma_off {
            out.push_str(slice);
            i += 1;
            continue;
        }

        if let Some((text, next)) = reflow_block_comment(body, &lines, i, cfg, splitter) {
            out.push_str(&text);
            i = next;
            continue;
        }

        if let Some(ref marker) = cfg.line_comment
            && let Some((indent, marker, rest)) = strip_line_comment(line.text, marker)
        {
            let prose = trim_line_text(rest);
            if prose.is_empty() {
                out.push_str(slice);
                i += 1;
                continue;
            }
            let sentences = splitter.split(prose);
            if sentences.len() <= 1 {
                out.push_str(slice);
                i += 1;
                continue;
            }
            for (k, s) in sentences.iter().enumerate() {
                out.push_str(indent);
                out.push_str(marker);
                out.push(' ');
                out.push_str(s);
                if k + 1 < sentences.len() {
                    out.push('\n');
                } else {
                    out.push_str(&body[line.terminator_span().start..line.terminator_span().end]);
                }
            }
            i += 1;
            continue;
        }

        if let Some(ref marker) = cfg.line_comment
            && let Some(at) = trailing_comment_at(line.text, marker, cfg)
            && let Some(rewritten) = rewrite_trailing(line.text, at, marker, splitter)
        {
            out.push_str(&rewritten);
            out.push_str(&body[line.terminator_span().start..line.terminator_span().end]);
            i += 1;
            continue;
        }

        out.push_str(slice);
        i += 1;
    }
    out
}

/// Zero-based line numbers no comment pass may rewrite: the `snapper:off`
/// and `snapper:on` pragma lines themselves, and everything between them.
#[cfg(feature = "treesitter")]
fn frozen_lines(body: &str, cfg: &CodeLang) -> std::collections::HashSet<usize> {
    let mut frozen = std::collections::HashSet::new();
    let mut off = false;
    for (i, line) in body.lines().enumerate() {
        if let Some(on) = check_pragma_for(line, cfg) {
            frozen.insert(i);
            off = !on;
            continue;
        }
        if off {
            frozen.insert(i);
        }
    }
    frozen
}

/// Recognise the snapper pragma carried inside a code-block comment.
/// Accepts the language's `line_comment` marker, in every form the reflow
/// accepts it, in addition to the format-specific prefixes already
/// recognised by `parser::check_pragma`.
fn check_pragma_for(line: &str, cfg: &CodeLang) -> Option<bool> {
    if let Some(b) = check_pragma(line) {
        return Some(b);
    }
    let (_, _, rest) = strip_line_comment(line, cfg.line_comment.as_deref()?)?;
    match rest.trim() {
        "snapper:off" => Some(false),
        "snapper:on" => Some(true),
        _ => None,
    }
}

/// Byte offset of a comment marker that follows code on the same line, or
/// `None` when the line has no such marker outside a string.
///
/// Quote tracking is what separates `x = 1; // note` from
/// `let s = "// not a comment";`. It is deliberately conservative: an
/// unbalanced quote (a Rust lifetime, an apostrophe in a shell word) leaves
/// the rest of the line looking quoted, so a marker after it is missed
/// rather than mistaken.
fn trailing_comment_at(line: &str, marker: &str, cfg: &CodeLang) -> Option<usize> {
    if marker.is_empty() {
        return None;
    }
    let quotes = cfg.quote_chars();
    let escape = cfg.escape_char();
    let block_open = cfg
        .block_comment
        .as_ref()
        .map(|pair| pair[0].as_str())
        .unwrap_or("");

    let bytes = line.as_bytes();
    let mut in_string: Option<char> = None;
    let mut i = 0;
    let mut seen_code = false;

    while i < bytes.len() {
        let rest = &line[i..];
        let ch = rest.chars().next()?;

        match in_string {
            Some(delim) => {
                if ch == escape {
                    i += ch.len_utf8();
                    if let Some(next) = line[i..].chars().next() {
                        i += next.len_utf8();
                    }
                    continue;
                }
                if ch == delim {
                    in_string = None;
                }
            }
            None => {
                if quotes.contains(&ch) {
                    in_string = Some(ch);
                    seen_code = true;
                } else if !block_open.is_empty() && rest.starts_with(block_open) {
                    // A block comment on a code line is the scanner's blind
                    // spot either way; leave the whole line alone.
                    return None;
                } else if rest.starts_with(marker) {
                    return if seen_code { Some(i) } else { None };
                } else if !ch.is_whitespace() {
                    seen_code = true;
                }
            }
        }
        i += ch.len_utf8();
    }
    None
}

/// Rewrite a line whose comment starts at `at`, keeping the first sentence
/// beside the code and aligning the rest under the marker. Returns `None`
/// when the comment holds a single sentence and the line stands as written.
fn rewrite_trailing(
    line: &str,
    at: usize,
    marker: &str,
    splitter: &dyn SentenceSplitter,
) -> Option<String> {
    let (code, comment) = line.split_at(at);
    let (_, found, rest) = strip_line_comment(comment, marker)?;
    let prose = trim_line_text(rest);
    if prose.is_empty() {
        return None;
    }
    let sentences = splitter.split(prose);
    if sentences.len() < 2 {
        return None;
    }

    let pad: String = code
        .chars()
        .map(|c| if c == '\t' { '\t' } else { ' ' })
        .collect();
    let mut out = String::with_capacity(line.len() + sentences.len() * (pad.len() + 4));
    for (i, sentence) in sentences.iter().enumerate() {
        if i == 0 {
            out.push_str(code);
        } else {
            out.push('\n');
            out.push_str(&pad);
        }
        out.push_str(found);
        out.push(' ');
        out.push_str(sentence);
    }
    Some(out)
}

/// Byte offset of `close` on `line`, skipping matches that sit inside a
/// string. When `close` is itself a quote sequence (`"""`, `'''`), the first
/// match is the closer and quoting does not apply.
///
/// A comment holds prose as often as code, so a quote opens a string only
/// when its partner follows on the line, and the apostrophe in `don't` never
/// does. Reading it as an opener hides the closer and pulls the code below
/// into the comment.
fn find_close(line: &str, close: &str, cfg: &CodeLang) -> Option<usize> {
    if close.is_empty() {
        return None;
    }
    let quotes = cfg.quote_chars();
    if close.chars().all(|c| quotes.contains(&c)) {
        return line.find(close);
    }
    let escape = cfg.escape_char();
    let mut unpaired: Vec<char> = Vec::new();
    let mut prev: Option<char> = None;
    let mut i = 0;
    while let Some(ch) = line[i..].chars().next() {
        let rest = &line[i..];
        if rest.starts_with(close) {
            return Some(i);
        }
        let apostrophe = ch == '\'' && prev.is_some_and(char::is_alphanumeric);
        prev = Some(ch);
        if quotes.contains(&ch) && !apostrophe && !unpaired.contains(&ch) {
            if let Some(len) = quoted_len(rest, ch, escape) {
                i += len;
                continue;
            }
            unpaired.push(ch);
        }
        i += ch.len_utf8();
    }
    None
}

/// Length of the string `text` opens with, both `quote` characters included,
/// or `None` when the string does not end on this line.
fn quoted_len(text: &str, quote: char, escape: char) -> Option<usize> {
    let mut chars = text.char_indices().skip(1);
    while let Some((at, ch)) = chars.next() {
        if ch == escape {
            chars.next();
        } else if ch == quote {
            return Some(at + ch.len_utf8());
        }
    }
    None
}

/// Split a line at the first occurrence of `marker`. Returns
/// `(indent, after_marker)` where `indent` is the leading whitespace
/// preserved verbatim. Returns `None` if `marker` is not the first
/// non-whitespace token.
fn split_at_marker<'a>(line: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let leading = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(leading);
    rest.strip_prefix(marker).map(|after| (indent, after))
}

/// Strip a line-comment prefix from `line` if present. Returns
/// `(indent, marker_as_written, body_after_marker_and_one_optional_space)`.
///
/// The marker returned is the one on the page, not the one in the config: a
/// doc comment repeats or decorates the configured marker (`///`, `//!`,
/// `;;;`, `#:`), and re-emitting such a line under the short form would push
/// the extra characters into the prose.
pub(crate) fn strip_line_comment<'a>(
    line: &'a str,
    marker: &str,
) -> Option<(&'a str, &'a str, &'a str)> {
    let (indent, rest) = line.split_at(line.len() - line.trim_start().len());
    let mut after = rest
        .strip_prefix(marker)?
        .trim_start_matches(marker.chars().next_back()?);
    // `//!` is a marker; `#!` opening the first line of a shell block is
    // a shebang, so only multi-character markers absorb the bang.
    if marker.chars().nth(1).is_some() {
        after = after.strip_prefix('!').unwrap_or(after);
    }
    // One more character that stands alone belongs to the marker as well:
    // `//!<` (Doxygen), `#:` (Sphinx), `#'` (roxygen), `#.` (gettext).
    if let Some(prose) = after.strip_prefix([':', '<', '\'', '.', ',', '|', '~', '^'])
        && prose.chars().next().is_none_or(char::is_whitespace)
    {
        after = prose;
    }
    let found = &rest[..rest.len() - after.len()];

    // Accept (but don't require) a single separating space; further leading
    // whitespace is preserved as part of the prose so quoted code blocks like
    // `//   code` round-trip.
    let after = after.strip_prefix(' ').unwrap_or(after);
    Some((indent, found, after))
}

/// Reflow the block comment that opens `lines[at]`. Returns its text and the
/// index of the line after it, or `None` when no block comment opens there.
///
/// The source bytes come back unchanged when the comment never closes, when
/// code follows the closer, and when every row already holds one sentence.
fn reflow_block_comment(
    body: &str,
    lines: &[Line<'_>],
    at: usize,
    cfg: &CodeLang,
    splitter: &dyn SentenceSplitter,
) -> Option<(String, usize)> {
    let [open, close] = cfg.block_comment.as_ref()?;
    if open.is_empty() || close.is_empty() {
        return None;
    }
    let first = lines[at].text;
    let (indent, after_open) = split_at_marker(first, open)?;
    let mut opened = first.len() - after_open.len();
    let closer = lines[at..].iter().enumerate().find_map(|(n, line)| {
        let from = if n == 0 { opened } else { 0 };
        find_close(&line.text[from..], close, cfg).map(|idx| (at + n, from + idx))
    });
    let Some((last, mut closed)) = closer else {
        return Some((body[lines[at].start..].to_string(), lines.len()));
    };
    let next = last + 1;
    let source = &body[lines[at].start..lines[last].end];
    let close_line = lines[last].text;
    if !close_line[closed + close.len()..].trim().is_empty() {
        return Some((source.to_string(), next));
    }

    // `/**`, `/*!` and `**/` keep the characters that decorate the marker.
    if open.ends_with('*') {
        let limit = if last == at { closed } else { first.len() };
        let rest = &first[opened..limit];
        let stars = rest.len() - rest.trim_start_matches('*').len();
        opened += stars.max(usize::from(rest.starts_with('!')));
    }
    if close.starts_with('*') {
        let from = if last == at { opened } else { 0 };
        closed = from + close_line[from..closed].trim_end_matches('*').len();
    }

    let segments: Vec<&str> = lines[at..next]
        .iter()
        .enumerate()
        .map(|(n, line)| {
            let from = if n == 0 { opened } else { 0 };
            let to = if at + n == last {
                closed
            } else {
                line.text.len()
            };
            &line.text[from..to]
        })
        .collect();
    let gutter = if open.ends_with('*') {
        star_gutter(&segments[1..])
    } else {
        None
    };
    let mut rows: Vec<&str> = Vec::with_capacity(segments.len());
    for (n, segment) in segments.iter().enumerate() {
        let mut row = trim_line_text(segment);
        if n > 0 && gutter.is_some() {
            row = trim_line_text(without_star(row).unwrap_or(row));
        }
        // A marker line holds a row only when text shares it.
        if !row.is_empty() || (n > 0 && at + n < last) {
            rows.push(row);
        }
    }

    let mut planned: Vec<String> = Vec::new();
    for paragraph in
        rows.chunk_by(|above, row| !above.is_empty() && !row.is_empty() && !starts_block(row))
    {
        if paragraph[0].is_empty() {
            planned.push(String::new());
        } else {
            planned.extend(splitter.split(&paragraph.join(" ")));
        }
    }
    let written = rows.iter().filter(|row| !row.is_empty());
    if planned.iter().filter(|row| !row.is_empty()).eq(written) {
        return Some((source.to_string(), next));
    }

    let prefix = match gutter {
        Some(pad) => format!("{pad}* "),
        None => format!("{indent} "),
    };
    let mut out = String::with_capacity(source.len() + planned.len() * (prefix.len() + 1));
    out.push_str(&first[..opened]);
    out.push('\n');
    for row in &planned {
        if row.is_empty() {
            out.push_str(prefix.trim_end());
        } else {
            out.push_str(&prefix);
            out.push_str(row);
        }
        out.push('\n');
    }
    out.push_str(&close_line[..close_line.len() - close_line.trim_start().len()]);
    out.push_str(&close_line[closed..]);
    out.push_str(&body[lines[last].terminator_span().start..lines[last].end]);
    Some((out, next))
}

/// Indent of the `*` column when every row that holds text opens with a star
/// of its own, as in a `/** ... */` documentation comment.
fn star_gutter<'a>(rows: &[&'a str]) -> Option<&'a str> {
    let mut gutter = None;
    for row in rows.iter().filter(|row| !row.trim().is_empty()) {
        let text = row.trim_start();
        without_star(text)?;
        gutter.get_or_insert(&row[..row.len() - text.len()]);
    }
    gutter
}

/// The text behind a star that stands alone. `*important*` is emphasis, not a
/// gutter, and keeps its star.
fn without_star(row: &str) -> Option<&str> {
    row.strip_prefix('*')
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// True when a comment row opens a block of its own: a documentation tag
/// (`@param`, `\param`, `:param x:`) or a list item. Joining it to the row
/// above would move it into the middle of a sentence.
fn starts_block(row: &str) -> bool {
    let marker = row.split_whitespace().next().unwrap_or("");
    row.starts_with(['@', '\\', ':'])
        || matches!(marker, "-" | "*" | "+")
        || marker
            .strip_suffix(['.', ')'])
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// One entry of a code body as the render check compares it.
#[derive(Debug, PartialEq, Eq)]
enum CodeToken<'a> {
    /// A source line the comment pass has to copy.
    Line(&'a str),
    /// A run of line comments under one indent and marker.
    Comment {
        indent: &'a str,
        marker: &'a str,
        words: Vec<&'a str>,
    },
}

/// True when `output` differs from `original` only in where the words of a
/// line comment break. Everything the configured `line_comment` marker does
/// not open is code, whatever character it starts with.
pub(crate) fn only_comment_breaks_moved(original: &str, output: &str, cfg: &CodeLang) -> bool {
    code_tokens(original, cfg) == code_tokens(output, cfg)
}

fn code_tokens<'a>(body: &'a str, cfg: &CodeLang) -> Vec<CodeToken<'a>> {
    let mut tokens: Vec<CodeToken<'a>> = Vec::new();
    let mut frozen = false;
    for line in crate::parser::iter_lines(body) {
        let pragma = check_pragma_for(line.text, cfg);
        if let Some(on) = pragma {
            frozen = !on;
        }
        let comment = cfg
            .line_comment
            .as_deref()
            .filter(|_| !frozen && pragma.is_none())
            .and_then(|marker| strip_line_comment(line.text, marker));
        let Some((indent, marker, text)) = comment else {
            tokens.push(CodeToken::Line(&body[line.start..line.end]));
            continue;
        };
        let mut words: Vec<&str> = text
            .split(is_break_space)
            .filter(|word| !word.is_empty())
            .collect();
        // An empty comment line separates two paragraphs, so it neither
        // continues a run nor lets one continue across it.
        if let Some(CodeToken::Comment {
            indent: run_indent,
            marker: run_marker,
            words: run,
        }) = tokens.last_mut()
            && *run_indent == indent
            && *run_marker == marker
            && !run.is_empty()
            && !words.is_empty()
        {
            run.append(&mut words);
        } else {
            tokens.push(CodeToken::Comment {
                indent,
                marker,
                words,
            });
        }
    }
    tokens
}

/// Pipe `body` through the formatter `argv` via stdin/stdout.
/// Returns the formatter's stdout on success. Returns `Err(message)` on
/// any failure mode (binary missing, non-zero exit, timeout, I/O); the
/// caller is expected to log the message and fall back to the input.
///
/// The formatter has `FORMATTER_TIMEOUT_SECS` to exit and close its output.
pub fn run_formatter(body: &str, argv: &[String]) -> Result<String, String> {
    run_formatter_within(body, argv, Duration::from_secs(FORMATTER_TIMEOUT_SECS))
}

fn run_formatter_within(body: &str, argv: &[String], budget: Duration) -> Result<String, String> {
    let Some((program, args)) = argv.split_first() else {
        return Err("formatter argv is empty".to_string());
    };
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("formatter not found: {program}"));
        }
        Err(e) => return Err(format!("formatter spawn failed: {program}: {e}")),
    };
    let deadline = Instant::now() + budget;

    // Each pipe has its own thread, so a formatter that fills one of them
    // while the others wait cannot stall the deadline below.
    if let Some(mut stdin) = child.stdin.take() {
        let input = body.to_string();
        thread::spawn(move || {
            // A formatter may exit without reading its input. Its status and
            // output decide the result, so a broken pipe here is not one.
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let stdout = child.stdout.take().map(read_in_background);
    let stderr = child.stderr.take().map(read_in_background);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                // The child has not been reaped, so its handle still names
                // this process and no other.
                return Err(match child.kill().and_then(|()| child.wait()) {
                    Ok(_) => format!("formatter {program} timed out after {budget:?}"),
                    Err(e) => format!("formatter {program} timed out and did not stop: {e}"),
                });
            }
            Err(e) => return Err(format!("formatter wait failed: {program}: {e}")),
        }
    };

    if !status.success() {
        let stderr = collect(stderr, deadline).unwrap_or_default();
        return Err(format!(
            "formatter {program} exited non-zero (status {:?}): {}",
            status.code(),
            String::from_utf8_lossy(&stderr).trim()
        ));
    }

    let stdout =
        collect(stdout, deadline).map_err(|e| format!("formatter {program} output: {e}"))?;
    String::from_utf8(stdout)
        .map_err(|e| format!("formatter {program} produced non-UTF-8 output: {e}"))
}

type PipeBytes = mpsc::Receiver<std::io::Result<Vec<u8>>>;

/// Read `pipe` to its end on a thread of its own.
fn read_in_background(mut pipe: impl Read + Send + 'static) -> PipeBytes {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = pipe.read_to_end(&mut bytes).map(|_| bytes);
        // The receiver is gone once the formatter has timed out.
        let _ = tx.send(read);
    });
    rx
}

/// Bytes of a pipe, waiting no longer than `deadline`. A process the
/// formatter left behind can hold the pipe open after the formatter exits.
fn collect(pipe: Option<PipeBytes>, deadline: Instant) -> Result<Vec<u8>, String> {
    let Some(pipe) = pipe else {
        return Ok(Vec::new());
    };
    match pipe.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(read) => read.map_err(|e| e.to_string()),
        Err(_) => Err("still open when the time limit ran out".to_string()),
    }
}

/// Read helper used in tests to capture formatter stdout. Exposed here so
/// the integration tests can share the pattern without re-deriving it.
#[doc(hidden)]
pub fn read_to_string(mut r: impl Read) -> std::io::Result<String> {
    let mut s = String::new();
    r.read_to_string(&mut s)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sentence::unicode::UnicodeSentenceSplitter;

    fn rust_cfg() -> CodeLang {
        CodeLang {
            line_comment: Some("//".to_string()),
            block_comment: Some(["/*".to_string(), "*/".to_string()]),
            ..Default::default()
        }
    }

    #[test]
    fn line_comment_two_sentences_split() {
        let body = "// First sentence. Second sentence.\nfn main() {}\n";
        let out = reflow_comments(body, &rust_cfg(), &UnicodeSentenceSplitter::new());
        assert_eq!(
            out,
            "// First sentence.\n// Second sentence.\nfn main() {}\n"
        );
    }

    #[test]
    fn indented_comment_preserved() {
        let body = "    // First. Second.\n    fn x() {}\n";
        let out = reflow_comments(body, &rust_cfg(), &UnicodeSentenceSplitter::new());
        assert_eq!(out, "    // First.\n    // Second.\n    fn x() {}\n");
    }

    #[test]
    fn non_comment_passes_through() {
        let body = "fn main() { println!(\"hi\"); }\n";
        let out = reflow_comments(body, &rust_cfg(), &UnicodeSentenceSplitter::new());
        assert_eq!(out, body);
    }

    #[test]
    fn block_comment_one_liner_splits() {
        let body = "/* First. Second. */\n";
        let out = reflow_comments(body, &rust_cfg(), &UnicodeSentenceSplitter::new());
        assert_eq!(out, "/*\n First.\n Second.\n*/\n");
    }

    /// Reflow twice and require the second pass to change nothing.
    fn settled(body: &str, cfg: &CodeLang) -> String {
        let splitter = UnicodeSentenceSplitter::new();
        let once = reflow_comments(body, cfg, &splitter);
        assert_eq!(reflow_comments(&once, cfg, &splitter), once);
        once
    }

    fn marker_cfg(marker: &str) -> CodeLang {
        CodeLang {
            line_comment: Some(marker.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn code_that_shares_a_line_with_the_closer_is_kept() {
        for body in [
            "/* keep */ int x = 1;\n",
            "/* */ int x = 1;\n",
            "/* First. Second. */ int x = 1;\n",
            "/*\n keep the note\n*/ int x = 1;\n",
            "/*\n * First. Second.\n */ int x = 1;\n",
        ] {
            assert_eq!(settled(body, &rust_cfg()), body);
        }
    }

    #[test]
    fn block_comment_with_nothing_to_split_is_left_alone() {
        for body in [
            "/**/\n",
            "/* */\n",
            "/* keep */\n",
            "/** One sentence. */\n",
            "/* One.\n   Two. */\n",
            "    /*\n     * One.\n     *\n     * Two.\n     */\n",
        ] {
            assert_eq!(settled(body, &rust_cfg()), body);
        }
    }

    #[test]
    fn documentation_comment_keeps_its_marker_gutter_and_tags() {
        let body = concat!(
            "/**\n",
            " * First. Second.\n",
            " *\n",
            " * @param x the input\n",
            " * @param y the other\n",
            " **/\n",
        );
        let expected = concat!(
            "/**\n",
            " * First.\n",
            " * Second.\n",
            " *\n",
            " * @param x the input\n",
            " * @param y the other\n",
            " **/\n",
        );
        assert_eq!(settled(body, &rust_cfg()), expected);
        assert_eq!(
            settled("/** First. Second. */\n", &rust_cfg()),
            "/**\n First.\n Second.\n*/\n"
        );
    }

    #[test]
    fn star_that_is_not_a_gutter_stays_in_the_comment() {
        let out = settled("/*\nFirst. Second.\n*important*\n*/\n", &rust_cfg());
        assert!(out.contains("*important*"), "{out}");
        let out = settled("/*\n*important*\nFirst. Second.\n*/\n", &rust_cfg());
        assert!(out.contains("*important*"), "{out}");
    }

    #[test]
    fn apostrophe_does_not_hide_the_closer() {
        for body in [
            "/* don't touch */\nint x = 1;\nint y = 2;\n/* another note */\n",
            "/* the 12\" pipe */\nint x = 1;\n/* another note */\n",
        ] {
            assert_eq!(settled(body, &rust_cfg()), body);
        }
    }

    #[test]
    fn unpaired_quotes_do_not_rescan_the_line() {
        let line = format!("/* {} */\n", "'\\".repeat(200_000));
        assert_eq!(find_close(&line, "*/", &rust_cfg()), Some(line.len() - 3));
    }

    #[test]
    fn line_marker_is_compared_by_character() {
        // `é` is U+00E9 and the first byte of `退` is 0xE9.
        assert_eq!(strip_line_comment("é退ABC", "é"), Some(("", "é", "退ABC")));
        // The low byte of `Ł` (U+0141) is `A`.
        assert_eq!(strip_line_comment("ŁABC", "Ł"), Some(("", "Ł", "ABC")));
        assert_eq!(settled("é退ABC\n", &marker_cfg("é")), "é退ABC\n");
        assert_eq!(settled("ŁABC\n", &marker_cfg("Ł")), "ŁABC\n");
        assert_eq!(strip_line_comment("let x = 1;", ""), None);
    }

    #[test]
    fn line_marker_keeps_its_decoration() {
        for (line, marker, found, prose) in [
            ("/// Doc.", "//", "///", "Doc."),
            ("//! Doc.", "//", "//!", "Doc."),
            ("//!< Doc.", "//", "//!<", "Doc."),
            (";;; Doc.", ";", ";;;", "Doc."),
            ("#: Doc.", "#", "#:", "Doc."),
            ("#! /bin/sh", "#", "#", "! /bin/sh"),
            ("//\"Quoted.\"", "//", "//", "\"Quoted.\""),
        ] {
            assert_eq!(strip_line_comment(line, marker), Some(("", found, prose)));
        }
        assert_eq!(
            settled("#: One. Two.\n", &marker_cfg("#")),
            "#: One.\n#: Two.\n"
        );
    }

    #[test]
    fn pragma_behind_a_repeated_or_decorated_marker_freezes() {
        let body = ";;; snapper:off\n;; One. Two.\n;;; snapper:on\n";
        assert_eq!(settled(body, &marker_cfg(";;")), body);
        for marker in ["///", "//!"] {
            let body = format!("{marker} snapper:off\n// One. Two.\n{marker} snapper:on\n");
            assert_eq!(settled(&body, &rust_cfg()), body);
        }
    }

    #[test]
    fn render_check_accepts_moved_comment_breaks_and_nothing_else() {
        let c = rust_cfg();
        let moved = |a: &str, b: &str| only_comment_breaks_moved(a, b, &c);
        assert!(moved(
            "  // One. Two.\nint x;\n",
            "  // One.\n  // Two.\nint x;\n"
        ));
        for (original, output) in [
            ("// One. Two.\n", "// One.\n"),
            ("// One. Two.\n", "// One.\n/// Two.\n"),
            ("// One.\n//\n// Two.\n", "// One. Two.\n"),
            ("#include <a.h>\n", "#include <b.h>\n"),
            ("*ptr = 1;\n", "*ptr = 2;\n"),
            ("* ptr = 1;\nint x;\n", "int x;\n"),
            ("--i;\n", "--j;\n"),
            (";stmt();\n", ";\n"),
            ("/* */ int x = 1;\n", "/*\n*/\n"),
            (
                "// snapper:off\n// One. Two.\n",
                "// snapper:off\n// One.\n// Two.\n",
            ),
        ] {
            assert!(!moved(original, output), "{original:?} -> {output:?}");
        }
        assert!(only_comment_breaks_moved(
            "% One. Two.\nx = 1;\n",
            "% One.\n% Two.\nx = 1;\n",
            &marker_cfg("%")
        ));
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(String::from).to_vec()
    }

    #[test]
    #[cfg(unix)]
    fn formatter_is_stopped_when_its_time_is_up() {
        let start = Instant::now();
        let argv = shell("exec sleep 60");
        let err = run_formatter_within("x\n", &argv, Duration::from_millis(200)).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    #[cfg(unix)]
    fn process_left_behind_by_the_formatter_does_not_hold_the_result() {
        let start = Instant::now();
        let argv = shell("sleep 60 & exit 0");
        let err = run_formatter_within("x\n", &argv, Duration::from_secs(2)).unwrap_err();
        assert!(err.contains("still open"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    #[cfg(unix)]
    fn formatter_output_larger_than_a_pipe_comes_back_whole() {
        let body = "fn x() {}\n".repeat(100_000);
        let out = run_formatter(&body, &["cat".to_string()]).unwrap();
        assert!(out == body, "{} of {} bytes", out.len(), body.len());
    }

    #[test]
    fn pragma_freezes_run() {
        let body = "// snapper:off\n// Long.\n// Off.\n// snapper:on\n// Reflow this. Now.\n";
        let out = reflow_comments(body, &rust_cfg(), &UnicodeSentenceSplitter::new());
        let expected = concat!(
            "// snapper:off\n",
            "// Long.\n",
            "// Off.\n",
            "// snapper:on\n",
            "// Reflow this.\n",
            "// Now.\n",
        );
        assert_eq!(out, expected);
    }
}
