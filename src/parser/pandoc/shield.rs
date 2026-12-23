//! Keep RST comments and snapper pragmas through pandoc write-through.
//!
//! Pandoc's readers delete RST `..` comments and comment-shaped
//! `snapper:off` / `snapper:on` (org `#`, latex `%`, html `<!-- -->`).
//! Replace each span with a unique sentinel paragraph, write, then put
//! the original text back. Off-region bodies travel inside the sentinel
//! so they are not reflowed.
//!
//! Org file keywords (`#+TITLE:`, `#+DATE:`, `#+DESCRIPTION:`, ...) are
//! read into document metadata, which a fragment writer never emits, so
//! each contiguous run of them is shielded the same way. Affiliated
//! keywords (`#+NAME:`, `#+CAPTION:`, `#+ATTR_...:`, `#+RESULTS:`,
//! `#+TBLFM:`) stay in place because they bind to the next element.
//!
//! Include commands (`\\input{...}`, `.. include::`) name another file. The
//! sandbox keeps pandoc from reading it, and pandoc then drops the command.
//! A command that has its line to itself is shielded too.

use std::collections::HashMap;
use std::ops::Range;

use crate::parser::iter_lines;

const SENTINEL_PREFIX: &str = "SNAPPERKEEP";

/// Shielded source plus the map used to restore original text.
#[derive(Debug, Clone)]
pub(crate) struct Shield {
    pub source: String,
    tokens: Vec<(String, String)>,
}

impl Shield {
    /// Identity when the source has nothing the reader would drop.
    pub(crate) fn apply(input: &str, format: &str) -> Self {
        let spans = collect_spans(input, format);
        if spans.is_empty() {
            return Self {
                source: input.to_string(),
                tokens: Vec::new(),
            };
        }
        let mut source = input.to_string();
        let mut tokens = Vec::with_capacity(spans.len());
        for (i, span) in spans.into_iter().enumerate().rev() {
            let raw = &input[span.start..span.end];
            let (orig, ending) = split_line_ending(raw);
            let sentinel = unique_sentinel(input, i, &tokens);
            let repl = format!("{sentinel}{ending}");
            source.replace_range(span.start..span.end, &repl);
            tokens.push((sentinel, orig.to_string()));
        }
        tokens.reverse();
        Self { source, tokens }
    }

    /// Put the original lines back.
    ///
    /// A sentinel that touched a paragraph is a word of it for pandoc, and the
    /// reflow may leave it in the middle of a line. A comment or a keyword
    /// means nothing there, so what is around it goes to other lines.
    pub(crate) fn restore(&self, written: &str) -> String {
        let mut out = written.to_string();
        for (sentinel, original) in &self.tokens {
            let Some(at) = out.find(sentinel.as_str()) else {
                continue;
            };
            let line = out[..at].rfind('\n').map_or(0, |newline| newline + 1);
            let before = &out[line..at];
            let indent = &before[..before.len() - before.trim_start().len()];
            let rest = &out[at + sentinel.len()..];
            let after = rest.split('\n').next().unwrap_or_default();

            let mut text = String::new();
            let head = if before.trim().is_empty() {
                &out[..at]
            } else {
                text.push('\n');
                out[..at].trim_end_matches([' ', '\t'])
            };
            text.push_str(original);
            let tail = if after.trim().is_empty() {
                rest
            } else {
                text.push('\n');
                text.push_str(indent);
                rest.trim_start_matches([' ', '\t'])
            };
            out = format!("{head}{text}{tail}");
        }
        out
    }
}

pub(crate) fn is_rst_pandoc_format(format: &str) -> bool {
    let base = format.split(['+', '-']).next().unwrap_or(format);
    matches!(base, "rst" | "rest")
}

pub(crate) fn is_org_pandoc_format(format: &str) -> bool {
    format.split(['+', '-']).next().unwrap_or(format) == "org"
}

/// An org file keyword line: `#+KEY:` or `#+KEY: value`, not a block
/// delimiter and not an affiliated keyword that binds to the next element.
fn is_org_file_keyword(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("#+") else {
        return false;
    };
    let Some((key, _)) = rest.split_once(':') else {
        return false;
    };
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return false;
    }
    let key = key.to_ascii_lowercase();
    !(key.starts_with("attr_")
        || matches!(
            key.as_str(),
            "name" | "caption" | "results" | "tblfm" | "header" | "plot" | "label"
        ))
}

/// Each contiguous run of org file keyword lines outside code blocks.
fn org_keyword_spans(input: &str) -> Vec<Range<usize>> {
    let lines = iter_lines(input);
    let mut spans = Vec::new();
    let mut run: Option<Range<usize>> = None;
    let mut code = CodeState::default();
    for line in &lines {
        if !code.read(line.text) && is_org_file_keyword(line.text) {
            match &mut run {
                Some(r) => r.end = line.end,
                None => run = Some(line.start..line.end),
            }
        } else if let Some(r) = run.take() {
            spans.push(r);
        }
    }
    spans.extend(run);
    spans
}

/// The first org file keyword of `input` that `output` does not have on its
/// own line. A missing sentinel leaves the keyword out, and the words of the
/// keyword somewhere in the prose do not stand in for that line.
pub(crate) fn missing_org_keyword<'a>(input: &'a str, output: &str) -> Option<&'a str> {
    let mut kept: HashMap<&str, usize> = HashMap::new();
    for line in output.lines() {
        *kept.entry(line.trim()).or_default() += 1;
    }
    for span in org_keyword_spans(input) {
        for line in input[span].lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || !is_org_file_keyword(trimmed) {
                continue;
            }
            match kept.get_mut(trimmed) {
                Some(left) if *left > 0 => *left -= 1,
                _ => return Some(trimmed),
            }
        }
    }
    None
}

/// `s` without its last line ending, and that ending as it is.
fn split_line_ending(s: &str) -> (&str, &str) {
    let body = s.strip_suffix('\n').unwrap_or(s);
    let body = body.strip_suffix('\r').unwrap_or(body);
    s.split_at(body.len())
}

fn unique_sentinel(input: &str, index: usize, existing: &[(String, String)]) -> String {
    for nonce in 0u32.. {
        let candidate = format!("{SENTINEL_PREFIX}{index:04}N{nonce:08x}");
        if input.contains(&candidate) {
            continue;
        }
        if existing.iter().any(|(s, _)| s == &candidate) {
            continue;
        }
        return candidate;
    }
    unreachable!("u32 nonce space exhausted");
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn collect_spans(input: &str, format: &str) -> Vec<Range<usize>> {
    let mut spans = pragma_spans(input);
    if is_org_pandoc_format(format) {
        for span in org_keyword_spans(input) {
            if !spans.iter().any(|p| overlaps(p, &span)) {
                spans.push(span);
            }
        }
    }
    if is_rst_pandoc_format(format) {
        for span in rst_comment_spans(input) {
            if !spans.iter().any(|p| overlaps(p, &span)) {
                spans.push(span);
            }
        }
    }
    for span in include_spans(input, format) {
        if !spans.iter().any(|p| overlaps(p, &span)) {
            spans.push(span);
        }
    }
    spans.sort_by_key(|s| s.start);
    spans
}

/// LaTeX commands that put another file into the document.
const LATEX_INCLUDES: &[&str] = &[
    "\\input",
    "\\include",
    "\\subfile",
    "\\lstinputlisting",
    "\\inputminted",
    "\\verbatiminput",
];

fn is_latex_pandoc_format(format: &str) -> bool {
    let base = format.split(['+', '-']).next().unwrap_or(format);
    matches!(base, "latex" | "tex" | "ltx" | "sty" | "cls")
}

/// The include command at the start of `text`, without its arguments.
fn latex_include(text: &str) -> Option<&'static str> {
    LATEX_INCLUDES
        .iter()
        .find(|command| {
            text.strip_prefix(**command)
                .is_some_and(|rest| rest.starts_with(['{', '[']))
        })
        .copied()
}

/// `text` is an include command with its arguments and nothing else.
fn is_latex_include_line(text: &str) -> bool {
    let Some(command) = latex_include(text.trim_start()) else {
        return false;
    };
    let mut rest = text.trim()[command.len()..].trim_start();
    while let Some(close) = match rest.as_bytes().first() {
        Some(b'{') => Some('}'),
        Some(b'[') => Some(']'),
        _ => None,
    } {
        let Some(end) = rest.find(close) else {
            return false;
        };
        rest = rest[end + 1..].trim_start();
    }
    rest.is_empty()
}

fn is_rst_include(text: &str) -> bool {
    text.trim_start()
        .strip_prefix("..")
        .is_some_and(|rest| rest.starts_with(' ') && rest.trim_start().starts_with("include::"))
}

/// Include commands that `input` has and that pandoc cannot follow in its
/// sandbox, one entry for each, arguments included. The output has to have
/// those same commands. A `.. include::` in the middle of a line counts too.
pub(crate) fn includes(input: &str, format: &str) -> Vec<String> {
    if is_rst_pandoc_format(format) {
        return input.lines().flat_map(rst_includes_in_line).collect();
    }
    if !is_latex_pandoc_format(format) {
        return Vec::new();
    }
    input
        .lines()
        .flat_map(|line| latex_include_commands(without_latex_comment(line)))
        .collect()
}

/// The command name of `command`, for the error that names what was lost.
pub(crate) fn include_kind(command: &str) -> &str {
    latex_include(command).unwrap_or(".. include::")
}

fn rst_includes_in_line(line: &str) -> Vec<String> {
    if is_rst_include(line) {
        return vec![line.trim().to_string()];
    }
    let marker = ".. include::";
    let mut found = Vec::new();
    let mut search = line;
    while let Some(at) = search.find(marker) {
        let tail = &search[at..];
        let after = &tail[marker.len()..];
        let path = after.trim_start();
        let skipped = after.len() - path.len();
        let path_len = path.find(char::is_whitespace).unwrap_or(path.len());
        let end = marker.len() + skipped + path_len;
        found.push(tail[..end].trim_end().to_string());
        search = &tail[end..];
    }
    found
}

fn latex_include_commands(line: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find('\\') {
        let from = &rest[at..];
        if let Some(command) = latex_include(from)
            && let Some(end) = end_of_latex_include(from, command)
        {
            commands.push(from[..end].to_string());
            rest = &from[end..];
            continue;
        }
        if from.len() == 1 {
            break;
        }
        rest = &from[1..];
    }
    commands
}

/// Byte length of `text` through the last argument of `command`.
///
/// Space after an argument is not part of the command. An empty tail ends it.
fn end_of_latex_include(text: &str, command: &str) -> Option<usize> {
    let mut offset = command.len();
    let mut end = None;
    loop {
        let rest = text.get(offset..).unwrap_or("");
        let close = match rest.as_bytes().first() {
            Some(b'{') => '}',
            Some(b'[') => ']',
            _ => break,
        };
        let close_at = rest.find(close)?;
        offset += close_at + 1;
        end = Some(offset);
        let rest = text.get(offset..).unwrap_or("");
        let trimmed = rest.trim_start();
        offset += rest.len() - trimmed.len();
    }
    end
}

fn without_latex_comment(line: &str) -> &str {
    let mut escaped = false;
    for (at, byte) in line.bytes().enumerate() {
        match byte {
            b'%' if !escaped => return &line[..at],
            b'\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    line
}

fn include_spans(input: &str, format: &str) -> Vec<Range<usize>> {
    let is_include: fn(&str) -> bool = if is_latex_pandoc_format(format) {
        is_latex_include_line
    } else if is_rst_pandoc_format(format) {
        is_rst_include
    } else {
        return Vec::new();
    };
    block_spans(input, is_include, is_rst_pandoc_format(format))
}

/// File-level `snapper:off` … `snapper:on` (or off-to-EOF). Skips fenced
/// / verbatim / org-src bodies so in-code markers stay in the block.
fn pragma_spans(input: &str) -> Vec<Range<usize>> {
    let lines = iter_lines(input);
    let mut spans = Vec::new();
    let mut off_start: Option<usize> = None;
    let mut code = CodeState::default();

    for line in &lines {
        if code.read(line.text) {
            continue;
        }
        match crate::parser::check_pragma(line.text) {
            Some(false) => {
                if off_start.is_none() {
                    off_start = Some(line.start);
                }
            }
            Some(true) => {
                let start = off_start.take().unwrap_or(line.start);
                spans.push(start..line.end);
            }
            None => {}
        }
    }
    if let Some(start) = off_start {
        spans.push(start..input.len());
    }
    spans
}

fn rst_comment_spans(input: &str) -> Vec<Range<usize>> {
    block_spans(
        input,
        |text| crate::parser::rst::is_rst_dropped_comment_opener(text.trim_start()),
        true,
    )
}

/// Lines outside code that `opens` accepts. `with_body` takes the blank and
/// deeper indented lines after each of them along.
fn block_spans(input: &str, opens: impl Fn(&str) -> bool, with_body: bool) -> Vec<Range<usize>> {
    let lines = iter_lines(input);
    let mut spans = Vec::new();
    let mut i = 0;
    let mut code = CodeState::default();

    while i < lines.len() {
        let line = lines[i];
        let in_code = code.read(line.text);
        i += 1;
        if in_code || !opens(line.text) {
            continue;
        }
        let mut end = line.end;
        let leading = line.text.len() - line.text.trim_start().len();
        while with_body && i < lines.len() {
            let body = lines[i].text;
            let lead = body.len() - body.trim_start().len();
            if !body.trim().is_empty() && lead <= leading {
                break;
            }
            end = lines[i].end;
            i += 1;
        }
        spans.push(line.start..end);
    }
    spans
}

/// Which code block the lines read so far have left open.
#[derive(Default)]
struct CodeState {
    open: Option<OpenCode>,
    /// Content columns of the Markdown list items around the current line.
    items: Vec<usize>,
}

enum OpenCode {
    /// Closed by a run of `mark` that is at least `len` long, or by the end
    /// of the list item whose content starts at `item`.
    Fence { mark: u8, len: usize, item: usize },
    /// Closed by a line that starts with this text.
    Block(String),
    /// Goes on as long as lines are indented deeper than this column.
    Indented(usize),
}

/// LaTeX environments whose body is not markup. Compared in lower case.
const CODE_ENVS: &[&str] = &[
    "verbatim",
    "verbatim*",
    "bverbatim",
    "lstlisting",
    "lstlisting*",
    "minted",
    "minted*",
    "alltt",
    "luacode",
    "luacode*",
];

const ORG_CODE_BLOCKS: &[&str] = &["src", "example", "export"];

impl CodeState {
    /// Read the next line. True when it is code, or opens or closes it.
    fn read(&mut self, text: &str) -> bool {
        let trimmed = text.trim_start();
        let column = column_of(text, trimmed);
        match &self.open {
            Some(OpenCode::Fence { mark, len, item }) => {
                if !trimmed.is_empty() && column < *item {
                    self.open = None;
                } else {
                    let run = run_length(trimmed, *mark);
                    if column < item + 4 && run >= *len && trimmed[run..].trim().is_empty() {
                        self.open = None;
                    }
                    return true;
                }
            }
            Some(OpenCode::Block(closer)) => {
                if starts_with_ignoring_case(trimmed, closer) {
                    self.open = None;
                }
                return true;
            }
            Some(OpenCode::Indented(parent)) => {
                if trimmed.is_empty() || column > *parent {
                    return true;
                }
                self.open = None;
            }
            None => {}
        }
        if trimmed.is_empty() {
            return false;
        }
        while self.items.last().is_some_and(|item| column < *item) {
            self.items.pop();
        }
        let (rest, column) = self.enter_items(trimmed, column);
        let item = self.items.last().copied().unwrap_or(0);
        if column < item + 4
            && let Some((mark, len)) = fence_opener(rest)
        {
            self.open = Some(OpenCode::Fence { mark, len, item });
            return true;
        }
        if let Some(closer) = block_closer(trimmed) {
            if !trimmed.to_ascii_lowercase().contains(&closer) {
                self.open = Some(OpenCode::Block(closer));
            }
            return true;
        }
        if [".. code-block::", ".. sourcecode::", ".. code::"]
            .iter()
            .any(|opener| starts_with_ignoring_case(trimmed, opener))
        {
            self.open = Some(OpenCode::Indented(column_of(text, trimmed)));
            return true;
        }
        false
    }

    /// Step over list markers at the start of a line and note where the text
    /// of each item begins. Returns the text after them and its column.
    fn enter_items<'a>(&mut self, mut rest: &'a str, mut column: usize) -> (&'a str, usize) {
        while let Some(marker) = list_marker_len(rest) {
            let after = &rest[marker..];
            let content = after.trim_start_matches([' ', '\t']);
            let blanks = column_of(after, content);
            // Five blanks or more start indented code one column in.
            let step = if content.is_empty() || blanks > 4 {
                marker + 1
            } else {
                marker + blanks
            };
            self.items.push(column + step);
            if content.is_empty() || blanks > 4 {
                return ("", column + step);
            }
            column += step;
            rest = content;
        }
        (rest, column)
    }
}

/// Column where `rest`, a suffix of `text`, begins. A tab goes to the next
/// multiple of four.
fn column_of(text: &str, rest: &str) -> usize {
    text[..text.len() - rest.len()]
        .chars()
        .fold(0, |column, c| match c {
            '\t' => column + 4 - column % 4,
            _ => column + 1,
        })
}

fn run_length(text: &str, mark: u8) -> usize {
    text.bytes().take_while(|byte| *byte == mark).count()
}

fn fence_opener(text: &str) -> Option<(u8, usize)> {
    let mark = *text.as_bytes().first()?;
    let len = run_length(text, mark);
    // Backticks later in the line make it a code span, not a fence.
    let is_fence = match mark {
        b'`' => len >= 3 && !text[len..].contains('`'),
        b'~' => len >= 3,
        _ => false,
    };
    is_fence.then_some((mark, len))
}

/// Bytes of a `-`, `*`, `+`, `1.` or `1)` that a blank or the line end follows.
fn list_marker_len(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let mark = *text.as_bytes().get(digits)?;
    let is_marker = match digits {
        0 => matches!(mark, b'-' | b'*' | b'+'),
        1..=9 => matches!(mark, b'.' | b')'),
        _ => false,
    };
    let after = text.as_bytes().get(digits + 1);
    (is_marker && after.is_none_or(|byte| matches!(byte, b' ' | b'\t'))).then_some(digits + 1)
}

/// What closes the org block or LaTeX environment that `text` opens.
fn block_closer(text: &str) -> Option<String> {
    let org = ORG_CODE_BLOCKS
        .iter()
        .find(|name| starts_with_ignoring_case(text, &format!("#+begin_{name}")))
        .map(|name| format!("#+end_{name}"));
    org.or_else(|| {
        CODE_ENVS
            .iter()
            .find(|name| starts_with_ignoring_case(text, &format!("\\begin{{{name}}}")))
            .map(|name| format!("\\end{{{name}}}"))
    })
}

fn starts_with_ignoring_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    #[test]
    fn org_file_keywords_are_one_span_per_run() {
        let src = "#+TITLE: t\n#+DATE: d\n\n* A\n\n#+NAME: tbl\n| a |\n#+begin_src sh\n#+TITLE: in code\n#+end_src\n#+STATUS: s\n";
        let spans = org_keyword_spans(src);
        let texts: Vec<&str> = spans.iter().map(|r| &src[r.clone()]).collect();
        assert_eq!(texts, vec!["#+TITLE: t\n#+DATE: d\n", "#+STATUS: s\n"]);
    }

    use super::*;

    #[test]
    fn identity_when_nothing_to_shield() {
        let s = Shield::apply("Hello world.\n", "rst");
        assert_eq!(s.source, "Hello world.\n");
        assert!(s.tokens.is_empty());
        assert_eq!(s.restore("Hello world.\n"), "Hello world.\n");
    }

    #[test]
    fn rst_comment_span_covers_bare_dotdot_body() {
        let input = "Hello.\n\n..\n   Secret.\n\nBye.\n";
        let spans = rst_comment_spans(input);
        assert_eq!(spans.len(), 1);
        assert!(input[spans[0].clone()].contains(".."));
        assert!(input[spans[0].clone()].contains("Secret."));
        assert!(!input[spans[0].clone()].contains("Bye."));
    }

    #[test]
    fn includes_are_shielded_and_come_back() {
        for (format, input, name) in [
            ("latex", "A.\n\n\\include{chap}\n\nB.\n", "chap"),
            ("latex", "  \\lstinputlisting[language=C]{x.c}\n", "x.c"),
            (
                "rst",
                "A.\n\n.. include:: a.rst\n   :start-line: 2\n\nB.\n",
                "a.rst",
            ),
        ] {
            let shield = Shield::apply(input, format);
            assert!(!shield.source.contains(name), "{:?}", shield.source);
            assert_eq!(shield.restore(&shield.source), input);
        }
        let code = "\\begin{verbatim}\n\\input{chap}\n\\end{verbatim}\n";
        assert_eq!(Shield::apply(code, "latex").source, code);
    }

    #[test]
    fn includes_skip_comments_and_longer_names() {
        let input = "See \\input{a} \\inputenc{x} \\% \\include{b} % \\input{old}\n";
        assert_eq!(includes(input, "latex"), ["\\input{a}", "\\include{b}"]);
        assert_eq!(includes(input, "markdown"), Vec::<String>::new());
    }

    #[test]
    fn rst_recognized_comment_is_a_span() {
        let input = ".. This is a comment.\n";
        let spans = rst_comment_spans(input);
        assert_eq!(spans.len(), 1);
        assert!(input[spans[0].clone()].contains("This is a comment."));
    }

    #[test]
    fn rst_targets_and_directives_are_not_comment_spans() {
        assert!(rst_comment_spans(".. _label:\n").is_empty());
        assert!(rst_comment_spans(".. note::\n   Body.\n").is_empty());
        assert!(rst_comment_spans(".. [1] cite\n").is_empty());
    }

    #[test]
    fn pragma_span_covers_off_region() {
        let input =
            "Hello.\n<!-- snapper:off -->\nKeep this. Exactly here.\n<!-- snapper:on -->\nAfter.\n";
        let spans = pragma_spans(input);
        assert_eq!(spans.len(), 1);
        let chunk = &input[spans[0].clone()];
        assert!(chunk.contains("<!-- snapper:off -->"));
        assert!(chunk.contains("Keep this. Exactly here."));
        assert!(chunk.contains("<!-- snapper:on -->"));
        assert!(!chunk.contains("After."));
    }

    #[test]
    fn pragma_inside_starred_verbatim_is_ignored() {
        for env in ["verbatim*", "lstlisting*", "minted*"] {
            let input =
                format!("\\begin{{{env}}}\nsnapper:off\nSee Dr. Smith. He left.\n\\end{{{env}}}\n");
            assert!(
                pragma_spans(&input).is_empty(),
                "{env} must hide an interior pragma, got spans in {input:?}"
            );
        }
    }

    #[test]
    fn pragma_inside_alltt_bverbatim_and_luacode_is_ignored() {
        for env in ["alltt", "BVerbatim", "luacode", "luacode*"] {
            let input =
                format!("\\begin{{{env}}}\nsnapper:off\nSee Dr. Smith. He left.\n\\end{{{env}}}\n");
            assert!(
                pragma_spans(&input).is_empty(),
                "{env} must hide an interior pragma, got spans in {input:?}"
            );
        }
    }

    #[test]
    fn pragma_inside_markdown_fence_is_ignored() {
        let input = "```\n<!-- snapper:off -->\ncode\n<!-- snapper:on -->\n```\n";
        assert!(pragma_spans(input).is_empty());
    }

    /// A fence ends at a run of its own mark that is as long as the opener,
    /// has nothing after it, and is not indented like code. After a wrong end
    /// the real one opens a fence, and the pragma below it is taken for code.
    #[test]
    fn a_pragma_after_a_fence_is_found() {
        let pragma = "<!-- snapper:off -->\nKeep. This.\n<!-- snapper:on -->\n";
        for code in [
            "````\n```\n````\n",
            "~~~~ md\n~~~\n~~~~\n",
            "```\n    ```\n```\n",
            "```\n```python\n```\n",
            "```\n~~~\n```\n",
            "- item\n\n      ```\n\ntext\n",
            "    ```\n\ntext\n",
            "```a``` is a span\n",
            "- item\n  ```\n  code\n\n",
            "1. item\n\n   ```\n   ```\n",
            "- ```\n  <!-- snapper:off -->\n  ```\n",
            "\\begin{verbatim}x\\end{verbatim}\n",
            "\\begin{lstlisting}\n\\end{verbatim}\n\\end{lstlisting}\n",
        ] {
            let input = format!("{code}{pragma}");
            let spans = pragma_spans(&input);
            assert_eq!(spans.len(), 1, "{input:?}");
            assert_eq!(&input[spans[0].clone()], pragma, "{input:?}");
        }
    }

    #[test]
    fn a_pragma_in_code_is_code() {
        for input in [
            "````\n```\n<!-- snapper:off -->\n````\n",
            "- item\n\n  ```\n  <!-- snapper:off -->\n  ```\n",
            "- a\n  - b\n\n    ~~~\n    <!-- snapper:off -->\n    ~~~\n",
            "```\n    ```\n<!-- snapper:off -->\n```\n",
            ".. code-block:: html\n\n  <!-- snapper:off -->\n",
        ] {
            assert!(pragma_spans(input).is_empty(), "{input:?}");
        }
    }

    #[test]
    fn a_shielded_span_keeps_its_line_endings() {
        for (input, format) in [
            (
                "A.\r\n<!-- snapper:off -->\r\nB. C.\r\n<!-- snapper:on -->\r\nD.\r\n",
                "gfm",
            ),
            ("#+TITLE: t\r\n\r\nText.\r\n", "org"),
            ("A.\r\n\r\n.. note to self\r\n\r\nB.\r\n", "rst"),
        ] {
            let shield = Shield::apply(input, format);
            assert!(!shield.tokens.is_empty(), "{input:?}");
            assert_eq!(shield.restore(&shield.source), input);
        }
    }

    #[test]
    fn shield_restore_roundtrip_rst_comments() {
        let input =
            "Hello world. Second.\n\n..\n   This comment must not vanish.\n\n.. recognized.\n";
        let s = Shield::apply(input, "rst");
        assert!(s.source.contains(SENTINEL_PREFIX));
        assert!(!s.source.contains("This comment must not vanish."));
        assert_eq!(s.restore(&s.source), input);
    }

    #[test]
    fn shield_restore_roundtrip_markdown_pragma() {
        let input =
            "Hello.\n<!-- snapper:off -->\nKeep this. Exactly here.\n<!-- snapper:on -->\nAfter.\n";
        let s = Shield::apply(input, "markdown");
        assert!(s.source.contains(SENTINEL_PREFIX));
        assert!(!s.source.contains("snapper:off"));
        assert_eq!(s.restore(&s.source), input);
    }

    #[test]
    fn a_shielded_line_comes_back_as_a_line() {
        let input = "One.\n# snapper:off\nKeep. This.\n# snapper:on\nTwo.\n";
        let shield = Shield::apply(input, "org");
        let written = shield.source.replace('\n', " ").trim_end().to_string() + "\n";
        assert_eq!(shield.restore(&written), input);
        let written = format!("  - One. {} Two.\n", shield.tokens[0].0);
        assert_eq!(
            shield.restore(&written),
            "  - One.\n# snapper:off\nKeep. This.\n# snapper:on\n  Two.\n"
        );
    }

    #[test]
    fn restore_from_written_paragraph() {
        let input = ".. Secret payload.\n";
        let s = Shield::apply(input, "rst");
        let written = format!("Intro.\n{}\nOutro.\n", s.tokens[0].0);
        let out = s.restore(&written);
        assert!(out.contains(".. Secret payload."));
        assert!(!out.contains(SENTINEL_PREFIX));
    }
}
