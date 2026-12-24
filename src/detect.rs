//! Score a document's format from its text.
//!
//! [`Format::detect`] uses a recognized path extension first. This module
//! handles the content-only case: every line of the document, with no
//! 20-line cap, and never a line inside a backtick fence that actually closes.
//! A `~~~` line is not a fence. In Typst `~` is a non-breaking space, so a
//! `#set` between two `~~~` lines still scores.
//!
//! A line counts only when it has the shape of a statement Typst 0.15.1
//! accepts. The compiler rejects `#show: h` and `math.foo`, which its syntax
//! tree still accepts, so those stay plaintext. What stands inside a balanced
//! code group is not checked. A bare show body is a name
//! Typst 0.15.1 compiles there (`#show heading: strong`, not
//! `#show heading: h`). A show-all body is a content callable
//! (`#show: strong`) or a set rule. `#let x` without a value compiles, but it
//! is too close to a hashtag to count.
//!
//! One scan tracks strings, line comments, nested block comments, raw spans,
//! and a stack of groups. `(` `[` `{` each close on their own closer. A
//! mismatched closer in code ends that statement, so a later statement can
//! still score. A content block `[...]` is markup: `)` and `}` are text, `"`
//! is a quotation mark, `\` keeps the next character from meaning anything,
//! `$...$` is math, where brackets need not match, and `#` goes back to code.
//! Delimiters and `#` count outside strings and comments.
//! An open group or an unclosed string keeps every following line inside
//! that span, so a later `#set` under `#let x = "hello (` is not its own
//! signal. An unclosed block comment keeps those lines as well, and the
//! opening statement still counts when the expression in front of the
//! comment is already complete. A finished right-hand side may use
//! Typst's operators (`1 + 2`, `not false`). `#show notes: bring the
//! figures.` and `#show: tonight` do not score. Neither does an expression
//! that is nested deeper than Typst allows.

use std::sync::LazyLock;

use regex::Regex;

use crate::format::Format;
use crate::pattern::literal;

/// Global element functions Typst 0.15.1 accepts as a show selector.
///
/// `counter-display` and math-only names such as `equation` are not in the
/// global scope. `h` and `v` are.
const GLOBAL_SELECTORS: &[&str] = &[
    "align",
    "bibliography",
    "block",
    "box",
    "circle",
    "cite",
    "colbreak",
    "columns",
    "curve",
    "divider",
    "document",
    "ellipse",
    "emph",
    "enum",
    "figure",
    "footnote",
    "grid",
    "h",
    "heading",
    "hide",
    "highlight",
    "image",
    "line",
    "linebreak",
    "link",
    "list",
    "metadata",
    "move",
    "outline",
    "overline",
    "pad",
    "page",
    "pagebreak",
    "par",
    "parbreak",
    "place",
    "polygon",
    "quote",
    "raw",
    "rect",
    "ref",
    "repeat",
    "rotate",
    "scale",
    "skew",
    "smallcaps",
    "smartquote",
    "square",
    "stack",
    "strike",
    "strong",
    "sub",
    "super",
    "table",
    "terms",
    "text",
    "title",
    "underline",
    "v",
];

/// Bare names that compile as a show-all rule (`#show: strong`).
///
/// Spacing and constructors such as `h`, `v`, `line`, and `bibliography`
/// are elements, but Typst 0.15.1 rejects them as a show-all body.
const SHOW_ALL: &[&str] = &[
    "align",
    "block",
    "box",
    "circle",
    "columns",
    "ellipse",
    "emph",
    "enum",
    "figure",
    "footnote",
    "grid",
    "heading",
    "hide",
    "highlight",
    "list",
    "lower",
    "metadata",
    "move",
    "overline",
    "pad",
    "page",
    "par",
    "place",
    "quote",
    "rect",
    "repeat",
    "rotate",
    "scale",
    "skew",
    "smallcaps",
    "square",
    "stack",
    "strike",
    "strong",
    "sub",
    "super",
    "table",
    "text",
    "title",
    "underline",
    "upper",
];

/// Bare names that compile as `#show heading: <name>` when a heading exists.
///
/// `heading` itself is a show-all callable, and applying it to `heading`
/// exceeds the show-rule depth. `h` and `line` are selectors, not bodies.
const SELECTOR_BODIES: &[&str] = &[
    "align",
    "block",
    "box",
    "circle",
    "columns",
    "ellipse",
    "emph",
    "enum",
    "figure",
    "footnote",
    "grid",
    "hide",
    "highlight",
    "list",
    "lower",
    "metadata",
    "move",
    "overline",
    "pad",
    "page",
    "par",
    "place",
    "quote",
    "rect",
    "repeat",
    "rotate",
    "scale",
    "skew",
    "smallcaps",
    "square",
    "stack",
    "strike",
    "strong",
    "sub",
    "super",
    "table",
    "text",
    "title",
    "underline",
    "upper",
];

/// Elements of the `math` module. `math.foo` and `math.abs` are not selectors.
const MATH_SELECTORS: &[&str] = &[
    "accent",
    "attach",
    "binom",
    "cancel",
    "cases",
    "class",
    "equation",
    "frac",
    "limits",
    "lr",
    "mat",
    "mid",
    "op",
    "overbrace",
    "overbracket",
    "overline",
    "overparen",
    "overshell",
    "primes",
    "root",
    "scripts",
    "stretch",
    "text",
    "underbrace",
    "underbracket",
    "underline",
    "underparen",
    "undershell",
    "vec",
];

/// Modules of the standard library. `#import notes: later` is prose.
const MODULES: &[&str] = &["calc", "emoji", "html", "math", "pdf", "std", "sym", "sys"];

/// Typst 0.15.1 reports "maximum parsing depth exceeded" beyond this.
const MAX_EXPR_DEPTH: usize = 253;

/// Open groups the scan keeps apart. Typst has no such limit for `[`, but each
/// opened fence copies the stack, and a document never comes close.
const MAX_GROUPS: usize = 1024;

/// Elements of the `pdf` module. `calc`, `html`, and `sys` export none.
const PDF_SELECTORS: &[&str] = &["artifact", "attach"];

pub(crate) fn score_text(text: &str) -> Format {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut scorer = Scorer {
        text,
        document_latex: false,
        latex_class: false,
        embedded_latex: false,
        org_line: false,
        org_body: false,
        org_structure: false,
        org_headline_para: false,
        org_citation: false,
        title_line: false,
        star_state: StarState::Idle,
        markdown_heading: false,
        pandoc_citation: false,
        saw_list: false,
        rst: false,
        typst: false,
        typst_stop: false,
        active: None,
        fence: None,
        gaps: Vec::new(),
    };
    let bytes = text.as_bytes();
    let mut offset = 0;
    for line in text.lines() {
        let start = offset;
        let end = start + line.len();
        debug_assert_eq!(&text[start..end], line);
        offset = end;
        if offset < bytes.len() && bytes[offset] == b'\r' {
            offset += 1;
        }
        if offset < bytes.len() && bytes[offset] == b'\n' {
            offset += 1;
        }
        scorer.observe(line, start, end, offset);
    }
    scorer.finish()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StarState {
    Idle,
    /// A single-star `* Title` line waiting to see whether prose or a list follows.
    PendingHeadline,
    /// Consecutive star-list items or an indented continuation of a star item.
    StarList,
}

struct Scorer<'a> {
    text: &'a str,
    /// `\documentclass` or `\begin{`. These name a LaTeX document, so they
    /// win over a heading in the same buffer.
    document_latex: bool,
    /// `\documentclass` alone. Org renders a bare `\begin{equation}`, so
    /// only the class line wins over Org structure.
    latex_class: bool,
    /// `\section`, `\cite`, and the other commands that also appear inside
    /// an Org note or a Markdown file.
    embedded_latex: bool,
    org_line: bool,
    org_body: bool,
    /// Unambiguous Org structure: a keyword, a TODO headline, or a level-2+
    /// headline.
    org_structure: bool,
    /// A single-star `* Title` line followed by a prose paragraph, with or
    /// without a blank line between the two. A list of one item looks the same.
    /// Taking it for a headline keeps the line as it is.
    org_headline_para: bool,
    /// `[cite:@key]`. Other formats mention it too, so a heading, a LaTeX
    /// document and a Typst statement come first.
    org_citation: bool,
    /// The previous line is text that an underline can turn into a title.
    title_line: bool,
    star_state: StarState,
    markdown_heading: bool,
    pandoc_citation: bool,
    saw_list: bool,
    rst: bool,
    typst: bool,
    typst_stop: bool,
    active: Option<Active>,
    fence: Option<Fence>,
    gaps: Vec<(usize, usize)>,
}

/// Marks that a line holds. A line without the mark of a construct cannot
/// hold that construct, so only the lines that have it are searched.
#[derive(Clone, Copy, Default)]
struct Held {
    slash: bool,
    hash: bool,
    dot: bool,
    colon: bool,
    bracket: bool,
    at: bool,
}

#[cfg(test)]
thread_local! {
    static DETECT_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bytes the detector looked at since the last take.
///
/// A line is counted once, and a code scan counts the bytes it steps
/// over. Test builds only, so a quadratic rescan shows up as more than
/// twice the work for twice the input.
fn note_detect_bytes(n: usize) {
    #[cfg(test)]
    DETECT_BYTES.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
    #[cfg(not(test))]
    {
        let _ = n;
    }
}

#[cfg(test)]
fn take_detect_bytes() -> u64 {
    DETECT_BYTES.with(|cell| cell.replace(0))
}

impl Held {
    fn of(line: &str) -> Self {
        let mut held = Self::default();
        for &byte in line.as_bytes() {
            note_detect_bytes(1);
            match byte {
                b'\\' => held.slash = true,
                b'#' => held.hash = true,
                b'.' => held.dot = true,
                b':' => held.colon = true,
                b'[' => held.bracket = true,
                b'@' => held.at = true,
                _ => {}
            }
        }
        held
    }
}

#[derive(Clone)]
struct Active {
    scan: CodeScan,
    start: usize,
    end: usize,
    gap_len: usize,
    comment_at: Option<usize>,
    /// A keyword statement can be evidence. A bare `#` expression only
    /// owns following lines while its group stays open.
    evidence: bool,
}

struct Fence {
    len: usize,
    start: usize,
    snap: Snap,
}

struct Snap {
    document_latex: bool,
    latex_class: bool,
    embedded_latex: bool,
    org_line: bool,
    org_body: bool,
    org_structure: bool,
    org_headline_para: bool,
    org_citation: bool,
    star_state: StarState,
    markdown_heading: bool,
    pandoc_citation: bool,
    saw_list: bool,
    rst: bool,
    typst: bool,
    typst_stop: bool,
    active: Option<Active>,
    gap_len: usize,
}

impl<'a> Scorer<'a> {
    fn observe(&mut self, line: &str, start: usize, end: usize, next: usize) {
        if line.as_bytes().contains(&b'`')
            && let Some(mark) = backtick_fence(line)
        {
            let open_len = self.fence.as_ref().map(|fence| fence.len);
            if let Some(open_len) = open_len {
                if mark.closer && mark.len >= open_len {
                    self.close_fence(next);
                    return;
                }
            } else {
                let snap = self.snapshot();
                self.fence = Some(Fence {
                    len: mark.len,
                    start,
                    snap,
                });
            }
        }
        let held = Held::of(line);
        self.note_signals(line, held);
        self.note_typst(line, start, end, held);
    }

    fn close_fence(&mut self, next: usize) {
        let Some(fence) = self.fence.take() else {
            return;
        };
        let had_stmt = fence.snap.active.is_some();
        self.gaps.truncate(fence.snap.gap_len);
        if had_stmt {
            self.gaps.push((fence.start, next));
        }
        self.document_latex = fence.snap.document_latex;
        self.latex_class = fence.snap.latex_class;
        self.embedded_latex = fence.snap.embedded_latex;
        self.org_line = fence.snap.org_line;
        self.org_body = fence.snap.org_body;
        self.org_structure = fence.snap.org_structure;
        self.org_headline_para = fence.snap.org_headline_para;
        self.org_citation = fence.snap.org_citation;
        self.title_line = false;
        self.star_state = fence.snap.star_state;
        self.markdown_heading = fence.snap.markdown_heading;
        self.pandoc_citation = fence.snap.pandoc_citation;
        self.saw_list = fence.snap.saw_list;
        self.rst = fence.snap.rst;
        self.typst = fence.snap.typst;
        self.typst_stop = fence.snap.typst_stop;
        self.active = fence.snap.active;
    }

    fn snapshot(&self) -> Snap {
        Snap {
            document_latex: self.document_latex,
            latex_class: self.latex_class,
            embedded_latex: self.embedded_latex,
            org_line: self.org_line,
            org_body: self.org_body,
            org_structure: self.org_structure,
            org_headline_para: self.org_headline_para,
            org_citation: self.org_citation,
            star_state: self.star_state,
            markdown_heading: self.markdown_heading,
            pandoc_citation: self.pandoc_citation,
            saw_list: self.saw_list,
            rst: self.rst,
            typst: self.typst,
            typst_stop: self.typst_stop,
            active: self.active.clone(),
            gap_len: self.gaps.len(),
        }
    }

    fn note_signals(&mut self, line: &str, held: Held) {
        let after_title = std::mem::take(&mut self.title_line);
        let bytes = line.as_bytes();
        let Some(&first) = bytes.first() else {
            return;
        };
        let is_org_headline = first == b'*' && line_is_org_headline(line);
        let is_single_star_headline =
            is_org_headline && !line_is_org_todo_headline(line) && !line.starts_with("**");
        let is_org_keyword = held.hash && line_is_org_keyword(line);
        let is_atx = held.hash && line_is_atx_heading(line);
        let is_unordered =
            matches!(first, b' ' | b'-' | b'*' | b'+') && line_is_unordered_item(line);

        match self.star_state {
            StarState::Idle => {
                if is_single_star_headline {
                    self.star_state = StarState::PendingHeadline;
                }
            }
            _ if line.trim().is_empty() => {}
            StarState::PendingHeadline => {
                if is_single_star_headline || line.starts_with([' ', '\t']) {
                    self.star_state = StarState::StarList;
                } else if is_org_headline || is_unordered || is_org_keyword || is_atx {
                    self.star_state = StarState::Idle;
                } else {
                    self.org_headline_para = true;
                    self.star_state = StarState::Idle;
                }
            }
            StarState::StarList => {
                if !(is_single_star_headline || line.starts_with([' ', '\t'])) {
                    self.star_state = StarState::Idle;
                }
            }
        }

        if is_org_headline {
            self.org_line = true;
            if line_is_org_todo_headline(line) || line.starts_with("**") {
                self.org_structure = true;
            }
        } else if bytes.starts_with(b"* ") {
            self.org_line = true;
        }
        if is_org_keyword {
            self.org_line = true;
            self.org_structure = true;
        } else if bytes.starts_with(b"#+") {
            self.org_line = true;
        }
        if is_atx {
            self.markdown_heading = true;
        }
        if held.bracket && held.at && line_has_pandoc_citation(line) {
            self.pandoc_citation = true;
        }
        if is_unordered {
            self.saw_list = true;
        }
        if held.bracket && held.at && line_has_org_citation(line) {
            self.org_citation = true;
        }
        if held.slash {
            if line_is_document_latex(line) {
                self.document_latex = true;
            }
            if line.trim_start().starts_with("\\documentclass") {
                self.latex_class = true;
            }
            if line_is_embedded_latex(line) {
                self.embedded_latex = true;
            }
        }
        if held.hash && line.contains("#+begin_") {
            self.org_body = true;
        }
        if held.colon && (line.contains(":PROPERTIES:") || line.contains(":END:")) {
            self.org_body = true;
        }
        let underline = matches!(first, b'=' | b'-') && is_underline(line);
        if (held.dot && is_rst_markup(line)) || (underline && after_title) {
            self.rst = true;
        }
        self.title_line = !underline && !is_unordered && !is_atx && !line.trim().is_empty();
    }

    fn note_typst(&mut self, line: &str, start: usize, end: usize, held: Held) {
        if self.typst_stop {
            return;
        }
        if let Some(active) = self.active.take() {
            self.continue_span(active, line, start, end);
            return;
        }
        if !held.hash {
            return;
        }
        let trimmed = line.trim_start();
        if !trimmed.starts_with('#') {
            return;
        }
        let evidence = starts_typst_keyword(trimmed);
        if !evidence && !markup_code_owns_next(trimmed) {
            return;
        }
        if evidence && typst_statement(trimmed) {
            self.typst = true;
            self.typst_stop = true;
            return;
        }
        let mut scan = CodeScan::default();
        scan.feed(line);
        if !scan.owns_next() {
            return;
        }
        let comment_at = scan.comment_in_feed.map(|rel| start + rel);
        self.active = Some(Active {
            scan,
            start,
            end,
            gap_len: self.gaps.len(),
            comment_at,
            evidence,
        });
    }

    fn continue_span(&mut self, mut active: Active, line: &str, start: usize, end: usize) {
        active.scan.feed("\n");
        active.scan.feed(line);
        if active.scan.block_comment == 0 {
            active.comment_at = None;
        } else if let Some(rel) = active.scan.comment_in_feed {
            active.comment_at = Some(start + rel);
        }
        active.end = end;
        if active.scan.owns_next() {
            self.active = Some(active);
        } else {
            self.finish_span(active);
        }
    }

    fn finish_span(&mut self, active: Active) {
        if active.scan.group_still_open() {
            self.typst_stop = true;
            return;
        }
        if active.evidence && self.span_is_statement(&active) {
            self.typst = true;
            self.typst_stop = true;
            return;
        }
        if active.scan.block_comment > 0 {
            self.typst_stop = true;
        }
    }

    fn span_is_statement(&self, active: &Active) -> bool {
        let end = if active.scan.block_comment > 0 && !active.scan.extra_close {
            active.comment_at.unwrap_or(active.end)
        } else {
            active.end
        };
        let src = self.statement_text(active.start, end, active.gap_len);
        typst_statement(src.trim_start())
    }

    fn statement_text(
        &self,
        start: usize,
        end: usize,
        gap_len: usize,
    ) -> std::borrow::Cow<'a, str> {
        if end <= start || end > self.text.len() || start > self.text.len() {
            return std::borrow::Cow::Borrowed("");
        }
        let gaps = &self.gaps[gap_len..];
        let covers = gaps
            .iter()
            .any(|&(gap_start, gap_end)| gap_end > start && gap_start < end);
        if !covers {
            return std::borrow::Cow::Borrowed(&self.text[start..end]);
        }
        let mut out = String::new();
        let mut cursor = start;
        for &(gap_start, gap_end) in gaps {
            if gap_end <= cursor || gap_start >= end {
                continue;
            }
            let cut = gap_start.min(end).max(cursor);
            if cut > cursor {
                out.push_str(&self.text[cursor..cut]);
            }
            cursor = gap_end.max(cursor);
            if cursor >= end {
                break;
            }
        }
        if cursor < end {
            out.push_str(&self.text[cursor..end]);
        }
        std::borrow::Cow::Owned(out)
    }

    fn finish(mut self) -> Format {
        if let Some(active) = self.active.take() {
            self.finish_span(active);
        }
        let strong_org = self.org_structure || (self.org_line && self.org_body);
        if self.latex_class {
            Format::Latex
        } else if strong_org {
            Format::Org
        } else if self.document_latex {
            Format::Latex
        } else if self.markdown_heading {
            Format::Markdown
        } else if self.typst {
            Format::Typst
        } else if self.org_headline_para || self.org_citation {
            Format::Org
        } else if self.pandoc_citation {
            Format::Markdown
        } else if self.embedded_latex {
            Format::Latex
        } else if self.rst {
            Format::Rst
        } else if self.saw_list {
            Format::Markdown
        } else {
            Format::Plaintext
        }
    }
}

/// `\documentclass` or `\begin{` at the start of a line names the document. A
/// heading in the same buffer does not override it. In the middle of a line
/// the command is only mentioned.
fn line_is_document_latex(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("\\documentclass") || line.starts_with("\\begin{")
}

/// Commands that also show up as mentions inside Org and Markdown.
fn line_is_embedded_latex(line: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "\\section",
        "\\subsection",
        "\\chapter",
        "\\cite",
        "\\ref{",
        "\\eqref",
        "\\begin{",
        "\\end{",
        "\\documentclass",
    ];
    NEEDLES.iter().any(|needle| line.contains(needle))
}

/// `#+KEY:`, `#+CAPTION[short]:` or `#+begin_src` at any indent.
/// `#+ not a keyword` and `#+1 for this idea` are prose.
fn line_is_org_keyword(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let Some(rest) = trimmed.strip_prefix("#+") else {
        return false;
    };
    let len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .count();
    let (name, after) = rest.split_at(len);
    let is_block = ["begin_", "end_"].iter().any(|start| {
        name.get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start))
    });
    let after = match after.strip_prefix('[').and_then(|opt| opt.split_once(']')) {
        Some((_, after)) => after,
        None => after,
    };
    is_block || (name.starts_with(|c: char| c.is_ascii_alphabetic()) && after.starts_with(':'))
}

/// `[cite:@key]` or `[cite/style:see @key]`. `[cite:docs](https://example.com)`
/// is a Markdown link.
fn line_has_org_citation(line: &str) -> bool {
    line.match_indices("[cite").any(|(at, _)| {
        let rest = &line[at + "[cite".len()..];
        let inner = rest.split(']').next().unwrap_or_default();
        inner.split_once(':').is_some_and(|(style, keys)| {
            (style.is_empty() || style.starts_with('/')) && has_citation_at(keys)
        })
    })
}

/// Column-0 stars, a space, then a title. `**bold**` has no space, and
/// `* * *` is a Markdown thematic break rather than an Org headline.
fn line_is_org_headline(line: &str) -> bool {
    let stars = line.chars().take_while(|c| *c == '*').count();
    if stars == 0 {
        return false;
    }
    let rest = &line[stars..];
    let trimmed = rest.trim_start_matches([' ', '\t']);
    trimmed.len() != rest.len()
        && !trimmed.is_empty()
        && !trimmed
            .bytes()
            .all(|b| b == b'*' || b == b' ' || b == b'\t')
}

fn line_is_org_todo_headline(line: &str) -> bool {
    if !line_is_org_headline(line) {
        return false;
    }
    let stars = line.chars().take_while(|c| *c == '*').count();
    let after = line[stars..].trim_start();
    ["TODO ", "DONE ", "NEXT ", "WAIT "]
        .iter()
        .any(|keyword| after.starts_with(keyword))
}

/// `-` / `*` / `+` with 0–3 leading spaces.
fn line_is_unordered_item(line: &str) -> bool {
    let rest = &line[leading_marker_indent(line)..];
    let Some(after) = rest
        .strip_prefix('-')
        .or_else(|| rest.strip_prefix('*'))
        .or_else(|| rest.strip_prefix('+'))
    else {
        return false;
    };
    after.is_empty() || after.starts_with([' ', '\t'])
}

fn leading_marker_indent(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut indent = 0;
    while indent < 3 && indent < bytes.len() && bytes[indent] == b' ' {
        indent += 1;
    }
    indent
}

/// CommonMark ATX heading: 0–3 spaces, 1–6 `#`, then space or end.
/// `#+title:` is a keyword, not a heading.
fn line_is_atx_heading(line: &str) -> bool {
    let rest = &line[leading_marker_indent(line)..];
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    let after = &rest[hashes..];
    after.is_empty() || after.starts_with([' ', '\t'])
}

/// Pandoc citation `[@key]` / `[-@key]` / `[see @key]`.
/// Org `[cite:@key]` and email addresses like `[user@example.com]` are not citations.
fn line_has_pandoc_citation(line: &str) -> bool {
    let mut rest = line;
    while let Some(start) = rest.find('[') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find(']') else {
            break;
        };
        let raw_inner = &rest[..end];
        let inner = match raw_inner.rfind('[') {
            Some(pos) => &raw_inner[pos + 1..],
            None => raw_inner,
        };
        if !inner.starts_with("cite:") && !inner.starts_with("cite/") && has_citation_at(inner) {
            return true;
        }
        rest = &rest[end + 1..];
    }
    false
}

fn has_citation_at(inner: &str) -> bool {
    let bytes = inner.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'@' {
            continue;
        }
        let after_ok = bytes
            .get(idx + 1)
            .is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'{');
        if !after_ok {
            continue;
        }
        let before_ok = if idx == 0 {
            true
        } else {
            let prev = bytes[idx - 1];
            if prev == b'-' {
                idx == 1 || matches!(bytes[idx - 2], b' ' | b'\t' | b';')
            } else {
                matches!(prev, b' ' | b'\t' | b';')
            }
        };
        if before_ok {
            return true;
        }
    }
    false
}

/// `.. directive::`, `.. _target:`, or a comment. Two dots after a word are a
/// pause in the text.
fn is_rst_markup(line: &str) -> bool {
    line.trim_start().starts_with(".. ")
}

/// A line of only `=` or `-`. Below a line of text it makes a title. On its own
/// it is a thematic break.
fn is_underline(line: &str) -> bool {
    let line = line.trim_end();
    line.len() > 3 && (line.bytes().all(|b| b == b'=') || line.bytes().all(|b| b == b'-'))
}

struct BacktickFence {
    len: usize,
    /// A line of only backticks, long enough to close an opener.
    closer: bool,
}

fn backtick_fence(line: &str) -> Option<BacktickFence> {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'`') {
        return None;
    }
    let len = bytes.iter().take_while(|&&b| b == b'`').count();
    if len < 3 {
        return None;
    }
    let info = &trimmed[len..];
    if info.contains('`') {
        return None;
    }
    Some(BacktickFence {
        len,
        closer: info.is_empty(),
    })
}

/// A column-0 Typst statement. The keyword ends on whitespace, `(`, or `:`.
/// A hyphen continues the identifier, so `#import-export` is not `#import`.
fn typst_statement(line: &str) -> bool {
    let line = line.trim_start();
    if let Some(rest) = keyword_rest(line, "#let") {
        return let_statement(rest);
    }
    if let Some(rest) = keyword_rest(line, "#set") {
        return set_statement(rest);
    }
    if let Some(rest) = keyword_rest(line, "#show") {
        return show_rule(rest);
    }
    if let Some(rest) = keyword_rest(line, "#import") {
        return quoted_module(rest);
    }
    if let Some(rest) = keyword_rest(line, "#include") {
        return module_path(rest, true);
    }
    if let Some(rest) = keyword_rest(line, "#context") {
        return context_expr(rest);
    }
    false
}

fn keyword_rest<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(keyword)?;
    match rest.chars().next() {
        Some(c) if c.is_whitespace() || c == '(' || c == ':' => Some(rest),
        _ => None,
    }
}

fn starts_typst_keyword(line: &str) -> bool {
    let line = line.trim_start();
    keyword_rest(line, "#let").is_some()
        || keyword_rest(line, "#set").is_some()
        || keyword_rest(line, "#show").is_some()
        || keyword_rest(line, "#import").is_some()
        || keyword_rest(line, "#include").is_some()
        || keyword_rest(line, "#context").is_some()
}

/// A column-0 `#` expression that is not a keyword. Typst stays in code
/// while a group or string opened by that expression is unclosed, so a
/// later `#let` under `#f([a)]` is not its own signal. A complete
/// expression (`#see the (figure`, `#f(1)`) leaves the rest as markup.
fn markup_code_owns_next(line: &str) -> bool {
    let line = line.trim_start();
    let Some(rest) = line.strip_prefix('#') else {
        return false;
    };
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return false;
    }
    if expr_prec(rest, 0, 0, 0).is_some() {
        return false;
    }
    let mut scan = CodeScan::default();
    scan.feed(line);
    scan.group_still_open()
}

/// A group the scan is inside of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    /// `(`
    Paren,
    /// `{`
    Brace,
    /// `[`: markup up to the `]` that matches.
    Content,
    /// `$`: up to the next `$`.
    Math,
    /// `#let`, `#set`, ... in markup: code up to the end of the line or `;`.
    Statement,
    /// `#if`, `#for`, `#while` in markup: code up to the end of the last block.
    Control,
}

#[derive(Clone, Copy)]
struct Open {
    group: Group,
    /// Opened by a `#` expression in markup. After its end `(`, `[` and
    /// `.field` go on with that expression.
    chain: bool,
}

/// Scan shared by statement grouping and group matching.
///
/// Strings (with `\"` escapes), line comments, nested block comments, and
/// raw spans hide delimiters and `#`. A closer that does not match the code
/// opener sets `extra_close` and does not pop, which ends the statement. A `;`
/// outside every group ends it too. `feed` continues across lines.
#[derive(Clone, Default)]
struct CodeScan {
    stack: Vec<Open>,
    string: bool,
    /// The string belongs to a `#` expression in markup.
    string_chain: bool,
    escape: bool,
    line_comment: bool,
    block_comment: usize,
    raw_need: usize,
    raw_have: usize,
    code_hash: bool,
    extra_close: bool,
    /// More than [`MAX_GROUPS`] are open. Nothing closes them any more.
    too_deep: bool,
    /// A `;` ended the statement.
    done: bool,
    /// The byte before was the end of a `#` expression in markup.
    chain: bool,
    /// Index in the latest `feed` where an outermost block comment opened.
    comment_in_feed: Option<usize>,
}

impl CodeScan {
    fn feed(&mut self, text: &str) {
        self.comment_in_feed = None;
        let bytes = text.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() && !self.done && !self.too_deep {
            let next = self.step(bytes, idx);
            note_detect_bytes(next.saturating_sub(idx).max(1));
            idx = next;
        }
    }

    /// The next line is still inside this span.
    fn owns_next(&self) -> bool {
        if self.extra_close || self.done {
            return false;
        }
        self.group_still_open() || self.block_comment > 0
    }

    /// Brackets, the string, or a raw span are still open. A block comment
    /// is trivia Typst accepts through the end of the file, so it does not
    /// by itself keep the statement unfinished.
    fn group_still_open(&self) -> bool {
        !self.extra_close
            && (self.too_deep || !self.stack.is_empty() || self.string || self.raw_need != 0)
    }

    fn step(&mut self, bytes: &[u8], idx: usize) -> usize {
        if idx >= bytes.len() {
            return idx;
        }
        if self.raw_need != 0 {
            return self.skip_raw(bytes, idx);
        }
        if self.string {
            return self.skip_string(bytes, idx);
        }
        if self.line_comment {
            return self.skip_line_comment(bytes, idx);
        }
        if self.block_comment > 0 {
            return self.skip_block_comment(bytes, idx);
        }
        match self.stack.last().map(|open| open.group) {
            Some(Group::Content | Group::Math) => self.step_markup(bytes, idx),
            _ => self.step_code(bytes, idx),
        }
    }

    fn skip_raw(&mut self, bytes: &[u8], mut idx: usize) -> usize {
        while idx < bytes.len() && self.raw_need != 0 {
            if self.raw_have >= self.raw_need {
                self.raw_need = 0;
                self.raw_have = 0;
                return idx;
            }
            if bytes[idx] != b'`' {
                self.raw_have = 0;
                idx += 1;
                note_detect_bytes(1);
                while idx < bytes.len() && bytes[idx] != b'`' {
                    idx += 1;
                    note_detect_bytes(1);
                }
                continue;
            }
            let need = self.raw_need - self.raw_have;
            let mut got = 0;
            while idx < bytes.len() && bytes[idx] == b'`' && got < need {
                idx += 1;
                note_detect_bytes(1);
                got += 1;
            }
            self.raw_have += got;
            if self.raw_have == self.raw_need {
                self.raw_need = 0;
                self.raw_have = 0;
                return idx;
            }
        }
        idx
    }

    fn skip_string(&mut self, bytes: &[u8], mut idx: usize) -> usize {
        if self.escape {
            self.escape = false;
            if idx < bytes.len() {
                idx += 1;
            }
        }
        while idx < bytes.len() {
            match bytes[idx] {
                b'\\' => {
                    if idx + 1 >= bytes.len() {
                        self.escape = true;
                        note_detect_bytes(1);
                        return idx + 1;
                    }
                    idx += 2;
                    note_detect_bytes(2);
                }
                b'"' => {
                    self.string = false;
                    self.chain = std::mem::take(&mut self.string_chain);
                    note_detect_bytes(1);
                    return idx + 1;
                }
                _ => {
                    idx += 1;
                    note_detect_bytes(1);
                }
            }
        }
        idx
    }

    fn skip_line_comment(&mut self, bytes: &[u8], idx: usize) -> usize {
        match bytes[idx..].iter().position(|&byte| byte == b'\n') {
            // The line break stays for `step_code`, where it can end a
            // statement in markup.
            Some(rel) => {
                note_detect_bytes(rel);
                self.line_comment = false;
                idx + rel
            }
            None => {
                note_detect_bytes(bytes.len().saturating_sub(idx));
                bytes.len()
            }
        }
    }

    fn skip_block_comment(&mut self, bytes: &[u8], mut idx: usize) -> usize {
        while idx < bytes.len() && self.block_comment > 0 {
            let byte = bytes[idx];
            if byte != b'/' && byte != b'*' {
                idx += 1;
                note_detect_bytes(1);
                while idx < bytes.len() {
                    let next = bytes[idx];
                    if next == b'/' || next == b'*' {
                        break;
                    }
                    idx += 1;
                    note_detect_bytes(1);
                }
                continue;
            }
            idx = self.step_block_comment(bytes, byte, idx);
        }
        idx
    }

    fn step_block_comment(&mut self, bytes: &[u8], byte: u8, idx: usize) -> usize {
        if byte == b'/' && bytes.get(idx + 1) == Some(&b'*') {
            self.block_comment += 1;
            return idx + 2;
        }
        if byte == b'*' && bytes.get(idx + 1) == Some(&b'/') {
            self.block_comment -= 1;
            return idx + 2;
        }
        idx + 1
    }

    fn open(&mut self, group: Group, chain: bool) {
        if self.stack.len() == MAX_GROUPS {
            self.too_deep = true;
        } else {
            self.stack.push(Open { group, chain });
        }
    }

    /// Leave the innermost group. A block of `#if` is the end of that code
    /// unless `else` follows.
    fn close(&mut self, rest: &[u8]) {
        let closed = self.stack.pop();
        self.chain = closed.is_some_and(|open| open.chain);
        let in_control = self.stack.last().map(|open| open.group) == Some(Group::Control);
        let is_block = closed.is_some_and(|o| matches!(o.group, Group::Brace | Group::Content));
        if in_control && is_block && !rest.trim_ascii_start().starts_with(b"else") {
            self.stack.pop();
        }
    }

    /// `//` or `/*` at `idx`.
    fn comment(&mut self, bytes: &[u8], idx: usize) -> Option<usize> {
        match bytes.get(idx..idx + 2)? {
            b"//" => self.line_comment = true,
            b"/*" => {
                self.comment_in_feed = Some(idx);
                self.block_comment = 1;
            }
            _ => return None,
        }
        Some(idx + 2)
    }

    fn step_code(&mut self, bytes: &[u8], mut idx: usize) -> usize {
        while idx < bytes.len()
            && !matches!(
                bytes[idx],
                b'(' | b')'
                    | b'['
                    | b']'
                    | b'{'
                    | b'}'
                    | b'"'
                    | b'#'
                    | b'`'
                    | b'/'
                    | b'$'
                    | b';'
                    | b'\n'
            )
        {
            idx += 1;
            note_detect_bytes(1);
        }
        let Some(&byte) = bytes.get(idx) else {
            return idx;
        };
        let top = self.stack.last().map(|open| open.group);
        let in_line = matches!(top, Some(Group::Statement | Group::Control));
        match byte {
            b'/' => return self.comment(bytes, idx).unwrap_or(idx + 1),
            b'`' => return self.step_raw_open(bytes, idx),
            b'"' => self.string = true,
            b'#' => self.code_hash = true,
            b'(' => self.open(Group::Paren, false),
            b'[' => self.open(Group::Content, false),
            b'{' => self.open(Group::Brace, false),
            b'$' => self.open(Group::Math, false),
            b';' if top.is_none() => self.done = true,
            b';' | b'\n' if in_line => {
                self.stack.pop();
            }
            b')' if top == Some(Group::Paren) => self.close(&bytes[idx + 1..]),
            b'}' if top == Some(Group::Brace) => self.close(&bytes[idx + 1..]),
            b')' | b']' | b'}' if in_line => {
                // The closer belongs to the markup around the statement.
                self.stack.pop();
                return idx;
            }
            b')' | b']' | b'}' => self.extra_close = true,
            _ => {}
        }
        idx + 1
    }

    fn step_markup(&mut self, bytes: &[u8], mut idx: usize) -> usize {
        if std::mem::take(&mut self.chain) {
            match bytes[idx] {
                b'(' => {
                    self.open(Group::Paren, true);
                    return idx + 1;
                }
                b'[' => {
                    self.open(Group::Content, true);
                    return idx + 1;
                }
                b'.' => {
                    if let Some(len) = ident_len_at(bytes, idx + 1) {
                        self.chain = true;
                        return idx + 1 + len;
                    }
                }
                _ => {}
            }
        }
        let math = self.stack.last().map(|open| open.group) == Some(Group::Math);
        while idx < bytes.len()
            && !matches!(
                bytes[idx],
                b'[' | b']' | b'"' | b'`' | b'/' | b'\\' | b'$' | b'#'
            )
        {
            idx += 1;
            note_detect_bytes(1);
        }
        let Some(&byte) = bytes.get(idx) else {
            return idx;
        };
        match byte {
            // The byte after it is skipped. The rest of a longer character
            // holds none of the bytes above.
            b'\\' => return (idx + 2).min(bytes.len()),
            b'#' => return self.enter_code(bytes, idx + 1),
            b'/' if is_link_start(bytes, idx) => return link_end(bytes, idx),
            b'/' => return self.comment(bytes, idx).unwrap_or(idx + 1),
            b'$' if math => self.close(&bytes[idx + 1..]),
            b'$' => self.open(Group::Math, false),
            b'"' if math => self.string = true,
            b'`' if !math => return self.step_raw_open(bytes, idx),
            b'[' if !math => self.open(Group::Content, false),
            b']' if !math => self.close(&bytes[idx + 1..]),
            _ => {}
        }
        idx + 1
    }

    /// What a `#` in markup starts. `idx` is behind it.
    fn enter_code(&mut self, bytes: &[u8], mut idx: usize) -> usize {
        while let Some(len) = ident_len_at(bytes, idx) {
            let name = &bytes[idx..idx + len];
            idx += len;
            match name {
                b"let" | b"set" | b"show" | b"import" | b"include" | b"return" => {
                    self.open(Group::Statement, false);
                    return idx;
                }
                b"if" | b"for" | b"while" => {
                    self.open(Group::Control, false);
                    return idx;
                }
                b"context" => {
                    while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
                        idx += 1;
                    }
                }
                _ => {
                    self.chain = true;
                    return idx;
                }
            }
        }
        match bytes.get(idx) {
            Some(b'(') => self.open(Group::Paren, true),
            Some(b'[') => self.open(Group::Content, true),
            Some(b'{') => self.open(Group::Brace, true),
            Some(b'"') => {
                self.string = true;
                self.string_chain = true;
            }
            _ => return idx,
        }
        idx + 1
    }

    fn step_raw_open(&mut self, bytes: &[u8], idx: usize) -> usize {
        let mut end = idx + 1;
        while end < bytes.len() && bytes[end] == b'`' {
            end += 1;
        }
        let ticks = end - idx;
        // Two backticks are an empty raw. A longer run ends at the same
        // run, and an unclosed run consumes the rest, so `` `]` `` does
        // not change depth.
        if ticks != 2 {
            self.raw_need = ticks;
            self.raw_have = 0;
        }
        end
    }
}

/// [`ident_len`] in bytes that come from a `str`.
fn ident_len_at(bytes: &[u8], idx: usize) -> Option<usize> {
    let rest = bytes.get(idx..)?;
    // An identifier ends at the first other ASCII character at the latest.
    let len = rest
        .iter()
        .position(|b| b.is_ascii() && !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'-'))
        .unwrap_or(rest.len());
    ident_len(std::str::from_utf8(&rest[..len]).ok()?)
}

/// `//` at `idx` belongs to a bare link, not to a comment.
fn is_link_start(bytes: &[u8], idx: usize) -> bool {
    bytes[idx..].starts_with(b"//")
        && (bytes[..idx].ends_with(b"http:") || bytes[..idx].ends_with(b"https:"))
}

/// End of a bare link at `idx`: the first character a link cannot hold, or a
/// closer the link did not open itself.
fn link_end(bytes: &[u8], mut idx: usize) -> usize {
    let mut open = Vec::new();
    while let Some(&byte) = bytes.get(idx) {
        let goes_on = match byte {
            b'(' | b'[' => {
                open.push(byte);
                true
            }
            b')' => open.pop() == Some(b'('),
            b']' => open.pop() == Some(b'['),
            _ => byte.is_ascii_alphanumeric() || b"!#$%&*+,-./:;=?@_~'".contains(&byte),
        };
        if !goes_on {
            break;
        }
        idx += 1;
    }
    idx
}

/// End of the group that opens at `open_idx`.
///
/// `reject_hash` is for code groups: a `#` in code rejects the group, and
/// a `#` inside a comment, string, raw span, or content block does not.
fn group_end(text: &str, open_idx: usize, reject_hash: bool) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut scan = CodeScan::default();
    let mut idx = open_idx;
    loop {
        if idx >= bytes.len() {
            return None;
        }
        idx = scan.step(bytes, idx);
        if scan.extra_close || scan.too_deep || (reject_hash && scan.code_hash) {
            return None;
        }
        let hidden = scan.string || scan.block_comment > 0 || scan.raw_need != 0;
        if scan.stack.is_empty() && !hidden {
            return Some(idx);
        }
    }
}

/// Nothing but blanks and comments up to the end, or a `;`.
fn ends_statement(text: &str, idx: usize) -> bool {
    let idx = skip_ws(text, idx);
    text[idx..].is_empty() || text[idx..].starts_with(';')
}

fn let_statement(rest: &str) -> bool {
    let start = skip_ws(rest, 0);
    let end = if rest[start..].starts_with('(') {
        skip_group(rest, start)
    } else {
        ident_len(&rest[start..]).and_then(|len| {
            let end = start + len;
            if rest[end..].starts_with('(') {
                skip_group(rest, end)
            } else {
                Some(end)
            }
        })
    };
    let Some(end) = end else {
        return false;
    };
    let equals = skip_ws(rest, end);
    rest[equals..].starts_with('=') && expr_ends_statement(rest, equals + 1)
}

/// One expression that ends the statement.
fn expr_ends_statement(text: &str, idx: usize) -> bool {
    expr_prec(text, idx, 0, 0).is_some_and(|end| ends_statement(text, end))
}

/// `#set text(...)`. Typst 0.15.1 requires `(` immediately after the name.
/// The argument list has to close; an unclosed `(` is not evidence.
fn set_statement(rest: &str) -> bool {
    let Some(end) = set_end(rest, skip_ws(rest, 0)) else {
        return false;
    };
    let next = skip_ws(rest, end);
    match word_at(rest, next) {
        Some(("if", len)) => expr_ends_statement(rest, next + len),
        _ => ends_statement(rest, end),
    }
}

/// `#import "path"` / `#include "path"`. A label (`#include <stdio.h>`) is not
/// a Typst path, and neither is a C header. After the string, import allows the
/// end of the statement, `: items`, or `as name`. Include allows only the end.
/// Trailing prose does not score. A module of the standard library can take the
/// place of the string when items follow.
fn quoted_module(rest: &str) -> bool {
    module_path(rest, false)
}

fn module_path(rest: &str, include: bool) -> bool {
    let start = skip_ws(rest, 0);
    let Some(len) = string_end(&rest[start..]) else {
        return !include
            && word_at(rest, start).is_some_and(|(name, len)| {
                let colon = skip_ws(rest, start + len);
                MODULES.contains(&name)
                    && rest[colon..].starts_with(':')
                    && import_items(rest, colon + 1)
            });
    };
    let end = start + len;
    if include {
        return !rest[..end].ends_with(".h\"") && ends_statement(rest, end);
    }
    import_after_path(rest, end)
}

fn import_after_path(text: &str, idx: usize) -> bool {
    if ends_statement(text, idx) {
        return true;
    }
    let mut idx = skip_ws(text, idx);
    if let Some(("as", len)) = word_at(text, idx) {
        let name = skip_ws(text, idx + len);
        let Some(len) = ident_len(&text[name..]) else {
            return false;
        };
        if ends_statement(text, name + len) {
            return true;
        }
        idx = skip_ws(text, name + len);
    }
    text[idx..].starts_with(':') && import_items(text, idx + 1)
}

/// `*`, or names with commas between them, which one pair of parentheses may
/// enclose.
fn import_items(text: &str, idx: usize) -> bool {
    let mut idx = skip_ws(text, idx);
    if text[idx..].starts_with('*') {
        return ends_statement(text, idx + 1);
    }
    let parens = text[idx..].starts_with('(');
    if parens {
        idx = skip_ws(text, idx + 1);
    }
    let closes = |idx: usize| {
        if parens {
            text[idx..].starts_with(')') && ends_statement(text, idx + 1)
        } else {
            ends_statement(text, idx)
        }
    };
    if parens && closes(idx) {
        return true;
    }
    loop {
        let Some(end) = import_item(text, idx) else {
            return false;
        };
        idx = skip_ws(text, end);
        if closes(idx) {
            return true;
        }
        if !text[idx..].starts_with(',') {
            return false;
        }
        idx = skip_ws(text, idx + 1);
        if closes(idx) {
            return true;
        }
    }
}

/// `name`, `name.field`, or either with `as other`.
fn import_item(text: &str, idx: usize) -> Option<usize> {
    let mut end = idx + ident_len(&text[idx..])?;
    loop {
        let next = skip_ws(text, end);
        if text[next..].starts_with('.') {
            let field = skip_ws(text, next + 1);
            end = field + ident_len(&text[field..])?;
        } else if let Some(("as", len)) = word_at(text, next) {
            let name = skip_ws(text, next + len);
            return Some(name + ident_len(&text[name..])?);
        } else {
            return Some(end);
        }
    }
}

/// `#context counter(page)` or `#context text.lang`, not `#context opens`.
/// Markup may follow on the same line.
fn context_expr(rest: &str) -> bool {
    let start = skip_ws(rest, 0);
    let Some(end) = expr_prec(rest, start, 0, 0) else {
        // `#context text.lang and more`: the text goes on as markup.
        return primary(rest, start, 0).is_some_and(|end| is_more_than_a_name(&rest[start..end]));
    };
    is_more_than_a_name(&rest[start..end])
}

fn is_more_than_a_name(expr: &str) -> bool {
    ident_len(expr) != Some(expr.len())
}

/// `#show: body` or `#show <selector>: body`.
///
/// A bare selector is a global element (`heading`, `h`). A field selector's
/// head is that element, or an element of `math` or `pdf` (`math.equation`,
/// not `math.foo` or `calc.pow`). A bare body has to be a name that compiles
/// there (`#show heading: strong`, not `#show heading: h` or `#show heading: line`).
/// A show-all body is a content callable or a set rule (`#show: strong`).
/// `#show: tonight` does not score.
fn show_rule(rest: &str) -> bool {
    let rest = rest.trim_start();
    if let Some(body) = rest.strip_prefix(':') {
        return show_body(body, true);
    }
    let Some((end, bare)) = parse_selector(rest) else {
        return false;
    };
    if let Some(name) = bare
        && !is_global_selector(name)
    {
        return false;
    }
    let Some(body) = rest[end..].trim_start().strip_prefix(':') else {
        return false;
    };
    show_body(body, false)
}

fn show_body(body: &str, show_all: bool) -> bool {
    let start = skip_ws(body, 0);
    if let Some((name, len)) = word_at(body, start)
        && ends_statement(body, start + len)
    {
        return if show_all {
            is_show_all(name)
        } else {
            name == "none" || is_selector_body(name)
        };
    }
    expr_ends_statement(body, start)
}

fn is_global_selector(name: &str) -> bool {
    GLOBAL_SELECTORS.binary_search(&name).is_ok()
}

fn is_show_all(name: &str) -> bool {
    SHOW_ALL.binary_search(&name).is_ok()
}

fn is_selector_body(name: &str) -> bool {
    SELECTOR_BODIES.binary_search(&name).is_ok()
}

fn module_selector(module: &str, elem: &str) -> bool {
    let list = match module {
        "math" => MATH_SELECTORS,
        "pdf" => PDF_SELECTORS,
        _ => return false,
    };
    list.binary_search(&elem).is_ok()
}

struct CodeOp {
    end: usize,
    prec: u8,
}

/// End of the expression at `idx`.
///
/// Binary and unary operators follow Typst 0.15.1 precedence: `* /`, then
/// `+ -`, then comparisons, `in`, and `not in`, then `and`, then `or`.
/// `not`, `+`, and `-` are unary. A trailing word with no operator stays
/// outside the expression. `depth` counts the expressions around this one.
fn expr_prec(text: &str, idx: usize, min_prec: u8, depth: usize) -> Option<usize> {
    if depth > MAX_EXPR_DEPTH {
        return None;
    }
    let start = skip_ws(text, idx);
    if start >= text.len() {
        return None;
    }
    let mut idx = if let Some(op) = unary_op(text, start) {
        expr_prec(text, op.end, op.prec, depth + 1)?
    } else {
        primary(text, start, depth)?
    };
    loop {
        let next = skip_ws(text, idx);
        let Some(op) = binary_op(text, next) else {
            return Some(idx);
        };
        if op.prec < min_prec {
            return Some(idx);
        }
        idx = expr_prec(text, op.end, op.prec + 1, depth + 1)?;
    }
}

fn unary_op(text: &str, idx: usize) -> Option<CodeOp> {
    let rest = text.get(idx..)?;
    // U+2212 is the minus sign. Typst reads it like a hyphen.
    if let Some(sign) = rest
        .chars()
        .next()
        .filter(|c| matches!(c, '+' | '-' | '\u{2212}'))
    {
        return Some(CodeOp {
            end: idx + sign.len_utf8(),
            prec: 7,
        });
    }
    let (word, len) = word_at(text, idx)?;
    if word == "not" {
        return Some(CodeOp {
            end: idx + len,
            prec: 4,
        });
    }
    None
}

fn binary_op(text: &str, idx: usize) -> Option<CodeOp> {
    let rest = text.get(idx..)?;
    for (symbol, prec) in [
        ("==", 4u8),
        ("!=", 4),
        ("<=", 4),
        (">=", 4),
        ("+", 5),
        ("-", 5),
        ("\u{2212}", 5),
        ("*", 6),
        ("/", 6),
        ("<", 4),
        (">", 4),
    ] {
        if rest.starts_with(symbol) {
            return Some(CodeOp {
                end: idx + symbol.len(),
                prec,
            });
        }
    }
    let (word, len) = word_at(text, idx)?;
    if word == "not" {
        let after = skip_ws(text, idx + len);
        let (next, next_len) = word_at(text, after)?;
        if next == "in" {
            return Some(CodeOp {
                end: after + next_len,
                prec: 4,
            });
        }
        return None;
    }
    let prec = match word {
        "and" => 3,
        "or" => 2,
        "in" => 4,
        _ => return None,
    };
    Some(CodeOp {
        end: idx + len,
        prec,
    })
}

fn word_at(text: &str, idx: usize) -> Option<(&str, usize)> {
    let rest = text.get(idx..)?;
    let len = ident_len(rest)?;
    Some((&rest[..len], len))
}

/// End of an operand: a literal, a name, a group, or a keyword expression, and
/// the calls and fields behind it.
fn primary(text: &str, idx: usize, depth: usize) -> Option<usize> {
    let idx = skip_ws(text, idx);
    let rest = text.get(idx..)?;
    if let Some(end) = numeric_end(rest) {
        return Some(idx + end);
    }
    let mut end = match rest.as_bytes().first()? {
        b'[' => skip_group(text, idx)?,
        b'{' => code_group_end(text, idx)?,
        b'$' => math_end(text, idx)?,
        b'(' => {
            let end = code_group_end(text, idx)?;
            if let Some(body) = arrow(text, end) {
                return expr_prec(text, body, 0, depth + 1);
            }
            end
        }
        b'"' => idx + string_end(rest)?,
        b'<' => idx + label_end(rest)?,
        b'`' => raw_end(text, idx)?,
        _ => {
            let (name, len) = word_at(text, idx)?;
            let end = idx + len;
            match name {
                "set" => return set_end(text, skip_ws(text, end)),
                "context" => return expr_prec(text, end, 0, depth + 1),
                "include" => {
                    let path = skip_ws(text, end);
                    return string_end(&text[path..]).map(|len| path + len);
                }
                "if" => return if_end(text, end, depth),
                "while" => {
                    let condition = expr_prec(text, end, 0, depth + 1)?;
                    return block_end(text, condition);
                }
                "for" => return for_end(text, end, depth),
                _ if is_operator_keyword(name) => return None,
                _ => {}
            }
            if let Some(body) = arrow(text, end) {
                return expr_prec(text, body, 0, depth + 1);
            }
            if is_literal_keyword(name) {
                return Some(end);
            }
            end
        }
    };
    loop {
        if text[end..].starts_with('(') {
            end = code_group_end(text, end)?;
            continue;
        }
        if text[end..].starts_with('[') {
            end = skip_group(text, end)?;
            continue;
        }
        let dot = skip_ws(text, end);
        if text[dot..].starts_with('.') && !text[dot..].starts_with("..") {
            let after = skip_ws(text, dot + 1);
            end = after + ident_len(text.get(after..)?)?;
            continue;
        }
        return Some(end);
    }
}

/// Start of the body when `=>` follows `end`.
fn arrow(text: &str, end: usize) -> Option<usize> {
    let after = skip_ws(text, end);
    text[after..].starts_with("=>").then_some(after + 2)
}

/// `{...}` or `[...]` after a condition.
fn block_end(text: &str, idx: usize) -> Option<usize> {
    let idx = skip_ws(text, idx);
    match text.as_bytes().get(idx)? {
        b'{' => code_group_end(text, idx),
        b'[' => skip_group(text, idx),
        _ => None,
    }
}

/// `idx` is behind `if`.
fn if_end(text: &str, mut idx: usize, depth: usize) -> Option<usize> {
    loop {
        idx = block_end(text, expr_prec(text, idx, 0, depth + 1)?)?;
        let next = skip_ws(text, idx);
        let Some(("else", len)) = word_at(text, next) else {
            return Some(idx);
        };
        let after = skip_ws(text, next + len);
        match word_at(text, after) {
            Some(("if", len)) => idx = after + len,
            _ => return block_end(text, after),
        }
    }
}

/// `idx` is behind `for`.
fn for_end(text: &str, idx: usize, depth: usize) -> Option<usize> {
    let pattern = skip_ws(text, idx);
    let end = if text[pattern..].starts_with('(') {
        code_group_end(text, pattern)?
    } else {
        pattern + ident_len(&text[pattern..])?
    };
    let next = skip_ws(text, end);
    let ("in", len) = word_at(text, next)? else {
        return None;
    };
    block_end(text, expr_prec(text, next + len, 0, depth + 1)?)
}

/// End of `$...$` at `idx`.
fn math_end(text: &str, idx: usize) -> Option<usize> {
    group_end(text, idx, false)
}

/// End of the raw text at `idx`.
fn raw_end(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut scan = CodeScan::default();
    let mut end = scan.step_raw_open(bytes, idx);
    while scan.raw_need != 0 {
        if end >= bytes.len() {
            return None;
        }
        end = scan.skip_raw(bytes, end);
    }
    Some(end)
}

fn is_literal_keyword(name: &str) -> bool {
    matches!(name, "none" | "auto" | "true" | "false")
}

fn is_operator_keyword(name: &str) -> bool {
    matches!(
        name,
        "and"
            | "or"
            | "not"
            | "in"
            | "let"
            | "show"
            | "context"
            | "if"
            | "else"
            | "for"
            | "while"
            | "break"
            | "continue"
            | "return"
            | "import"
            | "include"
            | "as"
    )
}

fn set_end(text: &str, idx: usize) -> Option<usize> {
    let mut idx = idx + ident_len(text.get(idx..)?)?;
    loop {
        if text[idx..].starts_with('(') {
            return code_group_end(text, idx);
        }
        let dot = skip_ws(text, idx);
        if text[dot..].starts_with('.') {
            let next = skip_ws(text, dot + 1);
            let len = ident_len(text.get(next..)?)?;
            idx = next + len;
            continue;
        }
        return None;
    }
}

/// End index of a selector, and the bare name when the selector is only an ident.
fn parse_selector(text: &str) -> Option<(usize, Option<&str>)> {
    if text.starts_with('"') {
        let end = string_end(text)?;
        let (end, _) = extend_chain(text, end)?;
        return Some((end, None));
    }
    if text.starts_with('<') {
        let end = label_end(text)?;
        return Some((end, None));
    }
    let len = ident_len(text)?;
    let name = &text[..len];
    if is_global_selector(name) {
        let end = selector_methods(text, len)?;
        let bare = if end == skip_ws(text, len) {
            Some(name)
        } else {
            None
        };
        return Some((end, bare));
    }
    if name == "regex" || name == "selector" {
        let end = skip_group(text, len)?;
        let (end, _) = extend_chain(text, end)?;
        return Some((end, None));
    }
    if name == "math" || name == "pdf" {
        let end = module_element(text, len)?;
        let end = selector_methods(text, end)?;
        return Some((end, None));
    }
    None
}

/// `.where(...)`, then `.or(...)` / `.and(...)` on that selector.
fn selector_methods(text: &str, start: usize) -> Option<usize> {
    let mut idx = start;
    let mut saw_where = false;
    loop {
        let next = skip_ws(text, idx);
        if !text[next..].starts_with('.') {
            return Some(next);
        }
        let after = skip_ws(text, next + 1);
        let len = ident_len(&text[after..])?;
        let method = &text[after..after + len];
        let call = after + len;
        if !text[call..].starts_with('(') {
            return None;
        }
        let allowed = method == "where" || (saw_where && (method == "or" || method == "and"));
        if !allowed {
            return None;
        }
        if method == "where" {
            saw_where = true;
        }
        idx = skip_group(text, call)?;
    }
}

fn module_element(text: &str, start: usize) -> Option<usize> {
    let module = &text[..start];
    let dot = skip_ws(text, start);
    if !text[dot..].starts_with('.') {
        return None;
    }
    let after = skip_ws(text, dot + 1);
    let len = ident_len(&text[after..])?;
    let elem = &text[after..after + len];
    if !module_selector(module, elem) {
        return None;
    }
    Some(after + len)
}

/// Index just before the colon, and whether a field or call was consumed.
fn extend_chain(text: &str, start: usize) -> Option<(usize, bool)> {
    let mut idx = start;
    let mut extended = false;
    loop {
        let next = skip_ws(text, idx);
        if text[next..].starts_with('.') {
            let after = skip_ws(text, next + 1);
            let len = ident_len(&text[after..])?;
            idx = after + len;
            extended = true;
            continue;
        }
        if text[idx..].starts_with('(') {
            idx = skip_group(text, idx)?;
            extended = true;
            continue;
        }
        return Some((next, extended));
    }
}

fn label_end(text: &str) -> Option<usize> {
    let inner = text.strip_prefix('<')?;
    let end = inner.find('>')?;
    let name = &inner[..end];
    if ident_len(name) == Some(name.len()) {
        Some(end + 2)
    } else {
        None
    }
}

fn string_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut idx = 1;
    loop {
        match bytes.get(idx)? {
            b'"' => return Some(idx + 1),
            b'\\' => idx += 2,
            _ => idx += 1,
        }
    }
}

/// End of a code group. A `#` in code is rejected; a `#` inside a content
/// block, string, raw span, or comment is kept. Typst reports `#set`
/// inside `(...)` as "the character `#` is not valid in code".
fn code_group_end(text: &str, open_idx: usize) -> Option<usize> {
    match text.as_bytes().get(open_idx).copied() {
        Some(b'(' | b'{') => group_end(text, open_idx, true),
        _ => None,
    }
}

fn skip_group(text: &str, open_idx: usize) -> Option<usize> {
    match text.as_bytes().get(open_idx).copied() {
        Some(b'(' | b'[' | b'{') => group_end(text, open_idx, false),
        _ => None,
    }
}

/// End of a Typst number, including a real unit suffix (`pt`, `em`, `%`).
/// `1and` is not a number: the bad suffix stays outside the token.
fn numeric_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if let Some(end) = radix_number_end(bytes) {
        return Some(end);
    }
    let mut idx = if bytes[0].is_ascii_digit() {
        let mut idx = 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        // `2.` is a float. `1.foo` keeps the dot for a field, and `..` is not
        // a decimal point.
        if idx < bytes.len() && bytes[idx] == b'.' && !text[idx..].starts_with("..") {
            let after = idx + 1;
            let ident_start = text[after..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
            if !ident_start {
                idx = after;
                while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                    idx += 1;
                }
            }
        }
        idx
    } else if bytes[0] == b'.' && bytes.get(1).is_some_and(|byte| byte.is_ascii_digit()) {
        let mut idx = 2;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        idx
    } else {
        return None;
    };
    if idx < bytes.len() && matches!(bytes[idx], b'e' | b'E') && !text[idx..].starts_with("em") {
        let mut exp = idx + 1;
        if exp < bytes.len() && matches!(bytes[exp], b'+' | b'-') {
            exp += 1;
        }
        if exp >= bytes.len() || !bytes[exp].is_ascii_digit() {
            return None;
        }
        exp += 1;
        while exp < bytes.len() && bytes[exp].is_ascii_digit() {
            exp += 1;
        }
        idx = exp;
    }
    if let Some(unit) = unit_len(&text[idx..]) {
        idx += unit;
    }
    Some(idx)
}

/// `0xff`, `0o17` or `0b101`.
fn radix_number_end(bytes: &[u8]) -> Option<usize> {
    let is_digit: fn(&u8) -> bool = match bytes.get(..2)? {
        b"0x" => u8::is_ascii_hexdigit,
        b"0o" => |b| matches!(b, b'0'..=b'7'),
        b"0b" => |b| matches!(b, b'0' | b'1'),
        _ => return None,
    };
    let digits = bytes[2..].iter().take_while(|b| is_digit(b)).count();
    let next = bytes.get(2 + digits);
    (digits > 0 && !next.is_some_and(u8::is_ascii_alphanumeric)).then_some(2 + digits)
}

fn unit_len(text: &str) -> Option<usize> {
    const UNITS: &[&str] = &["pt", "mm", "cm", "in", "deg", "rad", "em", "fr", "%"];
    for unit in UNITS {
        let Some(rest) = text.strip_prefix(unit) else {
            continue;
        };
        let boundary = rest
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric());
        if boundary {
            return Some(unit.len());
        }
    }
    None
}

fn skip_ws(text: &str, idx: usize) -> usize {
    let bytes = text.as_bytes();
    let mut scan = CodeScan::default();
    let mut i = idx;
    while i < bytes.len() {
        if scan.line_comment || scan.block_comment > 0 {
            i = scan.step(bytes, i);
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'/' && matches!(bytes.get(i + 1), Some(&b'/') | Some(&b'*')) {
            i = scan.step(bytes, i);
            continue;
        }
        break;
    }
    i
}

/// Length of a Typst identifier. A hyphen after the first character is part of
/// the name, as in `script-size`.
fn ident_len(text: &str) -> Option<usize> {
    let first = text.chars().next()?;
    if !is_id_start(first) {
        return None;
    }
    let end = text
        .char_indices()
        .skip(1)
        .find(|(_, c)| !is_id_continue(*c))
        .map_or(text.len(), |(at, _)| at);
    Some(end)
}

fn is_id_start(c: char) -> bool {
    static XID_START: LazyLock<Regex> = LazyLock::new(|| literal(r"^\p{XID_Start}$"));
    c.is_ascii_alphabetic() || c == '_' || (!c.is_ascii() && matches_char(&XID_START, c))
}

fn is_id_continue(c: char) -> bool {
    static XID_CONTINUE: LazyLock<Regex> = LazyLock::new(|| literal(r"^\p{XID_Continue}$"));
    c.is_ascii_alphanumeric()
        || matches!(c, '_' | '-')
        || (!c.is_ascii() && matches_char(&XID_CONTINUE, c))
}

fn matches_char(class: &Regex, c: char) -> bool {
    class.is_match(c.encode_utf8(&mut [0; 4]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn assert_text(text: &str, format: Format) {
        assert_eq!(Format::detect(None, text), format, "{text:?}");
    }

    #[test]
    fn element_names_match_typst_0_15() {
        assert!(GLOBAL_SELECTORS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(SHOW_ALL.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(MATH_SELECTORS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(is_global_selector("heading"));
        assert!(is_global_selector("h"));
        assert!(is_global_selector("v"));
        assert!(is_global_selector("strong"));
        assert!(!is_global_selector("counter-display"));
        assert!(!is_global_selector("equation"));
        assert!(!is_global_selector("notes"));
        assert!(is_show_all("strong"));
        assert!(is_show_all("emph"));
        assert!(!is_show_all("h"));
        assert!(!is_show_all("v"));
        assert!(!is_show_all("bibliography"));
        assert!(!is_show_all("line"));
        assert!(module_selector("math", "equation"));
        assert!(!module_selector("math", "foo"));
        assert!(!module_selector("math", "abs"));
        assert!(!module_selector("calc", "pow"));
    }

    #[test]
    fn fixture_files_are_typst() {
        // `#set` in these files sits past the old 20-line window.
        for sample in [
            include_str!("../tests/fixtures/sample.typ"),
            include_str!("../tests/fixtures/expected.typ"),
            include_str!("../examples/paper.typ"),
        ] {
            assert_eq!(Format::detect(None, sample), Format::Typst);
            let set_at = sample
                .lines()
                .position(|line| line.contains("#set text"))
                .expect("fixture has #set");
            assert!(set_at >= 20, "line {}", set_at + 1);
        }
    }

    #[test]
    fn path_extension_wins_over_content() {
        assert_eq!(
            Format::detect(Some(Path::new("examples/paper.typ")), "# Title\n"),
            Format::Typst
        );
        assert_eq!(
            Format::detect(Some(Path::new("notes.md")), "#let ieee(\n"),
            Format::Markdown
        );
        assert_eq!(
            Format::detect(Some(Path::new("notes.txt")), "#set text(size: 12pt)\n"),
            Format::Plaintext
        );
        assert_eq!(
            Format::detect(Some(Path::new("src/main.rs")), "#set text(size: 12pt)\n"),
            Format::Typst
        );
        assert_eq!(
            Format::detect(Some(Path::new("paper.typ")), ""),
            Format::Typst
        );
    }

    #[test]
    fn template_openings_are_typst() {
        let charged_ieee = "\
// IEEE-style article.
#let ieee(
  title: [Paper Title],
  body
) = {}
";
        let unequivocal_ams = "\
// Sizes used across the template.
#let script-size = 7.97224pt
#let footnote-size = 8.50012pt
";
        let appreciated_letter = "\
// A simple letter.
#let letter(
  sender: none,
  body
) = {}
";
        let wonderous_book = "\
// A fiction book.
#let book(
  title: [Book title],
  body,
) = {}
";
        for sample in [
            charged_ieee,
            unequivocal_ams,
            appreciated_letter,
            wonderous_book,
        ] {
            assert_text(sample, Format::Typst);
        }
        assert_text("#let alert(body, fill: red) = {\n", Format::Plaintext);
        assert_text("#let alert(body, fill: red) = {}\n", Format::Typst);
        assert_text("#let s = 1\nHello there.\n", Format::Typst);
        assert_text("#set text(size: 12pt)\nHello there.\n", Format::Typst);
        assert_text("#show heading.where(level: 1): it => it\n", Format::Typst);
        assert_text("#show heading: it => it\n", Format::Typst);
        assert_text("#show: doc => doc\n", Format::Typst);
        assert_text("#show: ieee.with(title: [Paper])\n", Format::Typst);
        assert_text("#show raw: set text(size: 9pt)\n", Format::Typst);
        assert_text("#import \"chapter.typ\": item\n", Format::Typst);
        assert_text("#include \"chapter.typ\"\n", Format::Typst);
        assert_text("#context counter(page)\n", Format::Typst);
        assert_text("#context text.lang\n", Format::Typst);
    }

    #[test]
    fn a_statement_past_the_old_window_still_counts() {
        let mut lines = vec!["Just a sentence. Another one.".to_string(); 24];
        lines.push("#let script-size = 7.97224pt".to_string());
        assert_text(&lines.join("\n"), Format::Typst);

        let mut headings = vec!["Hello there.".to_string(); 24];
        headings.push("# A late heading".to_string());
        assert_text(&headings.join("\n"), Format::Markdown);
    }

    #[test]
    fn hyphenated_words_and_prose_are_not_typst() {
        assert_text(
            "#import-export is the tag. More follows.\n",
            Format::Plaintext,
        );
        assert_text("#context-menu opens on right click.\n", Format::Plaintext);
        assert_text("#include <stdio.h>\nint main;\n", Format::Plaintext);
        assert_text("#include<stdio.h>\nint main;\n", Format::Plaintext);
        assert_text("#context opens on right click. Next.\n", Format::Plaintext);
        assert_text("#let me explain the result. Next.\n", Format::Plaintext);
        assert_text("#set the table for dinner. Next.\n", Format::Plaintext);
        assert_text("#show your work in full. Next.\n", Format::Plaintext);
        assert_text(
            "#importing a module is discussed here.\n",
            Format::Plaintext,
        );
        assert_text("#show notes: bring the figures.\n", Format::Plaintext);
        assert_text("#show: tonight\n", Format::Plaintext);
        assert_text("#show notes: it => it\n", Format::Plaintext);
        assert_text("#show notes : it => it\n", Format::Plaintext);
    }

    #[test]
    fn closed_fences_do_not_decide_the_format() {
        let c_fence = "\
```c
#include <stdio.h>
#include<stdio.h>
int main(void) { return 0; }
```
Run the program. Then stop.
";
        assert_text(c_fence, Format::Plaintext);

        let typst_fence = "\
```typst
#let ieee(
#show heading.where(level: 1): it => it
#show notes: it => it
```
See the sample. Next sentence.
";
        assert_text(typst_fence, Format::Plaintext);

        let show_fence = "\
```
#show notes: it => it
```
Hello world. This stays prose.
";
        assert_text(show_fence, Format::Plaintext);

        let heading_inside = "\
```md
# Title
```
Hello world. This stays prose.
";
        assert_text(heading_inside, Format::Plaintext);

        let latex_inside = "\
```tex
\\documentclass{article}
```
Hello world. This stays prose.
";
        assert_text(latex_inside, Format::Plaintext);

        let outside = "\
```c
#include <stdio.h>
```
#let script-size = 7.97224pt
";
        assert_text(outside, Format::Typst);

        let heading_inside_statement_outside = "\
```md
# Title
```
#set text(size: 12pt)
";
        assert_text(heading_inside_statement_outside, Format::Typst);

        // A tilde line does not close a backtick fence.
        let mismatched = "\
```c
#include <stdio.h>
~~~
#let script-size = 1pt
```
After the fence.
";
        assert_text(mismatched, Format::Plaintext);
    }

    #[test]
    fn an_unclosed_fence_marker_is_not_a_fence() {
        let open_let = "\
```typst
#let ieee(
  body
) = {}
";
        assert_text(open_let, Format::Typst);

        let open_heading = "\
```md
# Title
Hello from inside an unclosed fence.
";
        assert_text(open_heading, Format::Markdown);

        let open_latex = "\
```tex
\\documentclass{article}
Hello.
";
        assert_text(open_latex, Format::Latex);
    }

    #[test]
    fn markdown_headings_win_over_typst_statements() {
        assert_text("# Title\n\n#let me explain. Next.\n", Format::Markdown);
        assert_text("# Title\n\n#set the table. Next.\n", Format::Markdown);
        assert_text("## Notes\n\n#show your work. Next.\n", Format::Markdown);
        let notes = "\
# Notes

Call #let ieee( when defining a helper. Next sentence.
The binding #let script-size = 1pt is just an example.
";
        assert_text(notes, Format::Markdown);
        let mixed = "\
# Title

#let ieee(
  body
) = {}
#let letter(
#let book(
";
        assert_text(mixed, Format::Markdown);
    }

    #[test]
    fn other_formats_still_score() {
        assert_text("\\documentclass{article}\n# Title\nHello.\n", Format::Latex);
        assert_text(
            "* Heading\n:PROPERTIES:\n:ID: abc\n:END:\n# Title\n",
            Format::Org,
        );
        assert_text("# Title\n\nHello there.\n", Format::Markdown);
        assert_text("Title\n====\n\nA paragraph. Next.\n", Format::Rst);
        assert_text("#let script-size = 1pt\n====\n", Format::Typst);
    }

    #[test]
    fn show_body_may_be_a_bare_element() {
        assert_text("#show heading: strong\n", Format::Typst);
        assert_text("#show \"hello\": strong\n", Format::Typst);
        assert_text("#show: tonight\n", Format::Plaintext);
    }

    #[test]
    fn spacing_elements_are_show_selectors() {
        assert_text("#show h: it => it\n", Format::Typst);
        assert_text("#show v: it => it\n", Format::Typst);
    }

    #[test]
    fn show_content_block_may_span_lines() {
        let rule = "\
#show heading: it => [
  The measured curve.
]
";
        assert_text(rule, Format::Typst);
    }

    #[test]
    fn dotted_selector_head_must_be_known() {
        assert_text("#show notes.where(level: 1): it => it\n", Format::Plaintext);
        assert_text("#show heading.where(level: 1): it => it\n", Format::Typst);
        assert_text("#show math.equation: it => it\n", Format::Typst);
    }

    #[test]
    fn a_closed_fence_inside_a_let_is_hidden() {
        let closed = "\
#let x = (
```
hidden #set text(size: 99pt)
```
1)
";
        assert_text(closed, Format::Typst);
        let open = "\
#let x = (
```
1)
";
        assert_text(open, Format::Plaintext);
    }

    #[test]
    fn tilde_lines_do_not_hide_typst() {
        let between = "\
~~~
#set text(size: 12pt)
~~~
See the sample.
";
        assert_text(between, Format::Typst);
        let let_between = "\
~~~c
#let ieee(
~~~
See the sample. Next sentence.
";
        assert_text(let_between, Format::Plaintext);
    }

    #[test]
    fn let_destructuring_is_typst() {
        assert_text("#let (a, b) = (1, 2)\n", Format::Typst);
    }

    #[test]
    fn an_open_call_counts_only_when_it_closes() {
        let closed = "\
#let ieee(
  body
) = body
";
        assert_text(closed, Format::Typst);
        assert_text("#let ieee( bring the figures.\n", Format::Plaintext);
        assert_text("#let x = (1\n", Format::Plaintext);
        assert_text("#set text( bring the figures.\n", Format::Plaintext);
        assert_text(
            "#let ieee( bring the figures.\n#set text(size: 12pt)\n",
            Format::Plaintext,
        );
        assert_text("#let x = (1\n#set text(size: 12pt)\n", Format::Plaintext);
        assert_text(
            "#set text( bring the figures.\n#let x = 1\n",
            Format::Plaintext,
        );
        assert_text(
            "#let ieee(\n  body\n) = body\n#set text(size: 12pt)\n",
            Format::Typst,
        );
        assert_text("#let x = (1\n)\n#set text(size: 12pt)\n", Format::Typst);
        assert_text(
            "#set text(size: 12pt)\n#let ieee( bring the figures.\n",
            Format::Typst,
        );
    }

    #[test]
    fn charged_ieee_lib_scores_from_content_without_a_typ_extension() {
        // Published @preview/charged-ieee:0.1.4 lib.typ from the Typst
        // package registry (Typst GmbH, MIT-0). sha256 starts 874df443.
        // The license text is tests/fixtures/charged-ieee/LICENSE. A //
        // comment in the caption block carries a URL fragment
        // `#discussion_r...`. The path has no extension, so the `.typ`
        // suffix cannot decide.
        let src = include_str!("../tests/fixtures/charged-ieee/lib.typ");
        let license = include_str!("../tests/fixtures/charged-ieee/LICENSE");
        assert!(license.contains("MIT No Attribution"));
        assert!(src.contains("block(below: 8.35mm, title)"));
        assert!(src.contains("#discussion_r2112947947"));
        assert_eq!(Format::detect(None, src), Format::Typst);
        assert_eq!(
            Format::detect(Some(Path::new("charged-ieee/lib")), src),
            Format::Typst
        );
    }

    #[test]
    fn expr_probe_table_matches_detection() {
        let table = include_str!("../tests/fixtures/typst-0.15.1-expressions.tsv");
        for line in table.lines() {
            if line.is_empty() || !line.contains('\t') || line.starts_with("source\t") {
                continue;
            }
            let mut cols = line.split('\t');
            let source = cols.next().expect("source").replace("\\n", "\n");
            let compiles = cols.next().expect("compiles");
            let detect = cols.next().expect("detect");
            assert!(
                compiles == "yes" || compiles == "no",
                "compiles column {compiles:?}"
            );
            let want = if detect == "typst" {
                Format::Typst
            } else if detect == "plaintext" {
                Format::Plaintext
            } else {
                panic!("detect column {detect:?}");
            };
            assert_text(&source, want);
        }
    }

    #[test]
    fn show_body_probe_table_matches_detection() {
        let table = include_str!("../tests/fixtures/typst-0.15.1-show-bodies.tsv");
        for line in table.lines() {
            if line.is_empty() || line.starts_with('#') || line.starts_with("name\t") {
                continue;
            }
            let mut cols = line.split('\t');
            let name = cols.next().expect("name");
            let show_all = cols.next().expect("show-all") == "yes";
            let selector_body = cols.next().expect("selector body") == "yes";
            assert_eq!(is_show_all(name), show_all, "show-all list {name}");
            assert_eq!(
                is_selector_body(name),
                selector_body,
                "selector-body list {name}"
            );
            let show_all_src = format!("#show: {name}\n");
            let selector_src = format!("#show heading: {name}\n");
            assert_eq!(
                Format::detect(None, &show_all_src) == Format::Typst,
                show_all,
                "{show_all_src:?}"
            );
            assert_eq!(
                Format::detect(None, &selector_src) == Format::Typst,
                selector_body,
                "{selector_src:?}"
            );
        }
    }

    #[test]
    fn evidence_matches_what_typst_compiles() {
        let cases = [
            ("#let (a, b) = (1, 2)\n", Format::Typst),
            ("#let (me) = explain the figures.\n", Format::Plaintext),
            (
                "#let (a, b) = (1, 2) and then more prose.\n",
                Format::Plaintext,
            ),
            (
                "#let script-size = 1pt and more prose.\n",
                Format::Plaintext,
            ),
            ("#show: strong\n", Format::Typst),
            ("#show: emph\n", Format::Typst),
            ("#show: h\n", Format::Plaintext),
            ("#show: v\n", Format::Plaintext),
            ("#show: bibliography\n", Format::Plaintext),
            ("#show: line\n", Format::Plaintext),
            ("#show: counter-display\n", Format::Plaintext),
            ("#show math.foo: it => it\n", Format::Plaintext),
            ("#show calc.pow: it => it\n", Format::Plaintext),
            ("#show math.equation: it => it\n", Format::Typst),
            ("#show heading.where(level: 1): it => it\n", Format::Typst),
            ("#show heading: h\n", Format::Plaintext),
            ("#show heading: line\n", Format::Plaintext),
            ("#let ieee( bring the figures.\n", Format::Plaintext),
            ("#let x = (1\n", Format::Plaintext),
            ("#set text( bring the figures.\n", Format::Plaintext),
            ("#let x = 1 + 2\n", Format::Typst),
            ("#let x = not false\n", Format::Typst),
            ("#let x = 1 not in (2, 3)\n", Format::Typst),
            ("#let x = 1 +\n", Format::Plaintext),
            ("#let x = 1 + 2 more\n", Format::Plaintext),
        ];
        for (text, format) in cases {
            assert_text(text, format);
        }
    }

    #[test]
    fn show_raw_bracket_does_not_close_the_block() {
        let rule = "\
#show heading: it => [
`]`
]
";
        assert_text(rule, Format::Typst);
    }

    #[test]
    fn import_and_include_reject_trailing_prose() {
        assert_text("#import \"chapter.typ\": item\n", Format::Typst);
        assert_text("#import \"chapter.typ\" as chapter\n", Format::Typst);
        assert_text("#include \"chapter.typ\"\n", Format::Typst);
        assert_text(
            "#import \"chapter.typ\" is how modules load.\n",
            Format::Plaintext,
        );
        assert_text(
            "#include \"chapter.typ\" is how modules load.\n",
            Format::Plaintext,
        );
        assert_text("#include \"chapter.typ\": item\n", Format::Plaintext);
        assert_text("#include \"chapter.typ\" as chapter\n", Format::Plaintext);
    }

    #[test]
    fn set_argument_list_is_immediate() {
        assert_text("#set text(size: 12pt)\n", Format::Typst);
        assert_text("#set text (size: 12pt)\n", Format::Plaintext);
    }

    fn detect_bytes(text: &str) -> (Format, u64) {
        take_detect_bytes();
        let format = Format::detect(None, text);
        (format, take_detect_bytes())
    }

    /// Twice the input may cost up to 2.7 times the bytes. Eight times the
    /// input used to be allowed twenty times the clock, and
    /// `log(20)/log(8)` is 1.44, so one doubling stays under 2.7. A scan
    /// that rereads the prefix is four times the work.
    fn assert_detect_doubles(small: u64, large: u64) {
        assert!(small > 0, "the detector looked at nothing");
        assert!(
            large.saturating_mul(10) < small.saturating_mul(27),
            "small {small} large {large}"
        );
    }

    #[test]
    fn unclosed_fences_detect_a_megabyte_quickly() {
        let line = "```not-a-closer\n";
        let fences = |bytes: usize| {
            let mut text = String::with_capacity(bytes + line.len() + 32);
            while text.len() < bytes {
                text.push_str(line);
            }
            text.push_str("#set text(size: 12pt)\n");
            text
        };
        let (small_fmt, small) = detect_bytes(&fences(32 * 1024));
        let (large_fmt, large) = detect_bytes(&fences(64 * 1024));
        assert_eq!(small_fmt, Format::Typst);
        assert_eq!(large_fmt, Format::Typst);
        assert_detect_doubles(small, large);

        // A megabyte and eight megabytes stay on the same band: eight times
        // the input may cost twenty times the bytes.
        let (one_fmt, one) = detect_bytes(&fences(1024 * 1024));
        let (eight_fmt, eight) = detect_bytes(&fences(8 * 1024 * 1024));
        assert_eq!(one_fmt, Format::Typst);
        assert_eq!(eight_fmt, Format::Typst);
        assert!(eight < one.saturating_mul(20), "1 MiB {one} 8 MiB {eight}");
    }

    #[test]
    fn an_unclosed_let_stays_linear() {
        let open = |bytes: usize| {
            let mut text = String::from("#let ieee(\n");
            let line = "bring the figures.\n";
            while text.len() < bytes {
                text.push_str(line);
            }
            text
        };
        let (small_fmt, small) = detect_bytes(&open(32 * 1024));
        let (large_fmt, large) = detect_bytes(&open(64 * 1024));
        assert_eq!(small_fmt, Format::Plaintext);
        assert_eq!(large_fmt, Format::Plaintext);
        assert_detect_doubles(small, large);

        // 1 MiB is sixteen times 64 KiB. The doubling band allows 2.7
        // for twice the input, so sixteen times the input may cost
        // 16 * 2.7 times the bytes. A scan from the first line costs 256.
        let (mega_fmt, mega) = detect_bytes(&open(1024 * 1024));
        assert_eq!(mega_fmt, Format::Plaintext);
        assert!(
            mega.saturating_mul(10) < large.saturating_mul(16 * 27),
            "64 KiB {large} 1 MiB {mega}"
        );
    }

    #[test]
    fn org_and_markdown_win_over_an_embedded_latex_command() {
        assert_text(
            "* Methods\nDr. Smith showed the bound.\nThe export names \\section{Results. More title.} in the latex block.\n",
            Format::Org,
        );
        assert_text(
            "#+title: A note\nDr. Smith showed the bound. See [cite:@smith2020].\n",
            Format::Org,
        );
        assert_text("** Nested\n\\subsection{Inside the note}\n", Format::Org);
        assert_text(
            "* TODO Write the note\n\\cite{smith2020} is mentioned.\n",
            Format::Org,
        );
        assert_text(
            "### Methods. With two sentences.\n\nPeople write \\section{Results. More title.} in prose.\n",
            Format::Markdown,
        );
        assert_text(
            "Details are in [@smith2020].\nPeople write \\section{Results} in prose.\n",
            Format::Markdown,
        );
        assert_text(
            "\\section{Results. More title.}\nDr. Smith showed the bound.\n",
            Format::Latex,
        );
        assert_text(
            "Dr. Smith showed the bound. See \\cite{smith2020}.\n",
            Format::Latex,
        );
        assert_text("\\documentclass{article}\n# Title\nHello.\n", Format::Latex);
        assert_text("\\begin{document}\nHello. Next.\n", Format::Latex);
        // Org renders a bare LaTeX environment. Org keywords keep the note Org.
        assert_text(
            "#+title: Notes\n\\begin{equation}\nE = mc^2\n\\end{equation}\nDr. Smith showed it. Next.\n",
            Format::Org,
        );
        assert_text(
            "** Derivation\n\\begin{align}\na &= b\n\\end{align}\n",
            Format::Org,
        );
        assert_text(
            "\\documentclass{article}\n#+title: not org\n\\begin{document}\nHi.\n",
            Format::Latex,
        );
        assert_text("Dr. Smith went home. He was tired.\n", Format::Plaintext);
        assert_text("A title\n=====\n\nBody text. Next.\n", Format::Rst);
        assert_text(
            "* Dr. Smith showed the bound, e.g. for smooth data. Next sentence.\n* Another item stays. Fused too.\n",
            Format::Markdown,
        );
    }

    /// Each of these asked for one more call, or one more look at the same
    /// text, for every character.
    #[test]
    fn hostile_nesting_neither_overflows_nor_stalls() {
        // A long `#let` of words, not nested groups. The depth cap would
        // make a longer chain of `+` look at the same prefix, so the
        // ratio would stay flat even if each byte reread the line.
        let words = |n: usize| format!("#let x = {}1\n", "not ".repeat(n));
        let (_, small) = detect_bytes(&words(4_000));
        let (_, large) = detect_bytes(&words(8_000));
        assert_detect_doubles(small, large);

        let deep = 200_000;
        for text in [
            format!("#let x = {}1\n", "+".repeat(deep)),
            format!("#{}1\n", "+".repeat(deep)),
            format!("#let x = {}1\n", "not ".repeat(deep)),
            format!("#let x = {}1\n", "a => ".repeat(deep)),
            format!("#let x = {}a {{}}\n", "if ".repeat(deep)),
            format!("#let x = {}\n", "(".repeat(deep)),
            format!("#let x = {}{}\n", "[".repeat(deep), "]".repeat(deep)),
            format!("#import \"a\": {}x{}\n", "(".repeat(deep), ")".repeat(deep)),
            format!(
                "#let x = {}\n{}",
                "(".repeat(deep),
                "```\n```\n".repeat(deep)
            ),
        ] {
            let (fmt, bytes) = detect_bytes(&text);
            assert_eq!(fmt, Format::Plaintext);
            // One pass looks at each byte a handful of times. A scan that
            // starts over is far past eight times the line.
            assert!(
                bytes < text.len() as u64 * 8,
                "bytes {bytes} len {}",
                text.len()
            );
        }
        assert_text(&format!("#let x = {}1\n", "+".repeat(250)), Format::Typst);
        assert_text(
            &format!("#let x = {}1\n", "+".repeat(254)),
            Format::Plaintext,
        );
    }

    #[test]
    fn a_mention_of_an_org_citation_does_not_make_the_text_org() {
        for (text, format) in [
            (
                "# Title\n\nSee [cite:docs](https://example.com).\n",
                Format::Markdown,
            ),
            ("See [cite:docs](https://example.com).\n", Format::Plaintext),
            ("# Title\n\nOrg writes [cite:@key].\n", Format::Markdown),
            (
                "\\begin{document}\nOrg writes [cite:@key].\n",
                Format::Latex,
            ),
            (
                "#set text(size: 12pt)\n// Org uses [cite:@key]\n",
                Format::Typst,
            ),
            ("It was shown before [cite:@smith2020].\n", Format::Org),
            ("It was shown [cite/t:see @smith2020 p. 3].\n", Format::Org),
            (
                "It was shown [cite:@smith2020] by \\cite{x}.\n",
                Format::Org,
            ),
        ] {
            assert_text(text, format);
        }
    }

    #[test]
    fn two_dots_or_a_rule_do_not_make_the_text_rst() {
        for (text, format) in [
            ("Wait.. what next.\n", Format::Plaintext),
            ("- item.. more\n", Format::Markdown),
            ("One.\n\n----\n\nTwo.\n", Format::Plaintext),
            ("----\n", Format::Plaintext),
            ("- item\n\n----\n\n- item\n", Format::Markdown),
            ("- item\n----\n", Format::Markdown),
            (".. note:: Text.\n", Format::Rst),
            ("   .. _target:\n", Format::Rst),
            ("====\nName\n====\n\nText.\n", Format::Rst),
            ("Name\n----\n", Format::Rst),
        ] {
            assert_text(text, format);
        }
    }

    #[test]
    fn a_command_in_the_middle_of_a_line_is_only_mentioned() {
        for (text, format) in [
            (
                "# Notes\n\nStart with `\\documentclass{article}` here.\n",
                Format::Markdown,
            ),
            (
                "# Notes\n\nClose every `\\begin{align}`.\n",
                Format::Markdown,
            ),
            ("  \\documentclass{article}\n# Title\n", Format::Latex),
            ("So \\begin{math}x\\end{math} holds.\n", Format::Latex),
            ("#+1 for this idea. Next.\n", Format::Plaintext),
            ("#+begin_src sh\nls\n#+END_SRC\n", Format::Org),
            ("#+CAPTION[short]: A long one.\n", Format::Org),
            ("#+title: Notes\n", Format::Org),
        ] {
            assert_text(text, format);
        }
    }

    /// Most org files have a blank line below a headline. One star line above a
    /// paragraph is no list then.
    #[test]
    fn a_headline_may_have_a_blank_line_below_it() {
        assert_text(
            "* Methods\n\nThe mesh is fine.\n\n* Results\n\nIt holds.\n",
            Format::Org,
        );
        assert_text("* one\n\n* two\n\nA paragraph.\n", Format::Markdown);
    }

    #[test]
    fn markdown_star_lists_thematic_breaks_and_typst_refs_do_not_misclassify() {
        // Markdown with a star list and a concluding paragraph must stay Markdown.
        assert_text(
            "# Title\n\n* first item\n* second item\n\nThis is a paragraph after the list.\n",
            Format::Markdown,
        );
        assert_text(
            "# Title\n\n* only item\n\nThis is a paragraph after the list.\n",
            Format::Markdown,
        );
        assert_text(
            "# Title\n\n* first item\n* second item\n\n## Next section\n",
            Format::Markdown,
        );
        // Star lists without headings followed by a paragraph still stay Markdown.
        assert_text(
            "* first item\n* second item\n\nA concluding paragraph.\n",
            Format::Markdown,
        );
        assert_text(
            "* first item\n\n* second item\n\n* third item\n\nA concluding paragraph.\n",
            Format::Markdown,
        );
        assert_text(
            "* first item\n  continued on next line\n* second item\n\nA concluding paragraph.\n",
            Format::Markdown,
        );
        // Thematic breaks must not look like Org headlines.
        assert_text(
            "# Title\n\nFirst paragraph.\n\n* * *\n\nSecond paragraph.\n",
            Format::Markdown,
        );
        assert_text(
            "First paragraph.\n\n* * *\n\nSecond paragraph.\n",
            Format::Markdown,
        );
        // Org with a dash list under one headline and prose under the next stays Org.
        assert_text(
            "* First\n- bullet one\n- bullet two\n\n* Second\nDr. Smith showed the bound.\n",
            Format::Org,
        );
        // Typst content blocks with `@ref` must stay Typst.
        assert_text(
            "#set text(size: 12pt)\n#figure(image(\"a.png\"), caption: [See @smith2020])\n",
            Format::Typst,
        );
        // Bracketed email addresses are not Pandoc citations.
        assert_text(
            "Contact [user@example.com] for details.\n",
            Format::Plaintext,
        );
        assert_text(
            "\\section{Intro}\nContact [user@example.com] for details.\n",
            Format::Latex,
        );
        // Author-suppressed and prefix Pandoc citations still score as Markdown.
        assert_text(
            "See [-@smith2020] and [cf. @jones2021].\n",
            Format::Markdown,
        );
    }
}
