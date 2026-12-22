use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::parser::{
    ByteSpan, FormatParser, Line, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    join_prose_gap, push_prose_line,
};

/// CommonMark 0.31.2 §4.2 ATX heading: 0–3 spaces, then 1–6 `#`, then
/// space/tab or EOL. Four spaces is indented code (ex. 80), not a heading.
static HEADING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^( {0,3}#{1,6}(?:\s+|$))(.*)$").unwrap());

static FENCED_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(`{3,}|~{3,})").unwrap());

/// Capture the language token immediately after a fence marker.
/// `lang` is `[A-Za-z0-9_+.-]+`; anything past it (info string) is ignored.
static FENCED_LANG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:`{3,}|~{3,})\s*([A-Za-z0-9_+.\-]+)").unwrap());

/// CommonMark list marker: 0–3 spaces, then `-`/`*`/`+` or 1–9 digits plus
/// `.`/`)`, then a space, a tab, or the empty rest of the line (spec 0.31.2
/// sec 5.2). Pandoc example lists use `(@)` / `(@label)` the same way.
/// Ten or more digits is prose. Four or more spaces is indented
/// code, not a list (spec 0.31.2 ex. 289). Empty markers do not interrupt
/// a paragraph (`-` after prose is setext; GitHub #326). Tab-padded (`-\t`)
/// and two-space-padded (`-  `) empty markers are list items so the next
/// unindented line is not lazy-joined (GitHub #337). One-space and
/// three-or-more spaces stay as in #329.
static LIST_ITEM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^( {0,3}(?:[-*+]|\d{1,9}[.)]|\(@[A-Za-z0-9]*\))(?:[ \t]|$))(.*)$").unwrap()
});

/// List-looking line at any indent (including 4+ spaces). LIST_ITEM_RE is
/// 0–3 only; a 4-space dash is indented code, but after a blank we still
/// need the shape so hang-relative close can hand it to snapper-tupp.
/// Digit cap matches LIST_ITEM_RE (CommonMark 1–9). Empty rest of line,
/// including a tab after the marker, is still list-looking (sec 5.2 / #337).
static LIST_LOOKING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t ]*(?:[-*+]|\d{1,9}[.)]|\(@[A-Za-z0-9]*\))(?:[ \t]|$)").unwrap()
});

/// List item at any indent. LIST_ITEM_RE is 0–3 only so a 4-space dash is
/// document-level indented code. Inside a parent item, hang ≤ indent < hang+4
/// is a nested list (pulldown / CM 5.2), not code.
static LIST_ITEM_ANY_INDENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([\t ]*(?:[-*+]|\d{1,9}[.)]|\(@[A-Za-z0-9]*\))(?:[ \t]|$))(.*)$").unwrap()
});

/// Match a markdown table row: line whose trimmed form starts and ends with `|`.
/// Also matches separator rows like `|---|---|`.
/// GFM 4.10 makes leading/trailing pipes optional; those rows are
/// classified by [`gfm_table_end`] when a delimiter row is present.
static TABLE_ROW_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\|.*\|\s*$").unwrap());

/// CommonMark setext underline: one or more `=` (level 1) or `-` (level 2),
/// optional leading indent up to three spaces, optional trailing spaces.
static SETEXT_UNDERLINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ {0,3}(?:=+|-+)\s*$").unwrap());

/// Type 1 open: `<pre` / `<script` / `<style` / `<textarea` then space, tab, `>`, or EOL.
static HTML_TYPE1_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^<(?:pre|script|style|textarea)(?:[ \t>]|$)").unwrap());

/// Type 1 close: any of the type-1 end tags; need not match the opener.
static HTML_TYPE1_CLOSE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</(?:pre|script|style|textarea)>").unwrap());

/// Type 7: a complete open or closing tag, then only whitespace.
static HTML_TYPE7_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)^
        (?:
          </[A-Za-z][A-Za-z0-9-]* \s*>
          |
          <[A-Za-z][A-Za-z0-9-]*
            (?:\s+[A-Za-z_:][A-Za-z0-9_.:-]*
              (?:\s*=\s*(?:[^\s"'=<>`]+|'[^']*'|"[^"]*"))?
            )*
            \s*/?>
        )
        \s*$"#,
    )
    .unwrap()
});

/// CommonMark type-6 block tags (case-insensitive).
static HTML_BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

pub struct MarkdownParser;

/// Close an open list item: flush accumulated prose and emit the trailing newline.
#[allow(clippy::too_many_arguments)]
fn close_list_item(
    in_list_item: &mut bool,
    list_hang: &mut Option<usize>,
    current_prose: &mut ProseBuf,
    prose_span: &mut Option<ByteSpan>,
    list_term: &mut Option<ByteSpan>,
    in_definition_list: &mut bool,
    input: &str,
    regions: &mut Vec<SpannedRegion>,
) {
    if *in_list_item {
        flush_prose_spanned(current_prose, prose_span, regions);
        if let Some(span) = list_term.take()
            && !span.is_empty()
        {
            regions.push(SpannedRegion::structure(input, span));
        }
        *in_list_item = false;
        *list_hang = None;
    }
    *in_definition_list = false;
}

/// Indent of the next non-blank line after `start`, if any.
fn next_nonblank_indent(lines: &[Line<'_>], start: usize) -> Option<usize> {
    lines[start..]
        .iter()
        .find(|l| !l.text.trim().is_empty())
        .map(|l| line_indent(l.text))
}

/// Next non-blank is a definition marker (`: ` / `~ `), including after
/// quote markers. pulldown keeps the DL open across one blank then
/// another `<dd>`.
fn next_nonblank_is_dl_marker(lines: &[Line<'_>], start: usize) -> bool {
    let Some(line) = lines[start..].iter().find(|l| !l.text.trim().is_empty()) else {
        return false;
    };
    if md_definition_list_marker_len(line.text).is_some() {
        return true;
    }
    let depth = quote_marker_depth(line.text);
    strip_quote_markers(line.text, depth)
        .is_some_and(|inner| md_definition_list_marker_len(inner).is_some())
}

fn starts_html_comment(line: &str) -> bool {
    // CM 4.6 type 2: at most three spaces. Four-space `<!--` is indented
    // code (or lazy title text), not an HTML block.
    html_block_rest(line).starts_with("<!--")
}

fn html_comment_closed(text: &str) -> bool {
    match text.find("<!--") {
        Some(i) => text[i + 4..].contains("-->"),
        None => text.contains("-->"),
    }
}

/// CommonMark 4.6 HTML block types 1–7 (type 2 is `<!--`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlBlock {
    /// `<pre` / `<script` / `<style` / `<textarea` until the matching end tag.
    /// Emitted as Code so the body is not sentence-split.
    Type1,
    /// `<!--` until `-->`. Top-level uses [`starts_html_comment`]; quoted
    /// openers construct this so `> <!--` is not lazy-joined (GitHub #340).
    Type2,
    /// `<?` until `?>`.
    Type3,
    /// `<!` + ASCII letter until `>`.
    Type4,
    /// `<![CDATA[` until `]]>`.
    Type5,
    /// Block tag (`<div`, `</p`, …) until a matching close or a following
    /// blank line (GitHub #332). May interrupt.
    Type6,
    /// Complete open/close tag until a matching close or a following blank
    /// line (GitHub #356). Unclosed type-7 must not interrupt; a closed
    /// type-7 (`<span>…</span>`) ends at the matching close so the next
    /// paragraph stays Prose.
    Type7,
}

impl HtmlBlock {
    fn can_interrupt(self) -> bool {
        !matches!(self, HtmlBlock::Type7)
    }
}

/// Strip at most three leading spaces (CommonMark HTML-block indent).
fn html_block_rest(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    &line[i..]
}

fn is_html_block_tag(name: &str) -> bool {
    HTML_BLOCK_TAGS.iter().any(|t| name.eq_ignore_ascii_case(t))
}

/// Type-6 tags with no closer (HTML void elements on the CM type-6 list).
/// snapper-56tj / snapper-18gq: nest never hits 0, so leftover following
/// prose was Structure. `param` / `track` are the remaining CM type-6 voids.
fn is_html_void_type6(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "base" | "basefont" | "col" | "frame" | "hr" | "link" | "menuitem" | "param" | "track"
    )
}

/// Type-6 start tag name on `rest` (already indent-stripped), if any.
fn type6_tag_name(rest: &str) -> Option<&str> {
    let after = if let Some(a) = rest.strip_prefix("</") {
        a
    } else {
        rest.strip_prefix('<')?
    };
    let tag_len = after
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(after.len());
    if tag_len == 0 || !is_html_block_tag(&after[..tag_len]) {
        return None;
    }
    let after_tag = &after[tag_len..];
    if after_tag.is_empty()
        || after_tag.starts_with(' ')
        || after_tag.starts_with('\t')
        || after_tag.starts_with('>')
        || after_tag.starts_with("/>")
    {
        Some(&after[..tag_len])
    } else {
        None
    }
}

fn type6_start(rest: &str) -> bool {
    type6_tag_name(rest).is_some()
}

/// Whether `after_name` (text after the tag name) is a self-closing tag.
fn html_tag_self_closes(after_name: &str) -> bool {
    match after_name.find('>') {
        Some(gt) => after_name[..gt].trim_end().ends_with('/'),
        None => false,
    }
}

/// HTML tag name length at the start of `src` (`[A-Za-z][A-Za-z0-9-]*`).
fn html_tag_name_len(src: &str) -> usize {
    let mut iter = src.chars();
    match iter.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return 0,
    }
    1 + iter
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .count()
}

/// Apply type-6 open/close tags named `tag` on `line` to `nest`.
/// Returns true when `nest` reaches 0 (the matching close is on this line).
fn apply_type6_named_tags(line: &str, tag: &str, nest: &mut i32) -> bool {
    let mut i = 0;
    while i < line.len() {
        let Some(rel) = line[i..].find('<') else {
            break;
        };
        let pos = i + rel;
        let after_lt = &line[pos + 1..];
        let (is_close, name_src) = if let Some(rest) = after_lt.strip_prefix('/') {
            (true, rest)
        } else {
            (false, after_lt)
        };
        let name_len = html_tag_name_len(name_src);
        if name_len == 0 || !name_src[..name_len].eq_ignore_ascii_case(tag) {
            i = pos + 1;
            continue;
        }
        let after_name = &name_src[name_len..];
        let delimited = after_name.is_empty()
            || after_name.starts_with(' ')
            || after_name.starts_with('\t')
            || after_name.starts_with('>')
            || after_name.starts_with('/');
        if !delimited {
            i = pos + 1;
            continue;
        }
        if is_close {
            *nest -= 1;
        } else if !html_tag_self_closes(after_name) && !is_html_void_type6(tag) {
            *nest += 1;
        }
        if *nest <= 0 {
            return true;
        }
        i = pos + 1;
    }
    false
}

fn type7_start(rest: &str) -> bool {
    if !HTML_TYPE7_RE.is_match(rest) {
        return false;
    }
    let name = rest
        .trim_start_matches('<')
        .trim_start_matches('/')
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .next()
        .unwrap_or("");
    !name.eq_ignore_ascii_case("script")
        && !name.eq_ignore_ascii_case("style")
        && !name.eq_ignore_ascii_case("pre")
        && !name.eq_ignore_ascii_case("textarea")
}

/// Type-7 start tag name on `rest` (already indent-stripped), if any.
fn type7_tag_name(rest: &str) -> Option<&str> {
    if !type7_start(rest) {
        return None;
    }
    let after = if let Some(a) = rest.strip_prefix("</") {
        a
    } else {
        rest.strip_prefix('<')?
    };
    let tag_len = html_tag_name_len(after);
    if tag_len == 0 {
        None
    } else {
        Some(&after[..tag_len])
    }
}

/// Walk from `start_idx` counting open/close tags named `tag`.
/// Returns the line where nest hits 0, or the last non-blank if unclosed.
fn named_html_end_idx(lines: &[Line<'_>], start_idx: usize, tag: &str) -> usize {
    let mut nest = 0i32;
    let mut j = start_idx;
    loop {
        let closed = apply_type6_named_tags(lines[j].text, tag, &mut nest);
        // A void tag has no body, so the block is that line. A matching
        // end tag does not end type 6 or 7; CommonMark runs to the next
        // blank line.
        if closed && is_html_void_type6(tag) {
            return j;
        }
        if j + 1 >= lines.len() || lines[j + 1].text.trim().is_empty() {
            return j;
        }
        j += 1;
    }
}

/// True when a type-7 opener at `start_idx` has a matching close before a blank.
fn type7_closed(lines: &[Line<'_>], start_idx: usize) -> bool {
    let Some(tag) = type7_tag_name(html_block_rest(lines[start_idx].text)) else {
        return false;
    };
    let mut nest = 0i32;
    let mut j = start_idx;
    loop {
        if apply_type6_named_tags(lines[j].text, tag, &mut nest) {
            return true;
        }
        if j + 1 >= lines.len() || lines[j + 1].text.trim().is_empty() {
            return false;
        }
        j += 1;
    }
}

fn html_block_kind(line: &str) -> Option<HtmlBlock> {
    let rest = html_block_rest(line);
    if HTML_TYPE1_OPEN_RE.is_match(rest) {
        return Some(HtmlBlock::Type1);
    }
    if rest.starts_with("<!--") {
        return Some(HtmlBlock::Type2);
    }
    if rest.starts_with("<?") {
        return Some(HtmlBlock::Type3);
    }
    if rest.starts_with("<![CDATA[") {
        return Some(HtmlBlock::Type5);
    }
    if rest.starts_with("<!") && rest.len() > 2 && rest.as_bytes()[2].is_ascii_alphabetic() {
        return Some(HtmlBlock::Type4);
    }
    if type6_start(rest) {
        return Some(HtmlBlock::Type6);
    }
    if type7_start(rest) {
        return Some(HtmlBlock::Type7);
    }
    None
}

fn html_block_line_ends(line: &str, kind: HtmlBlock) -> bool {
    match kind {
        HtmlBlock::Type1 => HTML_TYPE1_CLOSE_RE.is_match(line),
        HtmlBlock::Type2 => line.contains("-->"),
        HtmlBlock::Type3 => line.contains("?>"),
        HtmlBlock::Type4 => line.contains('>'),
        HtmlBlock::Type5 => line.contains("]]>"),
        HtmlBlock::Type6 | HtmlBlock::Type7 => false,
    }
}

fn html_block_end_idx(kind: HtmlBlock, lines: &[Line<'_>], start_idx: usize) -> usize {
    match kind {
        HtmlBlock::Type6 | HtmlBlock::Type7 => {
            // CommonMark 0.31.2: type 6 and 7 end at the next blank line.
            // A matching end tag does not end the block. Void tags still
            // stop on the tag line.
            let rest = html_block_rest(lines[start_idx].text);
            let tag = if kind == HtmlBlock::Type6 {
                type6_tag_name(rest)
            } else {
                type7_tag_name(rest)
            };
            if let Some(tag) = tag {
                return named_html_end_idx(lines, start_idx, tag);
            }
            let mut j = start_idx;
            while j + 1 < lines.len() && !lines[j + 1].text.trim().is_empty() {
                j += 1;
            }
            j
        }
        _ => {
            if html_block_line_ends(lines[start_idx].text, kind) {
                return start_idx;
            }
            let mut j = start_idx + 1;
            while j < lines.len() {
                if html_block_line_ends(lines[j].text, kind) {
                    return j;
                }
                j += 1;
            }
            lines.len().saturating_sub(1)
        }
    }
}

/// Consume a CommonMark HTML block starting at `start_idx`. Returns the next index.
fn emit_html_block(
    kind: HtmlBlock,
    lines: &[Line<'_>],
    start_idx: usize,
    input: &str,
    regions: &mut Vec<SpannedRegion>,
) -> usize {
    let end_idx = html_block_end_idx(kind, lines, start_idx);
    emit_html_span(kind, lines, start_idx, end_idx, input, regions)
}

fn emit_html_span(
    kind: HtmlBlock,
    lines: &[Line<'_>],
    start_idx: usize,
    end_idx: usize,
    input: &str,
    regions: &mut Vec<SpannedRegion>,
) -> usize {
    if kind == HtmlBlock::Type1 {
        let header = lines[start_idx].span();
        if end_idx == start_idx {
            let empty = ByteSpan::new(lines[start_idx].end, lines[start_idx].end);
            regions.push(SpannedRegion::code(input, None, header, empty, empty));
        } else {
            let body = ByteSpan::new(lines[start_idx].end, lines[end_idx].start);
            let footer = lines[end_idx].span();
            regions.push(SpannedRegion::code(input, None, header, body, footer));
        }
    } else {
        let start = lines[start_idx].start;
        let end = lines[end_idx].end;
        regions.push(SpannedRegion::structure(input, ByteSpan::new(start, end)));
    }
    end_idx + 1
}

/// Inner text of a line that still belongs to a quote of `depth`.
/// `None` when the line left the quote. HTML blocks have no lazy
/// continuation (CommonMark 5.1), so an unquoted line ends the block.
fn quoted_html_inner(line: &str, depth: usize) -> Option<&str> {
    if quote_marker_depth(line) < depth {
        return None;
    }
    strip_quote_markers(line, depth)
}

fn quoted_html_next_continues(lines: &[Line<'_>], j: usize, depth: usize) -> bool {
    j + 1 < lines.len()
        && quoted_html_inner(lines[j + 1].text, depth).is_some_and(|t| !t.trim().is_empty())
}

/// Walk a quoted HTML block counting open/close tags named `tag`.
fn quoted_named_html_end_idx(
    lines: &[Line<'_>],
    start_idx: usize,
    depth: usize,
    tag: &str,
) -> usize {
    let mut nest = 0i32;
    let mut j = start_idx;
    loop {
        if let Some(inner) = quoted_html_inner(lines[j].text, depth) {
            let closed = apply_type6_named_tags(inner, tag, &mut nest);
            if closed && is_html_void_type6(tag) {
                return j;
            }
        } else {
            return j.saturating_sub(1).max(start_idx);
        }
        if !quoted_html_next_continues(lines, j, depth) {
            return j;
        }
        j += 1;
    }
}

/// True when a quoted type-7 opener has a matching close before the quote ends.
fn quoted_type7_closed(lines: &[Line<'_>], start_idx: usize, depth: usize) -> bool {
    let Some(tag) = quoted_html_inner(lines[start_idx].text, depth)
        .and_then(|t| type7_tag_name(html_block_rest(t)))
    else {
        return false;
    };
    let mut nest = 0i32;
    let mut j = start_idx;
    loop {
        if let Some(inner) = quoted_html_inner(lines[j].text, depth) {
            if apply_type6_named_tags(inner, tag, &mut nest) {
                return true;
            }
        } else {
            return false;
        }
        if !quoted_html_next_continues(lines, j, depth) {
            return false;
        }
        j += 1;
    }
}

/// Quoted HTML-block end (GitHub #340). Same type rules as
/// [`html_block_end_idx`], but only while the line stays in the quote.
fn quoted_html_block_end_idx(
    kind: HtmlBlock,
    lines: &[Line<'_>],
    start_idx: usize,
    depth: usize,
) -> usize {
    match kind {
        HtmlBlock::Type6 | HtmlBlock::Type7 => {
            let tag = quoted_html_inner(lines[start_idx].text, depth).and_then(|t| {
                let rest = html_block_rest(t);
                if kind == HtmlBlock::Type6 {
                    type6_tag_name(rest)
                } else {
                    type7_tag_name(rest)
                }
            });
            if let Some(tag) = tag {
                return quoted_named_html_end_idx(lines, start_idx, depth, tag);
            }
            let mut j = start_idx;
            while quoted_html_next_continues(lines, j, depth) {
                j += 1;
            }
            j
        }
        _ => {
            if quoted_html_inner(lines[start_idx].text, depth)
                .is_some_and(|t| html_block_line_ends(t, kind))
            {
                return start_idx;
            }
            let mut j = start_idx + 1;
            while j < lines.len() {
                match quoted_html_inner(lines[j].text, depth) {
                    None => return j.saturating_sub(1).max(start_idx),
                    Some(t) if html_block_line_ends(t, kind) => return j,
                    Some(_) => j += 1,
                }
            }
            lines.len().saturating_sub(1)
        }
    }
}

/// Type 2 (`<!--`) or types 1/3–7 on already-stripped quote content.
fn quoted_html_kind(inner: &str) -> Option<HtmlBlock> {
    if html_block_rest(inner).starts_with("<!--") {
        Some(HtmlBlock::Type2)
    } else {
        html_block_kind(inner)
    }
}

fn emit_quoted_html_block(
    kind: HtmlBlock,
    lines: &[Line<'_>],
    start_idx: usize,
    depth: usize,
    input: &str,
    regions: &mut Vec<SpannedRegion>,
) -> usize {
    let end_idx = quoted_html_block_end_idx(kind, lines, start_idx, depth);
    emit_html_span(kind, lines, start_idx, end_idx, input, regions)
}

/// Two or more trailing spaces, or an unescaped trailing backslash.
/// Returns `(content_len, hard_at)` relative to `text`.
fn hard_break_rel(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    if !bytes.is_empty() && *bytes.last().unwrap() == b'\\' {
        let mut n = 0usize;
        let mut i = bytes.len();
        while i > 0 && bytes[i - 1] == b'\\' {
            n += 1;
            i -= 1;
        }
        if n % 2 == 1 {
            return Some((text.len() - 1, text.len() - 1));
        }
        return None;
    }
    let stripped = text.trim_end_matches(' ');
    if text.len() - stripped.len() >= 2 {
        return Some((stripped.len(), stripped.len()));
    }
    None
}

struct ProseAcc<'a> {
    text: &'a mut ProseBuf,
    span: &'a mut Option<ByteSpan>,
    term: &'a mut Option<ByteSpan>,
}

/// Append `line.text[piece_from..]` to the running prose buffer.
///
/// A hard break flushes prose and emits the break (spaces or `\`, plus the
/// line terminator) as Structure so splice copies those source bytes.
fn append_piece(
    acc: &mut ProseAcc<'_>,
    line: &Line<'_>,
    piece_from: usize,
    join_space: bool,
    include_term_if_soft: bool,
    input: &str,
    regions: &mut Vec<SpannedRegion>,
) {
    let piece = &line.text[piece_from..];
    // A line whose first non-space is `:` is a definition. A space
    // before it turns that definition into a paragraph.
    let keep_def = piece_from == 0
        && join_space
        && !acc.text.is_empty()
        && crate::line_start::markdown_definition_line(line.text);
    if keep_def {
        acc.text.push('\n');
    }
    let join_space = join_space && !keep_def;
    if let Some((content_end, hard_at)) = hard_break_rel(piece) {
        let raw = &piece[..content_end];
        let trimmed = raw.trim_start();
        let left = raw.len() - trimmed.len();
        if !trimmed.is_empty() {
            if !acc.text.is_empty() && join_space {
                join_prose_gap(acc.text);
            }
            acc.text.push_str(trimmed);
            let start = line.start + piece_from + left;
            let end = line.start + piece_from + content_end;
            match acc.span {
                None => *acc.span = Some(ByteSpan::new(start, end)),
                Some(s) => s.end = end,
            }
        }
        // A break that is the whole piece appends no word, so the prose it
        // flushes came from earlier lines and its span already covers that
        // line's terminator. The reflow regenerates that terminator as the
        // prose's own trailing newline, which a hard-break suppression then
        // deletes. Hand the terminator to the tree instead.
        let mut flushed = false;
        if trimmed.is_empty()
            && let Some(span) = *acc.span
        {
            let covered = &input[span.start..span.end];
            let nl = if covered.ends_with("\r\n") {
                2
            } else if covered.ends_with('\n') {
                1
            } else {
                0
            };
            if nl > 0 {
                *acc.span = Some(ByteSpan::new(span.start, span.end - nl));
                flush_prose_spanned(acc.text, acc.span, regions);
                regions.push(SpannedRegion::structure(
                    input,
                    ByteSpan::new(span.end - nl, span.end),
                ));
                flushed = true;
            }
        }
        if !flushed {
            flush_prose_spanned(acc.text, acc.span, regions);
            // The previous line kept its terminator out of the prose span and
            // parked it here, so dropping it leaves that newline in no region
            // at all. Reindenting the prose moves the line onto the branch
            // above, which does give the newline a region, and the two trees
            // then disagree over bytes neither rewrite touched.
            if trimmed.is_empty()
                && let Some(span) = acc.term.take()
                && !span.is_empty()
            {
                regions.push(SpannedRegion::structure(input, span));
            }
        }
        let hard = ByteSpan::new(line.start + piece_from + hard_at, line.end);
        if !hard.is_empty() {
            regions.push(SpannedRegion::structure(input, hard));
        }
        *acc.term = None;
        return;
    }
    if piece_from == 0 {
        push_prose_line(acc.text, acc.span, line, join_space, include_term_if_soft);
        *acc.term = if include_term_if_soft {
            None
        } else {
            Some(line.terminator_span())
        };
        return;
    }
    if !piece.is_empty() {
        if !acc.text.is_empty() && join_space {
            join_prose_gap(acc.text);
        }
        acc.text.push_str(piece);
        let start = line.start + piece_from;
        let end = line.start + line.text.len();
        match acc.span {
            None => *acc.span = Some(ByteSpan::new(start, end)),
            Some(s) => s.end = end,
        }
    }
    *acc.term = Some(line.terminator_span());
}

/// True when `line` is a CommonMark setext underline (`===` or `---`).
fn is_setext_underline(line: &str) -> bool {
    let trimmed = line.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    SETEXT_UNDERLINE_RE.is_match(trimmed)
}

/// CommonMark 0.31.2 §4.1 thematic break: 0–3 spaces of indentation,
/// then three or more matching `-` / `*` / `_`, each optionally followed
/// by spaces or tabs. A leading tab is indent ≥ 4, so not a break.
fn is_thematic_break(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    if i >= bytes.len() {
        return false;
    }
    let marker = bytes[i];
    if !matches!(marker, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == marker {
            count += 1;
            i += 1;
        } else if b == b' ' || b == b'\t' {
            i += 1;
        } else {
            return false;
        }
    }
    count >= 3
}

/// Strip at most three leading spaces. A leading tab is indent ≥ 4.
fn md_leaf_rest(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    if bytes.first() == Some(&b'\t') {
        return None;
    }
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'\t' {
        return None;
    }
    Some(&line[i..])
}

/// pulldown `scan_definition_list_definition_marker_with_indent`
/// (`ENABLE_DEFINITION_LIST`): 0–3 spaces, `:`, then following spaces.
/// Five or more spaces after `:` keep only one (same padding rule as
/// list markers). Hang width is the whole marker, including the colon.
///
/// Pandoc also takes `~`, and only with a blank behind it. `~5 GB` and
/// `~~strike~~` are text.
pub(crate) fn md_definition_list_marker_len(line: &str) -> Option<usize> {
    // `:::` is a pandoc div fence. One colon plus zero spaces would
    // otherwise mark it, and the line above would become a title.
    if is_pandoc_div_fence(line) {
        return None;
    }
    let rest = md_leaf_rest(line)?;
    let indent = line.len() - rest.len();
    let after = match rest.strip_prefix(':') {
        Some(after) => after,
        None => rest
            .strip_prefix('~')
            .filter(|after| after.is_empty() || after.starts_with([' ', '\t']))?,
    };
    let spaces = after.bytes().take_while(|&b| b == b' ').count();
    let consumed = if spaces >= 5 { 1 } else { spaces };
    Some(indent + 1 + consumed)
}

/// Reclassify pending paragraph text as a definition-list title.
fn flush_prose_as_structure(
    prose: &mut ProseBuf,
    prose_span: &mut Option<ByteSpan>,
    input: &str,
    regions: &mut Vec<SpannedRegion>,
) {
    if prose.is_empty() {
        return;
    }
    let span = prose_span.take().unwrap_or(ByteSpan::new(0, 0));
    prose.clear();
    if !span.is_empty() {
        regions.push(SpannedRegion::structure(input, span));
    }
}

/// Label length inside `[...]` (bytes after the opening `[`).
/// CommonMark: at least one non-space, at most 999 chars, no unescaped `[`.
fn scan_md_link_label(after_open: &str) -> Option<usize> {
    let mut i = 0;
    let mut nonempty = false;
    let mut chars = 0usize;
    while i < after_open.len() {
        let rest = &after_open[i..];
        let ch = rest.chars().next()?;
        if ch == '\\' {
            nonempty = true;
            chars += 1;
            i += ch.len_utf8();
            if let Some(escaped) = after_open[i..].chars().next() {
                i += escaped.len_utf8();
            }
            continue;
        }
        if ch == ']' {
            if !nonempty || chars > 999 {
                return None;
            }
            return Some(i);
        }
        if ch == '[' {
            return None;
        }
        if !ch.is_whitespace() {
            nonempty = true;
        }
        chars += 1;
        i += ch.len_utf8();
    }
    None
}

/// Link destination length at the start of `s` (pointy `<...>` or a
/// non-space run with balanced parens). Empty dest only via `<>`.
fn scan_md_link_dest(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() == Some(&b'<') {
        let mut i = 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' | b'\r' | b'<' => return None,
                b'>' => return Some(i + 1),
                b'\\' if i + 1 < bytes.len() => i += 2,
                _ => i += 1,
            }
        }
        return None;
    }
    let mut i = 0;
    let mut nest = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            0x00..=0x20 => break,
            b'(' => nest += 1,
            b')' => {
                if nest == 0 {
                    break;
                }
                nest -= 1;
            }
            b'\\' if i + 1 < bytes.len() => i += 1,
            _ => {}
        }
        i += 1;
    }
    if nest != 0 || i == 0 {
        return None;
    }
    Some(i)
}

/// True when `s` is a complete link title (`"..."` / `'...'` / `(...)`)
/// plus optional trailing spaces or tabs.
fn rest_is_md_link_title(s: &str) -> bool {
    rest_is_md_link_title_inner(s, false)
}

/// CM 0.31.2 §4.7 ex. 196: a title may span physical lines.
fn rest_is_md_link_title_allowing_newlines(s: &str) -> bool {
    rest_is_md_link_title_inner(s, true)
}

fn rest_is_md_link_title_inner(s: &str, allow_newline: bool) -> bool {
    let t = s.trim_end_matches([' ', '\t']);
    if t.len() < 2 {
        return false;
    }
    let bytes = t.as_bytes();
    let close = match bytes[0] {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return false,
    };
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b if b == close => return i + 1 == bytes.len(),
            b'\n' | b'\r' if !allow_newline => return false,
            _ => i += 1,
        }
    }
    false
}

/// Remainder after 0–3 spaces and `[label]:`. None if the line is not
/// an LRD opener. Four-space / tab indent is indented code, not a definition.
fn after_link_ref_colon(line: &str) -> Option<&str> {
    let rest = md_leaf_rest(line)?;
    if is_footnote_definition(line) {
        return None;
    }
    let after_open = rest.strip_prefix('[')?;
    let label_len = scan_md_link_label(after_open)?;
    let after_label = &after_open[label_len..];
    let after_close = after_label.strip_prefix(']')?;
    after_close.strip_prefix(':')
}

/// CommonMark 0.31.2 §4.7 link-reference definition on one physical line:
/// 0–3 spaces, `[label]:`, dest, optional title.
fn is_link_reference_definition(line: &str) -> bool {
    let Some(after_colon) = after_link_ref_colon(line) else {
        return false;
    };
    let after_ws = after_colon.trim_start_matches([' ', '\t']);
    let Some(dest_len) = scan_md_link_dest(after_ws) else {
        return false;
    };
    let after_dest = after_ws[dest_len..].trim_start_matches([' ', '\t']);
    after_dest.is_empty() || rest_is_md_link_title(after_dest)
}

/// `[label]:` with dest omitted on this physical line. CM 4.7 allows dest
/// after one line ending.
fn is_link_reference_label_only(line: &str) -> bool {
    let Some(after_colon) = after_link_ref_colon(line) else {
        return false;
    };
    after_colon.bytes().all(|b| b == b' ' || b == b'\t')
}

/// Dest plus optional title on the line after `[label]:`. Dest may be
/// indented (CM ex. 204); that indent is LRD whitespace, not code.
fn is_link_dest_continuation(line: &str) -> bool {
    if line.trim().is_empty() {
        return false;
    }
    dest_and_optional_title(line).is_some()
}

/// True when the dest continuation already carries a title, so a further
/// title line must not be consumed.
fn dest_line_has_title(line: &str) -> bool {
    dest_and_optional_title(line) == Some(true)
}

fn dest_and_optional_title(line: &str) -> Option<bool> {
    let after_ws = line.trim_start_matches([' ', '\t']);
    let dest_len = scan_md_link_dest(after_ws)?;
    let after_dest = after_ws[dest_len..].trim_start_matches([' ', '\t']);
    if after_dest.is_empty() {
        Some(false)
    } else if rest_is_md_link_title(after_dest) {
        Some(true)
    } else {
        None
    }
}

/// Optional title on the line after `[label]: dest` (`"title"` / `'title'` / `(title)`).
/// Indent is LRD whitespace, not indented code (CM 0.31.2 ex. 193).
fn is_link_title_continuation(line: &str) -> bool {
    rest_is_md_link_title(line.trim_start_matches([' ', '\t']))
}

fn is_link_title_opener(line: &str) -> bool {
    matches!(
        line.trim_start_matches([' ', '\t']).as_bytes().first(),
        Some(b'"' | b'\'' | b'(')
    )
}

/// Last line index of a complete (possibly spanning) LRD title starting at
/// `start`. CM 0.31.2 §4.7 ex. 196.
fn lrd_title_span_end(lines: &[Line<'_>], start: usize) -> Option<usize> {
    lrd_title_span_end_inner(lines, start, None)
}

fn quoted_lrd_title_span_end(lines: &[Line<'_>], start: usize, depth: usize) -> Option<usize> {
    lrd_title_span_end_inner(lines, start, Some(depth))
}

fn lrd_title_line_inner(line: &str, depth: Option<usize>) -> Option<&str> {
    match depth {
        Some(d) => strip_quote_markers(line, d),
        None => Some(line),
    }
}

fn lrd_title_span_end_inner(
    lines: &[Line<'_>],
    start: usize,
    depth: Option<usize>,
) -> Option<usize> {
    let first = lrd_title_line_inner(lines.get(start)?.text, depth)?;
    let first_t = first.trim_start_matches([' ', '\t']);
    if is_link_title_continuation(first) {
        return Some(start);
    }
    if !is_link_title_opener(first_t) {
        return None;
    }
    let mut acc = first_t.to_string();
    for (j, line) in lines.iter().enumerate().skip(start + 1) {
        let inner = lrd_title_line_inner(line.text, depth)?;
        if inner.trim().is_empty() {
            return None;
        }
        // pulldown `scan_refdef_title` aborts on a paragraph interrupt.
        if is_setext_underline(inner)
            || HEADING_RE.is_match(inner)
            || is_thematic_break(inner)
            || FENCED_CODE_RE.is_match(inner.trim_start())
            || quote_marker_depth(inner) > 0
            || list_interrupts_paragraph(inner)
            || html_block_kind(inner).is_some_and(|k| k.can_interrupt())
        {
            return None;
        }
        acc.push('\n');
        acc.push_str(inner.trim_start_matches([' ', '\t']));
        if rest_is_md_link_title_allowing_newlines(&acc) {
            return Some(j);
        }
    }
    None
}

fn lrd_stays_in_list(in_list_item: bool, list_hang: Option<usize>, line: &str) -> bool {
    in_list_item && list_hang.is_some_and(|hang| line_indent(line) >= hang)
}

/// Byte length of a pulldown `ENABLE_FOOTNOTES` opener: 0–3 spaces,
/// `[^id]:`, then following spaces. Trailing spaces stay in the marker
/// so the same-line body is leftover Prose (GitHub #410).
pub(crate) fn md_footnote_definition_marker_len(line: &str) -> Option<usize> {
    let rest = md_leaf_rest(line)?;
    let indent = line.len() - rest.len();
    let after = rest.strip_prefix("[^")?;
    let rb = after.find(']')?;
    let label = &after[..rb];
    if label.is_empty() || label.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let after_colon = after[rb + 1..].strip_prefix(':')?;
    let spaces = after_colon
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    Some(indent + 2 + rb + 1 + 1 + spaces)
}

/// pulldown `ENABLE_FOOTNOTES`: `[^id]:` with 0–3 spaces of indent.
/// The label has no whitespace (GFM / GitHub).
fn is_footnote_definition(line: &str) -> bool {
    md_footnote_definition_marker_len(line).is_some()
}

/// Indented footnote body line (pulldown GFM continuation).
/// pulldown `scan_containers` continues only on 4 spaces (or a tab).
fn is_footnote_continuation(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    let prefix = &line[..line.len() - trimmed.len()];
    prefix.contains('\t') || prefix.len() >= 4
}

/// Last line of a footnote definition starting at `start` (opener plus
/// immediately indented continuations). A blank ends the block so a
/// following unindented paragraph stays Prose.
fn footnote_def_end(lines: &[Line<'_>], start: usize) -> usize {
    let mut end = start;
    let mut j = start + 1;
    while j < lines.len() {
        if lines[j].text.trim().is_empty() {
            let mut k = j + 1;
            while k < lines.len() && lines[k].text.trim().is_empty() {
                k += 1;
            }
            if k < lines.len() && is_footnote_continuation(lines[k].text) {
                end = k;
                j = k + 1;
                continue;
            }
            break;
        }
        if !is_footnote_continuation(lines[j].text) {
            break;
        }
        end = j;
        j += 1;
    }
    end
}

/// Leading whitespace width in bytes (`trim_start` prefix).
fn line_indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// CommonMark 4.4 indented-code line: a tab, or at least four spaces, then
/// non-whitespace. Blank lines are not openers; they end or continue a block.
fn is_indented_code_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    let prefix = &line[..line.len() - trimmed.len()];
    prefix.contains('\t') || prefix.len() >= 4
}

/// pulldown `ENABLE_GFM` `scan_blockquote_tag`: after the `>` prefix, a
/// line that is only `[!NOTE]` / `[!TIP]` / `[!IMPORTANT]` / `[!WARNING]` /
/// `[!CAUTION]` (case-insensitive, trailing space ok). Extra text on the
/// same line is a regular quote, not an alert.
fn is_gfm_alert_marker(text: &str) -> bool {
    let t = text.trim();
    let Some(rest) = t.strip_prefix("[!") else {
        return false;
    };
    let Some(close) = rest.find(']') else {
        return false;
    };
    if close + 1 != rest.len() {
        return false;
    }
    matches!(
        rest[..close].to_ascii_uppercase().as_str(),
        "NOTE" | "TIP" | "IMPORTANT" | "WARNING" | "CAUTION"
    )
}

/// After `>`, the optional following space may be a tab (CM 2.2 / 5.1).
fn quote_after_gt(after: &str) -> &str {
    after
        .strip_prefix(' ')
        .or_else(|| after.strip_prefix('\t'))
        .unwrap_or(after)
}

/// Count CommonMark blockquote markers at the start of `line`.
/// Each marker is `>` plus an optional space or tab. A marker may be
/// indented 0–3 spaces ([`html_block_rest`]); four spaces or a tab is
/// not a first `>` opener. After one marker the remainder is a new
/// block and may start another `>` indented 0–3 spaces, so `>  >` /
/// `>   >` / `>\t>` are depth 2 (GitHub #259).
fn quote_marker_depth(line: &str) -> usize {
    let mut rest = line;
    let mut depth = 0;
    loop {
        rest = html_block_rest(rest);
        let Some(after) = rest.strip_prefix('>') else {
            break;
        };
        depth += 1;
        rest = quote_after_gt(after);
    }
    depth
}

/// Strip exactly `depth` blockquote markers (`>` plus optional space
/// or tab). Indent before each marker matches [`quote_marker_depth`]:
/// 0–3 spaces only.
fn strip_quote_markers(line: &str, depth: usize) -> Option<&str> {
    if depth == 0 {
        return Some(line);
    }
    let mut rest = line;
    for _ in 0..depth {
        rest = html_block_rest(rest);
        rest = rest.strip_prefix('>')?;
        rest = quote_after_gt(rest);
    }
    Some(rest)
}

/// CommonMark 5.2 empty list item: marker then no payload. After quote
/// markers, `> -` / `> *` / `> +` / `> 1.` is a blockquote whose only
/// block is that empty item. An unquoted next line cannot lazily continue
/// it (GitHub #339).
fn is_empty_list_item(text: &str) -> bool {
    LIST_ITEM_RE
        .captures(text)
        .is_some_and(|caps| caps.get(2).is_none_or(|m| m.as_str().is_empty()))
}

/// CommonMark 5.2 hang width. A marker at EOL (no trailing space) is W+1;
/// `- ` / `1. ` / `-\t` stay `marker.len()`.
fn list_marker_hang(marker: &str) -> usize {
    if marker.ends_with(' ') || marker.ends_with('\t') {
        marker.len()
    } else {
        marker.len() + 1
    }
}

/// Empty list-item remainder: EOL (#329), or exactly one leftover space
/// so `-  ` is empty (GitHub #337). Three or more spaces stay content.
fn list_item_rest_is_empty(rest: &str) -> bool {
    rest.is_empty() || rest == " "
}

/// Bytes of a two-space empty pad (`-  `) to fold into the marker span.
fn list_item_empty_pad(rest: &str) -> usize {
    usize::from(rest == " ")
}

/// Block that starts in the text after a list marker: ATX heading,
/// thematic break, HTML block, or GFM table. The returned index is the
/// last source line of that block. A fence is handled by the caller so
/// the body stays `Code`.
fn list_remainder_raw_end(lines: &[Line<'_>], start: usize, rest: &str) -> Option<usize> {
    let content = rest.trim_start();
    if content.is_empty() || FENCED_CODE_RE.is_match(content) {
        return None;
    }
    if HEADING_RE.is_match(content) || is_thematic_break(content) {
        return Some(start);
    }
    if let Some(kind) = html_block_kind(content) {
        return Some(match kind {
            HtmlBlock::Type6 | HtmlBlock::Type7 => {
                let tag = if kind == HtmlBlock::Type6 {
                    type6_tag_name(content)
                } else {
                    type7_tag_name(content)
                };
                if let Some(tag) = tag {
                    named_html_end_idx(lines, start, tag)
                } else {
                    let mut j = start;
                    while j + 1 < lines.len() && !lines[j + 1].text.trim().is_empty() {
                        j += 1;
                    }
                    j
                }
            }
            _ => {
                if html_block_line_ends(content, kind)
                    || html_block_line_ends(lines[start].text, kind)
                {
                    start
                } else {
                    let mut j = start + 1;
                    while j < lines.len() && !html_block_line_ends(lines[j].text, kind) {
                        j += 1;
                    }
                    j.min(lines.len().saturating_sub(1))
                }
            }
        });
    }
    let header = gfm_table_cells(content)?;
    let delim = lines.get(start + 1)?;
    let dcells = gfm_table_cells(delim.text)?;
    if header.len() != dcells.len() || !dcells.iter().all(|c| is_gfm_delimiter_cell(c)) {
        return None;
    }
    let header_indent = line_indent(delim.text);
    let mut end = start + 1;
    for (j, line) in lines.iter().enumerate().skip(start + 2) {
        if !continues_gfm_table(line.text, header_indent) {
            break;
        }
        end = j;
    }
    Some(end)
}

/// CommonMark 5.2 hang: marker width after quote markers (`- ` is 2,
/// `1. ` is 3, lone `-` is W+1). A setext underline shallower than this
/// hang is lazy paragraph text, not a closer (GitHub #261).
fn list_opener_hang(line: &str) -> Option<usize> {
    let depth = quote_marker_depth(line);
    let body = strip_quote_markers(line, depth)?;
    let caps = LIST_ITEM_RE.captures(body)?;
    let marker = caps.get(1).unwrap().as_str();
    // Empty list items do not interrupt a paragraph (GitHub #326 / #337).
    // After prose, lone `-` / `-  ` / `-\t` is a setext underline, not a list.
    if caps
        .get(2)
        .is_none_or(|m| list_item_rest_is_empty(m.as_str()))
    {
        return None;
    }
    let token = marker.trim();
    // Pandoc `(@)` / `(@label)` interrupts like a bullet. It is not an
    // ordered marker, so the start-at-1 rule does not apply.
    if token.starts_with("(@") && token.ends_with(')') {
        return Some(list_marker_hang(marker));
    }
    if !token.starts_with(['-', '*', '+']) {
        let digits = token.trim_end_matches(['.', ')']);
        if digits.parse::<u32>().ok()? != 1 {
            // Start != 1 cannot interrupt a paragraph (CM 5.2 ex. 301-302).
            return None;
        }
    }
    Some(list_marker_hang(marker))
}

/// Hang of any non-empty list opener, including start != 1. Used for
/// setext-in-list pairing at a block boundary (CM 4.3).
fn list_item_hang(line: &str) -> Option<usize> {
    let depth = quote_marker_depth(line);
    let body = strip_quote_markers(line, depth)?;
    let caps = LIST_ITEM_RE.captures(body)?;
    let marker = caps.get(1).unwrap().as_str();
    if caps
        .get(2)
        .is_none_or(|m| list_item_rest_is_empty(m.as_str()))
    {
        return None;
    }
    Some(list_marker_hang(marker))
}

/// Bullet, or ordered start 1, can interrupt an open paragraph.
fn list_interrupts_paragraph(line: &str) -> bool {
    list_opener_hang(line).is_some()
}

/// List-item captures: 0–3 spaces at a block boundary, or hang ≤ indent < hang+4
/// inside a parent item (nested list, not hang+4 indented code).
fn list_item_captures<'a>(
    line: &'a str,
    in_list_item: bool,
    list_hang: Option<usize>,
) -> Option<regex::Captures<'a>> {
    if let Some(caps) = LIST_ITEM_RE.captures(line) {
        return Some(caps);
    }
    if in_list_item && let Some(hang) = list_hang {
        let ind = line_indent(line);
        if ind >= hang && ind < hang + 4 && LIST_LOOKING_RE.is_match(line) {
            return LIST_ITEM_ANY_INDENT_RE.captures(line);
        }
    }
    None
}

/// One line in the compact-term look-ahead that decides a definition title.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactTerm {
    /// `: ` / `~ ` definition marker. The value is the raw line indent.
    Marker(usize),
    /// A line the look-ahead can walk through when the indent allows it.
    Term(usize),
    /// Blank line, heading, thematic break, or fence. The look-ahead stops.
    Stop,
}

/// Definition-marker answers for every source line.
///
/// Each line is classified once. A term run records where it ends and the
/// lowest indent inside it, so a later query is a couple of index reads.
/// Walking the tail again on every line of a blank-free paragraph repeats
/// the same classification for every earlier line.
struct DlLookahead {
    kind: Vec<CompactTerm>,
    /// First index at or after `i` that is not a [`CompactTerm::Term`], or `len`.
    run_end: Vec<usize>,
    /// Lowest indent among terms in `[i, run_end[i])`.
    suffix_min: Vec<usize>,
}

impl DlLookahead {
    fn from_lines(lines: &[Line<'_>]) -> Self {
        let n = lines.len();
        let kind: Vec<CompactTerm> = lines
            .iter()
            .map(|line| compact_term_kind(line.text))
            .collect();
        let mut run_end = vec![n; n];
        let mut suffix_min = vec![usize::MAX; n];
        for i in (0..n).rev() {
            let CompactTerm::Term(indent) = kind[i] else {
                continue;
            };
            let continues = i + 1 < n && matches!(kind[i + 1], CompactTerm::Term(_));
            run_end[i] = if continues { run_end[i + 1] } else { i + 1 };
            let rest = if continues {
                suffix_min[i + 1]
            } else {
                usize::MAX
            };
            suffix_min[i] = indent.min(rest);
        }
        Self {
            kind,
            run_end,
            suffix_min,
        }
    }

    /// True when a `: ` / `~ ` marker sits after `start`, before a blank
    /// line, a heading, a break, a fence, or a line indented under `min_indent`.
    /// Extra compact terms stay titles, as in `flush_prose_as_structure`.
    fn upcoming(&self, start: usize, min_indent: Option<usize>) -> bool {
        let Some(j0) = start.checked_add(1).filter(|j| *j < self.kind.len()) else {
            return false;
        };
        let j = match self.kind[j0] {
            CompactTerm::Term(_) => {
                if min_indent.is_some_and(|hang| self.suffix_min[j0] < hang) {
                    return false;
                }
                self.run_end[j0]
            }
            CompactTerm::Marker(_) | CompactTerm::Stop => j0,
        };
        match self.kind.get(j) {
            Some(CompactTerm::Marker(indent)) => min_indent.is_none_or(|hang| *indent >= hang),
            _ => false,
        }
    }
}

fn compact_term_kind(line: &str) -> CompactTerm {
    let indent = line_indent(line);
    if line.trim().is_empty() {
        return CompactTerm::Stop;
    }
    if md_definition_list_marker_len(line).is_some() {
        return CompactTerm::Marker(indent);
    }
    if HEADING_RE.is_match(line)
        || is_thematic_break(line)
        || FENCED_CODE_RE.is_match(line.trim_start())
    {
        return CompactTerm::Stop;
    }
    CompactTerm::Term(indent)
}

/// Quoted definition-marker answers, one boolean vector per quote depth.
///
/// A depth is classified once, from the end of the file toward the start.
/// Later lines at that depth reuse the stored answer.
#[derive(Default)]
struct QuotedDlAhead {
    by_depth: HashMap<usize, Vec<bool>>,
}

impl QuotedDlAhead {
    /// True when a same-depth `: ` / `~ ` marker appears after `start`.
    /// Blank, indented code, a dropped quote, a heading, a break, or a
    /// fence ends the look-ahead.
    fn upcoming(&mut self, lines: &[Line<'_>], start: usize, depth: usize) -> bool {
        let answers = self
            .by_depth
            .entry(depth)
            .or_insert_with(|| quoted_dl_answers(lines, depth));
        answers.get(start).copied().unwrap_or(false)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuotedScan {
    Marker,
    Cont,
    Stop,
}

fn quoted_line_scan(lines: &[Line<'_>], index: usize, depth: usize) -> QuotedScan {
    let Some(inner) = strip_quote_markers(lines[index].text, depth) else {
        return QuotedScan::Stop;
    };
    if inner.trim().is_empty() {
        return QuotedScan::Stop;
    }
    if md_definition_list_marker_len(inner).is_some() {
        return QuotedScan::Marker;
    }
    if is_indented_code_line(inner)
        || HEADING_RE.is_match(inner)
        || is_thematic_break(inner)
        || FENCED_CODE_RE.is_match(inner.trim_start())
    {
        return QuotedScan::Stop;
    }
    QuotedScan::Cont
}

fn quoted_dl_answers(lines: &[Line<'_>], depth: usize) -> Vec<bool> {
    let n = lines.len();
    let mut answer = vec![false; n];
    for i in (0..n.saturating_sub(1)).rev() {
        answer[i] = match quoted_line_scan(lines, i + 1, depth) {
            QuotedScan::Marker => true,
            QuotedScan::Stop => false,
            QuotedScan::Cont => answer[i + 1],
        };
    }
    answer
}

/// Quoted GFM table (leading pipe optional) at a matching `>` depth.
fn quoted_gfm_table_end(lines: &[Line<'_>], start: usize, depth: usize) -> Option<usize> {
    let header_inner = strip_quote_markers(lines[start].text, depth)?;
    let header = gfm_table_cells(header_inner)?;
    let delim_inner = strip_quote_markers(lines.get(start + 1)?.text, depth)?;
    let dcells = gfm_table_cells(delim_inner)?;
    if header.len() != dcells.len() || !dcells.iter().all(|c| is_gfm_delimiter_cell(c)) {
        return None;
    }
    let mut end = start + 1;
    for (j, line) in lines.iter().enumerate().skip(start + 2) {
        let Some(inner) = strip_quote_markers(line.text, depth) else {
            break;
        };
        if !continues_gfm_table(inner, line_indent(header_inner)) {
            break;
        }
        end = j;
    }
    Some(end)
}

/// Indented code may open inside a quote only when no quote paragraph is open
/// (BOF, blank, empty `>`, or already-open quoted code).
fn quote_can_open_indented_code(prev: Option<&str>, depth: usize) -> bool {
    match prev {
        None => true,
        Some(p) if p.trim().is_empty() => true,
        Some(p) => match strip_quote_markers(p, depth) {
            Some(inner) if inner.trim().is_empty() || is_indented_code_line(inner) => true,
            Some(_) => false,
            None => true,
        },
    }
}

/// Last quoted indented-code line starting at `start` (same `>` depth).
fn quoted_indented_code_end(lines: &[Line<'_>], start: usize, depth: usize) -> usize {
    let mut end = start;
    let mut i = start + 1;
    while i < lines.len() {
        let Some(inner) = strip_quote_markers(lines[i].text, depth) else {
            break;
        };
        if is_indented_code_line(inner) {
            end = i;
            i += 1;
            continue;
        }
        if inner.trim().is_empty() {
            let mut j = i + 1;
            while j < lines.len() {
                match strip_quote_markers(lines[j].text, depth) {
                    Some(t) if t.trim().is_empty() => j += 1,
                    Some(t) if is_indented_code_line(t) => {
                        end = i;
                        i += 1;
                        break;
                    }
                    _ => return end,
                }
            }
            if j >= lines.len() {
                return end;
            }
            continue;
        }
        break;
    }
    end
}

/// List-item last title line plus underline at or past the item hang.
/// Indent below hang is not a heading. Quote depth must match so a lazy
/// unquoted underline after a quote stays CM 4.3 ex. 93.
fn is_list_setext_pair(title: &str, underline: &str) -> bool {
    let Some(hang) = list_item_hang(title) else {
        return false;
    };
    let depth = quote_marker_depth(title);
    let Some(under_body) = strip_quote_markers(underline, depth) else {
        return false;
    };
    is_setext_underline(under_body) && line_indent(under_body) >= hang
}

/// Quoted title plus matching-depth underline after stripping markers.
/// `is_setext_title_line` rejects `QUOTE_RE`, so `>  > Bar` / `>  > ===`
/// would otherwise never pair (GitHub #259).
fn is_quoted_setext_pair(title: &str, underline: &str) -> bool {
    let depth = quote_marker_depth(title);
    if depth == 0 {
        return false;
    }
    let Some(title_body) = strip_quote_markers(title, depth) else {
        return false;
    };
    let Some(under_body) = strip_quote_markers(underline, depth) else {
        return false;
    };
    is_setext_title_line(title_body) && is_setext_underline(under_body)
}

/// Lazy 4-space/tab `> -` title text plus a matching-depth quote underline.
/// `QUOTE_RE` would treat four spaces as a marker; [`quote_marker_depth`]
/// does not (GitHub #263). The previous line supplies the open quote depth.
fn is_quote_continuation_setext_pair(last_title: &str, underline: &str, prev: &str) -> bool {
    let depth = quote_marker_depth(prev);
    if depth == 0 || quote_marker_depth(last_title) >= depth {
        return false;
    }
    let Some(under_body) = strip_quote_markers(underline, depth) else {
        return false;
    };
    is_setext_title_line(last_title) && is_setext_underline(under_body)
}

/// Quoted setext that still respects list hang (GitHub #261 / #262).
/// `> 2. Foo` / `> =======` as the first quote line is a list item.
/// After an open quote paragraph, start != 1 does not interrupt (CM 5.2)
/// so `> Foo` / `> 2. Bar` / `> =======` stays setext title text.
fn quoted_setext_ok(title: &str, underline: &str, prev: Option<&str>) -> bool {
    if !is_quoted_setext_pair(title, underline) {
        return false;
    }
    let hang = match prev {
        Some(p) if quote_marker_depth(p) > 0 && list_item_hang(p).is_none() => None,
        Some(p) => list_item_hang(p).or_else(|| list_item_hang(title)),
        None => list_item_hang(title),
    };
    let Some(hang) = hang else {
        return true;
    };
    let depth = quote_marker_depth(title);
    strip_quote_markers(underline, depth).is_some_and(|under_body| line_indent(under_body) >= hang)
}

/// Closing fence: same marker char, length at least the opener, indent at
/// most `max(3, opener_indent)`. CommonMark 0.31.2 allows 0–3 spaces on a
/// closer and only spaces or tabs after the marker. List-nested openers
/// keep their own indent so a matching 4-space closer still ends the
/// block. Deeper inner fences stay content. A tail such as
/// `` ``` not a closer `` is still code.
fn is_closing_fence(line: &str, fence_marker: &str, opener_indent: usize) -> bool {
    if line_indent(line) > opener_indent.max(3) {
        return false;
    }
    let trimmed = line.trim_start();
    let Some(caps) = FENCED_CODE_RE.captures(trimmed) else {
        return false;
    };
    let marker = caps.get(1).unwrap().as_str();
    if marker.chars().next() != fence_marker.chars().next() || marker.len() < fence_marker.len() {
        return false;
    }
    trimmed[marker.len()..]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

/// True when `s` contains an unescaped `|` (GFM table cell separator).
fn has_unescaped_pipe(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'|' {
            return true;
        }
        i += 1;
    }
    false
}

/// True when `s` ends in an unescaped `|` (even number of preceding backslashes).
fn trailing_unescaped_pipe(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.last() != Some(&b'|') {
        return false;
    }
    let mut n = 0usize;
    let mut i = bytes.len() - 1;
    while i > 0 && bytes[i - 1] == b'\\' {
        n += 1;
        i -= 1;
    }
    n.is_multiple_of(2)
}

/// Split `s` on unescaped `|`. A trailing leftover is always included.
fn split_unescaped_pipes(s: &str) -> Vec<&str> {
    let mut cells = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'|' {
            cells.push(&s[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    cells.push(&s[start..]);
    cells
}

/// GFM 4.10 delimiter cell: optional colon, one or more hyphens, optional colon.
fn is_gfm_delimiter_cell(cell: &str) -> bool {
    let c = cell.trim();
    if c.is_empty() {
        return false;
    }
    let bytes = c.as_bytes();
    let mut i = 0;
    if bytes[i] == b':' {
        i += 1;
    }
    let dash_start = i;
    while i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    if i == dash_start {
        return false;
    }
    if i < bytes.len() && bytes[i] == b':' {
        i += 1;
    }
    i == bytes.len()
}

/// Cells of a GFM table line. Leading and trailing pipes are optional.
/// Indent of four or more spaces (or a leading tab) is indented code, not a table.
fn gfm_table_cells(line: &str) -> Option<Vec<&str>> {
    if line.trim().is_empty() || is_indented_code_line(line) {
        return None;
    }
    if line_indent(line) > 3 || !has_unescaped_pipe(line) {
        return None;
    }
    let trimmed = line.trim();
    let mut inner = trimmed;
    if inner.starts_with('|') {
        inner = &inner[1..];
    }
    if trailing_unescaped_pipe(inner) {
        inner = &inner[..inner.len() - 1];
    }
    let cells = split_unescaped_pipes(inner);
    if cells.is_empty() {
        return None;
    }
    Some(cells)
}

fn is_gfm_table_row(line: &str) -> bool {
    gfm_table_cells(line).is_some()
}

/// A line that continues a GFM table body although it has no pipe.
/// The table runs to a blank line or a block that interrupts a paragraph
/// (GFM ex. 202; pulldown `parse_table_row`), so `bar` under the last row
/// is one more row, not prose.
/// A line indented less than the header may belong to an outer container,
/// so it ends the table here and stays prose.
fn is_gfm_lazy_table_row(line: &str, min_indent: usize) -> bool {
    let content = line.trim_start();
    if content.is_empty() || line_indent(line) < min_indent {
        return false;
    }
    !(is_thematic_break(content)
        || HEADING_RE.is_match(content)
        || FENCED_CODE_RE.is_match(content)
        || content.starts_with('>')
        || LIST_ITEM_RE.is_match(content)
        || html_block_kind(content).is_some_and(HtmlBlock::can_interrupt)
        || is_footnote_definition(content))
}

/// True when `line` is the next row of a GFM table whose header is indented
/// by `header_indent`.
fn continues_gfm_table(line: &str, header_indent: usize) -> bool {
    is_gfm_table_row(line) || is_gfm_lazy_table_row(line, header_indent)
}

/// Pandoc line block: a line that starts with `|` and a space, and does
/// not end with a pipe. A flanking-pipe row is a table ([`TABLE_ROW_RE`]),
/// not a line block. `|cell` (no space) is prose.
fn is_pandoc_line_block(line: &str) -> bool {
    if line_indent(line) > 3 {
        return false;
    }
    if TABLE_ROW_RE.is_match(line) {
        return false;
    }
    let rest = line.trim_start();
    rest.starts_with("| ") || rest == "|"
}

/// Last line of a GFM table starting at `start` (header), if the next line
/// is a delimiter with a matching cell count. Data rows may omit flanking
/// pipes (GFM 4.10 / pulldown `ENABLE_TABLES`, ex. 199).
fn gfm_table_end(lines: &[Line<'_>], start: usize) -> Option<usize> {
    let header = gfm_table_cells(lines[start].text)?;
    let delim = lines.get(start + 1)?;
    let dcells = gfm_table_cells(delim.text)?;
    if header.len() != dcells.len() || !dcells.iter().all(|c| is_gfm_delimiter_cell(c)) {
        return None;
    }
    let header_indent = line_indent(lines[start].text);
    let mut end = start + 1;
    for (j, line) in lines.iter().enumerate().skip(start + 2) {
        if !continues_gfm_table(line.text, header_indent) {
            break;
        }
        end = j;
    }
    Some(end)
}

/// True when `line` may be the text of a setext heading (non-empty, not an ATX
/// marker line, not a table row, not a list item, not a fence opener).
fn is_setext_title_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if HEADING_RE.is_match(line) {
        return false;
    }
    if TABLE_ROW_RE.is_match(line) || is_pandoc_line_block(line) {
        return false;
    }
    if list_interrupts_paragraph(line) || quote_marker_depth(line) > 0 {
        return false;
    }
    if is_thematic_break(line) {
        return false;
    }
    if is_footnote_definition(line) || is_link_reference_definition(line) {
        return false;
    }
    if FENCED_CODE_RE.is_match(line.trim_start()) {
        return false;
    }
    // Pandoc / academic MD display math is not a setext title.
    if line.trim().starts_with("$$") || line.trim().starts_with("\\[") {
        return false;
    }
    if is_pandoc_div_fence(line) {
        return false;
    }
    // HTML comments and types 1/3–6 are leaf blocks (CM 4.6), not title
    // text. Type 7 cannot interrupt a paragraph, so it may still continue
    // an open title.
    if starts_html_comment(line) {
        return false;
    }
    if html_block_kind(line).is_some_and(|k| k.can_interrupt()) {
        return false;
    }
    true
}

/// First text line of the open paragraph that becomes a setext heading
/// whose last text line is `last`.
///
/// pulldown `parse_setext_heading` promotes the current paragraph, not
/// every preceding source line that happens to look like title text.
/// `prose_span` is that paragraph (lines already scanned before `last`).
/// A flush — blank, HTML comment, indented code, HTML block — clears it,
/// so this must not walk `is_setext_title_line`: those already-emitted
/// blocks would be re-emitted as Structure.
fn setext_heading_start(lines: &[Line<'_>], last: usize, prose_span: Option<ByteSpan>) -> usize {
    let Some(span) = prose_span else {
        return last;
    };
    lines[..last]
        .iter()
        .position(|l| l.start <= span.start && span.start < l.end)
        .unwrap_or(last)
}

/// Pandoc / academic Markdown display math: `$$` or `\[` / `\]`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DisplayMathKind {
    Dollars,
    Bracket,
}

/// A line that opens display math. `$$` keeps its existing rule.
/// `\[` is the bracket opener; a line that does not start with it is not.
fn display_math_open(line: &str) -> Option<DisplayMathKind> {
    let t = line.trim();
    if t.starts_with("$$") {
        Some(DisplayMathKind::Dollars)
    } else if t.starts_with("\\[") {
        Some(DisplayMathKind::Bracket)
    } else {
        None
    }
}

/// Byte offset of an unescaped `\[`. An even run of backslashes escapes it.
fn display_bracket_open_at(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' && bytes[i + 1] == b'[' {
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                j -= 1;
            }
            let slashes = i - j + 1;
            if slashes % 2 == 1 {
                return Some(i);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Byte offset just past an unescaped `\]`, if one is present.
fn display_bracket_close_end(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' && bytes[i + 1] == b']' {
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                j -= 1;
            }
            let slashes = i - j + 1;
            if slashes % 2 == 1 {
                return Some(i + 2);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// A later `\]` closes the opener only when no blank line comes first.
/// A blank line ends the search, so the opener stays prose.
fn bracket_closer_ahead(lines: &[Line<'_>]) -> bool {
    for line in lines {
        if line.text.trim().is_empty() {
            return false;
        }
        if display_bracket_close_end(line.text).is_some() {
            return true;
        }
    }
    false
}

/// A line that is only `$$` is an opener, not a one-line `$$...$$` block.
/// `\[ ... \]` on one line is a single-line bracket block.
fn display_math_is_single_line(line: &str, kind: DisplayMathKind) -> bool {
    let t = line.trim();
    match kind {
        DisplayMathKind::Dollars => t != "$$" && t.ends_with("$$"),
        DisplayMathKind::Bracket => {
            let Some(end) = display_bracket_close_end(line) else {
                return false;
            };
            let lead = line.len() - line.trim_start().len();
            end > lead + 2
        }
    }
}

fn is_display_math_close(line: &str, kind: DisplayMathKind) -> bool {
    match kind {
        DisplayMathKind::Dollars => line.trim_end().ends_with("$$"),
        DisplayMathKind::Bracket => display_bracket_close_end(line).is_some(),
    }
}

/// Open LaTeX environment whose body the LaTeX parser keeps whole.
struct LatexEnvOpen {
    name: String,
    depth: usize,
    raw: bool,
}

fn first_kept_begin(line: &str) -> Option<crate::parser::latex::EnvAt> {
    let mut from = 0;
    while let Some(hit) = crate::parser::latex::next_env_at(line, from, false) {
        if hit.is_begin && crate::parser::latex::env_body_kept_whole(&hit.name) {
            return Some(hit);
        }
        from = hit.end;
    }
    None
}

fn push_trimmed_prose(
    current_prose: &mut ProseBuf,
    prose_span: &mut Option<ByteSpan>,
    text: &str,
    abs_start: usize,
    abs_end: usize,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !current_prose.is_empty() {
        join_prose_gap(current_prose);
    }
    current_prose.push_str(trimmed);
    match prose_span {
        None => *prose_span = Some(ByteSpan::new(abs_start, abs_end)),
        Some(span) => span.end = abs_end,
    }
}

/// When `\]` has trailing prose, the math prefix is Structure and the
/// tail is Prose (its span runs through the line terminator).
fn emit_bracket_tail(
    input: &str,
    line: &Line<'_>,
    current_prose: &mut ProseBuf,
    prose_span: &mut Option<ByteSpan>,
    regions: &mut Vec<SpannedRegion>,
) -> bool {
    let Some(end) = display_bracket_close_end(line.text) else {
        return false;
    };
    let tail = line.text.get(end..).unwrap_or("");
    if tail.trim().is_empty() {
        return false;
    }
    let trimmed = tail.trim_start();
    let lead = tail.len() - trimmed.len();
    let struct_end = end + lead;
    regions.push(SpannedRegion::structure(
        input,
        ByteSpan::new(line.start, line.start + struct_end),
    ));
    current_prose.push_str(trimmed.trim_end());
    *prose_span = Some(ByteSpan::new(line.start + struct_end, line.end));
    true
}

/// Mid-line `\[ ... \]` is Structure. Line-start `\[` stays on
/// `display_math_open`. An unclosed `\[` stays prose. A sentence that
/// ends before the opener keeps its break; other glue space stays on
/// the math island.
fn emit_midline_bracket(
    input: &str,
    lines: &[Line<'_>],
    i: usize,
    current_prose: &mut ProseBuf,
    prose_span: &mut Option<ByteSpan>,
    regions: &mut Vec<SpannedRegion>,
    in_display_math: &mut Option<DisplayMathKind>,
) -> bool {
    let line = &lines[i];
    let text = line.text;
    if display_bracket_open_at(text).is_none() {
        return false;
    }
    let mut cursor = 0usize;
    let mut any = false;
    while cursor < text.len() {
        let Some(rel) = display_bracket_open_at(&text[cursor..]) else {
            break;
        };
        let open = cursor + rel;
        let prefix = &text[cursor..open];
        if cursor == 0 && prefix.trim().is_empty() {
            return false;
        }
        let close_end = display_bracket_close_end(&text[open..]).map(|end| open + end);
        if close_end.is_none() && !bracket_closer_ahead(&lines[i + 1..]) {
            break;
        }
        let sentence_before = super::span::ends_sentence_punct(prefix.trim());
        let struct_rel = if prefix.trim().is_empty() {
            cursor
        } else if sentence_before {
            open
        } else {
            let glue = prefix.len() - prefix.trim_end_matches([' ', '\t']).len();
            open - glue
        };
        if struct_rel > cursor {
            let piece = &text[cursor..struct_rel];
            let trimmed = piece.trim();
            if !trimmed.is_empty() {
                if !current_prose.is_empty() {
                    join_prose_gap(current_prose);
                }
                current_prose.push_str(trimmed);
                let lead = piece.len() - piece.trim_start().len();
                let start = line.start + cursor + lead;
                let content_end = start + trimmed.len();
                let end = if sentence_before {
                    line.start + struct_rel
                } else {
                    content_end
                };
                match prose_span {
                    None => *prose_span = Some(ByteSpan::new(start, end)),
                    Some(s) => s.end = end,
                }
            }
        }
        flush_prose_spanned(current_prose, prose_span, regions);
        any = true;
        if let Some(close_end) = close_end {
            let tail = &text[close_end..];
            if tail.trim().is_empty() {
                regions.push(SpannedRegion::structure(
                    input,
                    ByteSpan::new(line.start + struct_rel, line.end),
                ));
                return true;
            }
            let lead = tail.len() - tail.trim_start().len();
            let struct_end = close_end + lead;
            regions.push(SpannedRegion::structure(
                input,
                ByteSpan::new(line.start + struct_rel, line.start + struct_end),
            ));
            cursor = struct_end;
            continue;
        }
        *in_display_math = Some(DisplayMathKind::Bracket);
        regions.push(SpannedRegion::structure(
            input,
            ByteSpan::new(line.start + struct_rel, line.end),
        ));
        return true;
    }
    if !any {
        return false;
    }
    let tail = &text[cursor..];
    let trimmed = tail.trim_start();
    let body = trimmed.trim_end();
    if !body.is_empty() {
        let lead = tail.len() - trimmed.len();
        current_prose.push_str(body);
        *prose_span = Some(ByteSpan::new(line.start + cursor + lead, line.end));
    }
    true
}

/// Pandoc fenced div: a line of three or more colons, optional `{...}`.
pub(crate) fn is_pandoc_div_fence(line: &str) -> bool {
    let t = line.trim();
    let colons = t.bytes().take_while(|b| *b == b':').count();
    if colons < 3 {
        return false;
    }
    let rest = t[colons..].trim();
    rest.is_empty() || (rest.starts_with('{') && rest.ends_with('}') && rest.len() >= 2)
}

/// Exactly three `ch` then only spaces (pulldown `scan_closing_metadata_block`).
fn is_metadata_fence_line(line: &str, ch: u8) -> bool {
    let bytes = line.as_bytes();
    bytes.len() >= 3
        && bytes[0] == ch
        && bytes[1] == ch
        && bytes[2] == ch
        && bytes[3..].iter().all(|&b| b == b' ')
}

/// Opener allows trailing ASCII whitespace, including tabs
/// (pulldown `scan_metadata_block` after the three delimiter bytes).
fn is_metadata_opener_line(line: &str, ch: u8) -> bool {
    let bytes = line.as_bytes();
    bytes.len() >= 3
        && bytes[0] == ch
        && bytes[1] == ch
        && bytes[2] == ch
        && bytes[3..].iter().all(|&b| b.is_ascii_whitespace())
}

/// YAML closer is `---` or `...` (pulldown `scan_closing_metadata_block`).
fn is_yaml_metadata_closer(line: &str) -> bool {
    is_metadata_fence_line(line, b'-') || is_metadata_fence_line(line, b'.')
}

fn metadata_opener_kind(line: &str) -> Option<u8> {
    if is_metadata_opener_line(line, b'-') {
        Some(b'-')
    } else if is_metadata_opener_line(line, b'+') {
        Some(b'+')
    } else {
        None
    }
}

fn is_metadata_closer(line: &str, fence: u8) -> bool {
    match fence {
        b'-' => is_yaml_metadata_closer(line),
        b'+' => is_metadata_fence_line(line, b'+'),
        _ => false,
    }
}

/// pulldown `scan_metadata_block`: `---` / `+++` at file start opens only
/// when the next line is neither blank nor the closer, and a closer exists
/// later. YAML closer is `---` or `...`. Blank after `---` is a thematic
/// break, not unclosed front matter.
fn front_matter_end(lines: &[Line<'_>]) -> Option<usize> {
    let first = lines.first()?;
    let fence = metadata_opener_kind(first.text)?;
    let next = lines.get(1)?;
    if next.text.trim().is_empty() || is_metadata_closer(next.text, fence) {
        return None;
    }
    lines
        .iter()
        .enumerate()
        .skip(2)
        .find_map(|(idx, line)| is_metadata_closer(line.text, fence).then_some(idx))
}

impl FormatParser for MarkdownParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let mut regions: Vec<SpannedRegion> = Vec::new();
        let mut current_prose = ProseBuf::default();
        let mut prose_span: Option<ByteSpan> = None;
        let mut in_fenced_code = false;
        let mut fence_marker = String::new();
        let mut fence_indent = 0usize;
        let mut fence_quote_depth = 0usize;
        let mut code_header = ByteSpan::default();
        let mut code_body_start = 0usize;
        let mut code_lang: Option<String> = None;
        let mut in_list_item = false;
        let mut list_hang: Option<usize> = None;
        let mut list_after_blank = false;
        let mut list_term: Option<ByteSpan> = None;
        let mut last_was_def_term = false;
        let mut in_definition_list = false;
        let mut in_quoted_footnote = false;
        let mut in_display_math: Option<DisplayMathKind> = None;
        let mut latex_env: Option<LatexEnvOpen> = None;
        let mut pragma_off = false;

        let lines = iter_lines(input);
        let total = lines.len();
        // One classification answers every definition-list look-ahead.
        // Doing the walk again on each line of a blank-free paragraph is
        // quadratic in the number of lines.
        let dl_ahead = DlLookahead::from_lines(&lines);
        let mut quoted_dl = QuotedDlAhead::default();
        let mut i = 0;

        while i < total {
            let line: &Line<'_> = &lines[i];
            let line_text = line.text;

            // Check for snapper:off/on pragmas. Inside a fenced code block,
            // the markdown parser does NOT short-circuit on pragmas; the
            // code-block reflow handles them per-language (the markers
            // `#`, `//`, `--`, `;` are all valid pragma prefixes inside
            // their respective languages).
            if !in_fenced_code {
                if let Some(on) = super::check_pragma(line_text) {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    pragma_off = !on;
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    continue;
                }

                if pragma_off {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    continue;
                }
            }

            // YAML/TOML front matter at file start. pulldown scan_metadata_block:
            // --- / +++ opens only when the next line is neither blank nor the
            // closer; YAML closer is --- or ...; no closer is not front matter.
            if i == 0
                && let Some(end) = front_matter_end(&lines)
            {
                for row in &lines[0..=end] {
                    regions.push(SpannedRegion::structure(input, row.span()));
                }
                i = end + 1;
                continue;
            }

            // Inside fenced code block
            if in_fenced_code {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                // Quoted openers close on the same `>` depth (space optional).
                // Missing prefix falls back to the raw line (unquoted closer).
                let closer_src =
                    strip_quote_markers(line_text, fence_quote_depth).unwrap_or(line_text);
                if is_closing_fence(closer_src, &fence_marker, fence_indent) {
                    in_fenced_code = false;
                    fence_quote_depth = 0;
                    regions.push(SpannedRegion::code(
                        input,
                        code_lang.take(),
                        code_header,
                        ByteSpan::new(code_body_start, line.start),
                        line.span(),
                    ));
                }
                i += 1;
                continue;
            }

            // Inside display math (`$$` or `\[`) -- everything is structure
            // until the closer. Trailing prose after `\]` stays Prose.
            if let Some(kind) = in_display_math {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                if is_display_math_close(line_text, kind) {
                    in_display_math = None;
                    if kind == DisplayMathKind::Bracket
                        && emit_bracket_tail(
                            input,
                            line,
                            &mut current_prose,
                            &mut prose_span,
                            &mut regions,
                        )
                    {
                        i += 1;
                        continue;
                    }
                }
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                continue;
            }

            // LaTeX non-prose / code environment. Body stays whole until the
            // matching `\end`. Trailing prose on the closer line stays Prose.
            if latex_env.is_some() {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                let mut open = latex_env.take().expect("latex env");
                let mut rel = 0;
                let mut close_at = None;
                while let Some(hit) = crate::parser::latex::next_env_at(line_text, rel, open.raw) {
                    if hit.name != open.name {
                        rel = hit.end;
                        continue;
                    }
                    if hit.is_begin {
                        open.depth += 1;
                        rel = hit.end;
                    } else {
                        open.depth -= 1;
                        if open.depth == 0 {
                            close_at = Some(hit.end);
                            break;
                        }
                        rel = hit.end;
                    }
                }
                if let Some(end_at) = close_at {
                    let tail = line_text.get(end_at..).unwrap_or("");
                    if tail.trim().is_empty() {
                        regions.push(SpannedRegion::structure(input, line.span()));
                    } else {
                        let lead = tail.len() - tail.trim_start().len();
                        let struct_end = end_at + lead;
                        regions.push(SpannedRegion::structure(
                            input,
                            ByteSpan::new(line.start, line.start + struct_end),
                        ));
                        push_trimmed_prose(
                            &mut current_prose,
                            &mut prose_span,
                            tail,
                            line.start + struct_end,
                            line.end,
                        );
                    }
                } else {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    latex_env = Some(open);
                }
                i += 1;
                continue;
            }

            // Fenced code block start. `>` (space optional) then ``` / ~~~
            // opens Code inside the quote; FENCED_CODE_RE on the raw line
            // would miss `> ``` and leave inner lines as sentence-split Prose.
            let quote_depth = quote_marker_depth(line_text);
            let fence_src = strip_quote_markers(line_text, quote_depth).unwrap_or(line_text);
            if let Some(caps) = FENCED_CODE_RE.captures(fence_src.trim_start()) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                fence_marker = caps.get(1).unwrap().as_str().to_string();
                fence_indent = line_indent(fence_src);
                fence_quote_depth = quote_depth;
                in_fenced_code = true;
                code_lang = FENCED_LANG_RE
                    .captures(fence_src.trim_start())
                    .map(|c| c.get(1).unwrap().as_str().to_string());
                code_header = line.span();
                code_body_start = line.end;
                i += 1;
                continue;
            }

            // CommonMark 4.4 indented code: after a blank (or any flush
            // boundary), 4 spaces or a tab is Code through the blank that
            // ends the block. Cannot interrupt a paragraph or list item.
            // Fences above still win so `    ```lang` stays a nested fence.
            //
            // After a blank inside an open list, close only when the next
            // line is list-looking (even at 4 spaces) or indented hang+4
            // (code inside the item). Then the tupp arm below emits Code.
            // Hang-width continuation (`10. ` + 4 spaces) stays in the item
            // (snapper-cbxn / CommonMark 5.2). Do not change the tupp arm.
            if list_after_blank
                && is_indented_code_line(line_text)
                && let Some(hang) = list_hang
            {
                let leading = line_indent(line_text);
                // hang+4 is indented code. List-looking at indent < hang+4
                // is a nested list and stays in the parent item.
                if leading >= hang + 4 || (leading >= 4 && LIST_LOOKING_RE.is_match(line_text)) {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    list_after_blank = false;
                }
            }
            if current_prose.is_empty() && !in_list_item && is_indented_code_line(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                let header = ByteSpan::new(line.start, line.start);
                let body_start = line.start;
                let mut body_end = line.end;
                let mut footer = ByteSpan::new(line.end, line.end);
                i += 1;
                while i < total {
                    let nxt = &lines[i];
                    if is_indented_code_line(nxt.text) {
                        body_end = nxt.end;
                        footer = ByteSpan::new(nxt.end, nxt.end);
                        i += 1;
                        continue;
                    }
                    if nxt.text.trim().is_empty() {
                        let mut j = i + 1;
                        while j < total && lines[j].text.trim().is_empty() {
                            j += 1;
                        }
                        if j < total && is_indented_code_line(lines[j].text) {
                            body_end = nxt.end;
                            footer = ByteSpan::new(nxt.end, nxt.end);
                            i += 1;
                            continue;
                        }
                        footer = nxt.span();
                        i += 1;
                        break;
                    }
                    break;
                }
                regions.push(SpannedRegion::code(
                    input,
                    None,
                    header,
                    ByteSpan::new(body_start, body_end),
                    footer,
                ));
                continue;
            }

            // Display math open (`$$`, one-line `$$...$$`, or `\[` / `\]`).
            // An unclosed `\[` stays prose. `$$` still opens without a closer.
            if let Some(kind) = display_math_open(line_text) {
                let single = display_math_is_single_line(line_text, kind);
                let opened = match kind {
                    DisplayMathKind::Dollars => true,
                    DisplayMathKind::Bracket => single || bracket_closer_ahead(&lines[i + 1..]),
                };
                if opened {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    if !single {
                        in_display_math = Some(kind);
                    }
                    if kind == DisplayMathKind::Bracket
                        && single
                        && emit_bracket_tail(
                            input,
                            line,
                            &mut current_prose,
                            &mut prose_span,
                            &mut regions,
                        )
                    {
                        i += 1;
                        continue;
                    }
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    continue;
                }
            }

            // Pandoc fenced div. The fence line (with attributes) is
            // Structure. Lines inside stay on the normal prose path.
            if is_pandoc_div_fence(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                continue;
            }

            // Blank line. CommonMark: a blank does not close the item when
            // the next non-blank is indented to the list hang (ex. 256).
            if line_text.trim().is_empty() {
                let stay_in_item = in_list_item
                    && list_hang.is_some_and(|hang| {
                        next_nonblank_indent(&lines, i + 1).is_some_and(|ind| ind >= hang)
                    });
                let stay_in_dl = in_definition_list && next_nonblank_is_dl_marker(&lines, i + 1);
                if stay_in_item || stay_in_dl {
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    if let Some(span) = list_term.take()
                        && !span.is_empty()
                    {
                        regions.push(SpannedRegion::structure(input, span));
                    }
                    regions.push(SpannedRegion::blank(input, line.span()));
                    list_after_blank = true;
                    i += 1;
                    continue;
                }
                list_after_blank = false;
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::blank(input, line.span()));
                i += 1;
                continue;
            }

            // Heading — keep the entire ATX line as Structure.
            // Splitting into Structure("### ") + Prose(title) let the sentence
            // reflow engine break titles after "1." or mid-phrase, producing
            // orphan headings like:
            //   ### 1.
            //   `cargo binstall` (preferred binary install)
            // CommonMark ATX headings are single-line; do not reflow them.
            // 0–3 space indent is still a heading (CM 0.31.2 §4.2).
            // Hash then space/tab or EOL (no title) is still a heading.
            if HEADING_RE.is_match(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                continue;
            }

            // Setext heading: the whole open paragraph plus the underline.
            // CommonMark 4.3 / pulldown parse_setext_heading promote every
            // title line, not just the one immediately above the underline.
            // Pairing only i with i+1 left earlier title lines as Prose.
            // Start from current_prose, not a title-line walk-back: HTML
            // comments and indented code are already emitted.
            if i + 1 < total
                && (((is_setext_title_line(line_text) && is_setext_underline(lines[i + 1].text))
                    // CM 4.3: after blank/BOF a list opener is not a
                    // setext title. At-hang underlines still pair via
                    // is_list_setext_pair (`- Foo` / `  =======`).
                    && !(current_prose.is_empty()
                        && !in_list_item
                        && LIST_ITEM_RE.is_match(line_text)))
                    || is_list_setext_pair(line_text, lines[i + 1].text)
                    || quoted_setext_ok(
                        line_text,
                        lines[i + 1].text,
                        if i > 0 { Some(lines[i - 1].text) } else { None },
                    )
                    || (i > 0
                        && is_quote_continuation_setext_pair(
                            line_text,
                            lines[i + 1].text,
                            lines[i - 1].text,
                        )))
                // Open list item: underline indent below hang is lazy
                // paragraph text, not a closer (GitHub #260).
                && !(in_list_item
                    && list_hang.is_some_and(|hang| {
                        is_setext_underline(lines[i + 1].text)
                            && line_indent(lines[i + 1].text) < hang
                    }))
                // CM 0.31.2 ex. 93: a setext underline cannot close a
                // lazy quote continuation. Quotes reuse in_list_item
                // with list_hang unset, so the list hang guard misses
                // unquoted `bar` / `===`.
                && !(in_list_item
                    && list_hang.is_none()
                    && quote_marker_depth(line_text) == 0
                    && is_setext_underline(lines[i + 1].text)
                    && quote_marker_depth(lines[i + 1].text) == 0)
            {
                // Open list item plus at-hang underline: Foo is already
                // marker Structure + prose. Promote that prose with the
                // last title line (GitHub #260).
                if in_list_item
                    && list_hang.is_some_and(|hang| {
                        is_setext_underline(lines[i + 1].text)
                            && line_indent(lines[i + 1].text) >= hang
                    })
                {
                    flush_prose_as_structure(
                        &mut current_prose,
                        &mut prose_span,
                        input,
                        &mut regions,
                    );
                    if let Some(span) = list_term.take()
                        && !span.is_empty()
                    {
                        regions.push(SpannedRegion::structure(input, span));
                    }
                    in_list_item = false;
                    list_hang = None;
                    regions.push(SpannedRegion::structure(input, line.span()));
                    regions.push(SpannedRegion::structure(input, lines[i + 1].span()));
                    i += 2;
                    continue;
                }
                // List/quote items reuse `in_list_item`; do not walk back
                // into the marker line. A list opener as the last title
                // line interrupts (CM 5.2): only that line is the heading.
                // A deeper nested quote (`>  >` after `>`) interrupts the
                // outer quote paragraph (GitHub #259). A lazy `---` after
                // `> Foo` is a break (CM ex. 93), not a heading of the quote.
                // Empty `current_prose` means the last flush already closed
                // the paragraph (HTML comment, …).
                let continuation = i > 0
                    && is_quote_continuation_setext_pair(
                        line_text,
                        lines[i + 1].text,
                        lines[i - 1].text,
                    );
                // Open quote item already emitted `>` as Structure and
                // holds Foo in current_prose. Promote that prose plus
                // the lookalike title and underline (GitHub #263).
                if continuation {
                    if in_list_item {
                        flush_prose_as_structure(
                            &mut current_prose,
                            &mut prose_span,
                            input,
                            &mut regions,
                        );
                        if let Some(span) = list_term.take()
                            && !span.is_empty()
                        {
                            regions.push(SpannedRegion::structure(input, span));
                        }
                        in_list_item = false;
                        list_hang = None;
                    }
                    regions.push(SpannedRegion::structure(input, line.span()));
                    regions.push(SpannedRegion::structure(input, lines[i + 1].span()));
                    i += 2;
                    continue;
                }
                let prev = if i > 0 { Some(lines[i - 1].text) } else { None };
                let nested_quote = quoted_setext_ok(line_text, lines[i + 1].text, prev)
                    && i > 0
                    && quote_marker_depth(line_text) > quote_marker_depth(lines[i - 1].text);
                let same_quote = quoted_setext_ok(line_text, lines[i + 1].text, prev)
                    && i > 0
                    && quote_marker_depth(line_text) == quote_marker_depth(lines[i - 1].text);
                // Matching-depth `>  > Foo` / `>  > Bar` / `>  > ===` is
                // one heading. The first title is already an open quote
                // item (GitHub #262).
                if same_quote && in_list_item {
                    flush_prose_as_structure(
                        &mut current_prose,
                        &mut prose_span,
                        input,
                        &mut regions,
                    );
                    if let Some(span) = list_term.take()
                        && !span.is_empty()
                    {
                        regions.push(SpannedRegion::structure(input, span));
                    }
                    in_list_item = false;
                    list_hang = None;
                    regions.push(SpannedRegion::structure(input, line.span()));
                    regions.push(SpannedRegion::structure(input, lines[i + 1].span()));
                    i += 2;
                    continue;
                }
                let start = if in_list_item
                    || current_prose.is_empty()
                    || is_list_setext_pair(line_text, lines[i + 1].text)
                    || nested_quote
                {
                    i
                } else {
                    setext_heading_start(&lines, i, prose_span)
                };
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                if start < i {
                    current_prose.clear();
                    prose_span = None;
                } else {
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                }
                for row in &lines[start..=i] {
                    regions.push(SpannedRegion::structure(input, row.span()));
                }
                regions.push(SpannedRegion::structure(input, lines[i + 1].span()));
                i += 2;
                continue;
            }

            // CommonMark 4.1 thematic break. After setext so Foo\n--- stays
            // a heading; Foo\n\n--- is paragraph + HR. Before LIST_ITEM_RE
            // so `* * *` / `- - -` are not lists.
            if is_thematic_break(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                continue;
            }

            // pulldown ENABLE_FOOTNOTES: [^id]: opener is Structure; the
            // same-line body is a paragraph (GFM leftover Prose, #410).
            // Can interrupt a paragraph (unlike CM 4.7 link-reference defs).
            if let Some(marker_len) = md_footnote_definition_marker_len(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                let marker_span = ByteSpan::new(line.start, line.start + marker_len);
                regions.push(SpannedRegion::structure(input, marker_span));
                in_list_item = true;
                list_hang = Some(marker_len);
                list_after_blank = false;
                append_piece(
                    &mut ProseAcc {
                        text: &mut current_prose,
                        span: &mut prose_span,
                        term: &mut list_term,
                    },
                    line,
                    marker_len,
                    false,
                    false,
                    input,
                    &mut regions,
                );
                let opener = i;
                let end = footnote_def_end(&lines, opener);
                let mut j = opener + 1;
                while j <= end {
                    let row = &lines[j];
                    let hang = line_indent(row.text);
                    let inner = row.text.get(hang..).unwrap_or("");
                    if HEADING_RE.is_match(inner) {
                        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                        if let Some(span) = list_term.take()
                            && !span.is_empty()
                        {
                            regions.push(SpannedRegion::structure(input, span));
                        }
                        regions.push(SpannedRegion::structure(input, row.span()));
                        j += 1;
                        continue;
                    }
                    if FENCED_CODE_RE.is_match(inner.trim_start()) {
                        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                        let fence = FENCED_CODE_RE
                            .captures(inner.trim_start())
                            .and_then(|c| c.get(1))
                            .map(|m| m.as_str())
                            .unwrap_or("```");
                        let close = lines[j + 1..=end]
                            .iter()
                            .enumerate()
                            .find_map(|(off, line)| {
                                let kh = line_indent(line.text);
                                let ki = line.text.get(kh..).unwrap_or("");
                                ki.trim_start().starts_with(fence).then_some(j + 1 + off)
                            })
                            .unwrap_or(end);
                        if hang > 0 {
                            regions.push(SpannedRegion::structure(
                                input,
                                ByteSpan::new(row.start, row.start + hang),
                            ));
                        }
                        regions.push(SpannedRegion::code(
                            input,
                            None,
                            ByteSpan::new(row.start + hang, row.end),
                            ByteSpan::new(row.start + hang, lines[close].end),
                            ByteSpan::new(lines[close].end, lines[close].end),
                        ));
                        j = close + 1;
                        continue;
                    }
                    if hang > 0 {
                        let hang_span = ByteSpan::new(row.start, row.start + hang);
                        regions.push(SpannedRegion::structure(input, hang_span));
                    }
                    append_piece(
                        &mut ProseAcc {
                            text: &mut current_prose,
                            span: &mut prose_span,
                            term: &mut list_term,
                        },
                        row,
                        hang,
                        false,
                        false,
                        input,
                        &mut regions,
                    );
                    j += 1;
                }
                i = end + 1;
                // pulldown pops the footnote on a column-0 line even
                // without a blank. Only after a real continuation so a
                // SemBr-split second sentence of the opener stays in
                // the footnote (oracle / GitHub #106).
                if end > opener
                    && i < total
                    && !lines[i].text.trim().is_empty()
                    && !is_footnote_continuation(lines[i].text)
                {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                }
                continue;
            }

            // CommonMark 4.7 link-reference definition. Same-line dest, or
            // dest after one line ending, then optional title. Structure so
            // dest/title are not joined or sentence-split. An LRD does not
            // interrupt a paragraph (CM 0.31.2 §4.7 / GitHub #357): after
            // prose, the line stays in the open paragraph.
            if current_prose.is_empty() && is_link_reference_definition(line_text) {
                if !lrd_stays_in_list(in_list_item, list_hang, line_text) {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                }
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                if let Some(end) = lrd_title_span_end(&lines, i) {
                    for row in &lines[i..=end] {
                        regions.push(SpannedRegion::structure(input, row.span()));
                    }
                    i = end + 1;
                }
                continue;
            }
            if current_prose.is_empty()
                && is_link_reference_label_only(line_text)
                && i + 1 < total
                && is_link_dest_continuation(lines[i + 1].text)
            {
                if !lrd_stays_in_list(in_list_item, list_hang, line_text) {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                }
                regions.push(SpannedRegion::structure(input, line.span()));
                regions.push(SpannedRegion::structure(input, lines[i + 1].span()));
                let dest_has_title = dest_line_has_title(lines[i + 1].text);
                i += 2;
                if !dest_has_title && let Some(end) = lrd_title_span_end(&lines, i) {
                    for row in &lines[i..=end] {
                        regions.push(SpannedRegion::structure(input, row.span()));
                    }
                    i = end + 1;
                }
                continue;
            }

            // GFM table: header + delimiter (leading/trailing pipes optional).
            // Pipe-less rows are Structure only when a separator is present.
            // pulldown scan_paragraph_interrupt: only a heavy table
            // (header starts with `|`) interrupts a paragraph.
            if i + 1 < total
                && let Some(end) = gfm_table_end(&lines, i)
            {
                let heavy = lines[i].text.trim_start().starts_with('|');
                if heavy || current_prose.is_empty() {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    for row in &lines[i..=end] {
                        regions.push(SpannedRegion::structure(input, row.span()));
                    }
                    i = end + 1;
                    continue;
                }
            }

            // Table row (pipe-delimited, flanking pipes required)
            if TABLE_ROW_RE.is_match(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                continue;
            }

            // Pandoc line block. No closing pipe, so TABLE_ROW_RE misses it
            // and the line would otherwise be prose. The whole line stays
            // Structure: an interior period must not sentence-split it or
            // join the next `|` line. A later prose paragraph still splits.
            if is_pandoc_line_block(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                regions.push(SpannedRegion::structure(input, line.span()));
                i += 1;
                continue;
            }

            // HTML comment block (not a snapper pragma — those are handled above).
            if starts_html_comment(line_text) {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                if html_comment_closed(line_text) {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    continue;
                }
                let start = line.start;
                i += 1;
                while i < total {
                    let done = lines[i].text.contains("-->");
                    i += 1;
                    if done {
                        break;
                    }
                }
                let end = lines
                    .get(i.saturating_sub(1))
                    .map(|l| l.end)
                    .unwrap_or(input.len());
                regions.push(SpannedRegion::structure(input, ByteSpan::new(start, end)));
                continue;
            }

            // CommonMark 4.6 HTML blocks types 1 and 3–7. Type 2 is above.
            // Unclosed type-7 cannot interrupt a paragraph. Type 6 and 7
            // run to the next blank line.
            if let Some(kind) = html_block_kind(line_text) {
                let in_paragraph = !current_prose.is_empty() || in_list_item;
                if kind.can_interrupt()
                    || !in_paragraph
                    || (kind == HtmlBlock::Type7 && type7_closed(&lines, i))
                {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    i = emit_html_block(kind, &lines, i, input, &mut regions);
                    continue;
                }
            }

            // Blockquote: emit the full `>` / `> ` / `>>` / `> > ` prefix
            // as Structure. Space after each `>` is optional (ex. 229).
            // Checked before list items so nested `>>` is not flattened.
            // Each source quote line is its own item so splice ranges stay
            // contiguous. A hard break is Structure; the next line supplies
            // its own `>` (no pre-emitted resume marker). Lazy lines
            // without `>` stay in the open item (`in_list_item`) so
            // hanging_prefix repeats the marker (ex. 228).
            // Count every `>` with the 0–3 space rule. QUOTE_RE stops after
            // one optional space, so `>  > Foo` was a depth-1 quote plus
            // leftover `> Foo` text (GitHub #262).
            let quote_depth = quote_marker_depth(line_text);
            if quote_depth > 0 {
                let text = strip_quote_markers(line_text, quote_depth).unwrap_or(line_text);
                // pulldown footnote leftover: empty `>` then `>` + four
                // inner spaces continues the quoted footnote as Prose,
                // not quoted indented Code.
                if in_quoted_footnote {
                    if text.trim().is_empty() {
                        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                        regions.push(SpannedRegion::structure(input, line.span()));
                        i += 1;
                        continue;
                    }
                    if is_indented_code_line(text) {
                        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                        let quote_len = line_text.len() - text.len();
                        let hang = line_indent(text);
                        regions.push(SpannedRegion::structure(
                            input,
                            ByteSpan::new(line.start, line.start + quote_len + hang),
                        ));
                        append_piece(
                            &mut ProseAcc {
                                text: &mut current_prose,
                                span: &mut prose_span,
                                term: &mut list_term,
                            },
                            line,
                            quote_len + hang,
                            false,
                            false,
                            input,
                            &mut regions,
                        );
                        i += 1;
                        continue;
                    }
                    in_quoted_footnote = false;
                }
                // Quoted HTML block (CM 4.6 + 5.1 / GitHub #340). Types 1-7
                // may start after `>`. Lazy continuation does not apply, so
                // the next unquoted line is a new paragraph.
                if let Some(kind) = quoted_html_kind(text) {
                    let in_paragraph = !current_prose.is_empty() || in_list_item;
                    if kind.can_interrupt()
                        || !in_paragraph
                        || (kind == HtmlBlock::Type7 && quoted_type7_closed(&lines, i, quote_depth))
                    {
                        close_list_item(
                            &mut in_list_item,
                            &mut list_hang,
                            &mut current_prose,
                            &mut prose_span,
                            &mut list_term,
                            &mut in_definition_list,
                            input,
                            &mut regions,
                        );
                        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                        i = emit_quoted_html_block(
                            kind,
                            &lines,
                            i,
                            quote_depth,
                            input,
                            &mut regions,
                        );
                        continue;
                    }
                }
                let was_in_definition_list = in_definition_list;
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                let marker_len = line_text.len() - text.len();
                if text.trim().is_empty() {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    if was_in_definition_list {
                        in_definition_list = true;
                    }
                    i += 1;
                    continue;
                }
                // pulldown ENABLE_GFM: the type marker is not quote Prose.
                // Whole line stays Structure so it is not joined onto the body.
                if is_gfm_alert_marker(text) {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    continue;
                }
                // Quoted indented code: `>` then 4-space inner (CM 4.4 + 5.1).
                // Cannot interrupt an open quote paragraph.
                if is_indented_code_line(text)
                    && quote_can_open_indented_code(
                        if i > 0 { Some(lines[i - 1].text) } else { None },
                        quote_depth,
                    )
                {
                    let end = quoted_indented_code_end(&lines, i, quote_depth);
                    let header = ByteSpan::new(line.start, line.start);
                    let body_end = lines[end].end;
                    let footer = ByteSpan::new(body_end, body_end);
                    regions.push(SpannedRegion::code(
                        input,
                        None,
                        header,
                        ByteSpan::new(line.start, body_end),
                        footer,
                    ));
                    i = end + 1;
                    continue;
                }
                // Quoted GFM table; leading/trailing pipes optional.
                // Only a heavy table (inner header starts with `|`)
                // interrupts a quote paragraph.
                if let Some(end) = quoted_gfm_table_end(&lines, i, quote_depth) {
                    let heavy = text.trim_start().starts_with('|');
                    let quote_para_open = i > 0
                        && quote_marker_depth(lines[i - 1].text) == quote_depth
                        && strip_quote_markers(lines[i - 1].text, quote_depth)
                            .is_some_and(|t| !t.trim().is_empty());
                    if heavy || !quote_para_open {
                        for row in &lines[i..=end] {
                            regions.push(SpannedRegion::structure(input, row.span()));
                        }
                        i = end + 1;
                        continue;
                    }
                }
                // Quoted compact definition list (same rules as unquoted).
                // Look ahead across extra compact terms, not just i+1,
                // so `> Alpha` / `> Bravo` / `> : def` keeps both terms.
                if quoted_dl.upcoming(&lines, i, quote_depth)
                    && md_definition_list_marker_len(text).is_none()
                    && !text.trim().is_empty()
                    && !is_indented_code_line(text)
                {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    last_was_def_term = true;
                    in_definition_list = true;
                    i += 1;
                    continue;
                }
                if let Some(inner_marker_len) = md_definition_list_marker_len(text)
                    && (last_was_def_term || was_in_definition_list)
                {
                    last_was_def_term = false;
                    in_definition_list = true;
                    let quote_len = line_text.len() - text.len();
                    let marker_span =
                        ByteSpan::new(line.start, line.start + quote_len + inner_marker_len);
                    regions.push(SpannedRegion::structure(input, marker_span));
                    in_list_item = true;
                    list_hang = Some(quote_len + inner_marker_len);
                    list_after_blank = false;
                    append_piece(
                        &mut ProseAcc {
                            text: &mut current_prose,
                            span: &mut prose_span,
                            term: &mut list_term,
                        },
                        line,
                        quote_len + inner_marker_len,
                        false,
                        false,
                        input,
                        &mut regions,
                    );
                    i += 1;
                    continue;
                }
                // Quoted footnotes interrupt. Marker is Structure; same-line
                // body is leftover Prose like unquoted GitHub #410.
                if let Some(inner_fn) = md_footnote_definition_marker_len(text) {
                    let quote_len = line_text.len() - text.len();
                    let marker_span = ByteSpan::new(line.start, line.start + quote_len + inner_fn);
                    regions.push(SpannedRegion::structure(input, marker_span));
                    in_list_item = true;
                    list_hang = Some(quote_len + inner_fn);
                    list_after_blank = false;
                    in_quoted_footnote = true;
                    append_piece(
                        &mut ProseAcc {
                            text: &mut current_prose,
                            span: &mut prose_span,
                            term: &mut list_term,
                        },
                        line,
                        quote_len + inner_fn,
                        false,
                        false,
                        input,
                        &mut regions,
                    );
                    i += 1;
                    continue;
                }
                // Quoted LRD does not interrupt a quote paragraph (CM 4.7).
                let quote_para_open = i > 0
                    && quote_marker_depth(lines[i - 1].text) == quote_depth
                    && strip_quote_markers(lines[i - 1].text, quote_depth)
                        .is_some_and(|t| !t.trim().is_empty());
                if !quote_para_open && is_link_reference_definition(text) {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    if let Some(end) = quoted_lrd_title_span_end(&lines, i, quote_depth) {
                        for row in &lines[i..=end] {
                            regions.push(SpannedRegion::structure(input, row.span()));
                        }
                        i = end + 1;
                    }
                    continue;
                }
                if !quote_para_open
                    && is_link_reference_label_only(text)
                    && i + 1 < total
                    && let Some(next_inner) = strip_quote_markers(lines[i + 1].text, quote_depth)
                    && is_link_dest_continuation(next_inner)
                {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    regions.push(SpannedRegion::structure(input, lines[i + 1].span()));
                    let dest_has_title = dest_line_has_title(next_inner);
                    i += 2;
                    if !dest_has_title
                        && let Some(end) = quoted_lrd_title_span_end(&lines, i, quote_depth)
                    {
                        for row in &lines[i..=end] {
                            regions.push(SpannedRegion::structure(input, row.span()));
                        }
                        i = end + 1;
                    }
                    continue;
                }
                if HEADING_RE.is_match(text)
                    || TABLE_ROW_RE.is_match(text)
                    || FENCED_CODE_RE.is_match(text.trim_start())
                    || is_thematic_break(text)
                    || is_empty_list_item(text)
                {
                    regions.push(SpannedRegion::structure(input, line.span()));
                    i += 1;
                    continue;
                }
                let marker_span = ByteSpan::new(line.start, line.start + marker_len);
                regions.push(SpannedRegion::structure(input, marker_span));
                in_list_item = true;
                append_piece(
                    &mut ProseAcc {
                        text: &mut current_prose,
                        span: &mut prose_span,
                        term: &mut list_term,
                    },
                    line,
                    marker_len,
                    false,
                    false,
                    input,
                    &mut regions,
                );
                i += 1;
                continue;
            }

            // List item: emit marker as Structure, start accumulating text as prose.
            // Continuation lines are appended until a block boundary.
            // Start != 1 does not interrupt an open paragraph (CM 5.2).
            // Nested items: hang ≤ indent < hang+4 (4-space child after `- `).
            if let Some(caps) = list_item_captures(line_text, in_list_item, list_hang) {
                let open_para = !current_prose.is_empty() && !in_list_item;
                if open_para && !list_interrupts_paragraph(line_text) {
                    // Fall through: `2. Bar` stays title/prose text.
                } else {
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    let marker = caps.get(1).unwrap().as_str();
                    let rest = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                    // Fold the extra space of `-  ` into the marker so the
                    // item stays empty and the next unindented line is not
                    // lazy continuation (GitHub #337).
                    let marker_len = marker.len() + list_item_empty_pad(rest);
                    let content = rest.get(list_item_empty_pad(rest)..).unwrap_or("");
                    // pulldown parses the remainder as blocks. A fence,
                    // heading, thematic break, HTML block, or GFM table
                    // there is not item prose.
                    if let Some(fcaps) = FENCED_CODE_RE.captures(content.trim_start()) {
                        let spaces = content.len() - content.trim_start().len();
                        fence_marker = fcaps.get(1).unwrap().as_str().to_string();
                        fence_indent = marker_len + spaces;
                        fence_quote_depth = 0;
                        in_fenced_code = true;
                        in_list_item = false;
                        list_hang = None;
                        code_lang = FENCED_LANG_RE
                            .captures(content.trim_start())
                            .map(|c| c.get(1).unwrap().as_str().to_string());
                        code_header = line.span();
                        code_body_start = line.end;
                        i += 1;
                        continue;
                    }
                    if let Some(end) = list_remainder_raw_end(&lines, i, content) {
                        in_list_item = true;
                        list_hang = Some(list_marker_hang(marker));
                        list_after_blank = false;
                        in_definition_list = false;
                        for row in &lines[i..=end] {
                            regions.push(SpannedRegion::structure(input, row.span()));
                        }
                        i = end + 1;
                        continue;
                    }
                    let marker_span = ByteSpan::new(line.start, line.start + marker_len);
                    regions.push(SpannedRegion::structure(input, marker_span));
                    in_list_item = true;
                    list_hang = Some(list_marker_hang(marker));
                    list_after_blank = false;
                    in_definition_list = false;
                    append_piece(
                        &mut ProseAcc {
                            text: &mut current_prose,
                            span: &mut prose_span,
                            term: &mut list_term,
                        },
                        line,
                        marker_len,
                        false,
                        false,
                        input,
                        &mut regions,
                    );
                    i += 1;
                    continue;
                }
            }

            // pulldown ENABLE_DEFINITION_LIST: a `: ` marker on the next
            // line turns this paragraph into a definition title. The
            // title stays Structure so interior periods do not split.
            if dl_ahead.upcoming(
                i,
                if in_definition_list
                    && line_indent(line_text) < 4
                    && list_hang.is_none_or(|h| line_indent(line_text) < h)
                {
                    None
                } else {
                    list_hang.filter(|_| in_list_item)
                },
            ) && md_definition_list_marker_len(line_text).is_none()
                && !line_text.trim().is_empty()
                && !is_indented_code_line(line_text)
            {
                flush_prose_as_structure(&mut current_prose, &mut prose_span, input, &mut regions);
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                regions.push(SpannedRegion::structure(input, line.span()));
                last_was_def_term = true;
                in_definition_list = true;
                i += 1;
                continue;
            }

            // pulldown scan_definition_list_definition_marker_with_indent:
            // `: ` (0–3 space indent) is the definition marker. Body hangs.
            if let Some(marker_len) = md_definition_list_marker_len(line_text)
                && (last_was_def_term
                    || in_definition_list
                    || (in_list_item
                        && list_hang.is_some_and(|hang| line_indent(line_text) >= hang)))
            {
                last_was_def_term = false;
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
                let marker_span = ByteSpan::new(line.start, line.start + marker_len);
                regions.push(SpannedRegion::structure(input, marker_span));
                in_list_item = true;
                list_hang = Some(marker_len);
                list_after_blank = false;
                in_definition_list = true;
                append_piece(
                    &mut ProseAcc {
                        text: &mut current_prose,
                        span: &mut prose_span,
                        term: &mut list_term,
                    },
                    line,
                    marker_len,
                    false,
                    false,
                    input,
                    &mut regions,
                );
                i += 1;
                continue;
            }
            last_was_def_term = false;

            // hang+4 indented code inside a list item only after the
            // paragraph has closed. CommonMark 4.4: indented code cannot
            // interrupt an open paragraph, so a hang+4 line with no blank
            // stays in the item. A blank flushes prose; the next hang+4
            // line is code.
            if in_list_item
                && let Some(hang) = list_hang
                && current_prose.is_empty()
                && is_indented_code_line(line_text)
                && line_indent(line_text) >= hang + 4
            {
                flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                if let Some(span) = list_term.take()
                    && !span.is_empty()
                {
                    regions.push(SpannedRegion::structure(input, span));
                }
                let header = ByteSpan::new(line.start, line.start);
                let body_start = line.start;
                let mut body_end = line.end;
                let mut footer = ByteSpan::new(line.end, line.end);
                i += 1;
                while i < total {
                    let nxt = &lines[i];
                    if is_indented_code_line(nxt.text) && line_indent(nxt.text) >= hang + 4 {
                        body_end = nxt.end;
                        footer = ByteSpan::new(nxt.end, nxt.end);
                        i += 1;
                        continue;
                    }
                    if nxt.text.trim().is_empty() {
                        let mut j = i + 1;
                        while j < total && lines[j].text.trim().is_empty() {
                            j += 1;
                        }
                        if j < total
                            && is_indented_code_line(lines[j].text)
                            && line_indent(lines[j].text) >= hang + 4
                        {
                            body_end = nxt.end;
                            footer = ByteSpan::new(nxt.end, nxt.end);
                            i += 1;
                            continue;
                        }
                        break;
                    }
                    break;
                }
                regions.push(SpannedRegion::code(
                    input,
                    None,
                    header,
                    ByteSpan::new(body_start, body_end),
                    footer,
                ));
                continue;
            }

            // `\begin{name}` for a LaTeX non-prose or code environment. `$$`
            // and `\[` already returned above. Prose outside the body splits.
            // A begin glued to the previous byte stays in that paragraph
            // (`n\begin{equation}`). A newline there is a soft break.
            if !in_list_item && let Some(hit) = first_kept_begin(line_text) {
                let raw = crate::parser::latex::is_builtin_code_env(&hit.name);
                let prefix = line_text.get(..hit.start).unwrap_or("");
                let glued = !prefix.is_empty() && !prefix.ends_with([' ', '\t']);
                if glued {
                    if crate::parser::latex::matching_env_end(line_text, hit.end, &hit.name, 1, raw)
                        .is_none()
                    {
                        latex_env = Some(LatexEnvOpen {
                            name: hit.name,
                            depth: 1,
                            raw,
                        });
                    } else {
                        close_list_item(
                            &mut in_list_item,
                            &mut list_hang,
                            &mut current_prose,
                            &mut prose_span,
                            &mut list_term,
                            &mut in_definition_list,
                            input,
                            &mut regions,
                        );
                        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                        regions.push(SpannedRegion::structure(input, line.span()));
                        i += 1;
                        continue;
                    }
                } else {
                    if !prefix.trim().is_empty() {
                        push_trimmed_prose(
                            &mut current_prose,
                            &mut prose_span,
                            prefix,
                            line.start,
                            line.start + hit.start,
                        );
                    }
                    close_list_item(
                        &mut in_list_item,
                        &mut list_hang,
                        &mut current_prose,
                        &mut prose_span,
                        &mut list_term,
                        &mut in_definition_list,
                        input,
                        &mut regions,
                    );
                    flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
                    if let Some(end_at) = crate::parser::latex::matching_env_end(
                        line_text, hit.end, &hit.name, 1, raw,
                    ) {
                        let tail = line_text.get(end_at..).unwrap_or("");
                        if tail.trim().is_empty() {
                            regions.push(SpannedRegion::structure(
                                input,
                                ByteSpan::new(line.start + hit.start, line.end),
                            ));
                        } else {
                            let lead = tail.len() - tail.trim_start().len();
                            let struct_end = end_at + lead;
                            regions.push(SpannedRegion::structure(
                                input,
                                ByteSpan::new(line.start + hit.start, line.start + struct_end),
                            ));
                            push_trimmed_prose(
                                &mut current_prose,
                                &mut prose_span,
                                tail,
                                line.start + struct_end,
                                line.end,
                            );
                        }
                    } else {
                        regions.push(SpannedRegion::structure(
                            input,
                            ByteSpan::new(line.start + hit.start, line.end),
                        ));
                        latex_env = Some(LatexEnvOpen {
                            name: hit.name,
                            depth: 1,
                            raw,
                        });
                    }
                    i += 1;
                    continue;
                }
            }

            // Regular prose (also serves as list-item continuation when in_list_item)
            // Empty item: an unindented line is a new paragraph, not lazy
            // continuation (CM 5.2: only an open paragraph is lazy).
            if in_list_item
                && current_prose.is_empty()
                && list_hang.is_some_and(|hang| line_indent(line_text) < hang)
            {
                close_list_item(
                    &mut in_list_item,
                    &mut list_hang,
                    &mut current_prose,
                    &mut prose_span,
                    &mut list_term,
                    &mut in_definition_list,
                    input,
                    &mut regions,
                );
            }
            if in_list_item {
                // After a blank, hang spaces stay Structure so splice
                // does not outdent the continuation paragraph.
                if list_after_blank {
                    list_after_blank = false;
                    if let Some(hang) = list_hang
                        && line_indent(line_text) >= hang
                    {
                        let hang_span = ByteSpan::new(line.start, line.start + hang);
                        regions.push(SpannedRegion::structure(input, hang_span));
                        append_piece(
                            &mut ProseAcc {
                                text: &mut current_prose,
                                span: &mut prose_span,
                                term: &mut list_term,
                            },
                            line,
                            hang,
                            false,
                            false,
                            input,
                            &mut regions,
                        );
                        i += 1;
                        continue;
                    }
                }
                append_piece(
                    &mut ProseAcc {
                        text: &mut current_prose,
                        span: &mut prose_span,
                        term: &mut list_term,
                    },
                    line,
                    0,
                    true,
                    false,
                    input,
                    &mut regions,
                );
            } else if emit_midline_bracket(
                input,
                &lines,
                i,
                &mut current_prose,
                &mut prose_span,
                &mut regions,
                &mut in_display_math,
            ) {
                i += 1;
                continue;
            } else {
                append_piece(
                    &mut ProseAcc {
                        text: &mut current_prose,
                        span: &mut prose_span,
                        term: &mut list_term,
                    },
                    line,
                    0,
                    true,
                    true,
                    input,
                    &mut regions,
                );
            }
            i += 1;
        }

        close_list_item(
            &mut in_list_item,
            &mut list_hang,
            &mut current_prose,
            &mut prose_span,
            &mut list_term,
            &mut in_definition_list,
            input,
            &mut regions,
        );
        flush_prose_spanned(&mut current_prose, &mut prose_span, &mut regions);
        // Unclosed fence at EOF: emit a code region with empty footer.
        if in_fenced_code {
            let eof = ByteSpan::new(input.len(), input.len());
            regions.push(SpannedRegion::code(
                input,
                code_lang.take(),
                code_header,
                ByteSpan::new(code_body_start, input.len()),
                eof,
            ));
        }
        regions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Region;

    fn scan_upcoming(lines: &[Line<'_>], start: usize, min_indent: Option<usize>) -> bool {
        let mut j = start + 1;
        while j < lines.len() {
            let t = lines[j].text;
            if t.trim().is_empty() {
                return false;
            }
            if min_indent.is_some_and(|h| line_indent(t) < h) {
                return false;
            }
            if md_definition_list_marker_len(t).is_some() {
                return true;
            }
            if HEADING_RE.is_match(t)
                || is_thematic_break(t)
                || FENCED_CODE_RE.is_match(t.trim_start())
            {
                return false;
            }
            j += 1;
        }
        false
    }

    fn scan_quoted(lines: &[Line<'_>], start: usize, depth: usize) -> bool {
        let mut j = start + 1;
        while j < lines.len() {
            let Some(inner) = strip_quote_markers(lines[j].text, depth) else {
                return false;
            };
            if inner.trim().is_empty() {
                return false;
            }
            if md_definition_list_marker_len(inner).is_some() {
                return true;
            }
            if is_indented_code_line(inner)
                || HEADING_RE.is_match(inner)
                || is_thematic_break(inner)
                || FENCED_CODE_RE.is_match(inner.trim_start())
            {
                return false;
            }
            j += 1;
        }
        false
    }

    #[test]
    fn definition_lookahead_matches_a_direct_scan() {
        let mut docs = vec![
            "Alpha\nBravo\n: def\n".to_string(),
            "Alpha\n\n: def\n".to_string(),
            "Alpha\n# Head\n: def\n".to_string(),
            "Alpha\n---\n: def\n".to_string(),
            "Alpha\n```\n: def\n".to_string(),
            "Alpha\n~~~\n: def\n".to_string(),
            "    term\n  low\n    : def\n".to_string(),
            ": now\n".to_string(),
            "term\n".to_string(),
            "\n".to_string(),
            "> Alpha\n> Bravo\n> : def\n".to_string(),
            "> Alpha\n\n> : def\n".to_string(),
            "> Alpha\n>     code\n> : def\n".to_string(),
            ">\n> : def\n".to_string(),
            "> Alpha\nBeta\n> : def\n".to_string(),
            "- item\n  cont\n  : def\n".to_string(),
            "Para\n2. not one\n: def\n".to_string(),
            "   : indented marker\n".to_string(),
            "    : four spaces\n".to_string(),
            "~~nope\n: def\n".to_string(),
            ":::\n: def\n".to_string(),
            "term with spaces   \n: def\n".to_string(),
            "* * *\n: def\n".to_string(),
            "foo\n    bar\n: def\n".to_string(),
            "\t: def\nnext\n".to_string(),
            ">> Alpha\n>> Bravo\n>> : def\n".to_string(),
            "> > Alpha\n> > : def\n".to_string(),
        ];
        let mut mixed = String::new();
        for n in 0..48 {
            match n % 8 {
                0 => mixed.push_str("plain term line\n"),
                1 => mixed.push_str("  indented term\n"),
                2 => mixed.push_str(": marker body\n"),
                3 => mixed.push('\n'),
                4 => mixed.push_str("# Title\n"),
                5 => mixed.push_str("> quoted term\n"),
                6 => mixed.push_str("```\n"),
                _ => mixed.push_str("    : deep marker\n"),
            }
        }
        docs.push(mixed);
        let hangs = [None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(8)];
        for doc in &docs {
            let lines = iter_lines(doc);
            let ahead = DlLookahead::from_lines(&lines);
            for start in 0..lines.len() {
                for min in hangs {
                    assert_eq!(
                        ahead.upcoming(start, min),
                        scan_upcoming(&lines, start, min),
                        "doc {doc:?} start {start} min {min:?}"
                    );
                }
            }
            for depth in 0..4 {
                let mut quoted = QuotedDlAhead::default();
                for start in 0..lines.len() {
                    assert_eq!(
                        quoted.upcoming(&lines, start, depth),
                        scan_quoted(&lines, start, depth),
                        "quoted doc {doc:?} start {start} depth {depth}"
                    );
                }
            }
        }
    }

    #[test]
    fn simple_prose() {
        let input = "Hello world. This is a test.\nAnother line here.";
        let regions = MarkdownParser.parse(input);
        assert_eq!(
            regions,
            vec![Region::Prose(
                "Hello world. This is a test.\nAnother line here.".to_string()
            )]
        );
    }

    #[test]
    fn fenced_code_preserved() {
        let input = "Some text.\n```python\nprint('hello')\n```\nMore text.";
        let regions = MarkdownParser.parse(input);
        assert!(matches!(&regions[0], Region::Prose(_)));
        // Code blocks now collapse into a single Region::Code carrying
        // header, body, and footer.
        match &regions[1] {
            Region::Code {
                lang,
                header,
                body,
                footer,
            } => {
                assert_eq!(lang.as_deref(), Some("python"));
                assert_eq!(header, "```python\n");
                assert_eq!(body, "print('hello')\n");
                assert_eq!(footer, "```\n");
            }
            other => panic!("expected Region::Code, got {other:?}"),
        }
        assert!(matches!(&regions[2], Region::Prose(_)));
    }

    #[test]
    fn indented_inner_fence_stays_in_code_body() {
        // GitHub #48: trim_start() used to treat the indented ```python as
        // the outer closer, so print("hello") became Prose and lost indent.
        let input = concat!(
            "```{code-block} markdown\n",
            "\n",
            "    ```python\n",
            "    print(\"hello\")\n",
            "    ```\n",
            "```\n",
        );
        let regions = MarkdownParser.parse(input);
        match &regions[0] {
            Region::Code {
                header,
                body,
                footer,
                ..
            } => {
                assert_eq!(header, "```{code-block} markdown\n");
                assert_eq!(
                    body,
                    concat!(
                        "\n",
                        "    ```python\n",
                        "    print(\"hello\")\n",
                        "    ```\n"
                    )
                );
                assert_eq!(footer, "```\n");
            }
            other => panic!("expected one Code region, got {other:?}"),
        }
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("print"))),
            "indented example must not leak into Prose: {regions:?}"
        );
        assert_eq!(regions.len(), 1);
    }

    #[test]
    fn reporter_nested_indented_fence_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = concat!(
            "```{code-block} markdown\n",
            "\n",
            "    ```python\n",
            "    print(\"hello\")\n",
            "    ```\n",
            "```\n",
        );
        let mut cfg = FormatConfig {
            format: Format::Markdown,
            max_width: 0,
            ..Default::default()
        };
        assert_eq!(format_text(input, &cfg).unwrap(), input);
        cfg = cfg.without_safety_backstops();
        assert_eq!(format_text(input, &cfg).unwrap(), input);
    }

    #[test]
    fn list_marker_fence_remainder_stays_code() {
        // pulldown parses the text after a list marker as blocks.
        // The fence opener on that line is not item prose.
        let input = concat!(
            "- ```\n",
            "  Keep this sentence in the fence. Keep this one too.\n",
            "  ```\n",
        );
        let regions = MarkdownParser.parse(input);
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code { body, footer, .. }) => {
                assert!(
                    body.contains("Keep this sentence in the fence. Keep this one too.\n"),
                    "fence body stays one code line, got {body:?}"
                );
                assert!(
                    footer.contains("```"),
                    "indented closer ends the fence, got {footer:?}"
                );
            }
            other => panic!("list-marker fence must be Code, got {other:?} in {regions:?}"),
        }
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Keep this"))),
            "fence body must not be prose: {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Keep this sentence in the fence. Keep this one too.\n"),
            "fence body must not sentence-split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn list_marker_html_remainder_stays_raw() {
        let input = concat!(
            "- <div>\n",
            "  Inside the block. Second sentence.\n",
            "  </div>\n",
            "\n",
            "After. Next.\n",
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Inside the block. Second sentence.\n"),
            "html remainder must not sentence-split, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after the html block must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn list_marker_table_remainder_stays_raw() {
        let input = concat!(
            "- | a | b |\n",
            "  | --- | --- |\n",
            "  | one. | two. |\n",
            "\n",
            "After. Next.\n",
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("| one. | two. |\n"),
            "table remainder must stay one row, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after the table must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn list_marker_heading_remainder_stays_one_line() {
        let input = "- # Heading one. Heading two must not split.\n\nAfter. Next.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(
                |r| matches!(r, Region::Structure(s) if s.contains("Heading one. Heading two"))
            ),
            "heading remainder stays structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Heading two"))),
            "heading remainder must not be prose, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("- # Heading one. Heading two must not split.\n"),
            "heading must stay one line, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn list_nested_fence_still_closes_at_opener_indent() {
        let input = concat!(
            "- item:\n",
            "\n",
            "    ```rust\n",
            "    fn x() {}\n",
            "    ```\n",
        );
        let regions = MarkdownParser.parse(input);
        let code = regions.iter().find(|r| matches!(r, Region::Code { .. }));
        match code {
            Some(Region::Code {
                lang,
                header,
                body,
                footer,
            }) => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert_eq!(header, "    ```rust\n");
                assert_eq!(body, "    fn x() {}\n");
                assert_eq!(footer, "    ```\n");
            }
            other => panic!("list-nested fence must be Code, got {other:?}"),
        }
    }

    #[test]
    fn three_space_closer_still_ends_flush_fence() {
        let input = "```\ncode\n   ```\n";
        let regions = MarkdownParser.parse(input);
        match &regions[0] {
            Region::Code { body, footer, .. } => {
                assert_eq!(body, "code\n");
                assert_eq!(footer, "   ```\n");
            }
            other => panic!("expected Code closed by 3-space fence, got {other:?}"),
        }
    }

    #[test]
    fn closing_fence_tail_is_still_code() {
        // CommonMark 0.31.2: a closing fence may be followed only by
        // spaces or tabs. ` ``` not a closer` stays inside the block.
        for closer in ["``` not a closer", "~~~ not a closer", "```not"] {
            let fence = &closer[..3];
            let input = format!(
                "{fence}\nKeep this sentence in the fence. Keep this one too.\n{closer}\nStill inside the fence. Must not split.\n{fence}\n"
            );
            let regions = MarkdownParser.parse(&input);
            match &regions[0] {
                Region::Code { body, footer, .. } => {
                    assert!(
                        body.contains(closer),
                        "tailed fence {closer:?} stays in the body, got {body:?}"
                    );
                    assert!(
                        body.contains("Still inside the fence. Must not split.\n"),
                        "text after {closer:?} stays in the body, got {body:?}"
                    );
                    assert_eq!(footer.as_str(), format!("{fence}\n").as_str());
                }
                other => panic!("tailed fence {closer:?} must not close, got {other:?}"),
            }
            assert!(
                !regions
                    .iter()
                    .any(|r| matches!(r, Region::Prose(p) if p.contains("Must not split"))),
                "fence body must not become prose for {closer:?}: {regions:?}"
            );
        }
    }

    #[test]
    fn closing_fence_tail_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = concat!(
            "```\n",
            "Keep this sentence in the fence. Keep this one too.\n",
            "``` not a closer\n",
            "Still inside the fence. Must not split.\n",
            "```\n",
        );
        let cfg = FormatConfig {
            format: Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Still inside the fence. Must not split.\n"),
            "fence body must not sentence-split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn closing_fence_trailing_blank_still_closes() {
        for closer in ["```   ", "```\t", "~~~~  "] {
            let fence = if closer.starts_with('`') {
                "```"
            } else {
                "~~~~"
            };
            let input = format!("{fence}\ncode\n{closer}\n");
            let regions = MarkdownParser.parse(&input);
            match &regions[0] {
                Region::Code { body, footer, .. } => {
                    assert_eq!(body, "code\n");
                    assert_eq!(footer.as_str(), format!("{closer}\n").as_str());
                }
                other => panic!("blank tail {closer:?} must close, got {other:?}"),
            }
        }
    }

    #[test]
    fn frontmatter_preserved() {
        let input = "---\ntitle: Test\nauthor: Someone\n---\n\nSome text.";
        let regions = MarkdownParser.parse(input);
        // First 4 lines are structure (frontmatter)
        assert!(matches!(&regions[0], Region::Structure(_)));
        assert!(matches!(&regions[1], Region::Structure(_)));
        assert!(matches!(&regions[2], Region::Structure(_)));
        assert!(matches!(&regions[3], Region::Structure(_)));
    }

    #[test]
    fn yaml_front_matter_closes_on_ellipsis() {
        let input = concat!(
            "---\n",
            "title: Hello. World.\n",
            "...\n",
            "\n",
            "Body after yaml. Second sentence.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s == "title: Hello. World.\n"
            )),
            "YAML body must stay Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "...\n")),
            "... must close YAML, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Hello. World.")
            )),
            "YAML title must not be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Body after yaml.")
            )),
            "body after ... must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn yaml_front_matter_blank_after_dashes_is_thematic_break() {
        let input = "---\n\nBody after yaml. Second sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "---")),
            "--- then blank must be a thematic break, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("Body after yaml.")
            )),
            "body must not be swallowed as unclosed YAML, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Body after yaml.") && p.contains("Second sentence.")
            )),
            "body after thematic --- must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn yaml_front_matter_empty_block_is_not_front_matter() {
        let input = "---\n---\n\nBody after yaml. Second sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("Body after yaml.")
            )),
            "empty ---/--- must not swallow the body, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Body after yaml.")
            )),
            "body after empty ---/--- must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn toml_front_matter_still_closes_on_plus() {
        let input = "+++\ntitle = \"Hello. World.\"\n+++\n\nBody after toml. Second sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("title =")
            )),
            "TOML body must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("title ="))),
            "TOML body must not be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Body after toml.")
            )),
            "body after +++ must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn table_preserved() {
        let input = "| Feature | Why |\n|---------|-----|\n| `Foo` | Bar |";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().all(|r| matches!(r, Region::Structure(_))),
            "all table rows should be Structure, got: {regions:?}"
        );
    }

    #[test]
    fn table_with_surrounding_prose() {
        let input = "Some text before.\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nSome text after.";
        let regions = MarkdownParser.parse(input);
        // Should have: Prose, Blank, 3x Structure (table rows), Blank, Prose
        let prose_count = regions
            .iter()
            .filter(|r| matches!(r, Region::Prose(_)))
            .count();
        let structure_count = regions
            .iter()
            .filter(|r| matches!(r, Region::Structure(_)))
            .count();
        assert_eq!(prose_count, 2);
        assert_eq!(structure_count, 3);
    }

    #[test]
    fn wide_table_preserved_verbatim() {
        let input = "| Feature                         | Why excluded                                          | Follow-up article type     |\n|---------------------------------|-------------------------------------------------------|----------------------------|\n| `DraftValidation`               | LLM-assisted; needs API key, not production-reliable  | Step-by-Step Project       |";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions.len(), 3);
        assert!(regions.iter().all(|r| matches!(r, Region::Structure(_))));
        // Verify each line is preserved exactly (with trailing newline)
        for r in &regions {
            if let Region::Structure(s) = r {
                assert!(s.starts_with('|'));
                assert!(
                    s.ends_with('|') || s.ends_with("|\n"),
                    "table row must be the input slice: {s:?}"
                );
            }
        }
    }

    /// GitHub #103 / snapper-36vt: GFM 4.10 leading and trailing pipes optional.
    fn ticket_gfm_table_fixture() -> &'static str {
        concat!("Name | Note\n", "--- | ---\n", "Foo | Bar. Baz\n")
    }

    #[test]
    fn gfm_table_without_flanking_pipes_is_structure() {
        let input = ticket_gfm_table_fixture();
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().all(|r| matches!(r, Region::Structure(_))),
            "pipe-less GFM table rows must be Structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Name") || p.contains("Bar"))),
            "pipe-less GFM table must not reflow as Prose, got {regions:?}"
        );
        let structure: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Structure(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            structure.iter().any(|s| s.contains("Name | Note")),
            "header must be Structure, got {regions:?}"
        );
        assert!(
            structure.iter().any(|s| s.contains("--- | ---")),
            "delimiter must be Structure, got {regions:?}"
        );
        assert!(
            structure.iter().any(|s| s.contains("Foo | Bar. Baz")),
            "body row must be Structure, got {regions:?}"
        );
    }

    #[test]
    fn gfm_table_without_flanking_pipes_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_gfm_table_fixture();
        let cfg = FormatConfig {
            format: Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, input, "GFM table must stay identity, got:\n{out}");
        assert!(
            out.contains("Foo | Bar. Baz"),
            "cell period must not sentence-split, got:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l.trim() == "Baz"),
            "must not split Bar. Baz onto the next line, got:\n{out}"
        );
    }

    #[test]
    fn gfm_table_ex199_mixed_pipes_is_structure() {
        // GFM 4.10 example 199: leading/trailing pipes optional, alignment colons.
        let input = "| abc | defghi |\n:-: | -----------:\nbar | baz\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().all(|r| matches!(r, Region::Structure(_))),
            "GFM ex. 199 rows must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Prose(_))),
            "GFM ex. 199 must not reflow as Prose, got {regions:?}"
        );
    }

    #[test]
    fn pipe_in_prose_without_separator_stays_prose() {
        let input = "This is a sentence | with a pipe. Next sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("with a pipe"))),
            "pipe without a delimiter row is not a table, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("with a pipe"))),
            "prose pipe must not become Structure, got {regions:?}"
        );
    }

    #[test]
    fn ten_digit_ordered_marker_is_prose() {
        let input = "1234567890. This is a long sentence. Another sentence.";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("1234567890."))),
            "10-digit opener must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("1234567890.")
            )),
            "10-digit opener must not be a list Structure, got: {regions:?}"
        );
    }

    /// GitHub #326: CommonMark 5.2 empty list marker after a blank.
    #[test]
    fn empty_list_item_after_blank_is_structure() {
        let input =
            "Intro sentence here. Another intro sentence.\n\n-\nAfter empty item. Next sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "-")),
            "lone - after a blank must be a list marker, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains('-') && p.contains("After empty item.")
            )),
            "empty dash must not join the following prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After empty item.") && p.contains("Next sentence.")
            )),
            "following prose must stay Prose, got {regions:?}"
        );
    }

    /// GitHub #337: two-space and tab-padded empty markers after a blank.
    #[test]
    fn padded_empty_list_item_after_blank_is_structure() {
        for marker in ["-  ", "-\t", "*  ", "+\t"] {
            let input = format!(
                "Intro sentence here. Another intro sentence.\n\n{marker}\nAfter empty item. Next sentence.\n"
            );
            let regions = MarkdownParser.parse(&input);
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s == marker)),
                "padded {marker:?} after a blank must be a list marker, got {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("After empty item.") && p.contains(marker.chars().next().unwrap())
                )),
                "padded empty marker must not join the following prose, got {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("After empty item.") && p.contains("Next sentence.")
                )),
                "following prose must stay Prose, got {regions:?}"
            );
        }
    }

    /// GitHub #339: CommonMark 5.1+5.2 quoted empty list marker.
    #[test]
    fn quoted_empty_list_item_after_blank_is_structure() {
        let input = concat!(
            "Intro sentence here. Another intro sentence.\n",
            "\n",
            "> -\n",
            "After empty item. Next sentence.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "> -")),
            "> - after a blank must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After empty item.") && p.contains('>')
            )),
            "unquoted After must not join the quote, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After empty item.") && p.contains("Next sentence.")
            )),
            "following prose must stay Prose, got {regions:?}"
        );
    }

    #[test]
    fn list_item_continuation_joined() {
        let input = "1. First line of item\ncontinuation text here.\nAnother sentence.";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions[0], Region::Structure("1. ".to_string()));
        // All three lines should be joined into one Prose region
        assert_eq!(
            regions[1],
            Region::Prose(
                "First line of item continuation text here.\nAnother sentence.".to_string()
            )
        );
        // No trailing newline in the source, so no terminator Structure.
        assert_eq!(regions.len(), 2);
    }

    #[test]
    fn list_item_continuation_stops_at_blank() {
        let input = "- Item one text.\ncontinuation.\n\nParagraph after.";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("Item one text.\ncontinuation.".to_string())
        );
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        assert!(matches!(&regions[3], Region::BlankLines(_)));
        assert_eq!(regions[4], Region::Prose("Paragraph after.".to_string()));
    }

    #[test]
    fn list_item_continuation_stops_at_next_item() {
        let input = "- First item\ncontinuation.\n- Second item";
        let regions = MarkdownParser.parse(input);
        // First item
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("First item continuation.".to_string())
        );
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        // Second item
        assert_eq!(regions[3], Region::Structure("- ".to_string()));
        assert_eq!(regions[4], Region::Prose("Second item".to_string()));
        assert_eq!(regions.len(), 5);
    }

    #[test]
    fn list_blank_indent_continuation_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "- Item one.\n\n  Still the same item.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "blank+indent must stay in the item, got:\n{out}"
        );
        assert!(
            out.contains("\n  Still the same item.\n"),
            "continuation must keep two-space hang, got:\n{out}"
        );
    }

    /// GitHub #102 / snapper-3hed: blank + indent stays in the item;
    /// 4-space after a blank is indented code, not a nested list.
    fn ticket_list_container_fixture() -> &'static str {
        concat!(
            "- Item one. Item two.\n",
            "\n",
            "  Still the same item. More here.\n",
            "\n",
            "Para.\n",
            "\n",
            "    - looks like a list, is indented code\n",
        )
    }

    #[test]
    fn list_container_blank_indent_stays_in_item() {
        let input = ticket_list_container_fixture();
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "- ")),
            "list marker must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "blank + 2-space hang must stay Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| { matches!(r, Region::Prose(p) if p.contains("Still the same item")) }),
            "indented continuation must stay Prose in the item, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Code { body, .. } if body.contains("- looks like a list, is indented code")
            )),
            "4-space dash after blank must be Code, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("looks like a list")
            )),
            "indented-code line must not be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("- looks like")
            )),
            "4-space dash must not open a list, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Para."))),
            "unindented Para. must leave the list, got {regions:?}"
        );
    }

    #[test]
    fn list_container_fixture_keeps_hang_and_code_under_format() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let input = ticket_list_container_fixture();
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("\n  Still the same item.\n  More here.\n"),
            "blank+indent must stay in the item and hang, got:\n{out}"
        );
        assert!(
            out.contains("    - looks like a list, is indented code"),
            "4-space line must stay indented code, got:\n{out}"
        );
        assert!(
            !out.contains("\n- looks like a list"),
            "must not outdent indented code into a list, got:\n{out}"
        );
        assert!(
            out.contains("Item one.") && out.contains("Item two."),
            "item sentences still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
        assert!(
            oracle::matches(Format::Markdown, input, &out),
            "oracle must accept the fixture reflow\n in={input:?}\n out={out:?}"
        );

        let raw = format_text(input, &cfg.without_safety_backstops()).unwrap();
        assert!(
            raw.contains("\n  Still the same item."),
            "without backstops, hang must still stay, got:\n{raw}"
        );
        assert!(
            raw.contains("    - looks like a list, is indented code"),
            "without backstops, indented code must stay, got:\n{raw}"
        );
    }

    #[test]
    fn four_space_list_looking_after_blank_is_code_not_nested_list() {
        let input = "- Item one.\n\n    - looks like a list, is indented code\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Code { body, .. } if body.contains("- looks like a list, is indented code")
            )),
            "4-space after blank must be Code, not a nested list, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("looks like a list")
            )),
            "4-space list-looking line must not be Prose, got {regions:?}"
        );
    }

    /// snapper-cbxn: `10. ` hang is 4; blank + 4 spaces is item continuation
    /// (CommonMark 5.2), not document-level indented code.
    #[test]
    fn wide_numbered_marker_blank_indent_stays_in_item() {
        let input = "10. Item one.\n\n    Still the same item.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "10. ")),
            "wide marker must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "    ")),
            "hang-width spaces after blank must stay Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| { matches!(r, Region::Prose(p) if p.contains("Still the same item")) }),
            "hang-width continuation must stay Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Code { .. })),
            "hang-width continuation must not be Code, got {regions:?}"
        );
    }

    #[test]
    fn numbered_item_four_space_continuation_stays_prose() {
        let input = "1. Item one.\n\n    Still the same item.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "1. ")),
            "marker must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "   ")),
            "blank + 3-space hang must stay Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| { matches!(r, Region::Prose(p) if p.contains("Still the same item")) }),
            "4-space hang text after `1. ` must stay Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Code { .. })),
            "indent 4 with hang 3 must not be Code, got {regions:?}"
        );
    }

    #[test]
    fn hang_plus_four_without_blank_joins_the_paragraph() {
        // CommonMark 4.4: indented code cannot interrupt a paragraph.
        // hang+4 with no blank stays in the open item and splits.
        let input = "- foo bar sentence.\n      continues the item. Second sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Code { .. })),
            "open paragraph must not become indented code, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("foo bar sentence.") && p.contains("continues the item.")
            )),
            "hang+4 line joins the item paragraph, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("continues the item.\n"),
            "joined paragraph must sentence-split, got:\n{out}"
        );
        assert!(
            !out.contains("      continues"),
            "the line must not stay a six-space code line, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn hang_plus_four_after_blank_is_indented_code() {
        let input = "- Item one.\n\n      indented code inside the item\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Code { body, .. } if body.contains("indented code inside the item")
            )),
            "hang+4 after blank must be Code, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("indented code inside the item")
            )),
            "hang+4 line must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn wide_numbered_marker_blank_indent_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "10. Item one.\n\n    Still the same item.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "hang-width continuation must stay in the item, got:\n{out}"
        );
        assert!(
            out.contains("\n    Still the same item.\n"),
            "continuation must keep four-space hang, got:\n{out}"
        );
    }

    #[test]
    fn numbered_list_with_backtick_continuation() {
        // The exact bug from the user report
        let input = "1. **Quality gates:** `Thresholds(warning=0.1)`\nlets you express failure rates. Replaces binary assert.";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions[0], Region::Structure("1. ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose(
                "**Quality gates:** `Thresholds(warning=0.1)` lets you express failure rates. Replaces binary assert.".to_string()
            )
        );
        assert_eq!(regions.len(), 2);
    }

    #[test]
    fn heading_is_structure_not_prose() {
        let input = "## My Heading";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0], Region::Structure("## My Heading".to_string()));
    }

    #[test]
    fn three_space_atx_heading_is_structure() {
        // snapper-zogf / GitHub #171 — CommonMark 0.31.2 §4.2 ex. 79.
        let input = "   # Title. Still the title.\n\nBody sentence one. Body sentence two.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            matches!(
                &regions[0],
                Region::Structure(s) if s == "   # Title. Still the title.\n"
            ),
            "indented ATX line including three spaces must be Structure, got: {:?}",
            regions[0]
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Still the title"))),
            "heading title must not be Prose: {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(p) => Some(p.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            prose.iter().any(|p| p.contains("Body sentence one")),
            "body must stay Prose: {regions:?}"
        );
    }

    #[test]
    fn numbered_atx_heading_with_code_stays_one_line() {
        // Regression: rtrash README / snapper-25kc — snapper -i turned
        // `### 1. \`cargo binstall\` (preferred binary install)` into an orphan
        // `### 1.` plus a reflowed title paragraph.
        let input = "### 1. `cargo binstall` (preferred binary install)\n\nBody sentence one. Body sentence two.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            matches!(&regions[0], Region::Structure(s) if s == "### 1. `cargo binstall` (preferred binary install)\n"),
            "expected full ATX line as Structure, got: {:?}",
            regions[0]
        );
        // Title must not appear as Prose (would be sentence-reflowed).
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("cargo binstall"))),
            "heading title must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn atx_heading_levels_preserved_verbatim() {
        for hashes in 1..=6 {
            let marks = "#".repeat(hashes);
            let line = format!("{marks} Title with `code` and (parens)");
            let regions = MarkdownParser.parse(&line);
            assert_eq!(
                regions,
                vec![Region::Structure(line.clone())],
                "level {hashes}"
            );
        }
    }

    #[test]
    fn empty_atx_heading_is_structure() {
        // snapper-owq3 / GitHub #327 — CommonMark 0.31.2 §4.2: 1–6 `#`
        // then space/tab or EOL. A lone `#` is an empty ATX heading.
        for hashes in 1..=6 {
            let line = "#".repeat(hashes);
            let regions = MarkdownParser.parse(&line);
            assert_eq!(
                regions,
                vec![Region::Structure(line.clone())],
                "empty level {hashes} must be Structure"
            );
        }
        let seven = MarkdownParser.parse("#######");
        assert!(
            seven
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p == "#######")),
            "7 hashes at EOL is not an ATX heading, got: {seven:?}"
        );
    }

    #[test]
    fn list_opener_hang_is_marker_width() {
        assert_eq!(list_opener_hang("1. Foo"), Some(3));
        assert_eq!(list_opener_hang("- Foo"), Some(2));
        assert_eq!(list_opener_hang("> - Foo"), Some(2));
        assert_eq!(list_opener_hang("Foo"), None);
        assert_eq!(list_opener_hang("2. Foo"), None);
        assert_eq!(list_opener_hang("0. Foo"), None);
        assert_eq!(list_opener_hang("10. Foo"), None);
        assert_eq!(list_opener_hang("2) Foo"), None);
        assert!(list_interrupts_paragraph("1. Foo"));
        assert!(list_interrupts_paragraph("- Foo"));
        assert!(!list_interrupts_paragraph("2. Foo"));
        // GitHub #326: empty markers do not interrupt (setext `-` after prose).
        assert_eq!(list_opener_hang("-"), None);
        assert_eq!(list_opener_hang("*"), None);
        assert_eq!(list_opener_hang("+"), None);
        assert!(!list_interrupts_paragraph("-"));
        assert!(!list_interrupts_paragraph("*"));
        assert!(!list_interrupts_paragraph("+"));
        // GitHub #337: tab-padded and two-space-padded empty markers.
        assert_eq!(list_opener_hang("-  "), None);
        assert_eq!(list_opener_hang("-\t"), None);
        assert_eq!(list_opener_hang("*  "), None);
        assert_eq!(list_opener_hang("+\t"), None);
        assert!(!list_interrupts_paragraph("-  "));
        assert!(!list_interrupts_paragraph("-\t"));
        // One space is already empty; three spaces stay content (not empty).
        assert_eq!(list_opener_hang("- "), None);
        assert_eq!(list_opener_hang("-   "), Some(2));
        assert_eq!(list_marker_hang("-"), 2);
        assert_eq!(list_marker_hang("- "), 2);
        assert_eq!(list_marker_hang("-\t"), 2);
        assert_eq!(list_marker_hang("1. "), 3);
    }

    #[test]
    fn list_setext_pair_rejects_underline_below_hang() {
        assert!(
            !is_list_setext_pair("1. Foo is a list item. Still item.", "  ======="),
            "hang 3 plus two-space underline is below hang"
        );
        assert!(
            is_list_setext_pair("1. Foo is a list item. Still item.", "   ======="),
            "hang 3 plus three-space underline is at hang"
        );
        assert!(
            is_list_setext_pair("- Foo is a list item. Still item.", "  ======="),
            "hang 2 plus two-space underline is at hang"
        );
        assert!(
            !is_list_setext_pair(
                "> - Foo is the first title line. Still title.",
                ">  ======="
            ),
            "quoted hang 2 plus one-space-in-quote is below hang"
        );
        assert!(
            is_list_setext_pair(
                "> - Foo is the first title line. Still title.",
                ">   ======="
            ),
            "quoted hang 2 plus two-space-in-quote is at hang"
        );
    }

    #[test]
    fn quote_marker_depth_allows_up_to_three_spaces_between_markers() {
        assert_eq!(quote_marker_depth(">> Bar"), 2);
        assert_eq!(quote_marker_depth("> > Bar"), 2);
        assert_eq!(quote_marker_depth(">  > Bar"), 2);
        assert_eq!(quote_marker_depth(">   > Bar"), 2);
        assert_eq!(quote_marker_depth(">    > Bar"), 2);
        assert_eq!(quote_marker_depth(">     > Bar"), 1);
        assert_eq!(quote_marker_depth(">\t> Bar"), 2);
        assert_eq!(quote_marker_depth("    > ======="), 0);
        assert_eq!(quote_marker_depth("\t> ======="), 0);
        assert_eq!(quote_marker_depth("   > ======="), 1);
        assert_eq!(strip_quote_markers(">  > =======", 2), Some("======="));
        assert_eq!(strip_quote_markers(">   > =======", 2), Some("======="));
        assert_eq!(strip_quote_markers(">\t> =======", 2), Some("======="));
        assert_eq!(strip_quote_markers(">     > Bar", 1), Some("    > Bar"));
        assert!(is_quoted_setext_pair(
            ">  > Bar is the second title line.",
            ">  > ======="
        ));
        assert!(!is_quoted_setext_pair(
            "> Foo is the first title line. Still title.",
            ">  > ======="
        ));
        assert_eq!(quote_marker_depth("    > - Bar"), 0);
        assert_eq!(quote_marker_depth("\t> - Bar"), 0);
        assert_eq!(quote_marker_depth("   > - Bar"), 1);
        assert!(is_quote_continuation_setext_pair(
            "    > - Bar is the second title line.",
            "> =======",
            "> Foo is the first title line. Still title.",
        ));
        assert!(!is_quote_continuation_setext_pair(
            "   > - Bar is the second title line.",
            "   >   =======",
            "> Foo is the first title line. Still title.",
        ));
    }

    #[test]
    fn setext_heading_equals_is_structure() {
        let input = "Setext Title With Period. Still Title\n=====================================\n\nBody after setext.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            matches!(&regions[0], Region::Structure(s) if s == "Setext Title With Period. Still Title\n"),
            "setext title must be Structure, got: {:?}",
            regions[0]
        );
        assert!(
            matches!(&regions[1], Region::Structure(s) if s.starts_with('=')),
            "setext underline must be Structure, got: {:?}",
            regions[1]
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Still Title"))),
            "setext title must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn setext_heading_dashes_is_structure() {
        let input = "Secondary Setext Title\n----------------------\n\nParagraph text here.\n";
        let regions = MarkdownParser.parse(input);
        assert_eq!(
            regions[0],
            Region::Structure("Secondary Setext Title\n".to_string())
        );
        assert!(matches!(&regions[1], Region::Structure(s) if s.starts_with('-')));
    }

    #[test]
    fn multi_sentence_setext_title_stays_one_line() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "Setext Title With Period. Still Title\n=====================================\n\nBody after setext. Second body.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.starts_with(
                "Setext Title With Period. Still Title\n=====================================\n"
            ),
            "setext title+underline must stay intact, got:\n{out}"
        );
        assert!(
            !out.contains("Still Title =====") && !out.contains("Still Title\nStill"),
            "must not glue underline onto reflowed title:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn setext_after_prose_flushes_body() {
        let input = "Body sentence one. Body two.\n\nHeading Here\n============\n";
        let regions = MarkdownParser.parse(input);
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(p) => Some(p.as_str()),
                _ => None,
            })
            .collect();
        assert!(prose.iter().any(|p| p.contains("Body sentence one")));
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "Heading Here\n"))
        );
    }

    /// GitHub #208 / snapper-4wxk: CommonMark 4.3 ex. 50–51. The whole
    /// open paragraph is the setext title, not just the last line.
    fn multiline_setext_fixture() -> &'static str {
        concat!(
            "Foo is the first title line. Still title.\n",
            "Bar is the second title line.\n",
            "=======\n",
            "\n",
            "Body after setext. Second body.\n",
        )
    }

    #[test]
    fn multiline_setext_title_lines_are_structure() {
        let input = multiline_setext_fixture();
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s == "Foo is the first title line. Still title.\n"
            )),
            "first title line must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s == "Bar is the second title line.\n"
            )),
            "second title line must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.starts_with('='))),
            "setext underline must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("Foo is the first")
                        || p.contains("Still title")
                        || p.contains("Bar is the second")
            )),
            "title lines must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn multiline_setext_body_still_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = multiline_setext_fixture();
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.starts_with(
                "Foo is the first title line. Still title.\nBar is the second title line.\n=======\n"
            ),
            "both title lines plus underline must stay intact, got:\n{out}"
        );
        assert!(
            !out.contains("first title line.\nStill"),
            "must not sentence-split the setext title, got:\n{out}"
        );
        assert!(
            out.contains("Body after setext.\nSecond body."),
            "body Prose must still split, got:\n{out}"
        );
        assert!(
            !out.contains("Body after setext. Second body."),
            "fused body must not survive, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn three_line_setext_title_is_structure() {
        let input = "Foo *bar\nbaz*\nstill the title\n====\n";
        let regions = MarkdownParser.parse(input);
        for line in ["Foo *bar\n", "baz*\n", "still the title\n"] {
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s == line)),
                "{line:?} must be Structure, got: {regions:?}"
            );
        }
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Prose(_))),
            "multi-line setext must not leak Prose: {regions:?}"
        );
    }

    #[test]
    fn blank_before_setext_keeps_prior_paragraph_prose() {
        let input = "Prior paragraph. Still prose.\n\nHeading only\n=======\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Prior paragraph") && p.contains("Still prose")
            )),
            "blank-separated paragraph must stay Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "Heading only\n")),
            "setext title after blank must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Heading only"))),
            "setext title must not join prior prose: {regions:?}"
        );
    }

    /// Walk-back via is_setext_title_line re-emitted the already-consumed
    /// HTML comment as a second Structure line.
    #[test]
    fn setext_after_html_comment_does_not_reemit_comment() {
        let input = "<!-- toc -->\nMy Title\n========\n\nBody after. More.\n";
        let regions = MarkdownParser.parse(input);
        let comments = regions
            .iter()
            .filter(|r| matches!(r, Region::Structure(s) if s.contains("<!-- toc -->")))
            .count();
        assert_eq!(
            comments, 1,
            "HTML comment must appear once, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "My Title\n")),
            "setext title must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "========")),
            "underline must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("My Title") || p.contains("<!-- toc")
            )),
            "comment and title must not be Prose: {regions:?}"
        );
    }

    /// Indented code is consumed before setext; walk-back must not copy
    /// those source lines into Structure.
    #[test]
    fn setext_after_indented_code_does_not_reemit_code() {
        let input = "    code line\nHeading here\n=======\n\nBody after. More.\n";
        let regions = MarkdownParser.parse(input);
        let code = regions
            .iter()
            .filter(|r| matches!(r, Region::Code { .. }))
            .count();
        assert_eq!(code, 1, "indented code must appear once, got: {regions:?}");
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("code line")
            )),
            "indented code must not be re-emitted as Structure: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "Heading here\n")),
            "setext title must be Structure, got: {regions:?}"
        );
    }

    /// Type 1 HTML is emitted before a later setext. Walk-back must not
    /// treat `<pre>` / body / `</pre>` as title lines.
    #[test]
    fn setext_after_html_type1_does_not_reemit_pre() {
        let input = "<pre>\ncode\n</pre>\nMy Title\n========\n";
        let regions = MarkdownParser.parse(input);
        let pre_hits = regions
            .iter()
            .filter(|r| match r {
                Region::Structure(s) | Region::Code { body: s, .. } => {
                    s.contains("<pre>") || s.contains("</pre>") || s.contains("code")
                }
                _ => false,
            })
            .count();
        assert_eq!(
            pre_hits, 1,
            "type-1 HTML must appear once, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "My Title\n")),
            "setext title must be Structure, got: {regions:?}"
        );
    }

    /// CommonMark: indented code cannot interrupt a paragraph, so a
    /// 4-space line stays in the open paragraph and is setext title text.
    /// Rejecting `is_indented_code_line` in the title predicate would drop it.
    #[test]
    fn lazy_indented_setext_title_continuation_is_structure() {
        let input = concat!(
            "Foo is the first title line. Still title.\n",
            "    Bar is a lazy title line.\n",
            "=======\n",
            "\n",
            "Body after setext. Second body.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s == "Foo is the first title line. Still title.\n"
            )),
            "first title line must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s == "    Bar is a lazy title line.\n"
            )),
            "lazy 4-space title continuation must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Code { .. })),
            "lazy title indent must not become indented code: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("Still title") || p.contains("lazy title")
            )),
            "lazy setext title must not be Prose: {regions:?}"
        );
    }

    /// HTML comments interrupt a paragraph (CM 4.6 type 2). The prior
    /// line stays Prose; it is not promoted with the later heading.
    #[test]
    fn html_comment_interrupts_setext_paragraph() {
        let input = "Prior paragraph. Still prose.\n<!-- toc -->\nHeading only\n=======\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Prior paragraph") && p.contains("Still prose")
            )),
            "interrupted paragraph must stay Prose, got: {regions:?}"
        );
        let comments = regions
            .iter()
            .filter(|r| matches!(r, Region::Structure(s) if s.contains("<!-- toc -->")))
            .count();
        assert_eq!(
            comments, 1,
            "HTML comment must appear once, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "Heading only\n")),
            "setext after comment must be Structure, got: {regions:?}"
        );
    }

    #[test]
    fn blockquote_marker_is_structure() {
        let input = "> One. Two.";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions[0], Region::Structure("> ".to_string()));
        assert_eq!(regions[1], Region::Prose("One. Two.".to_string()));
        // No trailing newline in the source, so no terminator Structure.
        assert_eq!(regions.len(), 2);
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains('>'))),
            "quote marker must not leak into Prose: {regions:?}"
        );
    }

    #[test]
    fn blockquote_multiline_keeps_each_marker() {
        // Each source quote line is its own item so splice ranges stay
        // contiguous. Reflow of already-split quotes is identity.
        let regions = MarkdownParser.parse("> One.\n> Two.");
        assert_eq!(regions[0], Region::Structure("> ".to_string()));
        assert_eq!(regions[1], Region::Prose("One.".to_string()));
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        assert_eq!(regions[3], Region::Structure("> ".to_string()));
        assert_eq!(regions[4], Region::Prose("Two.".to_string()));
    }

    #[test]
    fn gfm_alert_type_marker_is_structure() {
        let input = concat!(
            "> [!NOTE]\n",
            "> This is a long alert sentence that must reflow. Second sentence.\n",
            "\n",
            "After the alert. Next.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("[!NOTE]")
            )),
            "[!NOTE] must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("[!NOTE]")
            )),
            "[!NOTE] must not join quote Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("This is a long alert sentence that must reflow.")
                        && p.contains("Second sentence.")
            )),
            "alert body must stay Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After the alert.") && p.contains("Next.")
            )),
            "prose after the alert must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn gfm_alert_same_line_extra_is_not_a_marker() {
        // pulldown scan_blockquote_tag: text after `]` is a regular quote.
        let regions = MarkdownParser.parse("> [!NOTE] Extra sentence. Another.\n");
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("[!NOTE]") && p.contains("Extra sentence.")
            )),
            "same-line body is quote Prose, not an alert marker, got: {regions:?}"
        );
    }

    #[test]
    fn gfm_alert_marker_matches_pulldown_scan() {
        assert!(is_gfm_alert_marker("[!NOTE]"));
        assert!(is_gfm_alert_marker("  [!tip]  "));
        assert!(is_gfm_alert_marker("[!Important]"));
        assert!(is_gfm_alert_marker("[!WARNING]"));
        assert!(is_gfm_alert_marker("[!CAUTION]"));
        assert!(!is_gfm_alert_marker("[!NOTE] extra"));
        assert!(!is_gfm_alert_marker("[!FIXME]"));
        assert!(!is_gfm_alert_marker("[NOTE]"));
        assert!(!is_gfm_alert_marker("NOTE"));
    }

    #[test]
    fn list_and_quote_multi_sentence_hangs() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let dash = format_text("- One. Two.\n", &cfg).unwrap();
        assert_eq!(dash, "- One.\n  Two.\n");
        assert_eq!(format_text(&dash, &cfg).unwrap(), dash);

        let numbered = format_text("1. One. Two.\n", &cfg).unwrap();
        assert_eq!(numbered, "1. One.\n   Two.\n");
        assert_eq!(format_text(&numbered, &cfg).unwrap(), numbered);

        let quote = format_text("> One. Two.\n", &cfg).unwrap();
        assert_eq!(quote, "> One.\n> Two.\n");
        assert_eq!(format_text(&quote, &cfg).unwrap(), quote);
    }

    /// A list item or quote that ends the file with no final newline must
    /// split. The render check used to reject that rewrite and leave the
    /// line fused.
    #[test]
    fn list_and_quote_at_eof_without_newline_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let cases = [
            ("- One. Two.", "- One.\n  Two."),
            ("1. One. Two.", "1. One.\n   Two."),
            ("> One. Two.", "> One.\n> Two."),
            ("x\n\n- One. Two.", "x\n\n- One.\n  Two."),
            ("- a\n  - One. Two.", "- a\n  - One.\n    Two."),
            (
                "> One. Two.\nstill quoted.",
                "> One.\n> Two.\n> still quoted.",
            ),
            ("intro\n\n> One. Two.", "intro\n\n> One.\n> Two."),
            ("- One.\n\n  Two. Three.", "- One.\n\n  Two.\n  Three."),
        ];
        for (input, expected) in cases {
            let out = format_text(input, &cfg).unwrap();
            assert_eq!(out, expected, "input {input:?}");
            assert_eq!(format_text(&out, &cfg).unwrap(), out, "input {input:?}");
            let input_breaks = input.bytes().rev().take_while(|&b| b == b'\n').count();
            let output_breaks = out.bytes().rev().take_while(|&b| b == b'\n').count();
            assert_eq!(output_breaks, input_breaks, "final newlines for {input:?}");
        }
    }

    #[test]
    fn blockquote_keeps_marker_on_each_content_line() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        for input in ["> One. Two.\n", "> One.\n> Two.\n"] {
            let out = format_text(input, &cfg).unwrap();
            let quote_lines: Vec<_> = out.lines().filter(|l| !l.is_empty()).collect();
            assert_eq!(
                quote_lines,
                vec!["> One.", "> Two."],
                "each content line needs `>`, input {input:?}, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }

    #[test]
    fn nested_blockquote_keeps_full_prefix() {
        let input = "> > Nested one. Nested two.";
        let regions = MarkdownParser.parse(input);
        assert_eq!(regions[0], Region::Structure("> > ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("Nested one. Nested two.".to_string())
        );
        assert_eq!(regions.len(), 2);
    }

    #[test]
    fn nested_blockquote_reflow_repeats_prefix() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "> Quoted one. Quoted two.\n> > Nested one. Nested two.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            "> Quoted one.\n> Quoted two.\n> > Nested one.\n> > Nested two.\n"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn nested_list_stays_two_items_after_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "1. Parent one. Parent two.\n   - Child one. Child two.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            "1. Parent one.\n   Parent two.\n   - Child one.\n     Child two.\n"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let regions = MarkdownParser.parse(&out);
        assert_eq!(regions[0], Region::Structure("1. ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("Parent one.\nParent two.".to_string())
        );
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        assert_eq!(regions[3], Region::Structure("   - ".to_string()));
        assert_eq!(
            regions[4],
            Region::Prose("Child one.\nChild two.".to_string())
        );
        assert_eq!(regions[5], Region::Structure("\n".to_string()));
    }

    #[test]
    fn hard_break_two_spaces_not_joined_with_space() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "line  \ncontinued. Next sentence.\n";
        let regions = MarkdownParser.parse(input);
        let joined: String = regions
            .iter()
            .map(|r| match r {
                Region::Prose(p) | Region::Structure(p) | Region::BlankLines(p) => p.as_str(),
                Region::Code { .. } => "",
            })
            .collect();
        assert!(
            !joined.contains("line continued"),
            "two trailing spaces are a hard break, not a space join: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| match r {
                Region::Structure(s) => s.contains("  \n") || s.ends_with("  \n"),
                _ => false,
            }) || joined.contains("line  \n"),
            "hard-break spaces must survive classification: {regions:?}"
        );

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            !out.contains("line continued"),
            "must not collapse hard break to a space, got:\n{out}"
        );
        assert!(
            out.contains("line  \n") || out.contains("line  \r"),
            "two trailing spaces must remain, got:\n{out:?}"
        );
        assert!(out.contains("Next sentence."));
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn hard_break_backslash_not_joined_with_space() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "line\\\ncontinued. Next sentence.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            !out.contains("line continued") && !out.contains("line\\ continued"),
            "backslash hard break must not become a space, got:\n{out}"
        );
        assert!(
            out.contains("line\\\ncontinued"),
            "backslash hard break must remain, got:\n{out:?}"
        );
        assert!(out.contains("Next sentence."));
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn html_comment_multiline_is_structure() {
        let input = "Before sentence. After.\n<!--\nHidden. With a period.\nStill comment.\n-->\nMore. Text.";
        let regions = MarkdownParser.parse(input);
        let comment = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains("<!--") => Some(s.as_str()),
            _ => None,
        });
        let comment =
            comment.unwrap_or_else(|| panic!("comment must be Structure, got {regions:?}"));
        assert!(comment.contains("<!--"), "{comment}");
        assert!(comment.contains("Hidden. With a period."), "{comment}");
        assert!(comment.contains("Still comment."), "{comment}");
        assert!(comment.contains("-->"), "{comment}");
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Hidden") || p.contains("Still comment"))),
            "comment body must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn html_comment_multiline_passes_through_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "Before sentence. After.\n<!--\nHidden. With a period.\nStill comment.\n-->\nMore. Text.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("<!--\nHidden. With a period.\nStill comment.\n-->\n"),
            "multiline comment must pass through, got:\n{out}"
        );
        assert!(out.contains("Before sentence.\nAfter."));
        assert!(out.contains("More.\nText."));
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn html_comment_pragma_still_disables_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "Hello world. Goodbye world.\n<!-- snapper:off -->\nKeep this. Exactly here.\n<!-- snapper:on -->\nFinal thing. Last sentence.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(out.contains("Hello world.\nGoodbye world.\n"));
        assert!(
            out.contains("Keep this. Exactly here.\n"),
            "pragma-off body must stay untouched, got:\n{out}"
        );
        assert!(out.contains("Final thing.\nLast sentence."));
        assert!(out.contains("<!-- snapper:off -->"));
        assert!(out.contains("<!-- snapper:on -->"));
    }

    #[test]
    fn quote_hard_break_then_nonquote_has_no_stray_marker() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "> line  \nNext sentence.\n";
        let regions = MarkdownParser.parse(input);
        let after_break = regions
            .iter()
            .skip_while(|r| !matches!(r, Region::Structure(s) if s.ends_with("  \n")));
        assert!(
            !after_break
                .clone()
                .any(|r| matches!(r, Region::Structure(s) if is_quote_resume(s))),
            "must not emit `>` after a quote hard break into non-quote, got: {regions:?}"
        );

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            !out.contains("> \n") && !out.lines().any(|l| l == ">" || l.trim() == ">"),
            "stray empty quote line, got:\n{out:?}"
        );
        assert!(
            out.starts_with("> line  \nNext sentence."),
            "hard break then non-quote body, got:\n{out:?}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let still_quote = format_text("> line  \n> continued.\n", &cfg).unwrap();
        assert!(
            still_quote.starts_with("> line  \n> continued."),
            "in-quote hard break must still resume `>`, got:\n{still_quote:?}"
        );
    }

    fn is_quote_resume(s: &str) -> bool {
        !s.is_empty()
            && !s.contains('\n')
            && s.contains('>')
            && s.bytes().all(|b| b == b'>' || b == b' ')
    }

    #[test]
    fn quote_wrap_repeats_prefix_under_max_width() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "> One two three four five six seven eight.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            max_width: 20,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        let lines: Vec<_> = out.lines().filter(|l| !l.is_empty()).collect();
        assert!(
            lines.len() > 1,
            "sentence must wrap under max_width=20, got:\n{out}"
        );
        for line in &lines {
            assert!(
                line.starts_with("> "),
                "every wrap line keeps `>`, not a space hang, got:\n{out}"
            );
            assert!(
                line.chars().count() <= 20,
                "prefix counts toward max_width: {line:?} ({out})"
            );
        }
        assert!(
            !out.contains("\n  "),
            "must not hang quote wrap with spaces: {out:?}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// GitHub #101 / snapper-bznt: `> ``` must open Code, not sentence-split.
    #[test]
    fn quoted_fenced_code_is_not_sentence_split() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = concat!(
            "> ```\n",
            "> print(1. 2)\n",
            "> still code. yes\n",
            "> ```\n",
        );
        let regions = MarkdownParser.parse(input);
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code {
                header,
                body,
                footer,
                ..
            }) => {
                assert!(
                    header.contains("```"),
                    "quoted opener must be the Code header: {header:?}"
                );
                assert!(
                    body.contains("print(1. 2)"),
                    "quoted fence body must stay literal: {body:?}"
                );
                assert!(
                    body.contains("still code. yes"),
                    "quoted fence body must stay literal: {body:?}"
                );
                assert!(
                    footer.contains("```"),
                    "quoted closer must be the Code footer: {footer:?}"
                );
            }
            other => panic!("quoted fence must be Code, got {other:?} / {regions:?}"),
        }
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("print") || p.contains("still code")
            )),
            "quoted fence body must not be Prose: {regions:?}"
        );

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, input, "quoted fence must not reflow, got:\n{out}");
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn quoted_tilde_fence_without_space_is_code() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = concat!(">~~~\n", "> print(1. 2)\n", "> still code. yes\n", ">~~~\n",);
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Code { body, .. } if body.contains("print(1. 2)") && body.contains("still code. yes")
            )),
            ">`~~~` (space optional) must open Code, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("print") || p.contains("still code")
            )),
            "quoted tilde fence body must not be Prose: {regions:?}"
        );
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        assert_eq!(format_text(input, &cfg).unwrap(), input);
    }

    #[test]
    fn nested_quoted_fence_is_code() {
        let input = "> > ```\n> > print(1. 2)\n> > still code. yes\n> > ```\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Code { body, .. } if body.contains("print(1. 2)")
            )),
            "nested `> > ``` must open Code, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("print"))),
            "nested quoted fence body must not be Prose: {regions:?}"
        );
    }

    /// GitHub #86 / snapper-tupp: after a blank, 4 spaces is Code, not Prose.
    #[test]
    fn indented_code_after_blank_is_code_not_prose() {
        let input = concat!(
            "After a blank, this is code.\n",
            "\n",
            "    def f():\n",
            "        return 1.0\n",
            "\n",
            "Next sentence. Another.\n",
        );
        let regions = MarkdownParser.parse(input);
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code {
                lang,
                header,
                body,
                footer,
            }) => {
                assert_eq!(lang.as_deref(), None);
                assert_eq!(header, "");
                assert!(
                    body.contains("    def f():\n") && body.contains("        return 1.0\n"),
                    "indented lines stay in the Code body: {body:?}"
                );
                assert!(
                    !body.contains("Next sentence"),
                    "following prose must not enter the Code body: {body:?}"
                );
                assert_eq!(
                    footer, "\n",
                    "Code runs through the blank that ends the block: {footer:?}"
                );
            }
            other => panic!("indented code must be Code, got {other:?} / {regions:?}"),
        }
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("def f") || p.contains("return 1.0")
            )),
            "indented code must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn indented_code_fixture_is_identity_under_format() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let input = concat!(
            "After a blank, this is code.\n",
            "\n",
            "    def f():\n",
            "        return 1.0\n",
            "\n",
            "Next sentence. Another.\n",
        );
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("    def f():\n        return 1.0\n"),
            "indent and body must stay literal, got:\n{out}"
        );
        assert!(
            !out.contains("return 1.0.") && !out.contains("def f(): return"),
            "must not reflow indented code as prose, got:\n{out}"
        );
        assert!(
            out.contains("Next sentence.\nAnother."),
            "surrounding prose still splits, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
        assert!(
            oracle::matches(Format::Markdown, input, &out),
            "oracle must accept the fixture reflow\n in={input:?}\n out={out:?}"
        );

        let cfg = cfg.without_safety_backstops();
        let raw = format_text(input, &cfg).unwrap();
        assert!(
            raw.contains("    def f():\n        return 1.0\n"),
            "without backstops, indent must still stay, got:\n{raw}"
        );
    }

    #[test]
    fn tab_indented_code_after_blank_is_code() {
        let input = "Before.\n\n\tdef f():\n\t\treturn 1.0\n\nAfter.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Code { body, .. }
                    if body.contains("\tdef f():\n") && body.contains("\t\treturn 1.0\n")
            )),
            "tab indent after a blank must be Code, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("def f") || p.contains("return 1.0")
            )),
            "tab-indented code must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn indented_line_without_blank_stays_prose() {
        let input = "This is a paragraph\n    still the same paragraph.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Code { .. })),
            "lazy continuation is not indented code: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("still the same paragraph")
            )),
            "unblanked indent stays Prose: {regions:?}"
        );
    }

    /// GitHub #87 / snapper-e6ig: CommonMark HTML blocks must not reflow as prose.
    fn ticket_html_blocks_fixture() -> &'static str {
        concat!(
            "Intro. More.\n",
            "\n",
            "<div class=\"note\">\n",
            "<p>Hello. World.</p>\n",
            "</div>\n",
            "\n",
            "<script>\n",
            "x = 1. Next = 2.\n",
            "</script>\n",
        )
    }

    #[test]
    fn html_div_block_is_structure() {
        let regions = MarkdownParser.parse(ticket_html_blocks_fixture());
        let div = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains("<div") => Some(s.as_str()),
            _ => None,
        });
        let div = div.unwrap_or_else(|| panic!("div block must be Structure, got {regions:?}"));
        assert!(div.contains("<div class=\"note\">"), "{div}");
        assert!(div.contains("<p>Hello. World.</p>"), "{div}");
        assert!(div.contains("</div>"), "{div}");
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Hello") || p.contains("<div")
            )),
            "div body must not be Prose: {regions:?}"
        );
    }

    /// CommonMark type 6 runs to the next blank line. Text after
    /// `</div>` with no blank stays in the block.
    fn ticket_html_type6_close_fixture() -> &'static str {
        concat!(
            "Intro sentence here. Another intro sentence.\n",
            "<div>\n",
            "First. Second.\n",
            "</div>\n",
            "After html. Next.\n",
        )
    }

    #[test]
    fn html_type6_closed_div_does_not_swallow_next_paragraph() {
        let regions = MarkdownParser.parse(ticket_html_type6_close_fixture());
        let div = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains("<div>") => Some(s.as_str()),
            _ => None,
        });
        let div = div.unwrap_or_else(|| panic!("div block must be Structure, got {regions:?}"));
        assert!(div.contains("<div>"), "{div}");
        assert!(div.contains("First. Second."), "{div}");
        assert!(div.contains("</div>"), "{div}");
        assert!(
            div.contains("After html. Next."),
            "text before a blank stays in the type-6 block, got {div}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("First.") || p.contains("<div") || p.contains("After html")
            )),
            "div body must not be Prose: {regions:?}"
        );
    }

    /// snapper-56tj: void type-6 (`hr` / `col` / `link` / `base`) has no
    /// closer. The block ends on the tag line so following prose stays
    /// Prose even without a blank.
    fn ticket_html_type6_void_hr_fixture() -> &'static str {
        concat!(
            "Intro sentence here. Another intro sentence.\n",
            "<hr>\n",
            "After html. Next.\n",
        )
    }

    #[test]
    fn html_type6_void_hr_does_not_swallow_next_paragraph() {
        let regions = MarkdownParser.parse(ticket_html_type6_void_hr_fixture());
        let hr = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains("<hr>") => Some(s.as_str()),
            _ => None,
        });
        let hr = hr.unwrap_or_else(|| panic!("hr block must be Structure, got {regions:?}"));
        assert!(
            !hr.contains("After html"),
            "void type-6 must end on the hr line, got {hr}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After html.") && p.contains("Next.")
            )),
            "following paragraph must stay Prose: {regions:?}"
        );
    }

    #[test]
    fn html_type6_void_col_link_base_do_not_swallow_next_paragraph() {
        for tag in ["<col>", "<link>", "<base>"] {
            let input =
                format!("Intro sentence here. Another intro sentence.\n{tag}\nAfter html. Next.\n");
            let regions = MarkdownParser.parse(&input);
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains(tag)
                )),
                "{tag} must be Structure, got {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains(tag) && s.contains("After html")
                )),
                "void type-6 {tag} must not swallow following prose, got {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("After html.") && p.contains("Next.")
                )),
                "following paragraph after {tag} must stay Prose: {regions:?}"
            );
        }
    }

    #[test]
    fn leftover_html_type6_void_hr_following_prose_still_splits() {
        use crate::{FormatConfig, format_text};
        let cfg = FormatConfig {
            format: crate::format::Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(ticket_html_type6_void_hr_fixture(), &cfg).unwrap();
        assert!(
            out.contains("<hr>"),
            "void type-6 tag must stay, got:\n{out}"
        );
        assert!(
            out.contains("After html.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// snapper-18gq: CM type-6 void `param` / `track` were missing from
    /// `is_html_void_type6`, so nest never hit 0 and leftover following
    /// prose was Structure.
    #[test]
    fn html_type6_void_param_track_do_not_swallow_next_paragraph() {
        for tag in ["<param>", "<track>"] {
            let input =
                format!("Intro sentence here. Another intro sentence.\n{tag}\nAfter html. Next.\n");
            let regions = MarkdownParser.parse(&input);
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains(tag)
                )),
                "{tag} must be Structure, got {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains(tag) && s.contains("After html")
                )),
                "void type-6 {tag} must not swallow following prose, got {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("After html.") && p.contains("Next.")
                )),
                "following paragraph after {tag} must stay Prose: {regions:?}"
            );
        }
    }

    #[test]
    fn leftover_html_type6_void_param_following_prose_still_splits() {
        use crate::{FormatConfig, format_text};
        let cfg = FormatConfig {
            format: crate::format::Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "Intro sentence here. Another intro sentence.\n<param>\nAfter html. Next.\n";
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("<param>"),
            "void type-6 tag must stay, got:\n{out}"
        );
        assert!(
            out.contains("After html.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn html_script_block_is_code() {
        let regions = MarkdownParser.parse(ticket_html_blocks_fixture());
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code {
                header,
                body,
                footer,
                ..
            }) => {
                assert!(header.contains("<script>"), "{header:?}");
                assert!(
                    body.contains("x = 1. Next = 2."),
                    "script body must stay literal: {body:?}"
                );
                assert!(footer.contains("</script>"), "{footer:?}");
            }
            other => panic!("script block must be Code, got {other:?} / {regions:?}"),
        }
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Next = 2") || p.contains("<script")
            )),
            "script body must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn html_pre_block_is_code() {
        let input = "<pre>\nfoo. bar\n</pre>\n";
        let regions = MarkdownParser.parse(input);
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code {
                header,
                body,
                footer,
                ..
            }) => {
                assert!(header.contains("<pre>"), "{header:?}");
                assert!(body.contains("foo. bar"), "{body:?}");
                assert!(footer.contains("</pre>"), "{footer:?}");
            }
            other => panic!("pre block must be Code, got {other:?} / {regions:?}"),
        }
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("foo"))),
            "pre body must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn html_pre_type1_still_ends_at_close() {
        let input = "<pre>\nfoo. bar\n</pre>\nAfter pre. Next.\n";
        let regions = MarkdownParser.parse(input);
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code {
                header,
                body,
                footer,
                ..
            }) => {
                assert!(header.contains("<pre>"), "{header:?}");
                assert!(body.contains("foo. bar"), "{body:?}");
                assert!(footer.contains("</pre>"), "{footer:?}");
            }
            other => panic!("pre block must stay Code, got {other:?} / {regions:?}"),
        }
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After pre.") && p.contains("Next.")
            )),
            "type-1 close must not swallow following prose: {regions:?}"
        );
    }

    #[test]
    fn html_pi_declaration_and_cdata_are_structure() {
        let input = concat!(
            "<?php echo \"Hi. There\"; ?>\n",
            "<!DOCTYPE html something. else>\n",
            "<![CDATA[\n",
            "Hello. World.\n",
            "]]>\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("<?php") && s.contains("Hi. There")
            )),
            "processing instruction must be Structure: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("<!DOCTYPE") && s.contains("something. else")
            )),
            "declaration must be Structure: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("<![CDATA[") && s.contains("Hello. World.")
            )),
            "CDATA must be Structure: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Prose(_))),
            "types 3–5 must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn html_type7_complete_tag_is_structure() {
        let input = "<span class=\"note\">\n\nAfter. Text.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            matches!(&regions[0], Region::Structure(s) if s.contains("<span class=\"note\">")),
            "type 7 opener must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("<span"))),
            "type 7 tag must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn html_type7_does_not_interrupt_paragraph() {
        let input = "Intro. More.\n<span class=\"x\">\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Intro") && p.contains("<span")
            )),
            "type 7 must stay in the paragraph, got: {regions:?}"
        );
    }

    /// CommonMark type 7 runs to the next blank line. Text after
    /// `</span>` with no blank stays in the block.
    fn ticket_html_type7_close_fixture() -> &'static str {
        concat!(
            "Intro sentence here. Another intro sentence.\n",
            "<span class=\"note\">\n",
            "First. Second.\n",
            "</span>\n",
            "After html. Next.\n",
        )
    }

    #[test]
    fn html_type7_closed_span_does_not_swallow_next_paragraph() {
        let regions = MarkdownParser.parse(ticket_html_type7_close_fixture());
        let span = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains("<span") => Some(s.as_str()),
            _ => None,
        });
        let span = span.unwrap_or_else(|| panic!("span block must be Structure, got {regions:?}"));
        assert!(span.contains("<span class=\"note\">"), "{span}");
        assert!(span.contains("First. Second."), "{span}");
        assert!(span.contains("</span>"), "{span}");
        assert!(
            span.contains("After html. Next."),
            "text before a blank stays in the type-7 block, got {span}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("First.") || p.contains("<span") || p.contains("After html")
            )),
            "span body must not be Prose: {regions:?}"
        );
    }

    #[test]
    fn html_type7_closed_span_following_prose_still_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_html_type7_close_fixture();
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Intro sentence here.\nAnother intro sentence.\n"),
            "surrounding prose must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("<span class=\"note\">\nFirst. Second.\n</span>\n"),
            "span HTML block must stay raw through </span>, got:\n{out}"
        );
        assert!(
            out.contains("After html. Next.\n"),
            "text before a blank stays in the span block, got:\n{out}"
        );
        assert!(
            !out.contains("After html.\nNext."),
            "type-7 text must not sentence-split before a blank, got:\n{out}"
        );
        assert!(
            !out.contains("First.\nSecond."),
            "span interior must not sentence-split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let raw = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let raw_out = format_text(input, &raw).unwrap();
        assert_eq!(
            raw_out, out,
            "oracle-silent path must match, got:\n{raw_out}"
        );
        assert_eq!(format_text(&raw_out, &raw).unwrap(), raw_out);
    }

    #[test]
    fn html_blocks_ticket_fixture_does_not_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_html_blocks_fixture();
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Intro.\nMore."),
            "surrounding prose must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("<div class=\"note\">\n<p>Hello. World.</p>\n</div>\n"),
            "div HTML block must stay raw, got:\n{out}"
        );
        assert!(
            out.contains("<script>\nx = 1. Next = 2.\n</script>\n"),
            "script HTML block must stay raw, got:\n{out}"
        );
        assert!(
            !out.contains("<p>Hello.\nWorld.</p>") && !out.contains("x = 1.\nNext = 2."),
            "HTML block interiors must not sentence-split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let raw = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let raw_out = format_text(input, &raw).unwrap();
        assert_eq!(
            raw_out, out,
            "oracle-silent path must match, got:\n{raw_out}"
        );
        assert_eq!(format_text(&raw_out, &raw).unwrap(), raw_out);
    }

    #[test]
    fn html_type6_closed_div_following_prose_still_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_html_type6_close_fixture();
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Intro sentence here.\nAnother intro sentence.\n"),
            "surrounding prose must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("<div>\nFirst. Second.\n</div>\n"),
            "div HTML block must stay raw through </div>, got:\n{out}"
        );
        assert!(
            out.contains("After html. Next.\n"),
            "text before a blank stays in the div block, got:\n{out}"
        );
        assert!(
            !out.contains("After html.\nNext."),
            "type-6 text must not sentence-split before a blank, got:\n{out}"
        );
        assert!(
            !out.contains("First.\nSecond."),
            "div interior must not sentence-split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let raw = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let raw_out = format_text(input, &raw).unwrap();
        assert_eq!(
            raw_out, out,
            "oracle-silent path must match, got:\n{raw_out}"
        );
        assert_eq!(format_text(&raw_out, &raw).unwrap(), raw_out);
    }

    /// GitHub #340 / snapper-eyx7: quoted HTML blocks have no lazy
    /// continuation. Unquoted following prose stays outside the quote.
    fn ticket_quoted_html_fixture(opener: &str) -> String {
        format!(
            "Intro sentence here. Another intro sentence.\n\n> {opener}\nAfter tag. Next sentence.\n"
        )
    }

    #[test]
    fn quoted_html_div_is_structure_following_prose_unquoted() {
        let input = ticket_quoted_html_fixture("<div>");
        let regions = MarkdownParser.parse(&input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains('>') && s.contains("<div>")
            )),
            "> <div> must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("<div")
            )),
            "quoted <div> must not be Prose: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After tag.") && p.contains("Next sentence.")
            )),
            "unquoted following line must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After tag.") && p.contains('>')
            )),
            "following prose must stay unquoted, got: {regions:?}"
        );
    }

    #[test]
    fn quoted_html_div_following_prose_still_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_quoted_html_fixture("<div>");
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(&input, &cfg).unwrap();
        assert!(
            out.contains("Intro sentence here.\nAnother intro sentence.\n"),
            "surrounding prose must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("> <div>\n"),
            "> <div> must stay Structure, got:\n{out}"
        );
        assert!(
            out.contains("After tag.\nNext sentence.\n"),
            "unquoted following prose must still split, got:\n{out}"
        );
        assert!(
            !out.contains("> After tag") && !out.contains("> Next sentence"),
            "following prose must stay unquoted, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn quoted_html_pre_comment_span_following_prose_unquoted() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        for opener in ["<pre>", "<!--", "<span>"] {
            let input = ticket_quoted_html_fixture(opener);
            let regions = MarkdownParser.parse(&input);
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains(opener)
                )),
                "> {opener} must not be Prose, got: {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("After tag.") && p.contains("Next sentence.")
                )),
                "> {opener} following line must stay Prose, got: {regions:?}"
            );
            let out = format_text(&input, &cfg).unwrap();
            assert!(
                out.contains(&format!("> {opener}\n")),
                "> {opener} must stay on its line, got:\n{out}"
            );
            assert!(
                out.contains("After tag.\nNext sentence.\n"),
                "> {opener} following prose must still split, got:\n{out}"
            );
            assert!(
                !out.contains("> After tag") && !out.contains("> Next sentence"),
                "> {opener} following prose must stay unquoted, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }

    #[test]
    fn quoted_html_both_quoted_does_not_glue() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "> <div>\n> After tag. Next sentence.\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            !out.contains("> <div> After tag"),
            "both-quoted HTML must not glue, got:\n{out}"
        );
        assert!(
            out.contains("> <div>\n> After tag. Next sentence.\n"),
            "unclosed quoted type-6 keeps the next quoted line raw, got:\n{out}"
        );
        assert!(
            !out.contains("> After tag.\n> Next sentence"),
            "both-quoted HTML must not sentence-split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn top_level_html_types_still_interrupt() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = concat!(
            "Intro sentence here. Another intro sentence.\n",
            "<div>\n",
            "After tag. Next sentence.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Intro sentence here.\nAnother intro sentence.\n"),
            "top-level prose before type-6 must still split, got:\n{out}"
        );
        assert!(
            out.contains("<div>\nAfter tag. Next sentence.\n"),
            "top-level unclosed type-6 still runs to the following non-blank, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    fn md_cfg() -> crate::FormatConfig {
        crate::FormatConfig {
            format: crate::format::Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops()
    }

    /// GitHub #84 / snapper-gfsw: Markdown `$$` display math is Structure.
    #[test]
    fn dollar_dollar_display_math_is_structure_not_prose() {
        let input = "$$\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n$$\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("This is a long sentence that must stay inside display math")
            )),
            "$$ body must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("This is a long sentence that must stay inside display math")
            )),
            "$$ body must not be Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "$$")),
            "$$ delimiters must be Structure, got: {regions:?}"
        );
    }

    #[test]
    fn dollar_dollar_display_math_does_not_reflow_as_prose() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "$$\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n$$\n";
        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains(
                "$$\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n$$"
            ),
            "$$ display math must stay a structure block, got:\n{out}"
        );
        assert!(
            !out.contains("$$ This is a long sentence"),
            "must not join $$ into surrounding prose, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let raw = cfg.without_safety_backstops();
        let raw_out = format_text(input, &raw).unwrap();
        assert_eq!(
            raw_out, out,
            "oracle-silent path must match, got:\n{raw_out}"
        );
        assert_eq!(format_text(&raw_out, &raw).unwrap(), raw_out);
    }

    #[test]
    fn dollar_dollar_two_sentences_do_not_split() {
        use crate::format_text;

        let input =
            "$$\nFirst sentence. Second sentence that would split if this were prose.\n$$\n";
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains(
                "$$\nFirst sentence. Second sentence that would split if this were prose.\n$$"
            ),
            "$$ display math must stay a structure block, got:\n{out}"
        );
        assert!(
            !out.contains("$$ First sentence"),
            "must not join $$ into surrounding prose, got:\n{out}"
        );
        assert!(
            !out.contains("First sentence.\nSecond sentence"),
            "$$ body must not split at sentence end, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn dollar_dollar_single_line_display_is_structure() {
        use crate::format_text;

        let input = "Before the math. More before.\n$$E = mc^2$$\nAfter the math. More after.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("$$E = mc^2$$"))),
            "single-line $$...$$ must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("E = mc^2"))),
            "single-line $$ body must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("$$E = mc^2$$"),
            "single-line $$ must stay intact, got:\n{out}"
        );
        assert!(
            out.contains("Before the math.\nMore before."),
            "surrounding prose must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn inline_single_dollar_math_is_still_prose() {
        use crate::format_text;

        let input = "See $x = 1$ here. Next sentence.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("$x = 1$"))),
            "inline $...$ must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("See $x = 1$ here.\nNext sentence."),
            "inline $...$ must not open display math, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    /// Bracket display math is Structure, same as `$$`. Outside prose still splits.
    #[test]
    fn bracket_display_math_is_structure_not_prose() {
        let input = "\\[\nE = mc^2. Stay inside.\n\\]\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("E = mc^2. Stay inside.")
            )),
            "\\[ body must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Stay inside")
            )),
            "\\[ body must not be Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "\\[")),
            "\\[ opener must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "\\]")),
            "\\] closer must be Structure, got: {regions:?}"
        );
    }

    #[test]
    fn bracket_display_math_does_not_split_and_outside_prose_does() {
        use crate::format_text;

        let input = concat!(
            "Before the math. More before.\n",
            "\\[\n",
            "E = mc^2. Stay inside.\n",
            "\\]\n",
            "After the math. More after.\n",
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("\\[\nE = mc^2. Stay inside.\n\\]"),
            "\\[ display math must stay a structure block, got:\n{out}"
        );
        assert!(
            !out.contains("E = mc^2.\nStay inside."),
            "\\[ body must not split at sentence end, got:\n{out}"
        );
        assert!(
            out.contains("Before the math.\nMore before."),
            "prose before \\[ must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("After the math.\nMore after."),
            "prose after \\] must still reflow, got:\n{out}"
        );
        assert!(
            !out.contains("\\[ E = mc^2."),
            "must not join \\[ into surrounding prose, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn bracket_single_line_display_keeps_outside_prose() {
        use crate::format_text;

        let input = "\\[ x = 1. \\] today. Next.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("\\[ x = 1. \\]"))),
            "same-line \\[ \\] must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("x = 1."))),
            "same-line \\[ body must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("\\[ x = 1. \\] today.\nNext."),
            "period inside \\[ must not split; trailing prose reflows, got:\n{out}"
        );
        assert!(
            !out.contains("\\[ x = 1.\n"),
            "must not split inside same-line \\[, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn midline_bracket_sentence_splits_math_interior_does_not() {
        use crate::format_text;

        let input = "A sentence before. \\[ a. b. \\] after. Next.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("A sentence before"))),
            "sentence before mid-line \\[ must stay Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("a. b."))),
            "mid-line \\[ a. b. \\] must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("a. b."))),
            "math interior must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("A sentence before.\n\\[ a. b. \\]"),
            "sentence before mid-line \\[ must split, got:\n{out}"
        );
        assert!(
            !out.contains("a.\nb.") && !out.contains("\\[ a.\n"),
            "math interior must not split, got:\n{out}"
        );
        assert!(
            out.contains("after.\nNext."),
            "prose after \\] must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn unclosed_bracket_stays_prose() {
        use crate::format_text;

        let input = "\\[ not closed. Next sentence.\n\nAfter that line. More text.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("not closed"))),
            "unclosed \\[ must stay Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("After that line"))),
            "line after unclosed \\[ must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("After that line") || s.contains("not closed")
            )),
            "unclosed \\[ must not become Structure, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("After that line.\nMore text."),
            "prose after an unclosed \\[ must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    /// A blank line ends the `\]` search. The middle paragraph stays prose.
    #[test]
    fn blank_line_ends_bracket_closer_search() {
        use crate::format_text;

        let input = "\\[ not closed. Next sentence.\n\nAfter that line. More text.\n\n\\]\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("After that line"))),
            "paragraph after a blank must stay Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("not closed"))),
            "unclosed \\[ before a blank must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("After that line") || s.contains("not closed")
            )),
            "a blank line must not join \\[ through \\] as Structure, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("After that line.\nMore text."),
            "middle paragraph must split, got:\n{out}"
        );
        assert!(
            !out.contains("After that line. More text."),
            "middle paragraph must not stay one line, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    /// LaTeX non-prose and code environments stay whole. Outside prose splits.
    #[test]
    fn latex_kept_env_body_is_not_sentence_split() {
        use crate::format_text;

        for name in [
            "subequations",
            "dmath",
            "multlined",
            "loglogaxis",
            "tikzpicture*",
            "matrix*",
            "equation",
            "verbatim",
        ] {
            let input = format!(
                "Before the env. More before.\n\
                 \\begin{{{name}}}\n\
                 First sentence. Second sentence.\n\
                 \\end{{{name}}}\n\
                 After the env. More after.\n"
            );
            let regions = MarkdownParser.parse(&input);
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains("First sentence. Second sentence.")
                )),
                "{name} body must be Structure, got: {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("First sentence")
                )),
                "{name} body must not be Prose, got: {regions:?}"
            );
            let out = format_text(&input, &md_cfg()).unwrap();
            assert!(
                out.contains(&format!(
                    "\\begin{{{name}}}\nFirst sentence. Second sentence.\n\\end{{{name}}}"
                )),
                "{name} body must stay one block, got:\n{out}"
            );
            assert!(
                !out.contains("First sentence.\nSecond sentence."),
                "{name} body must not split, got:\n{out}"
            );
            assert!(
                out.contains("Before the env.\nMore before."),
                "prose before {name} must still split, got:\n{out}"
            );
            assert!(
                out.contains("After the env.\nMore after."),
                "prose after {name} must still split, got:\n{out}"
            );
            assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
        }
    }

    #[test]
    fn prose_latex_env_still_splits() {
        use crate::format_text;

        let input = "\\begin{quote}\nFirst sentence. Second sentence.\n\\end{quote}\n";
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("First sentence.\nSecond sentence."),
            "quote body is prose and must split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    /// Pandoc `:::` fence is Structure. Prose inside still reflows.
    #[test]
    fn pandoc_fenced_div_fence_is_structure_body_reflows() {
        use crate::format_text;

        let input = "::: {.note}\nOne. Two.\n:::\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("::: {.note}"))),
            "div opener must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == ":::")),
            "div closer must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("One. Two."))),
            "div body must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains(":::"))),
            "div fence must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert_eq!(
            out, "::: {.note}\nOne.\nTwo.\n:::\n",
            "div body must reflow between fences, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn sentence_does_not_cross_div_fence() {
        use crate::format_text;

        let input = concat!(
            "Before the note. Still before.\n",
            "::: {.note}\n",
            "One. Two.\n",
            ":::\n",
            "After the note. Still after.\n",
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("Before the note.\nStill before.\n"),
            "prose before the div must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("::: {.note}\nOne.\nTwo.\n:::\n"),
            "div fence stays put and the body reflows, got:\n{out}"
        );
        assert!(
            out.contains("After the note.\nStill after.\n"),
            "prose after the div must still reflow, got:\n{out}"
        );
        assert!(
            !out.contains("::: {.note} One") && !out.contains("Two.\n::: After"),
            "a sentence must not cross the div fence, got:\n{out}"
        );
        assert!(
            !out.contains("Still before. :::"),
            "opener must not glue onto the previous sentence, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Markdown): blank then `---` is HR, not
    /// joined prose; `***` after a paragraph interrupts (snapper-ojf8).
    fn ojf8_fixture() -> &'static str {
        concat!(
            "Hello world. Next sentence.\n",
            "\n",
            "---\n",
            "Still going. More text.\n",
            "\n",
            "Intro. Text.\n",
            "***\n",
        )
    }

    #[test]
    fn thematic_break_predicate_matches_commonmark_4_1() {
        assert!(is_thematic_break("***"));
        assert!(is_thematic_break("---"));
        assert!(is_thematic_break("___"));
        assert!(is_thematic_break("* * *"));
        assert!(is_thematic_break("- - -"));
        assert!(is_thematic_break("_ _ _"));
        assert!(is_thematic_break(" ***"));
        assert!(is_thematic_break("  ***"));
        assert!(is_thematic_break("   ***"));
        assert!(!is_thematic_break("    ***"));
        assert!(!is_thematic_break("**"));
        assert!(!is_thematic_break("--"));
        assert!(!is_thematic_break("==="));
        assert!(!is_thematic_break("*-*"));
        assert!(!is_thematic_break("+++"));
    }

    #[test]
    fn blank_then_dashes_is_thematic_break_not_joined_prose() {
        use crate::format_text;

        let input = "Hello world. Next sentence.\n\n---\nStill going. More text.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "---")),
            "--- after a blank must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("---"))),
            "--- must not join surrounding prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Hello world.") && p.contains("Next sentence.")
            )),
            "prose before the break must stay Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Still going.") && p.contains("More text.")
            )),
            "prose after the break must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("Hello world.\nNext sentence.\n\n---\nStill going."),
            "--- must stay a break between paragraphs, got:\n{out}"
        );
        assert!(
            !out.contains("--- Still going.") && !out.contains("Next sentence. ---"),
            "--- must not join either paragraph, got:\n{out}"
        );
        assert!(
            out.contains("Still going.\nMore text."),
            "prose after --- must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn starred_thematic_break_interrupts_paragraph() {
        use crate::format_text;

        let input = "Intro. Text.\n***\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "***")),
            "*** must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("***"))),
            "*** must not join the preceding paragraph, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("Intro.\nText.\n***"),
            "*** must interrupt the paragraph, got:\n{out}"
        );
        assert!(
            !out.contains("Text. ***") && !out.contains("Text.\n*** Text"),
            "*** must not glue onto prose, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn spaced_star_thematic_break_is_not_a_list() {
        use crate::format_text;

        // Isolated so origin/main cannot pass via LIST_ITEM_RE (`* ` + `* *`).
        let input = "Intro. Text.\n* * *\nAfter. More.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "* * *")),
            "* * * must be a Structure break, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "* ")),
            "* * * must not be a list marker, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("* *"))),
            "* * * must not leak into Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("Intro.\nText.\n* * *\nAfter."),
            "* * * must stay a break, not a list hang, got:\n{out}"
        );
        assert!(
            !out.contains("* * * After.") && !out.contains("\n  After."),
            "* * * must not reflow as a list, got:\n{out}"
        );
        assert!(
            out.contains("After.\nMore."),
            "prose after * * * must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn setext_dash_underline_stays_heading_not_hr() {
        use crate::format_text;

        let input = "Foo title. Still title\n---\nBody after. More.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            matches!(&regions[0], Region::Structure(s) if s == "Foo title. Still title\n"),
            "Foo\\n--- must stay setext title, got: {regions:?}"
        );
        assert!(
            matches!(&regions[1], Region::Structure(s) if s.trim() == "---"),
            "setext underline must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Still title"))),
            "setext title must not become Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.starts_with("Foo title. Still title\n---\n"),
            "Foo\\n--- must stay setext, not paragraph + HR, got:\n{out}"
        );
        assert!(
            out.contains("Body after.\nMore."),
            "prose after setext must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn ojf8_fixture_thematic_breaks_stay_structure() {
        use crate::format_text;

        let input = ojf8_fixture();
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "---")),
            "ticket --- must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "***")),
            "ticket *** must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("---") || p.contains("***")
            )),
            "ticket breaks must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("Hello world.\nNext sentence.\n\n---\nStill going.\nMore text."),
            "ticket --- fixture must not join, got:\n{out}"
        );
        assert!(
            out.contains("Intro.\nText.\n***"),
            "ticket *** fixture must interrupt, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn underscore_and_spaced_dash_breaks_are_structure() {
        use crate::format_text;

        for marker in ["___", "_ _ _", "- - -", "   ---"] {
            // Blank before dashes so setext cannot claim the line (Kang).
            let input = format!("Before. Text.\n\n{marker}\nAfter. More.\n");
            let regions = MarkdownParser.parse(&input);
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s.trim() == marker.trim())),
                "{marker:?} must be Structure, got: {regions:?}"
            );
            assert!(
                !regions
                    .iter()
                    .any(|r| matches!(r, Region::Prose(p) if p.contains(marker.trim()))),
                "{marker:?} must not join prose, got: {regions:?}"
            );
            assert!(
                !regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s == "- " || s == "* ")),
                "{marker:?} must not be a list marker, got: {regions:?}"
            );
            let out = format_text(&input, &md_cfg()).unwrap();
            assert!(
                out.contains(&format!("Before.\nText.\n\n{marker}\nAfter.")),
                "{marker:?} must stay a break, got:\n{out}"
            );
            assert!(
                out.contains("After.\nMore."),
                "prose after {marker:?} must still reflow, got:\n{out}"
            );
            assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
        }
    }

    /// Ticket fixture (Format::Markdown): `>One` is a quote (CM 0.31.2
    /// ex. 229); lazy `five. six` stays in the quote (ex. 228).
    fn fbmn_fixture() -> &'static str {
        concat!(">One. Two.\n", "\n", "> Three. Four.\n", "five. six\n",)
    }

    #[test]
    fn quote_marker_space_is_optional() {
        let regions = MarkdownParser.parse(">One. Two.");
        assert_eq!(regions[0], Region::Structure(">".to_string()));
        assert_eq!(regions[1], Region::Prose("One. Two.".to_string()));
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains('>'))),
            "bare `>` must not leak into Prose: {regions:?}"
        );
    }

    #[test]
    fn nested_quote_without_spaces_is_quote() {
        let regions = MarkdownParser.parse(">>nested one. nested two.");
        assert_eq!(regions[0], Region::Structure(">>".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("nested one. nested two.".to_string())
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains('>'))),
            "bare `>>` must not leak into Prose: {regions:?}"
        );
    }

    #[test]
    fn lazy_continuation_stays_in_quote() {
        use crate::format_text;

        let input = "> Three. Four.\nfive. six\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Three. Four.") && p.contains("five. six")
            )),
            "lazy line must join quote prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        // "six" is lowercase, so it is not a new sentence; it must still
        // stay inside the quote (the `>` is repeated).
        assert_eq!(out, "> Three.\n> Four.\n> five. six\n");
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);

        let caps = format_text("> Three. Four.\nFive. Six.\n", &md_cfg()).unwrap();
        assert_eq!(caps, "> Three.\n> Four.\n> Five.\n> Six.\n");
        assert_eq!(format_text(&caps, &md_cfg()).unwrap(), caps);
    }

    #[test]
    fn fbmn_fixture_optional_space_and_lazy_continuation() {
        use crate::format_text;

        let input = fbmn_fixture();
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == ">")),
            ">One must emit Structure(`>`), got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("One. Two."))),
            ">One body must be Prose, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains('>'))),
            "quote markers must not leak into Prose: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Three. Four.") && p.contains("five. six")
            )),
            "lazy five. six must stay in the quote, got: {regions:?}"
        );

        let out = format_text(input, &md_cfg()).unwrap();
        assert_eq!(out, ">One.\n>Two.\n\n> Three.\n> Four.\n> five. six\n");
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn nospace_quote_reflow_repeats_bare_marker() {
        use crate::format_text;

        let out = format_text(">One. Two.\n", &md_cfg()).unwrap();
        assert_eq!(out, ">One.\n>Two.\n");
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);

        let nested = format_text(">>Nested one. Nested two.\n", &md_cfg()).unwrap();
        assert_eq!(nested, ">>Nested one.\n>>Nested two.\n");
        assert_eq!(format_text(&nested, &md_cfg()).unwrap(), nested);
    }

    /// GitHub #106 / snapper-5m2a: CM 4.7 `[label]: dest` and pulldown
    /// `[^id]:` must not reflow as prose.
    fn ticket_link_ref_footnote_fixture() -> &'static str {
        concat!(
            "See [foo]. Next sentence.\n",
            "[foo]: https://example.com/a.b\n",
            "\n",
            "See [^1]. Next.\n",
            "\n",
            "[^1]: Footnote text. Second sentence.\n",
        )
    }

    #[test]
    fn link_ref_and_footnote_predicates() {
        assert!(is_link_reference_definition(
            "[foo]: https://example.com/a.b"
        ));
        assert!(is_link_reference_definition("  [foo]: /url \"title\""));
        assert!(is_link_reference_definition("[foo]: <>"));
        assert!(!is_link_reference_definition("    [foo]: /url"));
        assert!(!is_link_reference_definition("[foo]:"));
        assert!(is_link_reference_label_only("[foo]:"));
        assert!(is_link_reference_label_only("[foo]:   "));
        assert!(!is_link_reference_label_only("[foo]: /url"));
        assert!(is_link_dest_continuation("/url/a.b"));
        assert!(is_link_dest_continuation("      /url"));
        assert!(is_link_dest_continuation("/url \"title\""));
        assert!(!is_link_dest_continuation("After. More."));
        assert!(is_link_title_continuation(
            "\"Title with a period. Still title.\""
        ));
        assert!(is_link_title_continuation("           'the title'"));
        assert!(!is_link_title_continuation(
            "           code looks like this"
        ));
        assert!(!is_link_reference_definition("See [foo]: not-a-def"));
        assert!(!is_link_reference_definition(
            "[^1]: Footnote text. Second sentence."
        ));
        assert!(is_footnote_definition(
            "[^1]: Footnote text. Second sentence."
        ));
        assert!(is_footnote_definition("  [^note]: body"));
        assert!(!is_footnote_definition("    [^1]: indented-code"));
        assert!(!is_footnote_definition("[foo]: /url"));
        assert!(!is_footnote_definition("[^]: empty"));
        assert_eq!(
            md_footnote_definition_marker_len("[^1]: fig. 1 is here. After."),
            Some(6)
        );
        assert_eq!(
            md_footnote_definition_marker_len("  [^note]: body"),
            Some(11)
        );
        assert_eq!(md_footnote_definition_marker_len("[^1]:"), Some(5));
        assert_eq!(md_footnote_definition_marker_len("[^foo:bar]: x"), Some(12));
        assert_eq!(md_footnote_definition_marker_len("    [^1]: x"), None);
        assert!(is_footnote_continuation(
            "    Continuation of the footnote."
        ));
        assert!(!is_footnote_continuation("  only two spaces"));
        assert!(!is_footnote_continuation("[^1]: opener"));
        assert!(!is_footnote_continuation(""));
    }

    #[test]
    fn link_reference_dest_on_next_line_is_structure() {
        let input = concat!(
            "See [foo]. Next sentence.\n",
            "\n",
            "[foo]:\n",
            "/url/a.b\n",
            "\n",
            "After. More.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("[foo]:")
            )),
            "[foo]: must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("/url/a.b")
            )),
            "dest line must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("[foo]:") || p.contains("/url/a.b")
            )),
            "CM 4.7 dest-next-line must not be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("See [foo].") && p.contains("Next sentence.")
            )),
            "preceding paragraph must stay Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After.") && p.contains("More.")
            )),
            "following paragraph must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn link_reference_definition_is_structure_after_blank() {
        let input = "See [foo]. Next sentence.\n\n[foo]: https://example.com/a.b\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("[foo]: https://example.com/a.b")
            )),
            "[foo]: dest after a blank must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("[foo]:")
            )),
            "[foo]: dest must not be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("See [foo].") && p.contains("Next sentence.")
            )),
            "preceding paragraph must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn link_reference_definition_does_not_interrupt_paragraph() {
        use crate::format_text;

        let input = concat!(
            "Foo is a sentence. Bar is another.\n",
            "[foo]: /url/a.b\n",
            "After. Next.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("Foo is a sentence.")
                        && p.contains("Bar is another.")
                        && p.contains("[foo]: /url/a.b")
                        && p.contains("After.")
                        && p.contains("Next.")
            )),
            "LRD must stay in the paragraph, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("[foo]:")
            )),
            "LRD must not become Structure that splits Foo/Bar, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("Foo is a sentence.\nBar is another."),
            "Foo / Bar must still split, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "After. / Next. must still split, got:\n{out}"
        );
        assert!(
            !out.contains("After. Next."),
            "fused After. Next. must not survive, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn footnote_definition_marker_is_structure_body_is_prose() {
        let input = "See [^1]. Next.\n\n[^1]: fig. 1 is here. After.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "[^1]: ")),
            "footnote opener must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("fig. 1 is here.") && p.contains("After.")
            )),
            "footnote body must be Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("[^1]:")
            )),
            "footnote marker must not stay Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("fig. 1 is here.")
            )),
            "footnote body must not stay Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("See [^1].") && p.contains("Next.")
            )),
            "reference paragraph must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn footnote_definition_interrupts_paragraph() {
        let input = "See [^1]. Next.\n[^1]: fig. 1 is here. After.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "[^1]: ")),
            "footnote must interrupt the paragraph, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("[^1]:")
            )),
            "interrupting marker must not stay Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("fig. 1 is here.") && p.contains("After.")
            )),
            "interrupting body must be Prose, got: {regions:?}"
        );
    }

    #[test]
    fn footnote_indented_continuation_is_prose() {
        let input = concat!(
            "[^1]: fig. 1 is here. After.\n",
            "    Continuation. More footnote.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "[^1]: ")),
            "footnote opener must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("fig. 1 is here.")
                        && p.contains("After.")
                        && p.contains("Continuation.")
                        && p.contains("More footnote.")
            )),
            "footnote opener body and indent must be Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("fig. 1 is here.") || s.contains("Continuation.")
            )),
            "footnote body must not stay Structure, got: {regions:?}"
        );
    }

    #[test]
    fn html_type6_runs_to_a_blank_line() {
        // CommonMark 0.31.2 type 6 ends at a blank line. The matching
        // close tag does not end the block.
        let input = "<div>\nFirst. Second.\n</div>\nAfter html. Next.\n";
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("</div>") && s.contains("After html. Next.")
            )),
            "text after </div> stays in the html block, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("After html"))),
            "text before the blank must not be prose, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("After html. Next.\n"),
            "html block must not sentence-split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);

        let blanked = "<div>\nFirst. Second.\n</div>\n\nAfter html. Next.\n";
        let blanked_out = crate::format_text(blanked, &cfg).unwrap();
        assert!(
            blanked_out.contains("After html.\nNext.\n"),
            "a blank line ends the block, got:\n{blanked_out}"
        );
        let hr = "<hr>\nAfter html. Next.\n";
        let hr_out = crate::format_text(hr, &cfg).unwrap();
        assert!(
            hr_out.contains("After html.\nNext.\n"),
            "a void tag does not swallow the next line, got:\n{hr_out}"
        );
    }

    #[test]
    fn footnote_continuation_heading_stays_one_line() {
        let input = concat!(
            "[^1]: Note text.\n",
            "\n",
            "    # Heading one. Heading two must not split.\n",
            "\n",
            "After. Next.\n",
        );
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(
                |r| matches!(r, Region::Structure(s) if s.contains("# Heading one. Heading two"))
            ),
            "footnote heading stays structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Heading two"))),
            "footnote heading must not be prose, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("# Heading one. Heading two must not split.\n"),
            "heading must stay one line, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after the footnote must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn ticket_fixture_link_ref_and_footnote_do_not_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_link_ref_footnote_fixture();
        let regions = MarkdownParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("See [foo].")
                        && p.contains("Next sentence.")
                        && p.contains("[foo]: https://example.com/a.b")
            )),
            "no-blank [foo]: dest stays in the paragraph, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("[foo]:")
            )),
            "no-blank LRD must not be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "[^1]: ")),
            "ticket footnote opener must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("Footnote text.") && p.contains("Second sentence.")
            )),
            "ticket footnote body must be Prose, got: {regions:?}"
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("See [foo].\nNext sentence."),
            "first paragraph must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("Next sentence.\n[foo]: https://example.com/a.b"),
            "link-reference dest must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("Next sentence. [foo]:"),
            "must not glue dest onto the previous sentence, got:\n{out}"
        );
        assert!(
            out.contains("See [^1].\nNext."),
            "footnote reference paragraph must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("[^1]: Footnote text.\nSecond sentence."),
            "footnote body must sentence-split, got:\n{out}"
        );
        assert!(
            !out.contains("[^1]: Footnote text. Second sentence."),
            "footnote body must not stay fused, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let guarded = format_text(input, &cfg).unwrap();
        assert_eq!(guarded, out, "oracle-on path must match, got:\n{guarded}");
        assert_eq!(format_text(&guarded, &cfg).unwrap(), guarded);
    }

    /// GitHub #410 / snapper-7kbk: GFM footnote definition body is a paragraph.
    fn ticket_footnote_body_fixture() -> &'static str {
        "See [^1]. Next.\n\n[^1]: fig. 1 is here. After.\n"
    }

    #[test]
    fn ticket_footnote_body_splits_after_period() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_footnote_body_fixture();
        let out = format_text(input, &md_cfg()).unwrap();
        assert!(
            out.contains("See [^1].\nNext."),
            "See [^1]. / Next. must stay split, got:\n{out}"
        );
        assert!(
            out.contains("[^1]: fig. 1 is here.\nAfter."),
            "After. must leave the definition line, got:\n{out}"
        );
        assert!(
            !out.contains("[^1]: fig. 1 is here. After."),
            "fused After. must not survive, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let guarded = format_text(input, &cfg).unwrap();
        assert_eq!(guarded, out, "oracle-on path must match, got:\n{guarded}");
        assert_eq!(format_text(&guarded, &cfg).unwrap(), guarded);
    }

    /// GitHub #210 / snapper-r9tq: pulldown ENABLE_DEFINITION_LIST.
    fn ticket_definition_list_fixture() -> &'static str {
        "Term\n: This is a long definition sentence that must hang. Second sentence.\n"
    }

    #[test]
    fn definition_list_marker_matches_pulldown_scan() {
        assert_eq!(md_definition_list_marker_len(": This is"), Some(2));
        assert_eq!(md_definition_list_marker_len("  : def"), Some(4));
        assert_eq!(md_definition_list_marker_len("   : def"), Some(5));
        assert_eq!(md_definition_list_marker_len(":    def"), Some(5));
        assert_eq!(md_definition_list_marker_len(":     def"), Some(2));
        assert_eq!(md_definition_list_marker_len(":"), Some(1));
        assert_eq!(md_definition_list_marker_len("~ This is"), Some(2));
        assert_eq!(md_definition_list_marker_len("  ~ def"), Some(4));
        assert_eq!(md_definition_list_marker_len("~"), Some(1));
        assert_eq!(md_definition_list_marker_len("~\tdef"), Some(1));
        assert_eq!(md_definition_list_marker_len("~5 GB free."), None);
        assert_eq!(md_definition_list_marker_len("~~strike"), None);
        assert_eq!(md_definition_list_marker_len(":def"), Some(1));
        assert_eq!(md_definition_list_marker_len("    : def"), None);
        assert_eq!(md_definition_list_marker_len("Term"), None);
        assert_eq!(md_definition_list_marker_len("[foo]: /url"), None);
        assert_eq!(md_definition_list_marker_len("[^1]: note"), None);
        assert_eq!(md_definition_list_marker_len("- item"), None);
    }

    #[test]
    fn definition_list_term_and_marker_are_structure() {
        let regions = MarkdownParser.parse(ticket_definition_list_fixture());
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "Term\n")),
            "Term must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == ": ")),
            ":  marker must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a long definition sentence that must hang.")
                        && s.contains("Second sentence.")
            )),
            "definition body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("Term") || s.starts_with(": ")
            )),
            "term and : marker must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn definition_list_body_hangs_and_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = ticket_definition_list_fixture();
        let out = format_text(input, &md_cfg()).unwrap();
        assert_eq!(
            out,
            concat!(
                "Term\n",
                ": This is a long definition sentence that must hang.\n",
                "  Second sentence.\n",
            ),
            "body must hang and split, got:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l == "Second sentence."),
            "must not emit a column-0 second sentence, got:\n{out}"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let guarded = format_text(input, &cfg).unwrap();
        assert_eq!(guarded, out, "oracle-on path must match, got:\n{guarded}");
        assert_eq!(format_text(&guarded, &cfg).unwrap(), guarded);
    }
}
