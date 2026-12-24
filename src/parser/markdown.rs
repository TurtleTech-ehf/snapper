use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::parser::latex::{self, EnvAt};
use crate::parser::span::ends_sentence_punct;
use crate::parser::{
    ByteSpan, FormatParser, Line, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    join_prose_gap,
};
use crate::pattern::literal;

/// CommonMark 0.31.2 §4.2 ATX heading: 0–3 spaces, then 1–6 `#`, then
/// space/tab or EOL. Four spaces is indented code (ex. 80), not a heading.
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| literal(r"^ {0,3}#{1,6}(?:[ \t]|$)"));

/// Capture the language token immediately after a fence marker.
/// `lang` is `[A-Za-z0-9_+.-]+`; anything past it (info string) is ignored.
static FENCED_LANG_RE: LazyLock<Regex> =
    LazyLock::new(|| literal(r"^(?:`{3,}|~{3,})\s*([A-Za-z0-9_+.\-]+)"));

/// CommonMark 0.31.2 §5.2 list marker: a bullet, or 1–9 ASCII digits with
/// `.` or `)`. Pandoc example lists use `(@)` and `(@label)` the same way.
static LIST_MARKER_RE: LazyLock<Regex> =
    LazyLock::new(|| literal(r"^(?:[-*+]|[0-9]{1,9}[.)]|\(@[A-Za-z0-9]*\))"));

/// Match a markdown table row: line whose trimmed form starts and ends with `|`.
/// Also matches separator rows like `|---|---|`.
/// GFM 4.10 makes leading/trailing pipes optional; those rows are
/// classified by [`Blocks::table_end`] when a delimiter row is present.
static TABLE_ROW_RE: LazyLock<Regex> = LazyLock::new(|| literal(r"^[ \t]*\|.*\|[ \t]*$"));

/// CommonMark setext underline: one or more `=` (level 1) or `-` (level 2),
/// optional leading indent up to three spaces, optional trailing blanks.
static SETEXT_UNDERLINE_RE: LazyLock<Regex> = LazyLock::new(|| literal(r"^ {0,3}(?:=+|-+)[ \t]*$"));

/// Type 1 open: `<pre` / `<script` / `<style` / `<textarea` then space, tab, `>`, or EOL.
static HTML_TYPE1_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| literal(r"(?i)^<(?:pre|script|style|textarea)(?:[ \t>]|$)"));

/// Type 1 close: any of the type-1 end tags; need not match the opener.
static HTML_TYPE1_CLOSE_RE: LazyLock<Regex> =
    LazyLock::new(|| literal(r"(?i)</(?:pre|script|style|textarea)>"));

/// Type 7: a complete open or closing tag, then only whitespace.
static HTML_TYPE7_RE: LazyLock<Regex> = LazyLock::new(|| {
    literal(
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

/// Blanks that count as indentation. CommonMark knows no others.
const BLANKS: [char; 2] = [' ', '\t'];

/// Deepest nesting that is followed. A line with more containers stays as
/// it is.
const MAX_CONTAINERS: usize = 64;

/// CommonMark 4.6 HTML block types 1–7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlBlock {
    /// `<pre` / `<script` / `<style` / `<textarea` until an end tag of one of
    /// them. Emitted as Code so the body is not sentence-split.
    Type1,
    /// `<!--` until `-->`.
    Type2,
    /// `<?` until `?>`.
    Type3,
    /// `<!` + ASCII letter until `>`.
    Type4,
    /// `<![CDATA[` until `]]>`.
    Type5,
    /// Block tag (`<div`, `</p`, …) until a blank line. May interrupt.
    Type6,
    /// Complete open/close tag until a blank line. Must not interrupt a
    /// paragraph (GitHub #356).
    Type7,
}

impl HtmlBlock {
    fn can_interrupt(self) -> bool {
        !matches!(self, HtmlBlock::Type7)
    }

    fn ends_at_blank(self) -> bool {
        matches!(self, HtmlBlock::Type6 | HtmlBlock::Type7)
    }
}

fn is_html_block_tag(name: &str) -> bool {
    HTML_BLOCK_TAGS.iter().any(|t| name.eq_ignore_ascii_case(t))
}

/// Type-6 tags with no closer (HTML void elements on the CM type-6 list).
/// Their block is the tag's own line, so the text below it stays prose.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Open,
    Close,
    Empty,
}

/// Tags in `line` with their lowercase names.
fn html_tags(line: &str) -> impl Iterator<Item = (String, TagKind)> {
    line.match_indices('<').filter_map(move |(at, _)| {
        let rest = &line[at + 1..];
        let (name, closes) = match rest.strip_prefix('/') {
            Some(name) => (name, true),
            None => (rest, false),
        };
        let len = html_tag_name_len(name);
        let after = &name[len..];
        if len == 0 || !(after.is_empty() || after.starts_with([' ', '\t', '>', '/'])) {
            return None;
        }
        let kind = if closes {
            TagKind::Close
        } else if html_tag_self_closes(after) {
            TagKind::Empty
        } else {
            TagKind::Open
        };
        Some((name[..len].to_ascii_lowercase(), kind))
    })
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

/// The HTML block that `leaf`, a line without its indentation, starts.
fn html_block_kind(leaf: &str) -> Option<HtmlBlock> {
    if HTML_TYPE1_OPEN_RE.is_match(leaf) {
        return Some(HtmlBlock::Type1);
    }
    if leaf.starts_with("<!--") {
        return Some(HtmlBlock::Type2);
    }
    if leaf.starts_with("<?") {
        return Some(HtmlBlock::Type3);
    }
    if leaf.starts_with("<![CDATA[") {
        return Some(HtmlBlock::Type5);
    }
    if leaf.starts_with("<!") && leaf.len() > 2 && leaf.as_bytes()[2].is_ascii_alphabetic() {
        return Some(HtmlBlock::Type4);
    }
    if type6_tag_name(leaf).is_some() {
        return Some(HtmlBlock::Type6);
    }
    if type7_start(leaf) {
        return Some(HtmlBlock::Type7);
    }
    None
}

/// Whether a block of `kind` ends in `line` by itself, not at a blank line.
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

/// True when `leaf` is a CommonMark setext underline (`===` or `---`).
fn is_setext_underline(leaf: &str) -> bool {
    SETEXT_UNDERLINE_RE.is_match(leaf)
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

/// Cells of a GFM table line without its indentation. Leading and trailing
/// pipes are optional.
fn gfm_table_cells(leaf: &str) -> Option<Vec<&str>> {
    if !has_unescaped_pipe(leaf) {
        return None;
    }
    let trimmed = leaf.trim();
    let mut inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    if trailing_unescaped_pipe(inner) {
        inner = &inner[..inner.len() - 1];
    }
    Some(split_unescaped_pipes(inner))
}

/// Number of columns in a GFM delimiter row. Without a pipe it has one column
/// and needs a colon, because `---` alone underlines a heading.
fn gfm_delimiter_cells(leaf: &str) -> Option<usize> {
    let Some(cells) = gfm_table_cells(leaf) else {
        return (leaf.contains(':') && is_gfm_delimiter_cell(leaf)).then_some(1);
    };
    cells
        .iter()
        .all(|cell| is_gfm_delimiter_cell(cell))
        .then_some(cells.len())
}

/// Pandoc line block: a line that starts with `|` and a space, and does
/// not end with a pipe. A flanking-pipe row is a table ([`TABLE_ROW_RE`]),
/// not a line block. `|cell` (no space) is prose.
fn is_pandoc_line_block(leaf: &str) -> bool {
    !TABLE_ROW_RE.is_match(leaf) && (leaf.starts_with("| ") || leaf == "|")
}

/// `[!type]` with a title behind it, as note-taking apps write it. The title
/// ends with its line there.
fn is_callout_title(text: &str) -> bool {
    text.trim_start_matches(BLANKS)
        .strip_prefix("[!")
        .and_then(|rest| rest.split_once(']'))
        .is_some_and(|(kind, _)| {
            !kind.is_empty()
                && kind
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

/// Pandoc / academic Markdown display math: `$$` or `\[` / `\]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayMathKind {
    Dollars,
    Bracket,
}

/// Display math that starts at the start of `leaf`.
fn display_math_open(leaf: &str) -> Option<DisplayMathKind> {
    if leaf.starts_with("$$") {
        Some(DisplayMathKind::Dollars)
    } else if leaf.starts_with("\\[") {
        Some(DisplayMathKind::Bracket)
    } else {
        None
    }
}

/// Byte offset just past the math that opens at the start of `leaf`, when it
/// closes there too. A line that is only `$$` is an opener.
fn display_math_end(leaf: &str, kind: DisplayMathKind) -> Option<usize> {
    match kind {
        DisplayMathKind::Dollars => nth_dollar_pair_end(leaf, 2),
        DisplayMathKind::Bracket => display_bracket_close_end(leaf),
    }
}

/// Byte offset just past the `n`-th unescaped `$$` in `line`.
fn nth_dollar_pair_end(line: &str, n: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut seen = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        match (bytes[i], bytes[i + 1]) {
            (b'\\', _) => i += 2,
            (b'$', b'$') => {
                i += 2;
                seen += 1;
                if seen == n {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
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

/// First `\begin` in `line` whose body the LaTeX parser keeps whole.
fn first_kept_begin(line: &str) -> Option<EnvAt> {
    let mut from = 0;
    while let Some(hit) = latex::next_env_at(line, from, false) {
        if hit.is_begin && latex::env_body_kept_whole(&hit.name) {
            return Some(hit);
        }
        from = hit.end;
    }
    None
}

/// Finds the `\end` of environment `name` over several rows, counting nested
/// ones of the same name.
fn env_end(name: String, raw: bool) -> impl FnMut(&str) -> Option<usize> {
    let mut nested = 1usize;
    move |text: &str| {
        let mut from = 0;
        while let Some(hit) = latex::next_env_at(text, from, raw) {
            from = hit.end;
            if hit.name != name {
                continue;
            }
            if hit.is_begin {
                nested += 1;
            } else {
                nested -= 1;
                if nested == 0 {
                    return Some(hit.end);
                }
            }
        }
        None
    }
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

/// Columns that `byte` fills as a blank in column `col`. A tab runs to the
/// next multiple of four (CommonMark 2.2).
fn blank_width(byte: u8, col: usize) -> Option<usize> {
    match byte {
        b' ' => Some(1),
        b'\t' => Some(4 - col % 4),
        _ => None,
    }
}

/// One line as the innermost open container sees it.
#[derive(Debug, Clone, Copy)]
struct View<'a> {
    /// Byte offset of `text` in the input.
    base: usize,
    /// The line behind the container prefix, without its terminator.
    text: &'a str,
    /// Column in which `text` starts.
    col: usize,
    /// Columns left of a tab that a container used in part.
    pad: usize,
}

impl<'a> View<'a> {
    fn of(line: &Line<'a>) -> Self {
        Self {
            base: line.start,
            ..Self::alone(line.text)
        }
    }

    /// `text` as if it were a line of its own.
    fn alone(text: &'a str) -> Self {
        Self {
            base: 0,
            text,
            col: 0,
            pad: 0,
        }
    }

    /// Columns and bytes of the blanks in front of the text.
    fn blanks(&self) -> (usize, usize) {
        let mut columns = self.pad;
        let mut col = self.col;
        let mut bytes = 0;
        for byte in self.text.bytes() {
            let Some(width) = blank_width(byte, col) else {
                break;
            };
            columns += width;
            col += width;
            bytes += 1;
        }
        (columns, bytes)
    }

    fn indent(&self) -> usize {
        self.blanks().0
    }

    /// The text without its indentation.
    fn leaf(&self) -> &'a str {
        &self.text[self.blanks().1..]
    }

    fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// The view behind `columns` columns of blanks, if the line has them.
    fn skip(&self, columns: usize) -> Option<Self> {
        let mut view = *self;
        let mut left = columns;
        while view.pad < left {
            left -= view.pad;
            let width = blank_width(*view.text.as_bytes().first()?, view.col)?;
            view = Self {
                base: view.base + 1,
                text: &view.text[1..],
                col: view.col + width,
                pad: width,
            };
        }
        view.pad -= left;
        Some(view)
    }

    /// The view behind the blanks and `len` more bytes.
    fn behind(&self, len: usize) -> Self {
        let (columns, blanks) = self.blanks();
        let at = blanks + len;
        Self {
            base: self.base + at,
            text: &self.text[at..],
            col: self.col + columns - self.pad + len,
            pad: 0,
        }
    }

    /// The view behind a quote marker and one column of blank after it.
    fn unquoted(&self) -> Option<Self> {
        let (columns, blanks) = self.blanks();
        if columns > 3 || self.text.as_bytes().get(blanks) != Some(&b'>') {
            return None;
        }
        let view = self.behind(1);
        view.skip(1).or(Some(view))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    List,
    Definition,
    Footnote,
}

/// A block that holds other blocks (CommonMark 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Container {
    Quote,
    Item {
        kind: ItemKind,
        /// Columns from the text of the parent to the text of the item.
        hang: usize,
        /// Only the marker so far. A blank line ends such an item.
        empty: bool,
    },
}

impl Container {
    /// What the line holds for this container, or `None` when it left it.
    fn rest(self, view: View<'_>) -> Option<View<'_>> {
        match self {
            Self::Quote => view.unquoted(),
            Self::Item { .. } if view.is_blank() => Some(view),
            Self::Item { hang, .. } => view.skip(hang),
        }
    }
}

/// Where a line stands, seen from the open paragraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// No paragraph is open.
    Start,
    /// Below the paragraph, inside all its containers.
    Paragraph,
    /// Below the paragraph, but outside one of its containers.
    Lazy,
    /// Below rows that are kept, but are text of a paragraph for a renderer.
    /// Any row may be kept there, but not every container may start.
    Kept,
}

/// The markers in front of a paragraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prefix {
    /// Another marker still belongs to the prefix.
    Open,
    /// It ends in a list or definition marker, only a quote may follow.
    Item,
    /// Everything that follows is text.
    Closed,
}

/// Length of a code fence at the start of `leaf`. The info string behind
/// backticks holds no backtick (CommonMark 4.5).
fn md_fence_marker_len(leaf: &str) -> Option<usize> {
    let marker = *leaf.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let len = leaf.bytes().take_while(|&b| b == marker).count();
    (len >= 3 && !(marker == b'`' && leaf[len..].contains('`'))).then_some(len)
}

/// Whether `leaf` closes the block that `fence` opened: at least as many of
/// the same marker and nothing else.
fn closes_fence(leaf: &str, fence: &str) -> bool {
    leaf.strip_prefix(fence).is_some_and(|rest| {
        rest.trim_start_matches(&fence[..1])
            .trim_matches(BLANKS)
            .is_empty()
    })
}

/// Whether `leaf` starts a block that ends any paragraph.
fn interrupts(leaf: &str) -> bool {
    md_fence_marker_len(leaf).is_some()
        || HEADING_RE.is_match(leaf)
        || is_thematic_break(leaf)
        || html_block_kind(leaf).is_some_and(HtmlBlock::can_interrupt)
}

/// A list item that starts here, what follows its marker, and whether it may
/// end a paragraph of the same container. An empty item and one numbered
/// other than one may not (CommonMark 5.3).
fn list_marker(view: View<'_>) -> Option<(Container, View<'_>, bool)> {
    let leaf = view.leaf();
    let indent = view.indent();
    if indent > 3 || is_thematic_break(leaf) {
        return None;
    }
    let width = LIST_MARKER_RE.find(leaf)?.end();
    let behind = view.behind(width);
    let hang = indent + width + 1;
    let item = |hang, empty| Container::Item {
        kind: ItemKind::List,
        hang,
        empty,
    };
    if behind.leaf().is_empty() {
        return Some((item(hang, true), behind, false));
    }
    let first = behind.skip(1)?;
    // Five or more columns are one blank and indented code.
    let extra = match first.indent() {
        wide if wide >= 4 => 0,
        extra => extra,
    };
    let rest = first.skip(extra)?;
    let number = leaf[..width].trim_end_matches(['.', ')']).parse::<u32>();
    let may_interrupt = !matches!(number, Ok(n) if n != 1);
    Some((item(hang + extra, false), rest, may_interrupt))
}

/// A definition that starts here and what follows its marker.
fn definition_marker(view: View<'_>) -> Option<(Container, View<'_>)> {
    let indent = view.indent();
    if indent > 3 {
        return None;
    }
    md_definition_list_marker_len(view.leaf())?;
    let behind = view.behind(1);
    let extra = match behind.indent() {
        wide if wide > 4 => 1,
        extra => extra,
    };
    let rest = behind.skip(extra)?;
    let definition = Container::Item {
        kind: ItemKind::Definition,
        hang: indent + 1 + extra,
        empty: rest.leaf().is_empty(),
    };
    Some((definition, rest))
}

/// A footnote that starts here and what follows its marker. Its later lines
/// need four columns, whatever the width of the marker.
fn footnote_marker(view: View<'_>) -> Option<(Container, View<'_>)> {
    if view.indent() > 3 {
        return None;
    }
    let len = md_footnote_definition_marker_len(view.leaf())?;
    let footnote = Container::Item {
        kind: ItemKind::Footnote,
        hang: 4,
        empty: false,
    };
    // Columns inside the footnote count from its text.
    let rest = View {
        col: 0,
        ..view.behind(len)
    };
    Some((footnote, rest))
}

/// The container that starts in `view`, and what is left of the line for its
/// content. `defines`: a definition marker counts here.
fn container_at(view: View<'_>, place: Place, defines: bool) -> Option<(Container, View<'_>)> {
    if let Some(rest) = view.unquoted() {
        return Some((Container::Quote, rest));
    }
    if let Some(footnote) = footnote_marker(view) {
        return Some(footnote);
    }
    if let Some((item, rest, may_interrupt)) = list_marker(view) {
        return (matches!(place, Place::Start | Place::Lazy) || may_interrupt)
            .then_some((item, rest));
    }
    if defines {
        definition_marker(view)
    } else {
        None
    }
}

/// Whether a line outside the containers of a paragraph goes on with it
/// (CommonMark 5.1, laziness).
fn is_lazy_text(view: View<'_>) -> bool {
    view.indent() >= 4
        || !(container_at(view, Place::Lazy, false).is_some() || interrupts(view.leaf()))
}

/// Whether `text` would end the paragraph above it, or change what it is, if
/// it stood at the start of a line at `place`.
fn ends_paragraph(text: &str, place: Place) -> bool {
    container_at(View::alone(text), place, true).is_some()
        || interrupts(text)
        || html_block_kind(text).is_some()
        || is_setext_underline(text)
        || text.starts_with('|')
        || display_math_open(text).is_some()
        || is_pandoc_div_fence(text)
        || first_kept_begin(text).is_some_and(|hit| hit.start == 0)
}

/// Start of the hard line break at the end of `text`: an odd run of
/// backslashes, or two or more spaces (CommonMark 6.7).
fn hard_break_at(text: &str) -> Option<usize> {
    let slashes = text.bytes().rev().take_while(|&b| b == b'\\').count();
    if slashes > 0 {
        return (slashes % 2 == 1).then_some(text.len() - 1);
    }
    let kept = text.trim_end_matches(' ').len();
    (text.len() - kept >= 2).then_some(kept)
}

/// The part of a line that a paragraph takes.
#[derive(Debug, Clone, Copy)]
struct Piece {
    /// First byte of the line that has no region yet.
    lead: usize,
    /// First byte of the text.
    from: usize,
    /// The line is text only because of its indentation or because it lacks
    /// the prefix of a container.
    deep: bool,
    /// Number of containers the line stands in.
    depth: usize,
}

/// The open paragraph. It may take more than one prose region: a hard line
/// break, inline math and a change of the prefix end a region.
struct Paragraph {
    /// Number of regions before the prefix of the first line.
    mark: usize,
    /// First byte, which is not the start of a line behind a raw block.
    start: usize,
    /// First line.
    first: usize,
    /// Number of containers around the paragraph.
    depth: usize,
    /// Blanks in front of the first line beyond the text of its item.
    pad: usize,
    /// Number of containers in the prefix that later lines of the open region
    /// are written with.
    reach: usize,
    text: ProseBuf,
    span: Option<ByteSpan>,
    /// Terminator of the last line. It is not in `span`.
    term: Option<ByteSpan>,
}

impl Paragraph {
    /// Where a later line of the open region stands in the output.
    fn place(&self) -> Place {
        if self.reach < self.depth {
            Place::Lazy
        } else {
            Place::Paragraph
        }
    }

    /// Whether `line`, the second one, sets the indentation for the later
    /// lines of a footnote.
    fn hangs(&self, input: &str, line: &Line<'_>) -> bool {
        self.span.is_some_and(|span| {
            let prefix = &input[self.start..span.start];
            footnote_hang(prefix, &input[span.start..line.end]).is_some()
        })
    }

    fn push(&mut self, text: &str, span: ByteSpan, deep: bool) {
        let place = self.place();
        if (deep || place == Place::Lazy) && !self.text.is_empty() && ends_paragraph(text, place) {
            // At the start of a line this text would open a block.
            self.text.push(' ');
        } else {
            join_prose_gap(&mut self.text);
        }
        self.text.push_str(text);
        match &mut self.span {
            Some(covered) => covered.end = span.end,
            None => self.span = Some(span),
        }
        self.term = None;
    }

    /// Ends the open region. With `apart`, and always inside a container, the
    /// line break behind the text gets a region of its own.
    fn flush(&mut self, input: &str, apart: bool, regions: &mut Vec<SpannedRegion>) {
        let term = self.term.take().filter(|term| !term.is_empty());
        let apart = apart || self.depth > 0;
        if !apart && let (Some(term), Some(span)) = (term, &mut self.span) {
            span.end = term.end;
        }
        flush_prose_spanned(&mut self.text, &mut self.span, regions);
        if apart && let Some(term) = term {
            regions.push(SpannedRegion::structure(input, term));
        }
    }

    /// Ends the open region in front of a row that stays as it is. Reflow
    /// keeps math that starts with a blank on the line of the text before it,
    /// so the line break above an indented row gets a region of its own.
    fn flush_before(&mut self, input: &str, row: &str, regions: &mut Vec<SpannedRegion>) {
        let math = row.trim_start_matches(BLANKS).starts_with('\\');
        self.flush(input, math && row.starts_with(BLANKS), regions);
    }

    /// Takes a line. A hard line break ends the region and stays as it is.
    fn append(
        &mut self,
        input: &str,
        line: &Line<'_>,
        piece: Piece,
        regions: &mut Vec<SpannedRegion>,
    ) {
        let Piece {
            lead,
            mut from,
            deep,
            depth,
        } = piece;
        let source = &input[from..line.content_span().end];
        let hard = hard_break_at(source);
        let end = from + hard.unwrap_or(source.len());
        // A space in front of a `\` break is text. Two spaces that are
        // themselves the break stay out of the prose.
        let mut text = input[from..end].trim_start_matches(BLANKS);
        if hard.is_none_or(|at| !source[at..].starts_with('\\')) {
            text = text.trim_end_matches(BLANKS);
        }
        if text.is_empty() {
            self.flush(input, true, regions);
            if lead < line.end {
                regions.push(SpannedRegion::structure(
                    input,
                    ByteSpan::new(lead, line.end),
                ));
            }
            return;
        }
        if self.text.is_empty() {
            self.reach = depth;
            let part = &input[from..end];
            let blanks = part.len() - part.trim_start_matches(BLANKS).len();
            if deep && ends_paragraph(text, self.place()) {
                // Without its indentation this text would open a block.
                from += blanks;
            } else if depth == self.depth {
                from += blanks.min(self.pad);
            }
            if lead < from {
                regions.push(SpannedRegion::structure(input, ByteSpan::new(lead, from)));
            }
        }
        self.push(text, ByteSpan::new(from, end), deep);
        if hard.is_some() {
            self.flush(input, false, regions);
            regions.push(SpannedRegion::structure(
                input,
                ByteSpan::new(end, line.end),
            ));
        } else {
            self.term = Some(line.terminator_span());
        }
    }
}

/// Rows up to a blank one, and those among them whose HTML tag has its
/// counterpart there.
struct ClosedTags {
    rows: Range<usize>,
    closed: HashSet<usize>,
}

/// A block that holds no other blocks, with what its first line told.
enum Leaf {
    /// Rows to keep, up to and with this one.
    Rows(usize),
    /// Such rows that are text of a paragraph for a renderer.
    KeptText(usize),
    /// Rows of text whose line breaks stay, up to and with this one.
    TextRows(usize),
    IndentedCode,
    /// Length of the opening fence.
    Fence(usize),
    Math(DisplayMathKind),
    Html(HtmlBlock),
    Environment(EnvAt),
}

/// A line behind the containers that start on it.
struct Entered<'a> {
    view: View<'a>,
    /// First byte of the text, if the line is a paragraph.
    base: usize,
    prefix: Prefix,
    /// Number of containers in the prefix of its later lines.
    reach: usize,
}

#[cfg(test)]
thread_local! {
    static MD_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bytes the Markdown parser looked at since the last take.
///
/// A line is counted when it is read, and a search below a line counts
/// the rows it visits. Test builds only, so repeating that search shows
/// up as more than twice the work for twice the input.
fn note_md_bytes(n: usize) {
    #[cfg(test)]
    MD_BYTES.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
    #[cfg(not(test))]
    {
        let _ = n;
    }
}

#[cfg(test)]
fn take_md_bytes() -> u64 {
    MD_BYTES.with(|cell| cell.replace(0))
}

/// Block structure of a document, read line by line with a stack of open
/// containers (CommonMark, appendix "A parsing strategy").
struct Blocks<'a> {
    input: &'a str,
    lines: &'a [Line<'a>],
    regions: Vec<SpannedRegion>,
    /// Open containers, the outermost first.
    open: Vec<Container>,
    para: Option<Paragraph>,
    /// Number of containers around the paragraph that ended last, until
    /// another block starts. A definition may still follow it.
    above: Option<usize>,
    /// Byte of the current line where a paragraph starts behind a raw block.
    tail: Option<usize>,
    /// The rows above are kept as they are, but are text of a paragraph for a
    /// renderer. What cannot end a paragraph does not start below them.
    kept_text: bool,
    pragma_off: bool,
    // Look-aheads that found nothing, by number of containers: the first line
    // from which the same search has to run again. Without them a long
    // paragraph is searched to its end for every one of its lines.
    no_title: HashMap<usize, usize>,
    no_underline: HashMap<usize, usize>,
    no_bracket: HashMap<usize, usize>,
    /// Keyed by containers and "opened with tildes". Holds the length of the
    /// shortest fence that was looked for, too.
    no_fence: HashMap<(usize, bool), (usize, usize)>,
    tags: HashMap<usize, ClosedTags>,
}

impl FormatParser for MarkdownParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let lines = iter_lines(input);
        Blocks::new(input, &lines).parse()
    }
}

impl<'a> Blocks<'a> {
    fn new(input: &'a str, lines: &'a [Line<'a>]) -> Self {
        Self {
            input,
            lines,
            regions: Vec::new(),
            open: Vec::new(),
            para: None,
            above: None,
            tail: None,
            kept_text: false,
            pragma_off: false,
            no_title: HashMap::new(),
            no_underline: HashMap::new(),
            no_bracket: HashMap::new(),
            no_fence: HashMap::new(),
            tags: HashMap::new(),
        }
    }

    fn parse(mut self) -> Vec<SpannedRegion> {
        let mut i = front_matter_end(self.lines).map_or(0, |end| end + 1);
        self.keep_rows(0..i);
        while i < self.lines.len() {
            i = match self.tail.take() {
                Some(from) => self.paragraph(i, from, from, self.open.len()),
                None => self.read(i),
            };
        }
        self.close_paragraph();
        self.regions
    }

    fn structure(&mut self, start: usize, end: usize) {
        let span = ByteSpan::new(start, end);
        self.regions
            .push(SpannedRegion::structure(self.input, span));
    }

    /// Keeps every row as it is, one region per row.
    fn keep_rows(&mut self, rows: Range<usize>) {
        for line in &self.lines[rows] {
            self.structure(line.start, line.end);
        }
    }

    /// Follows line `i` into the first `depth` open containers. Returns how
    /// many of them it stands in and what is left of it there.
    fn descend(&self, i: usize, depth: usize) -> (usize, View<'a>) {
        let mut view = View::of(&self.lines[i]);
        for (n, container) in self.open[..depth].iter().enumerate() {
            match container.rest(view) {
                Some(rest) => view = rest,
                None => return (n, view),
            }
        }
        (depth, view)
    }

    /// Line `i` inside the first `depth` containers. `None` past the last
    /// line and for a line that left one of them.
    fn inner(&self, i: usize, depth: usize) -> Option<View<'a>> {
        if i >= self.lines.len() {
            return None;
        }
        let (matched, view) = self.descend(i, depth);
        (matched == depth).then_some(view)
    }

    /// Line `i` when it goes on with a paragraph inside the first `depth`
    /// containers, with or without their prefix.
    fn text_row(&self, i: usize, depth: usize) -> Option<View<'a>> {
        if i >= self.lines.len() {
            return None;
        }
        let (matched, view) = self.descend(i, depth);
        let is_text = if view.is_blank() {
            false
        } else if matched < depth {
            is_lazy_text(view)
        } else {
            view.indent() >= 4
                || !(is_setext_underline(view.leaf())
                    || container_at(view, Place::Paragraph, false).is_some()
                    || interrupts(view.leaf()))
        };
        is_text.then_some(view)
    }

    /// Text of line `i` from byte `from` of the input.
    fn rest_of(&self, i: usize, from: usize) -> &'a str {
        &self.input[from..self.lines[i].content_span().end]
    }

    fn close(&mut self, mut para: Paragraph) {
        para.flush(self.input, false, &mut self.regions);
        self.above = Some(self.open.len());
    }

    fn close_paragraph(&mut self) {
        if let Some(para) = self.para.take() {
            self.close(para);
        }
    }

    /// Closes all but the first `depth` containers, after a blank line also
    /// an item that has nothing but its marker.
    fn leave(&mut self, depth: usize, blank: bool) {
        self.open.truncate(depth);
        if blank && matches!(self.open.last(), Some(Container::Item { empty: true, .. })) {
            self.open.pop();
        }
    }

    /// Whether a line inside `depth` containers keeps its own prefix, although
    /// it goes on with a paragraph whose later lines are written inside
    /// `reach` of them. That is a line with other `>` in front of it, and a
    /// line at the margin below the indented lines of a footnote.
    fn stays_apart(&self, depth: usize, reach: usize) -> bool {
        if depth == reach {
            return false;
        }
        let low = depth.min(reach);
        match self.open.get(low) {
            Some(Container::Quote) => self.open[..low].contains(&Container::Quote),
            Some(Container::Item {
                kind: ItemKind::Footnote,
                ..
            }) => depth < reach,
            _ => false,
        }
    }

    /// Whether a renderer without definition lists sees a line inside the first
    /// `depth` containers in all of them.
    fn only_definitions(&self, depth: usize) -> bool {
        self.open[depth..].iter().all(|container| {
            matches!(
                container,
                Container::Item {
                    kind: ItemKind::Definition,
                    ..
                }
            )
        })
    }

    /// Reads line `i` and returns the next line to read.
    fn read(&mut self, i: usize) -> usize {
        let line = self.lines[i];
        note_md_bytes(line.text.len());
        let pragma = super::check_pragma(line.text);
        if let Some(on) = pragma {
            self.pragma_off = !on;
        }
        if pragma.is_some() || self.pragma_off {
            self.keep_line(i);
            return i + 1;
        }
        let (depth, view) = self.descend(i, self.open.len());
        let below_kept_text = std::mem::take(&mut self.kept_text);
        if view.is_blank() {
            self.blank_line(i, depth);
            return i + 1;
        }
        let matched = depth == self.open.len();
        let place = if matched || self.only_definitions(depth) {
            Place::Paragraph
        } else {
            Place::Lazy
        };
        let after_definition = matches!(
            self.open.get(depth),
            Some(Container::Item {
                kind: ItemKind::Definition,
                ..
            })
        );
        let mut defines = after_definition || self.above == Some(depth);
        let mut stands = Place::Start;
        if below_kept_text {
            if matched && view.indent() < 4 && is_setext_underline(view.leaf()) {
                self.keep_rows(i..i + 1);
                return i + 1;
            }
            if view.indent() >= 4 {
                self.leave(depth, false);
                let next = self.indented_code(i);
                self.kept_text = !self.lines[i..next]
                    .iter()
                    .any(|row| row.text.trim().is_empty());
                return next;
            }
            // The title of a callout ends with its line.
            let titled = behind_quote_markers(self.lines[i - 1].text).is_some_and(is_callout_title);
            if !matched
                && !titled
                && is_lazy_text(view)
                && self.leaf_at(i, view, depth, Place::Kept).is_none()
            {
                return self.paragraph(i, self.lines[i].start, view.base, depth);
            }
            if place == Place::Paragraph {
                stands = Place::Kept;
            }
        }
        if let Some(mut para) = self.para.take() {
            if matched && view.indent() < 4 && is_setext_underline(view.leaf()) {
                self.title_rows(&para, i);
                self.keep_rows(i..i + 1);
                return i + 1;
            }
            let marker = container_at(view, place, matched || after_definition);
            let block = marker.is_none() && self.leaf_at(i, view, depth, place).is_some();
            if block {
                stands = place;
            }
            if marker.is_none() && !matched && container_at(view, Place::Lazy, false).is_some() {
                // A list for a renderer with definition lists, text for others.
                para.flush_before(self.input, line.text, &mut self.regions);
                self.close(para);
                self.keep_rows(i..i + 1);
                self.kept_text = true;
                return i + 1;
            }
            if marker.is_none()
                && !block
                && !(after_definition && view.indent() < 4 && self.title_ahead(i, depth))
            {
                if let Some(end) = self.indented_fence(i, view, depth) {
                    self.close(para);
                    self.above = None;
                    self.push_fence(i, view, end, true);
                    return end + 1;
                }
                if i == para.first + 1 && para.hangs(self.input, &line) {
                    para.reach = para.depth;
                }
                if self.stays_apart(depth, para.reach) {
                    para.flush(self.input, true, &mut self.regions);
                }
                let piece = Piece {
                    lead: line.start,
                    from: view.base,
                    deep: !matched || view.indent() >= 4,
                    depth,
                };
                return self.add_line(para, i, piece);
            }
            let title = matched
                && matches!(
                    marker,
                    Some((
                        Container::Item {
                            kind: ItemKind::Definition,
                            ..
                        },
                        _
                    ))
                );
            if title {
                self.title_rows(&para, i);
                defines = true;
            } else {
                para.flush_before(self.input, line.text, &mut self.regions);
                self.close(para);
            }
        }
        self.leave(depth, false);
        if let Some((
            Container::Item {
                kind: ItemKind::Definition,
                ..
            },
            _,
        )) = container_at(view, stands, defines)
            && let Some(end) = self.underline_below(i, depth)
        {
            self.keep_rows(i..end + 1);
            self.above = None;
            return end + 1;
        }
        self.start(i, view, stands, defines)
    }

    /// Keeps a line with a pragma or in a region that is switched off. Its
    /// containers still count for the lines after it.
    fn keep_line(&mut self, i: usize) {
        self.close_paragraph();
        let (depth, view) = self.descend(i, self.open.len());
        let blank = view.is_blank();
        self.leave(depth, blank);
        if !blank {
            self.enter(view, Place::Start, false);
        }
        self.above = None;
        self.keep_rows(i..i + 1);
    }

    fn blank_line(&mut self, i: usize, depth: usize) {
        self.close_paragraph();
        self.leave(depth, true);
        let line = self.lines[i];
        // A bare `>` is a paragraph break inside the quote.
        self.regions.push(if line.text.contains('>') {
            SpannedRegion::structure(self.input, line.span())
        } else {
            SpannedRegion::blank(self.input, line.span())
        });
    }

    /// The paragraph turned out to be the title above row `end`, whose lines
    /// stay as they are.
    fn title_rows(&mut self, para: &Paragraph, end: usize) {
        self.regions.truncate(para.mark);
        self.structure(para.start, self.lines[para.first].end);
        self.keep_rows(para.first + 1..end);
    }

    /// Opens the containers that start in `view`. `None` when they nest too
    /// deep.
    fn enter(
        &mut self,
        mut view: View<'a>,
        mut place: Place,
        mut defines: bool,
    ) -> Option<Entered<'a>> {
        if let Some(Container::Item { empty, .. }) = self.open.last_mut() {
            *empty = false;
        }
        let mut base = view.base;
        let mut prefix = Prefix::Open;
        let mut reach = self.open.len();
        while let Some((container, rest)) = container_at(view, place, defines) {
            if self.open.len() == MAX_CONTAINERS {
                return None;
            }
            // The second marker of `- 2. text` counts as text of the outer
            // item (GitHub #184). Its own item still takes later lines.
            let taken = match container {
                Container::Quote => prefix != Prefix::Closed,
                Container::Item { .. } => prefix == Prefix::Open,
            };
            prefix = match container {
                _ if !taken => Prefix::Closed,
                Container::Quote => Prefix::Open,
                Container::Item {
                    kind: ItemKind::Footnote,
                    ..
                } => Prefix::Closed,
                Container::Item { .. } => Prefix::Item,
            };
            if taken {
                base = rest.base;
            }
            self.open.push(container);
            if prefix != Prefix::Closed {
                reach = self.open.len();
            }
            place = Place::Start;
            defines = false;
            view = rest;
        }
        Some(Entered {
            view,
            base,
            prefix,
            reach,
        })
    }

    /// Starts the blocks in `view`, the part of line `i` behind the prefix of
    /// the containers it stands in. `place` tells what is above it.
    fn start(&mut self, i: usize, view: View<'a>, place: Place, defines: bool) -> usize {
        self.above = None;
        let outside = self.open.len();
        let Some(entered) = self.enter(view, place, defines) else {
            self.keep_rows(i..i + 1);
            return i + 1;
        };
        let view = entered.view;
        if view.leaf().is_empty() {
            self.empty_container(i, entered.prefix);
            return i + 1;
        }
        let quoted = self.open.last() == Some(&Container::Quote);
        if quoted && is_gfm_alert_marker(view.text) {
            self.keep_rows(i..i + 1);
            self.kept_text = true;
            return i + 1;
        }
        let place = if self.open.len() > outside {
            Place::Start
        } else {
            place
        };
        if let Some(leaf) = self.leaf_at(i, view, self.open.len(), place) {
            // Below text a complete tag is part of it.
            let tag = place != Place::Start && matches!(leaf, Leaf::Html(HtmlBlock::Type7));
            let next = self.leaf_block(i, view, leaf);
            self.kept_text |= tag;
            return next;
        }
        let next = self.paragraph(i, self.lines[i].start, entered.base, entered.reach);
        if quoted && is_callout_title(view.text) {
            self.close_paragraph();
            self.kept_text = true;
        }
        next
    }

    /// Keeps a line that holds nothing but markers. The blank behind a list
    /// marker stays with it, as in front of text.
    fn empty_container(&mut self, i: usize, prefix: Prefix) {
        let line = self.lines[i];
        // A lone `:` is text for a renderer without definition lists.
        self.kept_text = line.text.trim_end().ends_with([':', '~']);
        if prefix != Prefix::Item || line.text.contains('>') {
            self.structure(line.start, line.end);
            return;
        }
        let marker = line.text.trim_end_matches(BLANKS).len();
        let blanks = line.text.len() - marker;
        let at = line.start + marker + if blanks > 2 { 1 } else { blanks };
        self.structure(line.start, at);
        if at < line.end {
            self.structure(at, line.end);
        }
    }

    /// Starts a paragraph in line `i`: its prefix from `start`, its text from
    /// `base`.
    fn paragraph(&mut self, i: usize, start: usize, mut base: usize, reach: usize) -> usize {
        self.above = None;
        let text = self.rest_of(i, base);
        let words = text.trim_start_matches(BLANKS);
        let mut pad = 0;
        if matches!(self.open.last(), Some(Container::Item { .. })) {
            // Some renderers want four columns in front of every paragraph of
            // an item, so the author's indentation stays.
            pad = text.len() - words.len();
            base += pad;
        }
        let para = Paragraph {
            mark: self.regions.len(),
            start,
            first: i,
            depth: self.open.len(),
            pad,
            reach,
            text: ProseBuf::default(),
            span: None,
            term: None,
        };
        if start < base {
            self.structure(start, base);
        }
        let piece = Piece {
            lead: base,
            from: base,
            deep: false,
            depth: reach,
        };
        self.add_line(para, i, piece)
    }

    /// Adds a line to `para`, which stays open unless a raw block starts in
    /// the line. Only a paragraph at document level is searched for one.
    fn add_line(&mut self, mut para: Paragraph, i: usize, piece: Piece) -> usize {
        if self.open.is_empty() {
            let text = self.rest_of(i, piece.from);
            if let Some(hit) = first_kept_begin(text) {
                return self.environment(para, i, piece, hit);
            }
            if display_bracket_open_at(text).is_some() {
                return self.midline_math(para, i, piece);
            }
        }
        para.append(self.input, &self.lines[i], piece, &mut self.regions);
        self.para = Some(para);
        i + 1
    }

    /// Keeps line `i` from `start` to `end`, where a raw block ends. At
    /// document level the text behind it starts a paragraph.
    fn end_raw(&mut self, i: usize, start: usize, end: usize) -> usize {
        let rest = self.rest_of(i, end);
        let tail = rest.trim_start_matches(BLANKS);
        if self.open.is_empty() && !self.pragma_off && !tail.trim().is_empty() {
            let from = end + rest.len() - tail.len();
            self.structure(start, from);
            self.tail = Some(from);
            return i;
        }
        self.structure(start, self.lines[i].end);
        self.kept_text = true;
        i + 1
    }

    /// A LaTeX environment that opens inside a line of `para`.
    fn environment(&mut self, mut para: Paragraph, i: usize, piece: Piece, hit: EnvAt) -> usize {
        let line = self.lines[i];
        let text = self.rest_of(i, piece.from);
        let raw = latex::is_builtin_code_env(&hit.name);
        let closed = latex::matching_env_end(text, hit.end, &hit.name, 1, raw);
        let before = &text[..hit.start];
        if before.is_empty() || before.ends_with(BLANKS) {
            let words = before.trim_matches(BLANKS);
            // Blanks alone in front of it belong to the environment.
            let start = piece.from + if words.is_empty() { 0 } else { hit.start };
            if !words.is_empty() {
                para.push(words, ByteSpan::new(piece.from, start), piece.deep);
            }
            para.flush_before(self.input, text, &mut self.regions);
            self.close(para);
            self.above = None;
            if let Some(end) = closed {
                return self.end_raw(i, start, piece.from + end);
            }
            self.structure(start, line.end);
        } else if closed.is_some() {
            // `word\begin{x}…\end{x}` has no blank to break at.
            self.close(para);
            self.above = None;
            self.structure(piece.from, line.end);
            self.kept_text = true;
            return i + 1;
        } else {
            para.append(self.input, &line, piece, &mut self.regions);
            self.close(para);
            self.above = None;
        }
        self.raw_rows(i + 1, env_end(hit.name, raw))
    }

    /// Display math `\[ … \]` inside a line of `para`. A sentence that ends
    /// in front of it keeps its break, other blanks stay with the math. An
    /// unclosed `\[` is text.
    fn midline_math(&mut self, mut para: Paragraph, i: usize, piece: Piece) -> usize {
        let line = self.lines[i];
        let Piece {
            lead,
            from,
            mut deep,
            depth,
        } = piece;
        let text = self.rest_of(i, from);
        let mut at = 0;
        while let Some(rel) = display_bracket_open_at(&text[at..]) {
            let open = at + rel;
            let close = display_bracket_close_end(&text[open..]).map(|end| open + end);
            if close.is_none() && !self.bracket_closes(i, 0) {
                break;
            }
            let before = &text[at..open];
            let start = if ends_sentence_punct(before) {
                open
            } else {
                at + before.trim_end_matches(BLANKS).len()
            };
            let words = before.trim_matches(BLANKS);
            if !words.is_empty() {
                para.push(words, ByteSpan::new(from + at, from + start), deep);
            }
            deep = false;
            para.flush_before(self.input, &text[at..], &mut self.regions);
            let Some(close) = close else {
                self.structure(from + start, line.end);
                self.above = None;
                return self.raw_rows(i + 1, display_bracket_close_end);
            };
            let behind = &text[close..];
            let next = text.len() - behind.trim_start_matches(BLANKS).len();
            if text[next..].trim().is_empty() {
                self.structure(from + start, line.end);
                self.para = Some(para);
                return i + 1;
            }
            self.structure(from + start, from + next);
            at = next;
        }
        let piece = Piece {
            lead: if at == 0 { lead } else { from + at },
            from: from + at,
            deep,
            depth,
        };
        para.append(self.input, &line, piece, &mut self.regions);
        self.para = Some(para);
        i + 1
    }

    /// The block that starts in `view`, if it is not a paragraph. Below an
    /// open paragraph only the blocks that may end it count.
    fn leaf_at(&mut self, i: usize, view: View<'a>, depth: usize, place: Place) -> Option<Leaf> {
        let start = matches!(place, Place::Start | Place::Kept);
        if view.indent() >= 4 {
            return start.then_some(Leaf::IndentedCode);
        }
        let leaf = view.leaf();
        if let Some(len) = md_fence_marker_len(leaf) {
            return Some(Leaf::Fence(len));
        }
        if HEADING_RE.is_match(leaf) || is_thematic_break(leaf) {
            return Some(Leaf::Rows(i));
        }
        if is_pandoc_div_fence(leaf) {
            return Some(Leaf::KeptText(i));
        }
        if let Some(kind) = display_math_open(leaf)
            && self.math_opens(i, leaf, kind, depth)
        {
            return Some(Leaf::Math(kind));
        }
        // At document level `add_line` finds an environment anywhere in the line.
        if (depth > 0 || place == Place::Lazy)
            && leaf.starts_with('\\')
            && let Some(hit) = first_kept_begin(leaf).filter(|hit| hit.start == 0)
        {
            return Some(Leaf::Environment(hit));
        }
        if start && let Some(end) = self.link_definition_end(i, leaf, depth) {
            return Some(Leaf::KeptText(end));
        }
        // The header may be the last line of a paragraph, but not a line that
        // lacks the prefix of a container.
        if (place != Place::Lazy || leaf.starts_with('|'))
            && let Some(end) = self.table_end(i, leaf, depth)
        {
            // `---|---` below text is a table for some renderers and text for
            // others.
            let text = !start && !leaf.starts_with('|') && !self.lines[i + 1].text.contains(':');
            return Some(if text {
                Leaf::TextRows(self.last_piped_row(i + 1, end))
            } else {
                Leaf::Rows(end)
            });
        }
        if TABLE_ROW_RE.is_match(leaf) || is_pandoc_line_block(leaf) {
            return Some(Leaf::KeptText(i));
        }
        let kind = html_block_kind(leaf)?;
        // An inline tag that opens a line and is closed further down is meant
        // as a block, although it does not end the paragraph for a renderer.
        // Below a container, GitHub lets any complete tag end the paragraph.
        (place != Place::Paragraph || kind.can_interrupt() || self.tag_closed(i, depth))
            .then_some(Leaf::Html(kind))
    }

    /// Whether display math starts here. Inside a container a closed pair
    /// with text behind it is text.
    fn math_opens(&mut self, i: usize, leaf: &str, kind: DisplayMathKind, depth: usize) -> bool {
        match display_math_end(leaf, kind) {
            Some(end) => depth == 0 || leaf[end..].trim().is_empty(),
            None => kind == DisplayMathKind::Dollars || self.bracket_closes(i, depth),
        }
    }

    fn leaf_block(&mut self, i: usize, view: View<'a>, leaf: Leaf) -> usize {
        match leaf {
            Leaf::Rows(end) => {
                self.keep_rows(i..end + 1);
                end + 1
            }
            Leaf::KeptText(end) => {
                self.keep_rows(i..end + 1);
                self.kept_text = true;
                end + 1
            }
            Leaf::TextRows(end) => {
                let span = ByteSpan::new(self.lines[i].start, self.lines[end].end);
                let text = self.input[span.start..span.end].to_string();
                self.regions.push(SpannedRegion {
                    line_preserving: true,
                    ..SpannedRegion::prose(text, span)
                });
                end + 1
            }
            Leaf::IndentedCode => self.indented_code(i),
            Leaf::Fence(len) => self.fence(i, view, len),
            Leaf::Math(kind) => self.math(i, view, kind),
            Leaf::Html(kind) => self.html(i, view, kind),
            Leaf::Environment(hit) => {
                let raw = latex::is_builtin_code_env(&hit.name);
                let closed = latex::matching_env_end(view.leaf(), hit.end, &hit.name, 1, raw);
                self.keep_rows(i..i + 1);
                match closed {
                    Some(_) => {
                        self.kept_text = true;
                        i + 1
                    }
                    None => self.raw_rows(i + 1, env_end(hit.name, raw)),
                }
            }
        }
    }

    fn math(&mut self, i: usize, view: View<'a>, kind: DisplayMathKind) -> usize {
        let line = self.lines[i];
        let leaf = view.leaf();
        if let Some(end) = display_math_end(leaf, kind) {
            let leaf_start = line.content_span().end - leaf.len();
            return self.end_raw(i, line.start, leaf_start + end);
        }
        self.keep_rows(i..i + 1);
        match kind {
            DisplayMathKind::Dollars => {
                self.raw_rows(i + 1, |text: &str| nth_dollar_pair_end(text, 1))
            }
            DisplayMathKind::Bracket => self.raw_rows(i + 1, display_bracket_close_end),
        }
    }

    /// Whether row `i` of a raw block is blank, or `None` when the block ended
    /// above it. Up to its first blank line the block is a paragraph for a
    /// renderer, so its rows may lack the container prefix.
    fn raw_row(&self, i: usize, depth: usize, lazy: bool) -> Option<bool> {
        if i >= self.lines.len() {
            return None;
        }
        let (matched, view) = self.descend(i, depth);
        let blank = view.is_blank();
        (matched == depth || (lazy && !blank && is_lazy_text(view))).then_some(blank)
    }

    /// Keeps rows up to the one in which `close` finds the end of the block,
    /// or to the end of the container.
    fn raw_rows(&mut self, first: usize, mut close: impl FnMut(&str) -> Option<usize>) -> usize {
        let depth = self.open.len();
        let mut lazy = true;
        let mut i = first;
        while let Some(blank) = self.raw_row(i, depth, lazy) {
            lazy &= !blank;
            let line = self.lines[i];
            if let Some(on) = super::check_pragma(line.text) {
                self.pragma_off = !on;
            }
            if let Some(end) = close(line.text) {
                return self.end_raw(i, line.start, line.start + end);
            }
            self.keep_rows(i..i + 1);
            i += 1;
        }
        self.kept_text = lazy;
        i
    }

    /// Whether a `\]` follows below line `i` before a blank line.
    fn bracket_closes(&mut self, i: usize, depth: usize) -> bool {
        if self.no_bracket.get(&depth).is_some_and(|&end| i < end) {
            return false;
        }
        let mut end = i + 1;
        while self.raw_row(end, depth, true) == Some(false) {
            note_md_bytes(self.lines[end].text.len());
            if display_bracket_close_end(self.lines[end].text).is_some() {
                return true;
            }
            end += 1;
        }
        self.no_bracket.insert(depth, end);
        false
    }

    /// A fenced code block. It ends with its fence, its container or the file.
    fn fence(&mut self, i: usize, view: View<'a>, len: usize) -> usize {
        let depth = self.open.len();
        let fence = &view.leaf()[..len];
        let mut end = i + 1;
        while let Some(row) = self.inner(end, depth) {
            note_md_bytes(row.leaf().len());
            if row.indent() < 4 && closes_fence(row.leaf(), fence) {
                self.push_fence(i, view, end, true);
                return end + 1;
            }
            end += 1;
        }
        self.push_fence(i, view, end, false);
        end
    }

    /// Emits the fenced block that starts in line `i`. `end` is the line of
    /// the closing fence, or the first line behind an unclosed block.
    fn push_fence(&mut self, i: usize, view: View<'a>, end: usize, closed: bool) {
        let header = self.lines[i].span();
        let body = ByteSpan::new(header.end, self.lines[end - 1].end);
        let footer = if closed {
            self.lines[end].span()
        } else {
            ByteSpan::new(body.end, body.end)
        };
        let lang = FENCED_LANG_RE
            .captures(view.leaf())
            .map(|caps| caps[1].to_string());
        self.regions
            .push(SpannedRegion::code(self.input, lang, header, body, footer));
    }

    /// The closing fence of a fenced block that is indented like code below a
    /// paragraph. Renderers take it for text, its author did not.
    fn indented_fence(&mut self, i: usize, view: View<'a>, depth: usize) -> Option<usize> {
        if view.indent() < 4 {
            return None;
        }
        let leaf = view.leaf();
        let len = md_fence_marker_len(leaf)?;
        let fence = &leaf[..len];
        let key = (depth, fence.starts_with('~'));
        if let Some(&(shortest, end)) = self.no_fence.get(&key)
            && len >= shortest
            && i < end
        {
            return None;
        }
        let mut end = i + 1;
        let mut after_blank = false;
        while let Some(row) = self.inner(end, depth) {
            note_md_bytes(row.leaf().len());
            if row.is_blank() {
                after_blank = true;
            } else if row.indent() >= 4 {
                if closes_fence(row.leaf(), fence) {
                    return Some(end);
                }
            } else if after_blank || self.text_row(end, depth).is_none() {
                break;
            }
            end += 1;
        }
        self.no_fence.insert(key, (len, end));
        None
    }

    /// An indented code block. At document level its region holds the blank
    /// line behind it, too.
    fn indented_code(&mut self, i: usize) -> usize {
        let depth = self.open.len();
        let mut last = i;
        let mut row = i + 1;
        while let Some(view) = self.inner(row, depth) {
            if !view.is_blank() {
                if view.indent() < 4 {
                    break;
                }
                last = row;
            }
            row += 1;
        }
        let start = self.lines[i].start;
        let end = self.lines[last].end;
        let blank = self
            .lines
            .get(last + 1)
            .filter(|line| depth == 0 && line.text.trim().is_empty());
        let footer = blank.map_or(ByteSpan::new(end, end), |line| line.span());
        let next = last + 1 + usize::from(blank.is_some());
        self.regions.push(SpannedRegion::code(
            self.input,
            None,
            ByteSpan::new(start, start),
            ByteSpan::new(start, end),
            footer,
        ));
        next
    }

    fn html(&mut self, i: usize, view: View<'a>, kind: HtmlBlock) -> usize {
        let depth = self.open.len();
        let leaf = view.leaf();
        let void = kind == HtmlBlock::Type6 && type6_tag_name(leaf).is_some_and(is_html_void_type6);
        let mut done = void || html_block_line_ends(leaf, kind);
        let mut end = i;
        while !done
            && let Some(row) = self.inner(end + 1, depth)
            && !(kind.ends_at_blank() && row.is_blank())
        {
            end += 1;
            note_md_bytes(row.text.len());
            done = html_block_line_ends(row.text, kind);
        }
        if kind == HtmlBlock::Type1 {
            let header = self.lines[i].span();
            let footer = if end > i {
                self.lines[end].span()
            } else {
                ByteSpan::new(header.end, header.end)
            };
            let body = ByteSpan::new(header.end, footer.start);
            self.regions
                .push(SpannedRegion::code(self.input, None, header, body, footer));
        } else {
            self.structure(self.lines[i].start, self.lines[end].end);
        }
        end + 1
    }

    /// Whether the tag that opens line `i` has its counterpart before the
    /// next blank line.
    fn tag_closed(&mut self, i: usize, depth: usize) -> bool {
        if self
            .tags
            .get(&depth)
            .is_none_or(|tags| !tags.rows.contains(&i))
        {
            let tags = self.closed_tags(i, depth);
            self.tags.insert(depth, tags);
        }
        self.tags
            .get(&depth)
            .is_some_and(|tags| tags.closed.contains(&i))
    }

    fn closed_tags(&self, first: usize, depth: usize) -> ClosedTags {
        // For every name the rows of its open tags. Only the tag that opens a
        // row stands for the row, the others hold `None`.
        let mut opened: HashMap<String, Vec<Option<usize>>> = HashMap::new();
        let mut closed: HashSet<usize> = HashSet::new();
        let mut row = first;
        while let Some(view) = self.inner(row, depth)
            && !view.is_blank()
        {
            let leaf = view.leaf();
            note_md_bytes(leaf.len());
            let mut own = type7_start(leaf).then_some(row);
            for (name, kind) in html_tags(leaf) {
                let mine = own.take();
                match kind {
                    TagKind::Open => opened.entry(name).or_default().push(mine),
                    TagKind::Empty => closed.extend(mine),
                    TagKind::Close => {
                        closed.extend(mine);
                        closed.extend(opened.get_mut(&name).and_then(Vec::pop).flatten());
                    }
                }
            }
            row += 1;
        }
        ClosedTags {
            rows: first..row,
            closed,
        }
    }

    /// Last row of the GFM table whose header is `leaf` in line `i`. The table
    /// runs to a blank line or a block that ends a paragraph, so a row needs
    /// no pipe (GFM ex. 202).
    fn table_end(&self, i: usize, leaf: &str, depth: usize) -> Option<usize> {
        let delimiter = self.inner(i + 1, depth).filter(|row| row.indent() < 4)?;
        let cells = gfm_delimiter_cells(delimiter.leaf())?;
        if cells != gfm_table_cells(leaf).map_or(1, |header| header.len()) {
            return None;
        }
        let mut end = i + 1;
        while let Some(row) = self.inner(end + 1, depth)
            && !row.is_blank()
            && is_lazy_text(row)
        {
            end += 1;
        }
        Some(end)
    }

    /// The last of the rows `first..=end` that has a pipe, or `first`.
    fn last_piped_row(&self, first: usize, end: usize) -> usize {
        (first..=end)
            .rev()
            .find(|&row| has_unescaped_pipe(self.lines[row].text))
            .unwrap_or(first)
    }

    /// Last row of the link reference definition that starts with `leaf` in
    /// line `i` (CommonMark 4.7). The destination and the title may each
    /// stand on a line of their own, and a title may span lines.
    fn link_definition_end(&self, i: usize, leaf: &str, depth: usize) -> Option<usize> {
        let mut end = i;
        let mut rest = after_link_ref_colon(leaf)?.trim_start_matches(BLANKS);
        if rest.is_empty() {
            end += 1;
            rest = self.text_row(end, depth)?.leaf();
        }
        let behind = &rest[scan_md_link_dest(rest)?..];
        let title = behind.trim_start_matches(BLANKS);
        if !title.is_empty() {
            return if title.len() < behind.len() {
                self.link_title_end(end, title, depth)
            } else {
                None
            };
        }
        let title_end = self
            .text_row(end + 1, depth)
            .and_then(|row| self.link_title_end(end + 1, row.leaf(), depth));
        Some(title_end.unwrap_or(end))
    }

    /// Last row of the link title that starts with `text` in line `i`.
    fn link_title_end(&self, i: usize, text: &str, depth: usize) -> Option<usize> {
        let opener = *text.as_bytes().first()?;
        let closer = match opener {
            b'"' | b'\'' => opener,
            b'(' => b')',
            _ => return None,
        };
        let mut rest = &text[1..];
        let mut end = i;
        loop {
            let mut bytes = rest.bytes().enumerate();
            while let Some((at, b)) = bytes.next() {
                if b == b'\\' {
                    bytes.next();
                } else if b == closer {
                    let behind = rest[at + 1..].trim_matches(BLANKS);
                    return behind.is_empty().then_some(end);
                } else if b == opener {
                    return None;
                }
            }
            end += 1;
            rest = self.text_row(end, depth)?.text;
        }
    }

    /// The row that underlines the text which goes on in line `i`. A renderer
    /// without definition lists shows a heading then, also when a line of it
    /// starts with `:`.
    fn underline_below(&mut self, i: usize, depth: usize) -> Option<usize> {
        if self.no_underline.get(&depth).is_some_and(|&end| i < end) {
            return None;
        }
        let mut end = i + 1;
        loop {
            if let Some(line) = self.lines.get(end) {
                note_md_bytes(line.text.len());
            }
            if self
                .inner(end, depth)
                .is_some_and(|row| row.indent() < 4 && is_setext_underline(row.leaf()))
            {
                return Some(end);
            }
            if self.text_row(end, depth).is_none() {
                break;
            }
            end += 1;
        }
        self.no_underline.insert(depth, end);
        None
    }

    /// Below a definition, whether another one follows the text that goes on
    /// in line `i`. That text is the title of the other one then.
    fn title_ahead(&mut self, i: usize, depth: usize) -> bool {
        if self.no_title.get(&depth).is_some_and(|&end| i < end) {
            return false;
        }
        let mut end = i + 1;
        loop {
            if let Some(line) = self.lines.get(end) {
                note_md_bytes(line.text.len());
            }
            if self
                .inner(end, depth)
                .is_some_and(|row| definition_marker(row).is_some())
            {
                return true;
            }
            if self.text_row(end, depth).is_none() {
                break;
            }
            end += 1;
        }
        self.no_title.insert(depth, end);
        false
    }
}

/// `line` behind its quote markers, or `None` when it has none. Items around
/// a quote leave blanks in front of the markers and between them.
pub(crate) fn behind_quote_markers(line: &str) -> Option<&str> {
    let text = line.trim_start_matches([' ', '\t', '>']);
    line[..line.len() - text.len()]
        .contains('>')
        .then_some(text)
}

/// Whether a quote starts behind the item markers in front of `line`.
pub(crate) fn item_opens_quote(line: &str) -> bool {
    let mut text = line.trim_start_matches(BLANKS);
    while let Some(len) = item_marker_len(text) {
        text = text[len..].trim_start_matches(BLANKS);
    }
    text.starts_with('>')
}

/// Length of a list or definition marker at the start of `text` with a blank
/// behind it.
fn item_marker_len(text: &str) -> Option<usize> {
    let len = LIST_MARKER_RE
        .find(text)
        .map(|found| found.end())
        .or_else(|| text.starts_with([':', '~']).then_some(1))?;
    text[len..].starts_with(BLANKS).then_some(len)
}

/// What a later line of a paragraph starts with, given what stands in front
/// of its first line. `None` when `prefix` holds anything but the markers of
/// containers.
///
/// Quote markers and indentation repeat as they are. A list or definition
/// marker turns into blanks of its width, so `> - ` gives `>   `. The marker
/// of a footnote gives nothing: its later lines may stand at the margin.
pub(crate) fn continuation_prefix(prefix: &str) -> Option<String> {
    if prefix.contains('\n') {
        return None;
    }
    let mut out = String::with_capacity(prefix.len());
    let mut col = 0;
    let mut behind_marker = false;
    let mut rest = prefix;
    while let Some(&byte) = rest.as_bytes().first() {
        if let Some(width) = blank_width(byte, col) {
            if behind_marker {
                // Written as spaces, a tab keeps its width in any column.
                out.push_str(&" ".repeat(width));
            } else {
                out.push(char::from(byte));
            }
            col += width;
            rest = &rest[1..];
        } else if byte == b'>' {
            out.push('>');
            col += 1;
            behind_marker = false;
            rest = &rest[1..];
        } else if let Some(len) = item_marker_len(rest) {
            if prefix[..prefix.len() - rest.len()].ends_with('>') {
                // The quote marker takes one blank for itself.
                out.push(' ');
            }
            out.push_str(&" ".repeat(len));
            col += len;
            behind_marker = true;
            rest = &rest[len..];
        } else {
            let ends = rest == ":"
                || rest.trim().is_empty()
                || md_footnote_definition_marker_len(rest) == Some(rest.len());
            return ends.then_some(out);
        }
    }
    Some(out)
}

/// Prefix for the later lines of a footnote whose second line has the four
/// columns that keep it in the footnote. `prefix` stands in front of the
/// first line of `paragraph`.
pub(crate) fn footnote_hang(prefix: &str, paragraph: &str) -> Option<String> {
    let (quote, marker) = prefix.split_at(prefix.rfind("[^")?);
    if md_footnote_definition_marker_len(marker) != Some(marker.len()) {
        return None;
    }
    let (_, later) = paragraph.split_once('\n')?;
    let line = later.lines().next()?;
    let (columns, bytes) = View::alone(line.strip_prefix(quote)?).blanks();
    (columns >= 4).then(|| line[..quote.len() + bytes].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Region;

    fn list(hang: usize) -> Container {
        Container::Item {
            kind: ItemKind::List,
            hang,
            empty: false,
        }
    }

    fn blocks_in<'a>(doc: &'a str, lines: &'a [Line<'a>], open: &[Container]) -> Blocks<'a> {
        let mut blocks = Blocks::new(doc, lines);
        blocks.open = open.to_vec();
        blocks
    }

    /// Whether all of `rows` stay as they are, like those of a heading.
    fn kept(rows: &str) -> bool {
        MarkdownParser
            .parse(rows)
            .iter()
            .all(|r| matches!(r, Region::Structure(_)))
    }

    /// A document, the number of quotes around it, and whether a definition
    /// follows the text of its first line.
    const TITLES: &[(&str, usize, bool)] = &[
        ("Alpha\nBravo\n: def\n", 0, true),
        ("- item\n  cont\n  : def\n", 0, true),
        ("Para\n2. not one\n: def\n", 0, true),
        ("~~nope\n: def\n", 0, true),
        (":::\n: def\n", 0, true),
        ("term with spaces   \n: def\n", 0, true),
        ("* * *\n: def\n", 0, true),
        ("foo\n    bar\n: def\n", 0, true),
        ("Alpha\n\n: def\n", 0, false),
        ("Alpha\n# Head\n: def\n", 0, false),
        ("Alpha\n---\n: def\n", 0, false),
        ("Alpha\n```\n: def\n", 0, false),
        ("Alpha\n~~~\n: def\n", 0, false),
        ("    term\n  low\n    : def\n", 0, false),
        (": now\n", 0, false),
        ("term\n", 0, false),
        ("\n", 0, false),
        ("> Alpha\n> Bravo\n> : def\n", 0, false),
        ("   : indented marker\n", 0, false),
        ("    : four spaces\n", 0, false),
        ("\t: def\nnext\n", 0, false),
        ("> Alpha\n> Bravo\n> : def\n", 1, true),
        ("> Alpha\n>     code\n> : def\n", 1, true),
        (">\n> : def\n", 1, true),
        ("> Alpha\nBeta\n> : def\n", 1, true),
        ("> Alpha\n\n> : def\n", 1, false),
        (">> Alpha\n>> Bravo\n>> : def\n", 2, true),
        ("> > Alpha\n> > : def\n", 2, true),
    ];

    #[test]
    fn definition_lookahead_finds_the_marker_below_a_title() {
        for &(doc, quotes, found) in TITLES {
            let lines = iter_lines(doc);
            let open = vec![Container::Quote; quotes];
            assert_eq!(
                blocks_in(doc, &lines, &open).title_ahead(0, quotes),
                found,
                "doc {doc:?} in {quotes} quotes"
            );
        }
        let doc = "- item\n  cont\n  : def\n";
        let lines = iter_lines(doc);
        assert!(blocks_in(doc, &lines, &[list(2)]).title_ahead(0, 1));
    }

    /// A search that found nothing is not repeated for the lines below. They
    /// must get the answer that a search of their own would give.
    #[test]
    fn stored_lookahead_matches_a_fresh_search() {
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
        let brackets = "a\n\\[ b\n\\[ c\nd \\]\n\\[ e\nf\n\ng \\]\n";
        let tags = "> <b>\n> <i>\n> <b>\n> </b> x\n> </b>\n> <i>\n>\n> </i>\n";
        let docs = TITLES
            .iter()
            .map(|&(doc, ..)| doc)
            .chain([mixed.as_str(), brackets, tags]);
        let mut stacks: Vec<Vec<Container>> = (0..4)
            .map(|quotes| vec![Container::Quote; quotes])
            .collect();
        stacks.extend([1, 2, 3, 4, 8].map(|hang| vec![list(hang)]));
        for doc in docs {
            let lines = iter_lines(doc);
            for open in &stacks {
                let depth = open.len();
                let mut reused = blocks_in(doc, &lines, open);
                for row in 0..lines.len() {
                    let mut fresh = blocks_in(doc, &lines, open);
                    assert_eq!(
                        (
                            reused.title_ahead(row, depth),
                            reused.bracket_closes(row, depth),
                            reused.tag_closed(row, depth),
                        ),
                        (
                            fresh.title_ahead(row, depth),
                            fresh.bracket_closes(row, depth),
                            fresh.tag_closed(row, depth),
                        ),
                        "doc {doc:?} row {row} in {open:?}"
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
        let input = "| Feature                         | Why excluded                                          | Follow-up article type     |\n|---------------------------------|-------------------------------------------------------|----------------------------|\n| `DraftValidation`               | API-assisted; needs API key, not production-reliable  | Step-by-Step Project       |";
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

    /// Four columns are two behind the text of `- `, too few for code
    /// (CommonMark 5.2).
    #[test]
    fn four_space_list_after_a_blank_is_a_nested_list() {
        use crate::format_text;

        let input = "- Item one.\n\n    - Nested item. More of it.\n";
        let regions = MarkdownParser.parse(input);
        assert_eq!(
            regions[4..],
            [
                Region::Structure("    - ".to_string()),
                Region::Prose("Nested item. More of it.".to_string()),
                Region::Structure("\n".to_string()),
            ]
        );
        let out = format_text(input, &md_cfg()).unwrap();
        assert_eq!(
            out,
            "- Item one.\n\n    - Nested item.\n      More of it.\n"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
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
                .any(|r| matches!(r, Region::Structure(s) if s == "    ")),
            "the four blanks of the source must stay Structure, got {regions:?}"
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
        /// Columns up to the text of the item, whether it has none yet, and
        /// whether it may end a paragraph.
        fn marker(text: &str) -> Option<(usize, bool, bool)> {
            let (item, _, may_interrupt) = list_marker(View::alone(text))?;
            match item {
                Container::Item { hang, empty, .. } => Some((hang, empty, may_interrupt)),
                Container::Quote => None,
            }
        }
        assert_eq!(marker("1. Foo"), Some((3, false, true)));
        assert_eq!(marker("- Foo"), Some((2, false, true)));
        assert_eq!(marker("Foo"), None);
        assert_eq!(marker("2. Foo"), Some((3, false, false)));
        assert_eq!(marker("0. Foo"), Some((3, false, false)));
        assert_eq!(marker("2) Foo"), Some((3, false, false)));
        assert_eq!(marker("10. Foo"), Some((4, false, false)));
        // GitHub #326 and #337: an empty item does not end a paragraph
        // (setext `-` after prose), whatever blanks follow the marker.
        for empty in ["-", "*", "+", "- ", "-  ", "*  ", "-   ", "-\t", "+\t"] {
            assert_eq!(marker(empty), Some((2, true, false)), "{empty:?}");
        }
        assert_eq!(marker("1. "), Some((3, true, false)));
        // The blank belongs to the marker, and a tab runs to column four.
        assert_eq!(marker("-   Foo"), Some((4, false, true)));
        assert_eq!(marker("-\tFoo"), Some((4, false, true)));
        assert_eq!(marker("-     code"), Some((2, false, true)));

        let quoted = View::alone("> - Foo").unquoted().unwrap();
        let (item, rest, _) = list_marker(quoted).unwrap();
        assert_eq!((item, rest.text), (list(2), "Foo"));
    }

    #[test]
    fn list_setext_pair_rejects_underline_below_hang() {
        assert!(
            !kept("1. Foo is a list item. Still item.\n  =======\n"),
            "hang 3 plus two-space underline is below hang"
        );
        assert!(
            kept("1. Foo is a list item. Still item.\n   =======\n"),
            "hang 3 plus three-space underline is at hang"
        );
        assert!(
            kept("- Foo is a list item. Still item.\n  =======\n"),
            "hang 2 plus two-space underline is at hang"
        );
        assert!(
            !kept("> - Foo is the first title line. Still title.\n>  =======\n"),
            "quoted hang 2 plus one-space-in-quote is below hang"
        );
        assert!(
            kept("> - Foo is the first title line. Still title.\n>   =======\n"),
            "quoted hang 2 plus two-space-in-quote is at hang"
        );
    }

    #[test]
    fn quote_marker_depth_allows_up_to_three_spaces_between_markers() {
        /// Number of quote markers in front of `line`, and the text behind.
        fn unquote(line: &str) -> (usize, &str) {
            let mut view = View::alone(line);
            let mut depth = 0;
            while let Some(rest) = view.unquoted() {
                view = rest;
                depth += 1;
            }
            (depth, view.text)
        }
        for line in [
            ">> Bar",
            "> > Bar",
            ">  > Bar",
            ">   > Bar",
            ">    > Bar",
            ">\t> Bar",
        ] {
            assert_eq!(unquote(line), (2, "Bar"), "{line:?}");
        }
        assert_eq!(unquote(">     > Bar"), (1, "    > Bar"));
        for line in ["    > =======", "\t> =======", "    > - Bar", "\t> - Bar"] {
            assert_eq!(unquote(line), (0, line));
        }
        assert_eq!(unquote("   > ======="), (1, "======="));
        assert_eq!(unquote("   > - Bar"), (1, "- Bar"));
        for line in [">  > =======", ">   > =======", ">\t> ======="] {
            assert_eq!(unquote(line), (2, "======="), "{line:?}");
        }

        assert!(kept(">  > Bar is the second title line.\n>  > =======\n"));
        assert!(!kept(
            "> Foo is the first title line. Still title.\n>  > =======\n"
        ));
        // Four columns in front of the marker: the row is text of the title.
        assert!(kept(concat!(
            "> Foo is the first title line. Still title.\n",
            "    > - Bar is the second title line.\n",
            "> =======\n",
        )));
        // Three columns: the row starts an item, whose heading it is.
        let regions = MarkdownParser.parse(concat!(
            "> Foo is the first title line. Still title.\n",
            "   > - Bar is the second title line.\n",
            "   >   =======\n",
        ));
        assert_eq!(
            regions,
            [
                Region::Structure("> ".to_string()),
                Region::Prose("Foo is the first title line. Still title.".to_string()),
                Region::Structure("\n".to_string()),
                Region::Structure("   > - Bar is the second title line.\n".to_string()),
                Region::Structure("   >   =======\n".to_string()),
            ]
        );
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

    /// The rows of a title are taken back from the open paragraph. A comment
    /// above it is not part of it.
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

    /// Indented code above a title is not part of it.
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

    /// `<pre>`, its body and `</pre>` above a title are not part of it.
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
        use crate::format_text;

        // The lines of a quoted paragraph are one text, as outside a quote.
        // Each line gets its marker back when that text is written.
        let input = "> One.\n> Two.";
        assert_eq!(
            MarkdownParser.parse(input),
            [
                Region::Structure("> ".to_string()),
                Region::Prose("One.\nTwo.".to_string()),
            ]
        );
        assert_eq!(format_text(input, &md_cfg()).unwrap(), input);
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

        // `* ` followed by `* *` would be a list item, too.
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
        for definition in [
            "[foo]: https://example.com/a.b\n",
            "  [foo]: /url \"title\"\n",
            "[foo]: <>\n",
            "[foo]:\n/url/a.b\n",
            "[foo]:   \n      /url\n",
            "[foo]:\n/url \"title\"\n",
            "[foo]: /url\n\"Title with a period. Still title.\"\n",
            "[foo]: /url\n           'the title'\n",
        ] {
            assert!(kept(definition), "{definition:?}");
        }
        for text in [
            "    [foo]: /url\n",
            "[foo]:\n",
            "[foo]:\nAfter. More.\n",
            "[foo]: /url\n           code looks like this\n",
            "See [foo]: not-a-def\n",
            "[^1]: Footnote text. Second sentence.\n",
        ] {
            assert!(!kept(text), "{text:?}");
        }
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
        let (footnote, _) = footnote_marker(View::alone("[^1]: opener")).unwrap();
        let inside = |line| footnote.rest(View::alone(line)).is_some();
        assert!(inside("    Continuation of the footnote."));
        assert!(!inside("  only two spaces"));
        assert!(!inside("[^1]: opener"));
        assert!(inside(""));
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

    #[test]
    fn multibyte_indent_after_a_blank_does_not_panic() {
        // A wide blank is text and no indentation, so the line leaves the item.
        let regions = MarkdownParser.parse("- Item. More.\n\n\u{2003}Next. Sentence.\n");
        assert_eq!(
            regions[4..],
            [Region::Prose("\u{2003}Next. Sentence.".to_string())]
        );
    }

    #[test]
    fn closed_dollars_do_not_swallow_the_rest_of_the_file() {
        let input = "$$ x = 1 $$ note. Next sentence.\n\nAfter. More.\n";
        assert_eq!(
            MarkdownParser.parse(input),
            [
                Region::Structure("$$ x = 1 $$ ".to_string()),
                Region::Prose("note. Next sentence.".to_string()),
                Region::BlankLines("\n".to_string()),
                Region::Prose("After. More.".to_string()),
            ]
        );
    }

    #[test]
    fn tab_and_nbsp_do_not_close_a_fence_or_become_a_heading() {
        /// Body of the code block that `input` starts with.
        fn body(input: &str) -> String {
            match MarkdownParser.parse(input).swap_remove(0) {
                Region::Code { body, .. } => body,
                other => panic!("{input:?} starts with {other:?}"),
            }
        }
        // A tab is four columns, one too many for the closing fence.
        assert_eq!(
            body("```\ncode\n\t```\nstill. Next.\n```\nAfter. More.\n"),
            "code\n\t```\nstill. Next.\n"
        );
        for wide in ["\u{a0}", "\u{3000}"] {
            let input = format!("```\ncode\n```{wide}\nstill. Next.\n```\n");
            assert_eq!(body(&input), format!("code\n```{wide}\nstill. Next.\n"));
            let text = format!("#{wide}No heading. Next.\n");
            assert_eq!(
                MarkdownParser.parse(&text),
                [Region::Prose(text.trim_end().to_string())]
            );
        }
        for code in [
            "\t# Not a heading. Next.\n",
            "\t| a | b |\n\t| - | - |\n\t| 1 | 2 |\n",
        ] {
            assert_eq!(body(code), code);
        }
    }

    #[test]
    fn footnote_continuation_does_not_fuse_words() {
        use crate::format_text;

        let input = "[^n]: One word.\n    next word. Second sentence.\n";
        let out = format_text(input, &md_cfg()).unwrap();
        assert_eq!(
            out,
            "[^n]: One word.\n    next word.\n    Second sentence.\n"
        );
        assert_eq!(format_text(&out, &md_cfg()).unwrap(), out);
    }

    #[test]
    fn later_lines_repeat_quotes_and_indentation() {
        for (prefix, later) in [
            ("", ""),
            ("  ", "  "),
            ("\t", "\t"),
            (">", ">"),
            ("> ", "> "),
            ("> > ", "> > "),
            (">\t", ">\t"),
            ("- ", "  "),
            ("-   ", "    "),
            ("-\t", "    "),
            ("10. ", "    "),
            ("(@) ", "    "),
            (": ", "  "),
            ("  : ", "    "),
            ("> - ", ">   "),
            (">- ", ">   "),
            ("> 1. ", ">    "),
            ("- > ", "  > "),
            ("> - > ", ">   > "),
            // Later lines of a footnote may stand at the margin.
            ("[^1]: ", ""),
            ("> [^1]: ", "> "),
            // A wide blank is text that stays where it is.
            ("\u{3000}", ""),
            ("- \u{3000}", "  "),
        ] {
            assert_eq!(
                continuation_prefix(prefix).as_deref(),
                Some(later),
                "{prefix:?}"
            );
        }
        for text in ["text ", "\\[x\\] ", "- a\n", "> # "] {
            assert_eq!(continuation_prefix(text), None, "{text:?}");
        }
    }

    #[test]
    fn second_line_of_a_footnote_sets_the_indentation() {
        for (prefix, text, later) in [
            ("[^1]: ", "One.\n    Two.", Some("    ")),
            ("[^1]: ", "One.\n\tTwo.", Some("\t")),
            ("> [^1]: ", "One.\n>     Two.", Some(">     ")),
            ("[^1]: ", "One.\n  Two.", None),
            ("[^1]: ", "One. Two.", None),
            ("> [^1]: ", "One.\n    Two.", None),
            ("- ", "One.\n    Two.", None),
        ] {
            assert_eq!(
                footnote_hang(prefix, text).as_deref(),
                later,
                "{prefix:?} {text:?}"
            );
        }
    }

    #[test]
    fn quote_markers_are_cut_from_a_line() {
        assert_eq!(behind_quote_markers("> > Two."), Some("Two."));
        assert_eq!(behind_quote_markers(">Two."), Some("Two."));
        assert_eq!(behind_quote_markers("  >     > Two."), Some("Two."));
        assert_eq!(behind_quote_markers("  Two > one."), None);
    }

    #[test]
    fn quote_behind_item_markers_is_found() {
        for line in ["- > a", "  1. - > a", ": > a", "> a"] {
            assert!(item_opens_quote(line), "{line:?}");
        }
        for line in ["- a > b", "text > b", "-> a", "- \\> a", ""] {
            assert!(!item_opens_quote(line), "{line:?}");
        }
    }

    /// Four times the lines used to be allowed twelve times the clock plus
    /// 150ms. `log(12)/log(4)` is 1.79, so one doubling stays under 3.4.
    /// Reading the tail again on every line is four times the work.
    fn assert_md_doubles(small: u64, large: u64) {
        assert!(small > 0, "the parser looked at nothing");
        assert!(
            large.saturating_mul(5) < small.saturating_mul(17),
            "small {small} large {large}"
        );
    }

    fn paragraph(sentences: usize) -> String {
        let line = "The quick brown fox jumps over the lazy dog near the riverbank.\n";
        line.repeat(sentences)
    }

    fn parse_bytes(input: &str) -> u64 {
        take_md_bytes();
        let spanned = MarkdownParser.parse_full(input);
        let prose = spanned.iter().find_map(|region| match &region.region {
            Region::Prose(text) => Some(text.as_str()),
            _ => None,
        });
        let prose = prose.expect("paragraph is prose");
        assert_eq!(
            prose.matches("fox jumps").count(),
            input.matches("fox jumps").count(),
            "the paragraph must stay one prose region"
        );
        assert_eq!(
            spanned
                .iter()
                .filter(|region| matches!(region.region, Region::Prose(_)))
                .count(),
            1,
            "sentences with no blank line stay one paragraph"
        );
        take_md_bytes()
    }

    #[test]
    fn long_markdown_paragraph_scales_linearly() {
        let cfg = md_cfg();
        let (small_parse, small_input) = {
            let input = paragraph(2_000);
            (parse_bytes(&input), input)
        };
        let (large_parse, large_input) = {
            let input = paragraph(4_000);
            (parse_bytes(&input), input)
        };
        assert_md_doubles(small_parse, large_parse);
        // Four times the lines stays under twelve times the bytes.
        let eight = parse_bytes(&paragraph(8_000));
        let thirty_two = parse_bytes(&paragraph(32_000));
        assert!(
            eight < small_parse.saturating_mul(12),
            "2000 {small_parse} 8000 {eight}"
        );
        assert!(
            thirty_two < eight.saturating_mul(12),
            "8000 {eight} 32000 {thirty_two}"
        );

        let format_bytes = |input: &str| {
            take_md_bytes();
            crate::sentence::unicode::take_split_bytes();
            let out = crate::format_text(input, &cfg).expect("format paragraph");
            assert_eq!(
                out, *input,
                "one sentence per line is already broken; formatting must keep the bytes"
            );
            (
                take_md_bytes(),
                crate::sentence::unicode::take_split_bytes(),
            )
        };
        let (small_md, small_split) = format_bytes(&small_input);
        let (large_md, large_split) = format_bytes(&large_input);
        assert_md_doubles(small_md, large_md);
        assert_md_doubles(small_split, large_split);
    }

    /// The start of a paragraph and the lines that follow it over and over.
    /// Each of them starts something that ends further down, and nothing does.
    const UNCLOSED: &[(&str, &str)] = &[
        ("", "text\n    ```a\n"),
        ("", "a \\[ b\n"),
        ("", "> \\[ a\n"),
        ("", "text\n<b>\n"),
        ("Term\n: definition\n", "text\n"),
    ];

    #[test]
    fn unclosed_openers_parse_in_linear_time() {
        for (start, lines) in UNCLOSED {
            let bytes = |count: usize| {
                let input = format!("{start}{}", lines.repeat(count));
                take_md_bytes();
                std::hint::black_box(MarkdownParser.parse_full(&input));
                take_md_bytes()
            };
            assert_md_doubles(bytes(1_000), bytes(2_000));
            // Four times that many lines stays under twelve times the bytes.
            assert!(bytes(16_000) < bytes(4_000).saturating_mul(12), "{lines:?}");
        }
    }

    /// Text that made the splitter read the rest of the paragraph again for
    /// every sentence in it.
    const REPEATED: &[&str] = &["foo bar. ", "See. iCloud ", "**Bold.** Next "];

    #[test]
    fn repeated_text_formats_in_linear_time() {
        let cfg = md_cfg();
        for pattern in REPEATED {
            let bytes = |n: usize| {
                let input = pattern.repeat(n);
                take_md_bytes();
                crate::sentence::unicode::take_split_bytes();
                crate::format_text(&input, &cfg).expect("format repeated text");
                (
                    take_md_bytes(),
                    crate::sentence::unicode::take_split_bytes(),
                )
            };
            let (small_md, small_split) = bytes(2_000);
            let (large_md, large_split) = bytes(4_000);
            assert_md_doubles(small_md, large_md);
            assert_md_doubles(small_split, large_split);
            // The paragraph above is one line, so a reread of earlier
            // lines does not show. The same words on their own lines do.
            let lines = |n: usize| {
                let input = format!("{pattern}\n").repeat(n);
                take_md_bytes();
                std::hint::black_box(MarkdownParser.parse_full(&input));
                take_md_bytes()
            };
            assert_md_doubles(lines(1_000), lines(2_000));
        }
    }
}
