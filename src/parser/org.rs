use std::collections::HashMap;

use crate::parser::plaintext::{has_edge_blank, sentence_ends_in_wide_blank};
use crate::parser::{
    ByteSpan, FormatParser, Line, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    join_prose_gap,
    span::{is_break_space, trim_line_text},
};

/// Stars at column 0 and a blank: a headline of any level.
fn is_org_headline(line: &str) -> bool {
    let rest = line.trim_start_matches('*');
    rest.len() < line.len() && rest.starts_with([' ', '\t'])
}

/// Length of an indent, a bullet or a number, and the blank behind it.
///
/// Emacs `org-item-re`: `-`, `+`, `1.`, or `1)` in front of a blank or the end
/// of the line. `*` is a bullet only behind an indent, since a star at column
/// 0 is a headline.
fn org_list_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let bullet = if digits > 0 {
        rest[digits..]
            .starts_with(['.', ')'])
            .then_some(digits + 1)?
    } else if rest.starts_with(['-', '+']) || (indent > 0 && rest.starts_with('*')) {
        1
    } else {
        return None;
    };
    match rest[bullet..].chars().next() {
        None => Some(indent + bullet),
        Some(' ' | '\t') => Some(indent + bullet + 1),
        Some(_) => None,
    }
}

/// org-syntax item: `tag :: description`.
///
/// Bytes of `after_bullet` through the last `[ \t]+::` and the spaces
/// that follow. The tag stays on the item line; the description hangs
/// as prose.
/// `None` when the item has no tag (`::` needs whitespace before it,
/// and whitespace or end after it).
pub(crate) fn org_item_tag_end(after_bullet: &str) -> Option<usize> {
    let bytes = after_bullet.as_bytes();
    let mut i = 0;
    let mut found = None;
    while i < bytes.len() {
        if bytes[i] == b' ' || bytes[i] == b'\t' {
            let mut j = i;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b':' && bytes[j + 1] == b':' {
                let mut k = j + 2;
                if k == bytes.len() || bytes[k] == b' ' || bytes[k] == b'\t' {
                    while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                        k += 1;
                    }
                    found = Some(k);
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    found
}

/// Hang width when `s` is a list marker plus an item tag and nothing else.
/// Description reflow stays under `tag ::`.
pub(crate) fn org_item_tag_hang_width(s: &str) -> Option<usize> {
    if !s.ends_with([' ', '\t']) {
        return None;
    }
    let marker_len = org_list_marker_len(s)?;
    let tag_end = org_item_tag_end(&s[marker_len..])?;
    if marker_len + tag_end == s.len() {
        Some(s.chars().count())
    } else {
        None
    }
}

/// Length of the export snippet (`@@BACKEND:VALUE@@`) at the start of `text`.
///
/// Backend is `[-A-Za-z0-9]+`. The value runs to the next `@@` and may hold a
/// single `@`.
fn org_export_snippet_len(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("@@")?;
    let backend = rest
        .bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'-')
        .count();
    let value = rest[backend..].strip_prefix(':').filter(|_| backend > 0)?;
    let end = value.find("@@")?;
    Some(2 + backend + 1 + end + 2)
}

/// True when the trimmed line is exactly one export snippet.
pub(crate) fn org_export_snippet_line(line: &str) -> bool {
    let trimmed = line.trim();
    org_export_snippet_len(trimmed) == Some(trimmed.len())
}

/// True when the line starts with a complete export snippet.
/// Wrap skip-cut uses this so a snippet with interior spaces is not
/// parked at BOL (that line would then be Structure).
pub(crate) fn org_export_snippet_starts(line: &str) -> bool {
    org_export_snippet_len(line.trim_start()).is_some()
}

/// Byte length of a column-0 org footnote-definition opener on `line`.
/// Includes spaces after `]`. `None` when the line is not a definition
/// (`[fn:: …]` / `[fn:name: …]` inline notes, indented lines, prose).
pub(crate) fn org_footnote_definition_marker_len(line: &str) -> Option<usize> {
    // Emacs `org-footnote-definition-re`: `^\[fn:([-_[:word:]]+)\]`.
    let rest = line.strip_prefix("[fn:")?;
    let label = rest.find(|c: char| !(c == '-' || c == '_' || c.is_alphanumeric()))?;
    let body = rest[label..].strip_prefix(']').filter(|_| label > 0)?;
    Some(line.len() - body.trim_start_matches([' ', '\t']).len())
}

/// A trimmed line that is only `[[target]]` or `[[target][desc]]`.
///
/// The org parser treats that line as structure. Width wrapping must not
/// emit it from the middle of a paragraph.
pub(crate) fn org_standalone_bracket_link(line: &str) -> bool {
    let t = line.trim();
    let Some(inner) = t.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) else {
        return false;
    };
    if inner.is_empty() {
        return false;
    }
    match inner.split_once("][") {
        None => !inner.contains(['[', ']']),
        Some((link, desc)) => {
            !link.is_empty()
                && !desc.is_empty()
                && !link.contains(['[', ']'])
                && !desc.contains(['[', ']'])
        }
    }
}

/// org-element-line-break-parser `\\\\[ \t]*$`.
///
/// Byte offset of the `\\` that starts the line-break object. Trailing
/// spaces or tabs after `\\` stay on the object. `\\[2ex]` is not a match.
pub(crate) fn org_line_break_at(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    if end >= 2 && bytes[end - 2] == b'\\' && bytes[end - 1] == b'\\' {
        Some(end - 2)
    } else {
        None
    }
}

/// org-element-paragraph-separate table-rule (Emacs 30.2 / GitHub #310):
/// `[ \t]*\+\(?:-+\+\)+[ \t]*$`. `+` then one or more groups of hyphens
/// plus `+` (`+---+`, `+-----+`). Pipe rows (`|...`) and `-----` rules
/// are separate.
pub(crate) fn org_table_rule_line(line: &str) -> bool {
    let t = line.trim_matches([' ', '\t']);
    let bytes = t.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'+' {
        return false;
    }
    let mut i = 1;
    let mut groups = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'-' {
            return false;
        }
        while i < bytes.len() && bytes[i] == b'-' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'+' {
            return false;
        }
        i += 1;
        groups += 1;
    }
    groups >= 1
}

/// True when `s` is a spliced org line-break Structure (`\\` plus optional
/// `[ \t]*` and the line terminator).
pub(crate) fn is_org_line_break_structure(s: &str) -> bool {
    let body = s
        .strip_suffix("\r\n")
        .or_else(|| s.strip_suffix('\n'))
        .unwrap_or(s);
    org_line_break_at(body) == Some(0)
}

/// org-element-drawer-re NAME: `(any ?- ?_ word)` — hyphen, underscore,
/// or Unicode word characters (letters and digits). `:END:` is the closer.
/// org-element plain-link prefixes at column 0. `file+emacs:` /
/// `file+sys:` must be matched before `file:`. `man:` / `docview:` /
/// `shortdoc:` are ol.el built-ins (snapper-9aio). `bibtex:` / `eshell:` /
/// `w3m:` are ol-bibtex / ol-eshell / ol-w3m (snapper-zmue).
const ORG_PLAIN_LINK_PREFIXES: &[&str] = &[
    "file+emacs:",
    "file+sys:",
    "file:",
    "eshell:",
    "shell:",
    "elisp:",
    "help:",
    "info:",
    "man:",
    "eww:",
    "irc:",
    "bbdb:",
    "gnus:",
    "rmail:",
    "mhe:",
    "vm:",
    "wl:",
    "https://",
    "http://",
    "mailto:",
    "news:",
    "doi:",
    "ftp://",
    "attachment:",
    "docview:",
    "shortdoc:",
    "bibtex:",
    "w3m:",
    "id:",
];

/// True when the line starts with an org-element plain-link prefix.
/// Wrap skip-cut uses the prefix so leftover after `shell:` / `mailto:`
/// cannot park at column 0 (snapper-hctf). Path is not required.
pub(crate) fn org_plain_link_starts(line: &str) -> bool {
    let t = line.trim_start();
    ORG_PLAIN_LINK_PREFIXES.iter().any(|p| t.starts_with(p))
}

/// org-element plain link at column 0: prefix plus the path.
/// Leftover after the path is hung Prose. `file+emacs:` / `file+sys:`
/// must be matched before `file:` or the `+…` is eaten as the path.
pub(crate) fn org_plain_link_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let t = &line[indent..];
    let prefix = ORG_PLAIN_LINK_PREFIXES
        .iter()
        .copied()
        .find(|p| t.starts_with(p))?;
    let after = &t[prefix.len()..];
    if after.is_empty() || after.starts_with(char::is_whitespace) {
        return None;
    }
    let path_len = after.find(char::is_whitespace).unwrap_or(after.len());
    let end = indent + prefix.len() + path_len;
    let rest = &line[end..];
    let pad = rest.len() - rest.trim_start().len();
    Some(end + pad)
}

/// org-element-planning-line-re leftover: `DEADLINE:` / `SCHEDULED:` /
/// `CLOSED:` plus a timestamp (`<...>` or `[...]`). Bare
/// `DEADLINE: hello.` is a paragraph.
pub(crate) fn org_planning_line(line: &str) -> bool {
    org_planning_marker_len(line).is_some()
}

/// Structure prefix of a planning line: `DEADLINE:` / `SCHEDULED:` /
/// `CLOSED:` plus the timestamp. Leftover after the stamp is hung Prose.
pub(crate) fn org_planning_marker_len(line: &str) -> Option<usize> {
    let mut end = line.len() - line.trim_start_matches([' ', '\t']).len();
    let first = org_planning_entry_len(&line[end..])?;
    end += first;
    // `CLOSED: [...] SCHEDULED: <...>` is one planning line.
    while let Some(next) = org_planning_entry_len(&line[end..]) {
        end += next;
    }
    Some(end)
}

/// `KEY: <stamp>` with an optional range and the blanks behind it.
fn org_planning_entry_len(text: &str) -> Option<usize> {
    let key = org_planning_key_len(text)?;
    let blanks = |s: &str| s.len() - s.trim_start_matches([' ', '\t']).len();
    let mut end = key + blanks(&text[key..]);
    end += org_timestamp_len(&text[end..])?;
    if let Some(range) = text[end..].strip_prefix("--").and_then(org_timestamp_len) {
        end += 2 + range;
    }
    Some(end + blanks(&text[end..]))
}

fn org_planning_key_len(text: &str) -> Option<usize> {
    let is_key = |key: &&str| {
        text.get(..key.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(key))
    };
    ["DEADLINE:", "SCHEDULED:", "CLOSED:"]
        .iter()
        .find(|key| is_key(key))
        .map(|key| key.len())
}

/// `<...>` or `[...]`
fn org_timestamp_len(text: &str) -> Option<usize> {
    let close = match text.as_bytes().first()? {
        b'<' => '>',
        b'[' => ']',
        _ => return None,
    };
    text.find(close).map(|at| at + 1)
}

/// org-element-clock-line-re: `CLOCK:` plus an inactive stamp
/// (optional `--[stamp]`) and/or `=> H+:MM`, then only `[ \t]*$`.
/// Extra tokens after a stamp are leftover paragraph.
pub(crate) fn org_clock_line(line: &str) -> bool {
    let t = line.trim_start_matches([' ', '\t']);
    const KEY: &str = "CLOCK:";
    if !t
        .as_bytes()
        .get(..KEY.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(KEY.as_bytes()))
    {
        return false;
    }
    let rest = t[KEY.len()..].trim_start_matches([' ', '\t']);
    if let Some(after_open) = rest.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return false;
        };
        let mut after = &after_open[close + 1..];
        if let Some(range) = after.strip_prefix("--[") {
            let Some(close2) = range.find(']') else {
                return false;
            };
            after = &range[close2 + 1..];
        }
        let after = after.trim_start_matches([' ', '\t']);
        if after.is_empty() {
            return true;
        }
        return org_clock_duration_rest(after);
    }
    org_clock_duration_rest(rest)
}

fn org_clock_duration_rest(rest: &str) -> bool {
    let Some(after_arrow) = rest.strip_prefix("=>") else {
        return false;
    };
    let after = after_arrow.trim_start_matches([' ', '\t']);
    let trimmed = after.trim_end_matches([' ', '\t']);
    let Some((h, m)) = trimmed.split_once(':') else {
        return false;
    };
    !h.is_empty()
        && h.bytes().all(|b| b.is_ascii_digit())
        && m.len() == 2
        && m.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_org_drawer_begin(line: &str) -> bool {
    let trimmed = line.trim();
    let Some(name) = trimmed.strip_prefix(':').and_then(|s| s.strip_suffix(':')) else {
        return false;
    };
    !name.is_empty()
        && !name.eq_ignore_ascii_case("END")
        && name
            .chars()
            .all(|c| c == '-' || c == '_' || c.is_alphanumeric())
}

pub struct OrgParser;

impl OrgParser {
    /// Block name behind `prefix` (`#+BEGIN_` or `#+END_`), and the byte
    /// behind it. The name follows right on the underscore, as in Emacs
    /// (`#\\+BEGIN_\\(\\S-+\\)`): with a blank between the two the line is text.
    fn block_name<'a>(line: &'a str, prefix: &str) -> Option<(&'a str, usize)> {
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        let from = indent + prefix.len();
        let head = line.get(indent..from)?;
        if !head.eq_ignore_ascii_case(prefix) {
            return None;
        }
        let rest = &line[from..];
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        (len > 0).then(|| (&rest[..len], from + len))
    }

    fn block_begin_name(line: &str) -> Option<String> {
        Self::block_name(line, "#+BEGIN_").map(|(name, _)| name.to_ascii_uppercase())
    }

    /// `#+BEGIN_NAME` plus the blanks behind it. Text on the same line hangs
    /// there when the block holds paragraphs.
    fn block_begin_marker_len(line: &str) -> Option<usize> {
        let (_, end) = Self::block_name(line, "#+BEGIN_")?;
        let rest = &line[end..];
        Some(end + rest.len() - rest.trim_start_matches([' ', '\t']).len())
    }

    /// Name of a block that `line` ends. Nothing else may stand on the line.
    fn block_end_name(line: &str) -> Option<String> {
        let (name, end) = Self::block_name(line, "#+END_")?;
        line[end..]
            .trim()
            .is_empty()
            .then(|| name.to_ascii_uppercase())
    }

    /// First word behind `#+BEGIN_SRC`.
    fn src_language(line: &str) -> Option<String> {
        let (_, end) = Self::block_name(line, "#+BEGIN_")?;
        line[end..].split_whitespace().next().map(str::to_string)
    }

    /// org-element-dynamic-block-open-re: `^[ \t]*#\+BEGIN:[ \t]+\S`
    /// (`case-fold-search t`). A bare `#+BEGIN:` and `#+BEGIN:name` are
    /// keywords.
    fn is_dynamic_block_begin(line: &str) -> bool {
        let line = line.trim_start_matches([' ', '\t']);
        line.get(.."#+BEGIN:".len())
            .is_some_and(|head| head.eq_ignore_ascii_case("#+BEGIN:"))
            && line["#+BEGIN:".len()..].starts_with([' ', '\t'])
            && !line["#+BEGIN:".len()..].trim().is_empty()
    }

    /// A line that is an element of its own and holds no prose.
    fn is_structure_line(line: &str) -> bool {
        // `#+END_NAME` without its opener is not joined with the text either.
        Self::block_end_name(line).is_some()
            || Self::is_drawer_end(line)
            || Self::is_fixed_width(line)
            || Self::is_horizontal_rule(line)
            || org_export_snippet_line(line)
            || Self::is_keyword(line)
            || Self::is_comment(line)
            || Self::is_table_row(line)
            || Self::is_table_rule(line)
            || org_standalone_bracket_link(line)
            || is_org_headline(line)
            || Self::is_clock_line(line)
            || Self::is_diary_sexp(line)
    }

    /// Check if a line ends a drawer
    fn is_drawer_end(line: &str) -> bool {
        line.trim().eq_ignore_ascii_case(":END:")
    }

    /// org-element fixed-width: `: ` payload or a lone `:`.
    fn is_fixed_width(line: &str) -> bool {
        let t = line.trim_start_matches([' ', '\t']);
        t == ":" || t.starts_with(": ")
    }

    /// org-element horizontal rule: five or more dashes.
    fn is_horizontal_rule(line: &str) -> bool {
        let t = line.trim();
        t.len() >= 5 && t.bytes().all(|b| b == b'-')
    }

    /// org-element-paragraph-separate table-rule (Emacs 30.2 / GitHub #310).
    fn is_table_rule(line: &str) -> bool {
        org_table_rule_line(line)
    }

    /// Clock leftover is `CLOCK:` plus a timestamp and/or `=> HH:MM`.
    /// Bare `CLOCK: hello.` is a paragraph. Planning leftover uses
    /// `org_planning_marker_len`.
    fn is_clock_line(line: &str) -> bool {
        org_clock_line(line)
    }

    /// org-element-diary-sexp-parser / org-element-paragraph-separate:
    /// `%%(` at column 0 (group 11 of `org-element--current-element-re`;
    /// `looking-at "\\(%%(.*\\)[ \t]*$"`). The whole line is `:value`.
    /// Leading space is a paragraph. Inline timestamps are `<%%(...)>`.
    fn is_diary_sexp(line: &str) -> bool {
        line.starts_with("%%(")
    }

    /// org-element-dynamic-block-parser closer: `^[ \t]*#\+END:?[ \t]*$`
    /// (`case-fold-search t`). Does not match `#+END_NAME`.
    fn is_dynamic_block_end(line: &str) -> bool {
        let t = line.trim_start_matches([' ', '\t']);
        let upper = t.to_ascii_uppercase();
        let rest = if let Some(r) = upper.strip_prefix("#+END:") {
            r
        } else if let Some(r) = upper.strip_prefix("#+END") {
            r
        } else {
            return false;
        };
        rest.trim_matches([' ', '\t']).is_empty()
    }

    /// org-element-keyword-re: `#+KEY` optional `[dual]`, optional
    /// append `+`, then `:`.
    /// `#+CAPTION[short]+:` is the affiliated append form. The base
    /// caption helper skipped that one plus.
    /// `#+notakeyword Hello` and `#+ TITLE:` (space after `#+`) are
    /// paragraphs, not keywords.
    fn is_keyword(line: &str) -> bool {
        if Self::block_begin_name(line).is_some()
            || Self::block_end_name(line).is_some()
            || Self::is_dynamic_block_begin(line)
        {
            return false;
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        let Some(rest) = trimmed.strip_prefix("#+") else {
            return false;
        };
        let key_len = rest
            .bytes()
            .take_while(|&b| !b.is_ascii_whitespace() && b != b'[' && b != b':')
            .count();
        if key_len == 0 {
            return false;
        }
        let after_key = &rest[key_len..];
        let after_dual = if let Some(inner) = after_key.strip_prefix('[') {
            let Some(close) = inner.find(']') else {
                return false;
            };
            &inner[close + 1..]
        } else {
            after_key
        };
        // One optional plus, then the colon. `#+CAPTION+:` already
        // keeps the plus inside the key because the scan stops at `[`.
        let after_plus = after_dual.strip_prefix('+').unwrap_or(after_dual);
        after_plus.starts_with(':')
    }

    /// org.el `org-comment-regexp`: `^[ \t]*#(?: |$)`.
    /// `#foo` is prose; `#` and `# comment` are comments. `#+` is a keyword.
    fn is_comment(line: &str) -> bool {
        let trimmed = line.trim_start_matches([' ', '\t']);
        trimmed == "#" || trimmed.starts_with("# ")
    }

    /// Check if a line is a table row
    fn is_table_row(line: &str) -> bool {
        line.trim_start().starts_with('|')
    }

    /// org-element latex-environment begin: `^[ \t]*\\begin{[A-Za-z0-9*]+}`
    /// (`case-fold-search` t). Returns the name and the byte after `}`.
    fn latex_begin_name(line: &str) -> Option<(String, usize)> {
        let lead = line.len() - line.trim_start_matches([' ', '\t']).len();
        let rest = &line[lead..];
        const PREFIX: &str = "\\begin{";
        let prefix_len = PREFIX.len();
        if rest.len() < prefix_len
            || !rest.as_bytes()[..prefix_len].eq_ignore_ascii_case(PREFIX.as_bytes())
        {
            return None;
        }
        let name_at = lead + prefix_len;
        let close = line[name_at..].find('}')?;
        let name = &line[name_at..name_at + close];
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'*') {
            return None;
        }
        Some((name.to_string(), name_at + close + 1))
    }

    /// org-element latex-environment closer: `\\end{NAME}[ \t]*$`
    /// (`case-fold-search` t). Mid-line is allowed; trailing non-ws is not.
    fn latex_end_eol_at(s: &str, env: &str, from: usize) -> Option<usize> {
        let bytes = s.as_bytes();
        let needle = b"\\end{";
        let mut i = from;
        while i + needle.len() <= bytes.len() {
            if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
                let name_at = i + needle.len();
                if let Some(close) = s[name_at..].find('}') {
                    let name = &s[name_at..name_at + close];
                    if name.eq_ignore_ascii_case(env) {
                        let after = name_at + close + 1;
                        if s[after..].bytes().all(|b| b == b' ' || b == b'\t') {
                            return Some(i);
                        }
                    }
                    i = name_at + close + 1;
                    continue;
                }
            }
            i += 1;
        }
        None
    }

    fn latex_end_len(env: &str) -> usize {
        "\\end{".len() + env.len() + 1
    }

    /// Prose slice with a trimmed rewrite span so splice keeps surrounding spaces.
    fn emit_prose_slice(
        input: &str,
        abs_start: usize,
        piece: &str,
        term: Option<ByteSpan>,
        regions: &mut Vec<SpannedRegion>,
    ) {
        let trimmed = trim_line_text(piece);
        if trimmed.is_empty() {
            if let Some(term) = term
                && !term.is_empty()
            {
                regions.push(SpannedRegion::structure(input, term));
            }
            return;
        }
        let lead = piece.len() - piece.trim_start_matches(is_break_space).len();
        let start = abs_start + lead;
        let content_end = start + trimmed.len();
        let span = match term {
            Some(t) if !t.is_empty() => ByteSpan::new(start, t.end),
            _ => ByteSpan::new(start, content_end),
        };
        regions.push(SpannedRegion::prose(trimmed.to_string(), span));
    }

    /// org-element quote-block / center-block contain paragraphs.
    /// org-element special-block (NOTE, ABSTRACT, WARNING, ...) contains
    /// paragraphs. Lesser/literal names stay opaque (GitHub #179).
    /// verse-block is the leftover walker: org-element keeps verse-lines,
    /// not paragraphs (GitHub #395).
    fn is_container_block_name(name: &str) -> bool {
        !matches!(name, "SRC" | "EXAMPLE" | "EXPORT" | "COMMENT" | "VERSE")
    }
}

/// First `\\[` or `\\]` at or behind `from`. In `\\\\[2ex]` the backslash is
/// escaped, so that is a line break and not a fragment.
fn find_unescaped(text: &str, from: usize, token: &str) -> Option<usize> {
    let mut at = from;
    while let Some(next) = text.get(at..)?.find(token) {
        at += next;
        if !text[..at].ends_with('\\') {
            return Some(at);
        }
        at += token.len();
    }
    None
}

/// The `\\[ ... \\]` fragments of a line.
#[derive(Default)]
struct Fragments {
    closed: Vec<(usize, usize)>,
    /// Start of a fragment without its closer on this line.
    open: Option<usize>,
}

impl Fragments {
    /// The search for an opener skips `=verbatim=` and `~code~`. The one for a
    /// closer does not: Emacs looks for the next `\\]` once `\\[` has matched.
    fn of(text: &str, from: usize) -> Self {
        let mut out = Self::default();
        if !text[from..].contains("\\[") {
            return out;
        }
        let bytes = text.as_bytes();
        // A marker behind the last possible closer of its kind opens nothing.
        let last = |marker: u8| bytes.iter().rposition(|&b| b == marker).unwrap_or(0);
        let last = [(b'=', last(b'=')), (b'~', last(b'~'))];
        let mut i = from;
        while i < bytes.len() {
            let byte = bytes[i];
            if last.contains(&(byte, i)) || !matches!(byte, b'=' | b'~' | b'\\') {
                i += 1;
            } else if byte != b'\\' {
                let marker = char::from(byte);
                i = crate::sentence::unicode::find_org_display_paired_span(text, i, marker)
                    .filter(|&end| end > i)
                    .unwrap_or(i + 1);
            } else if find_unescaped(&text[..text.len().min(i + 2)], i, "\\[") == Some(i) {
                let Some(close) = find_unescaped(text, i + 2, "\\]") else {
                    out.open = Some(i);
                    return out;
                };
                out.closed.push((i, close + 2));
                i = close + 2;
            } else {
                i += 1;
            }
        }
        out
    }
}

/// Lines that end a block, sorted, for each kind of block.
///
/// An opener without its closer is text. Looking for the closer from each
/// opener anew would read the rest of the document once per opener.
#[derive(Default)]
struct Closers {
    /// `#+END_NAME`, by upper-case name.
    blocks: HashMap<String, Vec<usize>>,
    /// `\\end{NAME}` at the end of a line, by lower-case name.
    latex: HashMap<String, Vec<usize>>,
    drawers: Vec<usize>,
    dynamic: Vec<usize>,
    dollars: Vec<usize>,
    brackets: Vec<usize>,
}

impl Closers {
    fn new(lines: &[Line<'_>]) -> Self {
        let mut out = Self::default();
        for (i, line) in lines.iter().enumerate() {
            let text = line.text;
            if let Some(name) = OrgParser::block_end_name(text) {
                out.blocks.entry(name).or_default().push(i);
            }
            if let Some(name) = latex_end_name(text) {
                let name = name.to_ascii_lowercase();
                out.latex.entry(name).or_default().push(i);
            }
            if OrgParser::is_drawer_end(text) {
                out.drawers.push(i);
            }
            if OrgParser::is_dynamic_block_end(text) {
                out.dynamic.push(i);
            }
            if text.trim_end().ends_with("$$") {
                out.dollars.push(i);
            }
            if find_unescaped(text, 0, "\\]").is_some() {
                out.brackets.push(i);
            }
        }
        out
    }

    /// First of `closers` behind line `i` and in front of line `end`.
    fn next(closers: Option<&Vec<usize>>, i: usize, end: usize) -> Option<usize> {
        let closers = closers?;
        let at = closers.partition_point(|&line| line <= i);
        closers.get(at).copied().filter(|&line| line < end)
    }
}

/// Name in an `\\end{NAME}` that closes its line.
fn latex_end_name(line: &str) -> Option<&str> {
    let body = line.trim_end_matches([' ', '\t']).strip_suffix('}')?;
    let name = &body[body.rfind('{')? + 1..];
    let head = &body[..body.len() - name.len()];
    let start = head.len().checked_sub("\\end{".len())?;
    head.get(start..)?
        .eq_ignore_ascii_case("\\end{")
        .then_some(name)
}

/// The blanks at an edge or at a sentence end of `text` are more than layout,
/// or there is no text at all.
fn keeps_blanks(text: &str) -> bool {
    has_edge_blank(text)
        || sentence_ends_in_wide_blank(text)
        // `\_ ` is an entity, and the blanks behind it are part of it.
        || text.trim_end_matches([' ', '\t']).ends_with("\\_")
}

/// Column of the first character of `line`, with tab stops every eight
/// columns, and the bytes in front of it.
fn org_indent(line: &str) -> (usize, usize) {
    let bytes = line.len() - line.trim_start_matches([' ', '\t']).len();
    let col =
        line.as_bytes()[..bytes].iter().fold(
            0,
            |col, &b| if b == b'\t' { col / 8 * 8 + 8 } else { col + 1 },
        );
    (col, bytes)
}

/// Lists and footnotes that are open. A block has lists of its own.
#[derive(Default)]
struct ListContext {
    /// Column of the bullet of each open item, outermost first.
    bullets: Vec<usize>,
    /// Blank lines in a row. Two of them end a list and a footnote.
    blanks: usize,
}

impl ListContext {
    /// A line that starts at `col` ends every item whose bullet is not to the
    /// left of it. True when it ended one.
    fn close(&mut self, col: usize) -> bool {
        let before = self.bullets.len();
        while self.bullets.last().is_some_and(|&bullet| bullet >= col) {
            self.bullets.pop();
        }
        self.bullets.len() < before
    }
}

/// An open quote, center, or special block, with the lists outside of it.
struct OpenBlock {
    /// Line of its `#+END_NAME`.
    end: usize,
    outside: ListContext,
}

struct OrgWalk<'a> {
    input: &'a str,
    lines: &'a [Line<'a>],
    closers: Closers,
    regions: Vec<SpannedRegion>,
    prose: ProseBuf,
    span: Option<ByteSpan>,
    /// Terminator of the last held line of hung text. It is a region of its
    /// own.
    term: Option<ByteSpan>,
    /// The held text is indented, or stands behind a marker.
    hung: bool,
    /// Indent of the held text when no marker is in front of it.
    indented: Option<usize>,
    lists: ListContext,
    blocks: Vec<OpenBlock>,
}

impl OrgWalk<'_> {
    fn flush(&mut self) {
        flush_prose_spanned(&mut self.prose, &mut self.span, &mut self.regions);
        if let Some(term) = self.term.take() {
            self.slice(term.start, term.end);
        }
        self.hung = false;
        self.indented = None;
    }

    fn slice(&mut self, start: usize, end: usize) {
        if start < end {
            let span = ByteSpan::new(start, end);
            self.regions
                .push(SpannedRegion::structure(self.input, span));
        }
    }

    /// Flush above a line that starts with `text` and stays as it is.
    ///
    /// The reflow stage puts some of these on the line above, unless the line
    /// end is a region of its own.
    fn flush_above(&mut self, text: &str) {
        let pulled_up = text.starts_with(['$', '`', ')', ']', '}']) || text == "\\";
        if pulled_up
            && self.term.is_none()
            && let Some(span) = &mut self.span
        {
            let held = self.input[span.start..span.end].trim_end_matches(['\n', '\r']);
            let end = span.start + held.len();
            self.term = Some(ByteSpan::new(end, span.end));
            span.end = end;
        }
        self.flush();
    }

    /// Emit a whole line as it stands.
    fn keep(&mut self, line: &Line<'_>) {
        self.flush_above(line.text.trim_start());
        self.slice(line.start, line.end);
    }

    fn keep_lines(&mut self, from: usize, to: usize) {
        let lines = self.lines;
        for line in &lines[from..to] {
            self.keep(line);
        }
    }

    /// Hold `line.text[from..]` as prose. A line break object (`\\\\`) at its
    /// end stays structure and ends the held text.
    fn push(&mut self, line: &Line<'_>, from: usize) {
        let piece = &line.text[from..];
        let to = org_line_break_at(piece).unwrap_or(piece.len());
        let text = &piece[..to];
        // A no-break space or a wide space at either end is part of the text.
        let kept = if self.prose.is_empty() {
            text.trim_end_matches(is_break_space)
        } else {
            trim_line_text(text)
        };
        if to < piece.len() && kept.is_empty() {
            // The line holds nothing but the break.
            self.flush_above("\\");
            self.slice(line.start + from, line.end);
            return;
        }
        if !kept.is_empty() {
            if !self.prose.is_empty() {
                join_prose_gap(&mut self.prose);
            }
            self.prose.push_str(kept);
            let kept_end = text.find(kept).unwrap_or(0) + kept.len();
            let end = if to < piece.len() {
                // Blanks in front of a line break stay where they are.
                line.start + from + kept_end
            } else if self.hung {
                line.start + from + to
            } else {
                line.end
            };
            match &mut self.span {
                Some(span) => span.end = end,
                None => self.span = Some(ByteSpan::new(line.start + from, end)),
            }
        }
        if to < piece.len() {
            self.term = None;
            self.flush();
            self.slice(line.start + from + to, line.end);
        } else {
            self.term = self.hung.then(|| line.terminator_span());
        }
    }

    /// Emit `line.text[..marker]` as a marker and hold the text behind it.
    fn hang(&mut self, line: &Line<'_>, marker: usize) {
        self.flush();
        self.slice(line.start, line.start + marker);
        self.hung = true;
        self.push(line, marker);
    }

    fn run(&mut self) {
        let mut pragma_off = false;
        let mut i = 0;
        while i < self.lines.len() {
            let line = &self.lines[i];
            if let Some(on) = super::check_pragma(line.text) {
                pragma_off = !on;
                self.keep(line);
                i += 1;
            } else if pragma_off {
                self.keep(line);
                i += 1;
            } else {
                i = self.element(i);
            }
        }
        self.flush();
    }

    /// Emit the element that starts on line `i`, or add the line to the
    /// paragraph above it. Returns the next line to look at.
    fn element(&mut self, i: usize) -> usize {
        let line = &self.lines[i];
        let text = line.text;
        if self.blocks.last().is_some_and(|block| block.end == i) {
            self.keep(line);
            if let Some(block) = self.blocks.pop() {
                self.lists = block.outside;
            }
            return i + 1;
        }
        if text.trim_matches([' ', '\t']).is_empty() {
            self.flush();
            self.lists.blanks += 1;
            if self.lists.blanks > 1 {
                self.lists.bullets.clear();
            }
            let blank = SpannedRegion::blank(self.input, line.span());
            self.regions.push(blank);
            return i + 1;
        }
        let (col, indent) = org_indent(text);
        let left_an_item = self.lists.close(col);
        self.lists.blanks = 0;

        if let Some(end) = self.block(i) {
            return end;
        }
        if OrgParser::is_structure_line(text) {
            self.keep(line);
            if is_org_headline(text) {
                self.lists.bullets.clear();
            }
            return i + 1;
        }
        // Right below a headline the whole line is planning, with whatever
        // else stands on it, and no part of it is text.
        let below_headline = i > 0 && is_org_headline(self.lines[i - 1].text);
        if below_headline && org_planning_key_len(&text[indent..]).is_some() {
            self.keep(line);
            return i + 1;
        }
        if let Some(marker) = org_planning_marker_len(text) {
            if text[..indent].contains('\t') || keeps_blanks(&text[marker..]) {
                self.keep(line);
            } else {
                self.hang(line, marker);
            }
            return i + 1;
        }
        if let Some(marker) = org_footnote_definition_marker_len(text) {
            if !text[marker..].is_empty() && keeps_blanks(&text[marker..]) {
                self.keep(line);
            } else {
                self.hang(line, marker);
            }
            return i + 1;
        }
        if let Some(marker) = org_list_marker_len(text) {
            self.item(line, col, indent, marker);
            return i + 1;
        }
        if let Some(end) = self.display_math(i, indent) {
            return end;
        }
        if let Some(marker) = org_plain_link_marker_len(text).filter(|_| !keeps_blanks(text))
            && self.lists.bullets.is_empty()
        {
            // The link stays at the start of its line.
            self.flush();
            if text[marker..].trim().is_empty() {
                self.keep(line);
            } else {
                self.slice(line.start, line.start + marker);
                self.push(line, marker);
            }
            return i + 1;
        }
        self.text(line, indent, left_an_item);
        i + 1
    }

    /// A line of a paragraph.
    fn text(&mut self, line: &Line<'_>, indent: usize, left_an_item: bool) {
        // Blanks of a tab would be made up of spaces on the lines below.
        let tab = line.text[..indent].contains('\t');
        if tab || keeps_blanks(line.text) {
            self.keep(line);
            return;
        }
        // An indented first line above flush ones is a layout of its own.
        let same_indent = self.indented.is_none_or(|bytes| bytes == indent);
        // `- one` above `two :: three` would become an item with a tag.
        let tag = self.hung
            && self.indented.is_none()
            && line.text.contains("::")
            && org_item_tag_end(&format!(" {}", line.text.trim())).is_some();
        // Without its `#+END:` this is text, but Org starts a paragraph here.
        let dynamic = OrgParser::is_dynamic_block_begin(line.text);
        let goes_on = !self.prose.is_empty() && !left_an_item && same_indent && !tag && !dynamic;
        if goes_on {
            self.push(line, 0);
            return;
        }
        self.flush();
        if indent > 0 {
            self.hang(line, indent);
            self.indented = Some(indent);
        } else {
            self.push(line, 0);
        }
    }

    /// `- text`, `1. text`, or `- tag :: text`. `indent` counts the bytes in
    /// front of the bullet, `marker` those up to the text.
    fn item(&mut self, line: &Line<'_>, col: usize, indent: usize, marker: usize) {
        self.lists.bullets.push(col);
        let mut end = marker;
        end += org_item_tag_end(&line.text[marker..]).unwrap_or(0);
        let text = &line.text[end..];
        let edge = !text.is_empty() && keeps_blanks(text);
        // The text below hangs at the marker, which has to be to the right of
        // the bullet. A tab in front of the bullet counts for one column then.
        if line.text[..indent].contains('\t') || edge {
            self.keep(line);
            return;
        }
        if end == marker {
            let wide = end + (text.len() - text.trim_start_matches(' ').len());
            if wide > end && crate::reflow::is_hanging_marker(&line.text[..wide]) {
                end = wide;
            }
        }
        self.hang(line, end);
    }

    /// `#+BEGIN_`, a drawer, or a LaTeX environment that has a closer.
    fn block(&mut self, i: usize) -> Option<usize> {
        let line = &self.lines[i];
        let text = line.text;
        let limit = self.blocks.last().map_or(self.lines.len(), |b| b.end);
        if let Some(name) = OrgParser::block_begin_name(text) {
            let end = Closers::next(self.closers.blocks.get(&name), i, limit)?;
            if name == "SRC" {
                let closer = &self.lines[end];
                self.flush();
                self.regions.push(SpannedRegion::code(
                    self.input,
                    OrgParser::src_language(text),
                    line.span(),
                    ByteSpan::new(line.end, closer.start),
                    closer.span(),
                ));
                return Some(end + 1);
            }
            if !OrgParser::is_container_block_name(&name) {
                self.keep_lines(i, end + 1);
                return Some(end + 1);
            }
            let outside = std::mem::take(&mut self.lists);
            self.blocks.push(OpenBlock { end, outside });
            match OrgParser::block_begin_marker_len(text) {
                Some(marker) if !text[marker..].trim().is_empty() => {
                    self.hang(line, marker);
                    self.flush();
                }
                _ => self.keep(line),
            }
            return Some(i + 1);
        }
        let end = if OrgParser::is_dynamic_block_begin(text) {
            Closers::next(Some(&self.closers.dynamic), i, limit)?
        } else if is_org_drawer_begin(text) {
            Closers::next(Some(&self.closers.drawers), i, limit)?
        } else {
            let (name, behind) = OrgParser::latex_begin_name(text)?;
            if let Some(at) = OrgParser::latex_end_eol_at(text, &name, behind) {
                let cut = at + OrgParser::latex_end_len(&name);
                debug_assert!(text[cut..].trim().is_empty());
                self.keep(line);
                return Some(i + 1);
            }
            let name = name.to_ascii_lowercase();
            Closers::next(self.closers.latex.get(&name), i, limit)?
        };
        self.keep_lines(i, end + 1);
        Some(end + 1)
    }

    /// `$$ ... $$` at the start of a line, or `\\[ ... \\]` anywhere in it.
    fn display_math(&mut self, i: usize, indent: usize) -> Option<usize> {
        let line = &self.lines[i];
        let text = line.text;
        let limit = self.blocks.last().map_or(self.lines.len(), |b| b.end);
        if text.trim_start().starts_with("$$") {
            if text.trim() != "$$" && text.trim_end().ends_with("$$") {
                self.keep(line);
                return Some(i + 1);
            }
            let end = Closers::next(Some(&self.closers.dollars), i, limit)?;
            self.keep_lines(i, end + 1);
            return Some(end + 1);
        }
        let found = Fragments::of(text, 0);
        let end = match (found.open, found.closed.is_empty()) {
            (None, true) => return None,
            (None, false) => i,
            (Some(_), _) => match Closers::next(Some(&self.closers.brackets), i, limit) {
                Some(end) => end,
                None if found.closed.is_empty() => return None,
                None => i,
            },
        };
        // The reflow stage sets a fragment off with a line end, which shows as
        // a blank. Text right in front of it does not allow that. The end of
        // `=code=` or `~code~` is set off all the same.
        let touches = found.closed.iter().map(|(open, _)| *open).chain(found.open);
        let touches = touches.into_iter().any(|open| {
            let before = &text[..open];
            let shut = found.closed.iter().any(|(_, close)| *close == open);
            !(shut || before.trim().is_empty() || before.ends_with([' ', '\t', '=', '~']))
        });
        if touches || keeps_blanks(text) || indent > 0 || !self.lists.bullets.is_empty() {
            // The pieces of a hung line would lose the indent of the item.
            let mut end = end;
            // Another fragment may start behind the closer of this one.
            while end > i
                && let Some(cut) = find_unescaped(self.lines[end].text, 0, "\\]")
                && Fragments::of(self.lines[end].text, cut + 2).open.is_some()
                && let Some(next) = Closers::next(Some(&self.closers.brackets), end, limit)
            {
                end = next;
            }
            self.keep_lines(i, end + 1);
            return Some(end + 1);
        }
        self.flush();
        let (mut at, mut from, mut found) = (i, 0, found);
        loop {
            self.fragments(&self.lines[at], from, &found);
            let next = found
                .open
                .and_then(|_| Closers::next(Some(&self.closers.brackets), at, limit));
            let Some(end) = next else {
                return Some(at + 1);
            };
            // The fragment goes on to its closer on a later line.
            self.keep_lines(at + 1, end);
            let closer = &self.lines[end];
            let cut = find_unescaped(closer.text, 0, "\\]").map_or(0, |at| at + 2);
            if keeps_blanks(&closer.text[cut..]) {
                self.keep(closer);
                return Some(end + 1);
            }
            self.slice(closer.start, closer.start + cut);
            found = Fragments::of(closer.text, cut);
            (at, from) = (end, cut);
        }
    }

    /// Emit `line.text[from..]` with its fragments as structure.
    ///
    /// The blank in front of a fragment goes with it, so that the reflow stage
    /// does not break `is \\[`.
    fn fragments(&mut self, line: &Line<'_>, from: usize, found: &Fragments) {
        let text = line.text;
        let mut at = from;
        let open = found.open.map(|open| (open, text.len()));
        for (open, close) in found.closed.iter().copied().chain(open) {
            let before = text[at..open].trim_end_matches([' ', '\t']);
            let start = if before.trim().is_empty() {
                at
            } else {
                let start = line.start + at;
                OrgParser::emit_prose_slice(self.input, start, before, None, &mut self.regions);
                at + before.len()
            };
            let end = if close == text.len() && found.open.is_some() {
                line.end
            } else {
                line.start + close
            };
            self.slice(line.start + start, end);
            at = close;
        }
        if found.open.is_none() {
            let term = Some(line.terminator_span());
            let start = line.start + at;
            OrgParser::emit_prose_slice(self.input, start, &text[at..], term, &mut self.regions);
        }
    }
}

impl FormatParser for OrgParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let lines = iter_lines(input);
        let mut walk = OrgWalk {
            input,
            lines: &lines,
            closers: Closers::new(&lines),
            regions: Vec::new(),
            prose: ProseBuf::default(),
            span: None,
            term: None,
            hung: false,
            indented: None,
            lists: ListContext::default(),
            blocks: Vec::new(),
        };
        walk.run();
        walk.regions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Region;

    #[test]
    fn simple_prose() {
        let input = "Hello world. This is a test.\nAnother line here.";
        let regions = OrgParser.parse(input);
        assert_eq!(
            regions,
            vec![Region::Prose(
                "Hello world. This is a test.\nAnother line here.".to_string()
            )]
        );
    }

    #[test]
    fn preserves_blocks() {
        let input = "Some prose.\n#+BEGIN_SRC python\nprint('hello')\n#+END_SRC\nMore prose.";
        let regions = OrgParser.parse(input);
        assert_eq!(regions.len(), 3);
        assert!(matches!(&regions[0], Region::Prose(_)));
        match &regions[1] {
            Region::Code {
                lang,
                header,
                body,
                footer,
            } => {
                assert_eq!(lang.as_deref(), Some("python"));
                assert_eq!(header, "#+BEGIN_SRC python\n");
                assert_eq!(body, "print('hello')\n");
                assert_eq!(footer, "#+END_SRC\n");
            }
            other => panic!("expected Region::Code, got {other:?}"),
        }
        assert!(matches!(&regions[2], Region::Prose(_)));
    }

    #[test]
    fn preserves_keywords() {
        let input = "#+TITLE: My Document\n#+AUTHOR: Someone\n\nSome text here.";
        let regions = OrgParser.parse(input);
        assert!(matches!(&regions[0], Region::Structure(_)));
        assert!(matches!(&regions[1], Region::Structure(_)));
    }

    #[test]
    fn headline_is_structure_not_prose() {
        let input = "* TODO This is a headline";
        let regions = OrgParser.parse(input);
        assert_eq!(regions.len(), 1);
        assert_eq!(
            regions[0],
            Region::Structure("* TODO This is a headline".to_string())
        );
    }

    #[test]
    fn multi_sentence_headline_stays_one_line() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "** Multi sentence. Second sentence in title\nbody prose. Second body.\n";
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.lines()
                .any(|l| l == "** Multi sentence. Second sentence in title"),
            "headline must stay one line, got:\n{out}"
        );
        assert!(
            !out.contains("** Multi sentence.\nSecond"),
            "must not orphan second title sentence without stars:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn headline_trailing_angle_bracket_round_trips() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "* TODO R4 :: snapshot field is Box[T], not Vec[T]\nbody\n";
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Vec[T]"),
            "trailing `>` must survive formatting, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn verbatim_inner_equals_does_not_orphan_closer() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        // The period after `note.` is inside the first span. Closing on the
        // inner `=` would emit a line that starts with `=` and leave the
        // document's markup unterminated.
        let input = "so =x = 1 -- note.= reflows while =s = \"x\"= does not.\n";
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "verbatim spans with inner `=` must stay one sentence, got:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l.starts_with('=')),
            "must not orphan a closer onto its own line, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn bold_emphasis_with_period_does_not_become_headline() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "End of first. *Bold spans period. Continues* after.\n";
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        // Emphasis with an internal period must stay on one line; splitting
        // would leave a line starting with `*Bold` and a dangling closer.
        let bold_lines: Vec<_> = out
            .lines()
            .filter(|l| l.contains("*Bold") || l.contains("Continues*"))
            .collect();
        assert_eq!(
            bold_lines.len(),
            1,
            "bold emphasis must not split across lines, got:\n{out}"
        );
        assert!(bold_lines[0].contains("*Bold spans period. Continues*"));
        // Org headlines are stars + space; ensure we never introduce one.
        for line in out.lines() {
            let stars = line.chars().take_while(|c| *c == '*').count();
            if stars > 0 {
                let rest = &line[stars..];
                assert!(
                    !rest.starts_with(' ') || rest.trim().is_empty() || line.starts_with("* "),
                    "unexpected star-line: {line}"
                );
            }
        }
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn table_preserved() {
        let input = "| Name | Age |\n|------+-----|\n| Alice | 30 |";
        let regions = OrgParser.parse(input);
        assert!(regions.iter().all(|r| matches!(r, Region::Structure(_))));
    }

    #[test]
    fn list_item_split() {
        let input = "- First item text\n- Second item text";
        let regions = OrgParser.parse(input);
        // Each list item: Structure(marker) + Prose(text) + Structure(\n)
        // The last item has no trailing newline, so no final Structure(\n).
        assert_eq!(regions.len(), 5);
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(regions[1], Region::Prose("First item text".to_string()));
    }

    /// GitHub #320: Emacs `org-item-re` accepts a bullet at EOL.
    #[test]
    fn empty_list_item_at_eol_is_structure() {
        let input =
            "Intro sentence here. Another intro sentence.\n-\nAfter empty item. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "-")),
            "lone - at EOL must be a list marker, got {regions:?}"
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

    #[test]
    fn tab_after_item_bullet_stays_a_list() {
        // Emacs org-item-re: bullet then [ \t]+ or EOL.
        let input = "See the note below and keep reading.\n-\tTab after the bullet. Second sentence stays in the item.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "-\t")),
            "tab after a dash is the item marker, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| {
                matches!(r, Region::Prose(p) if p.contains("Tab after the bullet.") && !p.contains("keep reading"))
            }),
            "item body stays apart from the intro, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("-\tTab after the bullet.\n"),
            "item body still splits, got:\n{out}"
        );
        assert!(
            out.contains("Second sentence stays in the item."),
            "second sentence stays in the item, got:\n{out}"
        );
        assert!(
            !out.lines()
                .any(|l| l.contains("keep reading") && l.contains("Tab after")),
            "tab item must not join the intro, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn org_nested_item_returns_to_the_parent() {
        // A line indented like the child bullet ends the child and
        // stays in the parent. It must not join the flush paragraph.
        let input = "- Parent item\n  1. Child item\n  back in the parent\nAfter.\n";
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 40,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines()
                .any(|l| l.contains("back in the parent") && l.contains("After")),
            "parent continuation must not join the following paragraph, got:\n{out}"
        );
        assert!(
            out.contains("back in the parent"),
            "parent line must stay, got:\n{out}"
        );
        assert!(
            !out.lines()
                .any(|l| l.contains("Child") && l.contains("back in the parent")),
            "the line returns to the parent, not the child, got:\n{out}"
        );
        assert!(
            out.lines().any(|l| l.starts_with("After")),
            "flush line ends the list, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn org_item_ends_at_bullet_column() {
        // Org manual: an item ends before the next line indented less
        // than or equal to its bullet. A two-space line stays in a
        // column-0 ordered item. The flush line does not.
        let input = "1. Ordered item text\n  still inside here\nplus outside text.\n";
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines()
                .any(|l| l.contains("still") && l.contains("plus")),
            "continuation must not join the following paragraph, got:\n{out}"
        );
        assert!(
            out.contains("still inside"),
            "indented line must stay, got:\n{out}"
        );
        assert!(
            out.lines().any(|l| l.starts_with("plus outside")),
            "flush line ends the item, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn org_list_second_paragraph_stays_in_the_item() {
        // org-list-end-re: one blank stays in the item; two blanks end it.
        let input = concat!(
            "- First paragraph in the item. It has two sentences.\n",
            "\n",
            "  Second paragraph stays in the item. Another sentence.\n",
            "\n",
            "\n",
            "After the list. Next sentence.\n",
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        let second = out
            .lines()
            .find(|l| l.contains("Second paragraph"))
            .unwrap_or("");
        assert!(
            second.starts_with(' ') || second.starts_with('\t'),
            "second item paragraph must stay indented, got:\n{out}"
        );
        assert!(
            out.lines().any(|l| l.starts_with("After the list.")),
            "two blanks end the list, got:\n{out}"
        );
        assert!(
            out.contains("Next sentence."),
            "prose after the list must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn numbered_empty_item_at_eol_is_structure_not_uax() {
        let input =
            "Intro sentence here. Another intro sentence.\n1.\nAfter empty item. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "1.")),
            "1. at EOL must be a list marker, not a UAX sentence, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("1."))),
            "1. at EOL must not stay Prose, got {regions:?}"
        );
    }

    #[test]
    fn column_0_star_at_eol_is_not_a_list() {
        let input =
            "Intro sentence here. Another intro sentence.\n*\nAfter empty item. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "*")),
            "column-0 * is a headline, not a list, got {regions:?}"
        );
    }

    #[test]
    fn list_item_continuation() {
        let input = "- First sentence of item.\n  Continuation of the same item.\n- Second item";
        let regions = OrgParser.parse(input);
        // First item: Structure("- ") + Prose + Structure("\n")
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("First sentence of item.\nContinuation of the same item.".to_string())
        );
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        // Second item: Structure("- ") + Prose("Second item") + Structure("\n")
        assert_eq!(regions[3], Region::Structure("- ".to_string()));
        assert_eq!(regions[4], Region::Prose("Second item".to_string()));
    }

    #[test]
    fn drawer_preserved() {
        let input = ":PROPERTIES:\n:ID: abc123\n:END:\nSome text.";
        let regions = OrgParser.parse(input);
        assert!(matches!(&regions[0], Region::Structure(_))); // :PROPERTIES:
        assert!(matches!(&regions[1], Region::Structure(_))); // :ID:
        assert!(matches!(&regions[2], Region::Structure(_))); // :END:
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Some text."))),
            "text after :END: must stay Prose, got: {regions:?}"
        );
    }

    #[test]
    fn latex_environment_preserved() {
        let input = "Some text.\n\\begin{equation}\nx = 5\n\\end{equation}\nMore text.";
        let regions = OrgParser.parse(input);
        // Prose, Structure(\begin), Structure(x=5), Structure(\end), Prose
        assert!(matches!(&regions[0], Region::Prose(_)));
        assert!(matches!(&regions[1], Region::Structure(s) if s.contains("\\begin{equation}")));
        assert!(matches!(&regions[2], Region::Structure(s) if s.contains("x = 5")));
        assert!(matches!(&regions[3], Region::Structure(s) if s.contains("\\end{equation}")));
        assert!(matches!(&regions[4], Region::Prose(_)));
    }

    fn org_cfg() -> crate::FormatConfig {
        crate::FormatConfig {
            format: crate::format::Format::Org,
            ..Default::default()
        }
        .without_safety_backstops()
    }

    #[test]
    fn org_line_break_at_matches_element_parser() {
        assert_eq!(org_line_break_at(r"sentence.\\"), Some(9));
        assert_eq!(org_line_break_at("sentence.\\\\  \t"), Some(9));
        assert_eq!(org_line_break_at(r"\\"), Some(0));
        assert_eq!(org_line_break_at("foo\\"), None);
        assert_eq!(org_line_break_at(r"foo\\[2ex]"), None);
        assert_eq!(org_line_break_at("no break"), None);
        assert_eq!(org_line_break_at(r"words \\ inside"), None);
        assert_eq!(org_line_break_at(r"display \["), None);
        // Last two backslashes are the break; the first pair stays in prose.
        assert_eq!(org_line_break_at(r"sentence.\\\\"), Some(11));
        assert!(is_org_line_break_structure("\\\\\n"));
        assert!(is_org_line_break_structure("\\\\  \n"));
        assert!(is_org_line_break_structure("\\\\\r\n"));
        assert!(!is_org_line_break_structure("\\\n"));
        assert!(!is_org_line_break_structure("\\\\[2ex]\n"));
    }

    #[test]
    fn display_math_preserved() {
        let input = "Some text.\n\\[\nx = 5\n\\]\nMore text.";
        let regions = OrgParser.parse(input);
        assert!(matches!(&regions[0], Region::Prose(_)));
        assert!(matches!(&regions[1], Region::Structure(s) if s.contains("\\[")));
        assert!(matches!(&regions[2], Region::Structure(s) if s.contains("x = 5")));
        assert!(matches!(&regions[3], Region::Structure(s) if s.contains("\\]")));
        assert!(matches!(&regions[4], Region::Prose(_)));
    }

    #[test]
    fn dollar_dollar_display_math_is_structure_not_prose() {
        let input = "$$\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n$$\n";
        let regions = OrgParser.parse(input);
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
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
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
    }

    #[test]
    fn dollar_dollar_two_sentences_do_not_split() {
        use crate::format_text;

        let input =
            "$$\nFirst sentence. Second sentence that would split if this were prose.\n$$\n";
        let out = format_text(input, &org_cfg()).unwrap();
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
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn dollar_dollar_single_line_display_is_structure() {
        use crate::format_text;

        let input = "Before the math. More before.\n$$E = mc^2$$\nAfter the math. More after.\n";
        let regions = OrgParser.parse(input);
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
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("$$E = mc^2$$"),
            "single-line $$ must stay intact, got:\n{out}"
        );
        assert!(
            out.contains("Before the math.\nMore before."),
            "surrounding prose must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn bracket_display_math_still_structure() {
        use crate::format_text;

        let input = "\\[\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n\\]\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a long sentence that must stay inside display math")
            )),
            "\\[ body must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("This is a long sentence that must stay inside display math")
            )),
            "\\[ body must not become Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(
                "\\[\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n\\]"
            ),
            "\\[ display math must stay a structure block, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn inline_single_dollar_math_is_still_prose() {
        use crate::format_text;

        let input = "See $x = 1$ here. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("$x = 1$"))),
            "inline $...$ must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See $x = 1$ here.\nNext sentence."),
            "inline $...$ must not open display math, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn export_snippet_preserved() {
        let input = "Text before.\n@@latex:\\newpage@@\nText after.";
        let regions = OrgParser.parse(input);
        assert!(matches!(&regions[0], Region::Prose(_)));
        assert!(matches!(&regions[1], Region::Structure(s) if s.contains("@@latex:")));
        assert!(matches!(&regions[2], Region::Prose(_)));
    }

    #[test]
    fn export_snippet_trailing_prose_stays_prose() {
        let input = "@@latex:\\newpage@@ After the snippet. Next.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("@@latex:\\newpage@@")
                        && s.contains("After the snippet.")
                        && s.contains("Next.")
            )),
            "trailing prose after a snippet must stay Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("After the snippet.")
            )),
            "trailing prose must not freeze as Structure, got {regions:?}"
        );
    }

    #[test]
    fn nested_latex_envs() {
        let input = "Prose.\n\\begin{align}\na &= b \\\\\nc &= d\n\\end{align}\nMore prose.";
        let regions = OrgParser.parse(input);
        assert!(matches!(&regions[0], Region::Prose(_)));
        // All lines inside align are structure
        let struct_count = regions
            .iter()
            .filter(|r| matches!(r, Region::Structure(_)))
            .count();
        assert!(struct_count >= 4); // \begin, two content lines, \end
    }

    #[test]
    fn list_multi_sentence_hangs_and_rejoins() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "- One. Two.\n";
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, "- One.\n  Two.\n");
        let second = format_text(&out, &cfg).unwrap();
        assert_eq!(second, out, "format_text twice must equal once");

        let regions = OrgParser.parse(&out);
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(regions[1], Region::Prose("One.\nTwo.".to_string()));
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        assert_eq!(regions.len(), 3);
    }

    #[test]
    fn nested_list_stays_two_items_after_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "1. Parent one. Parent two.\n   - Child one. Child two.\n";
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            "1. Parent one.\n   Parent two.\n   - Child one.\n     Child two.\n"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let regions = OrgParser.parse(&out);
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
        assert_eq!(regions.len(), 6);
    }

    /// Ticket fixture (Format::Org / GitHub #110): indented `* ` is a child
    /// list item (Structure marker + Prose hang), not a parent continuation.
    fn wci8_indented_star_list_fixture() -> &'static str {
        "- Parent one. Parent two.\n  * Child one. Child two.\n"
    }

    #[test]
    fn indented_star_list_is_not_parent_continuation() {
        let input = wci8_indented_star_list_fixture();
        let regions = OrgParser.parse(input);
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("Parent one. Parent two.".to_string())
        );
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        assert_eq!(regions[3], Region::Structure("  * ".to_string()));
        assert_eq!(
            regions[4],
            Region::Prose("Child one. Child two.".to_string())
        );
        assert_eq!(regions[5], Region::Structure("\n".to_string()));
        assert_eq!(regions.len(), 6);
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("* Child")
            )),
            "indented * child must not join the parent Prose, got: {regions:?}"
        );
    }

    #[test]
    fn indented_star_list_hangs_and_rejoins() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = wci8_indented_star_list_fixture();
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            "- Parent one.\n  Parent two.\n  * Child one.\n    Child two.\n"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let regions = OrgParser.parse(&out);
        assert_eq!(regions[0], Region::Structure("- ".to_string()));
        assert_eq!(
            regions[1],
            Region::Prose("Parent one.\nParent two.".to_string())
        );
        assert_eq!(regions[2], Region::Structure("\n".to_string()));
        assert_eq!(regions[3], Region::Structure("  * ".to_string()));
        assert_eq!(
            regions[4],
            Region::Prose("Child one.\nChild two.".to_string())
        );
        assert_eq!(regions[5], Region::Structure("\n".to_string()));
        assert_eq!(regions.len(), 6);
    }

    #[test]
    fn column_zero_star_stays_headline_not_list() {
        let input = "* Child one. Child two.\n";
        let regions = OrgParser.parse(input);
        assert_eq!(
            regions,
            vec![Region::Structure("* Child one. Child two.\n".to_string())]
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Child"))),
            "column-0 * must stay a headline, got: {regions:?}"
        );
    }

    #[test]
    fn column_zero_star_headline_keeps_indented_star_child() {
        use crate::format_text;

        let input = "* Parent one. Parent two.\n  * Child one. Child two.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.trim_end() == "* Parent one. Parent two."
            )),
            "column-0 * must stay a headline, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  * ")),
            "indented * under a headline is still a list, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.lines().any(|l| l == "* Parent one. Parent two."),
            "headline must not reflow as a list, got:\n{out}"
        );
        assert!(
            out.contains("  * Child one.\n    Child two."),
            "indented * child must hang, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Quote containing example: `#+END_EXAMPLE` must not close the quote.
    fn quote_with_nested_example() -> &'static str {
        concat!(
            "#+BEGIN_QUOTE\n",
            "Quoted one. Quoted two.\n",
            "#+BEGIN_EXAMPLE\n",
            "foo. bar.\n",
            "#+END_EXAMPLE\n",
            "Still quoted. More quoted.\n",
            "#+END_QUOTE\n",
            "After. Next.\n",
        )
    }

    #[test]
    fn nested_example_does_not_close_quote_by_any_end() {
        let input = quote_with_nested_example();
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("#+BEGIN_QUOTE"))),
            "quote opener must stay Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("#+END_QUOTE"))),
            "matching #+END_QUOTE must stay Structure, not prose: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Quoted one.") && p.contains("Quoted two.")
            )),
            "quote body must be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Still quoted") && p.contains("More quoted")
            )),
            "post-example quote body must stay Prose inside the quote: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("foo. bar."))),
            "EXAMPLE body must stay Structure: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("#+END_QUOTE") || p.contains("foo. bar.")
            )),
            "quote closer and EXAMPLE body must not become Prose: {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            prose
                .iter()
                .any(|p| p.contains("After.") && p.contains("Next.")),
            "prose after the quote must remain Prose, got: {regions:?}"
        );
    }

    #[test]
    fn nested_example_in_quote_closes_by_name_only() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = quote_with_nested_example();
        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Quoted one.\nQuoted two."),
            "quoted sentences must reflow inside the quote fence, got:\n{out}"
        );
        assert!(
            out.contains("foo. bar."),
            "EXAMPLE body must not reflow, got:\n{out}"
        );
        assert!(
            !out.contains("foo.\nbar."),
            "EXAMPLE must stay literal, got:\n{out}"
        );
        assert!(
            out.contains("Still quoted.\nMore quoted."),
            "text after nested EXAMPLE must reflow inside the quote, got:\n{out}"
        );
        assert!(
            out.contains("#+END_QUOTE\nAfter.\nNext.\n")
                || out.ends_with("#+END_QUOTE\nAfter.\nNext."),
            "real closer stays a fence; following prose reflows, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// Ticket fixture (Format::Org): quote inner is Prose.
    fn quote_inner_prose_fixture() -> &'static str {
        concat!(
            "#+BEGIN_QUOTE\n",
            "Quoted one. Quoted two.\n",
            "#+END_QUOTE\n",
        )
    }

    /// Ticket fixture (Format::Org): nested SRC inside quote.
    fn quote_nested_src_fixture() -> &'static str {
        concat!(
            "#+BEGIN_QUOTE\n",
            "Before.\n",
            "\n",
            "#+BEGIN_SRC python\n",
            "print(\"a. b\")\n",
            "#+END_SRC\n",
            "\n",
            "After quote. More.\n",
            "#+END_QUOTE\n",
        )
    }

    #[test]
    fn quote_block_inner_is_prose_not_structure() {
        let input = quote_inner_prose_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("#+BEGIN_QUOTE"))),
            "quote opener must stay Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("#+END_QUOTE"))),
            "quote closer must stay Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Quoted one.") && p.contains("Quoted two.")
            )),
            "quote inner must be Prose, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Quoted one."))),
            "quote inner must not be Structure, got: {regions:?}"
        );
    }

    #[test]
    fn quote_block_inner_prose_reflows() {
        use crate::format_text;

        let input = quote_inner_prose_fixture();
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("#+BEGIN_QUOTE\nQuoted one.\nQuoted two.\n#+END_QUOTE"),
            "quoted sentences must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn quote_block_nested_src_closes_only_src() {
        use crate::format_text;

        let input = quote_nested_src_fixture();
        let regions = OrgParser.parse(input);
        match regions.iter().find(|r| matches!(r, Region::Code { .. })) {
            Some(Region::Code {
                lang,
                body,
                header,
                footer,
            }) => {
                assert_eq!(lang.as_deref(), Some("python"));
                assert!(header.contains("#+BEGIN_SRC"));
                assert!(body.contains("print(\"a. b\")"));
                assert!(footer.contains("#+END_SRC"));
            }
            other => panic!("nested SRC must be Code, got {regions:?} (found {other:?})"),
        }
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After quote.") && p.contains("More.")
            )),
            "quote prose after SRC must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("print"))),
            "SRC body must not leak as Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("print(\"a. b\")"),
            "SRC body must not reflow, got:\n{out}"
        );
        assert!(
            !out.contains("a.\nb"),
            "SRC body must not split at the period, got:\n{out}"
        );
        assert!(
            out.contains("After quote.\nMore."),
            "quote prose after SRC must reflow, got:\n{out}"
        );
        assert!(
            out.contains("#+BEGIN_QUOTE") && out.contains("#+END_QUOTE"),
            "quote fences must remain, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn verse_block_inner_is_structure_not_reflowed_prose() {
        use crate::format_text;

        let input = "#+BEGIN_VERSE\nGreat clouds overhead\nTiny black birds rise and fall\n#+END_VERSE\nAfter. Next.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("Great clouds overhead")
            )),
            "verse inner must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Great clouds overhead")
            )),
            "verse inner must not be reflowed Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("Great clouds overhead\nTiny black birds rise and fall"),
            "verse lines must stay separate, got:\n{out}"
        );
        assert!(
            !out.contains("Great clouds overhead Tiny black birds"),
            "verse must not join lines with a space, got:\n{out}"
        );
        assert!(
            out.contains("#+END_VERSE\nAfter.\nNext."),
            "prose after verse must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn verse_two_sentence_line_stays_one_physical_line() {
        use crate::format_text;

        let input =
            "#+BEGIN_VERSE\nFirst line. Second line.\n#+END_VERSE\nAfter the block. Next.\n";
        let spanned = OrgParser.parse_full(input);
        let verse_structure = spanned.iter().any(|s| {
            matches!(
                &s.region,
                Region::Structure(t) if t.contains("First line.") && t.contains("Second line.")
            )
        });
        assert!(
            verse_structure,
            "verse line must be Structure, got: {spanned:?}"
        );
        assert!(
            !spanned
                .iter()
                .any(|s| { matches!(&s.region, Region::Prose(p) if p.contains("First line.")) }),
            "verse inner must not be reflowed Prose, got: {spanned:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("#+BEGIN_VERSE\nFirst line. Second line.\n#+END_VERSE"),
            "verse line must stay one physical line, got:\n{out}"
        );
        assert!(
            !out.contains("First line.\nSecond line."),
            "must not invent a verse line break, got:\n{out}"
        );
        assert!(
            out.contains("#+END_VERSE\nAfter the block.\nNext."),
            "prose after verse must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn center_block_inner_prose_reflows() {
        use crate::format_text;

        let input = "#+BEGIN_CENTER\nCentered one. Centered two.\n#+END_CENTER\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Centered one.") && p.contains("Centered two.")
            )),
            "center inner must be Prose, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Centered one."))),
            "center inner must not be Structure, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("#+BEGIN_CENTER\nCentered one.\nCentered two.\n#+END_CENTER"),
            "center inner must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn example_export_comment_do_not_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        }
        .without_safety_backstops();
        for (name, body) in [
            ("EXAMPLE", "foo. bar."),
            ("EXPORT", "<p>Hello. World.</p>"),
            ("COMMENT", "Secret one. Secret two."),
            ("VERSE", "First line. Second line."),
        ] {
            let input = format!("#+BEGIN_{name}\n{body}\n#+END_{name}\nAfter. Next.\n");
            let out = format_text(&input, &cfg).unwrap();
            assert!(
                out.contains(body),
                "{name} body must not reflow, got:\n{out}"
            );
            assert!(
                out.contains(&format!("#+END_{name}\nAfter.\nNext.")),
                "{name} closer is name-matched; following prose reflows, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }

    /// Ticket fixture (Format::Org): `:See also:` is not a drawer,
    /// `: text` is fixed-width, `-----` is a rule.
    fn drawer_fixed_width_rule_fixture() -> &'static str {
        concat!(
            ":See also:\n",
            "This is a note. Second sentence.\n",
            "After the note. More.\n",
            "\n",
            ": First sentence. Second sentence.\n",
            "\n",
            "End of section.\n",
            "-----\n",
            "Start of next. More.\n",
        )
    }

    #[test]
    fn see_also_is_not_a_drawer() {
        use crate::format_text;

        let input = drawer_fixed_width_rule_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("This is a note.") && p.contains("Second sentence.")
            )),
            ":See also: must not swallow following prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a note.")
            )),
            "notes after :See also: must not be drawer Structure, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("This is a note.\nSecond sentence."),
            ":See also: must not swallow notes as a drawer, got:\n{out}"
        );
        assert!(
            out.contains("After the note.\nMore."),
            "prose after :See also: must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn fixed_width_colon_space_is_structure() {
        use crate::format_text;

        // Isolated from any `:NAME:` so origin/main cannot pass by swallowing.
        let input = ": First sentence. Second sentence.\nAfter fixed. More after.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(": First sentence. Second sentence.")
            )),
            "fixed-width : text must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("First sentence.")
            )),
            "fixed-width must not be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After fixed.") && p.contains("More after.")
            )),
            "prose after fixed-width must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(": First sentence. Second sentence."),
            "fixed-width must keep the colon and not wrap, got:\n{out}"
        );
        assert!(
            !out.contains("First sentence.\nSecond sentence."),
            "fixed-width must not split as prose, got:\n{out}"
        );
        assert!(
            out.contains("After fixed.\nMore after."),
            "prose after fixed-width must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn horizontal_rule_is_structure_boundary() {
        use crate::format_text;

        let input = "End of section.\n-----\nStart of next. More.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "-----")),
            "----- must be Structure (rule), got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("-----"))),
            "----- must not join surrounding prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("End of section.\n-----\nStart of next."),
            "----- must stay a rule boundary, got:\n{out}"
        );
        assert!(
            out.contains("Start of next.\nMore."),
            "prose after the rule must reflow independently, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn table_rule_is_structure_boundary() {
        use crate::format_text;

        let input = "+-----+\nFirst line. Second line.\n+-----+\nAfter the block. Next.\n";
        let regions = OrgParser.parse(input);
        assert_eq!(
            regions
                .iter()
                .filter(|r| matches!(r, Region::Structure(s) if s.trim() == "+-----+"))
                .count(),
            2,
            "each +---+ line must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("+-----+"))),
            "+---+ must not join surrounding prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("First line.") && p.contains("Second line.")
            )),
            "prose between table-rules must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("+-----+\nFirst line.\nSecond line.\n+-----+\nAfter the block.\nNext."),
            "table-rule stays unjoined; flanking prose still splits, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn table_rule_does_not_steal_pipe_rows_or_horizontal_rules() {
        use crate::format_text;

        let input =
            "| Name | Age |\n|------+-----|\n| Alice | 30 |\n-----\nAfter the rule. Next.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("|------+-----|")
            )),
            "pipe table rule-row must stay a table row, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "-----")),
            "----- must stay a horizontal rule, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(
                "| Name | Age |\n|------+-----|\n| Alice | 30 |\n-----\nAfter the rule.\nNext."
            ),
            "pipe tables and ----- stay unchanged; following prose splits, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn named_drawer_still_structure_until_end() {
        use crate::format_text;

        let input = ":LOGBOOK:\nCLOCK: [2026-01-01] First. Second.\n:END:\nAfter drawer. More.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(":LOGBOOK:"))),
            "named drawer opener must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("CLOCK:") && s.contains("First. Second.")
            )),
            "drawer body must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("First. Second."))),
            "drawer body must not become Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(":LOGBOOK:\nCLOCK: [2026-01-01] First. Second.\n:END:"),
            "real :NAME: drawer must not reflow, got:\n{out}"
        );
        assert!(
            out.contains("After drawer.\nMore."),
            "prose after :END: must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// GitHub #318 / snapper-p6ng: NAME is hyphen, underscore, or word.
    #[test]
    fn is_org_drawer_begin_matches_emacs_word_hyphen() {
        assert!(is_org_drawer_begin(":LOG1:"));
        assert!(is_org_drawer_begin(":föö:"));
        assert!(is_org_drawer_begin(":1:"));
        assert!(is_org_drawer_begin(":ID2:"));
        assert!(is_org_drawer_begin(":LOGBOOK:"));
        assert!(is_org_drawer_begin("  :LOG1:  "));
        assert!(!is_org_drawer_begin(":END:"));
        assert!(!is_org_drawer_begin(":end:"));
        assert!(!is_org_drawer_begin(":See also:"));
        assert!(!is_org_drawer_begin(": text"));
        assert!(!is_org_drawer_begin(":"));
        assert!(!is_org_drawer_begin("::"));
    }

    /// GitHub #318 / snapper-p6ng: Emacs `org-element-drawer-re` NAME is
    /// `(any ?- ?_ word)`, so digits and unicode letters open a drawer.
    #[test]
    fn word_char_drawer_names_are_structure_until_end() {
        use crate::format_text;

        for name in ["LOG1", "föö", "1", "ID2"] {
            let input = format!(":{name}:\npayload text. More text.\n:END:\nAfter drawer. Next.\n");
            let regions = OrgParser.parse(&input);
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s.contains(&format!(":{name}:")))),
                ":{name}: must be a drawer opener, got: {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains("payload text. More text.")
                )),
                ":{name}: body must stay Structure, got: {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains("payload text.")
                )),
                ":{name}: body must not become Prose, got: {regions:?}"
            );
            let out = format_text(&input, &org_cfg()).unwrap();
            assert!(
                out.contains(&format!(":{name}:\npayload text. More text.\n:END:")),
                ":{name}: drawer must not reflow, got:\n{out}"
            );
            assert!(
                out.contains("After drawer.\nNext."),
                "prose after :{name}: :END: must reflow, got:\n{out}"
            );
            assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
        }
    }

    #[test]
    fn gyoz_fixture_does_not_swallow_or_drop_colon() {
        use crate::format_text;

        let input = drawer_fixed_width_rule_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(": First sentence. Second sentence.")
            )),
            "fixed-width line in the ticket fixture must be Structure, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "-----")),
            "rule in the ticket fixture must be Structure, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("This is a note.\nSecond sentence."),
            ":See also: must not swallow following prose, got:\n{out}"
        );
        assert!(
            out.contains("After the note.\nMore."),
            "sentences after the note must reflow, got:\n{out}"
        );
        assert!(
            out.lines()
                .any(|l| l == ": First sentence. Second sentence."),
            "fixed-width must keep the leading colon, got:\n{out}"
        );
        assert!(
            out.contains("End of section.\n-----\nStart of next.\nMore."),
            "rule is a boundary; following prose reflows, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org): same-line `\[...\]` is Structure;
    /// same-line `\begin{NAME}...\end{NAME}` must not swallow following prose.
    fn dvg8_fixture() -> &'static str {
        concat!(
            "The root is \\[ x = a.b \\] today. Next claim.\n",
            "\n",
            "Prose before.\n",
            "\\begin{equation} x = 1 \\end{equation}\n",
            "This must stay prose. Second sentence.\n",
        )
    }

    #[test]
    fn display_closer_is_not_hidden_by_a_paired_marker() {
        use crate::format_text;

        // Backstops off: these assert the formatter's own bytes.
        let cfg = org_cfg();

        // (a) `=` opens inside the fragment and the closer sits after `\]`.
        let multi = "\\[\nx =1\\] then =y=.\n";
        let multi_out = format_text(multi, &cfg).unwrap();
        assert_eq!(
            multi_out, multi,
            "multi-line \\[ must not join into prose, got:\n{multi_out}"
        );
        assert!(
            !multi_out.contains("\\[ x =1\\]"),
            "must not fuse the opener onto the next line, got:\n{multi_out}"
        );
        let multi_regions = OrgParser.parse(multi);
        assert!(
            multi_regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("x =1\\]"))),
            "\\] after an interior = must close the fragment, got: {multi_regions:?}"
        );
        assert!(
            !multi_regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("\\["))),
            "the fragment must not be prose, got: {multi_regions:?}"
        );
        assert_eq!(format_text(&multi_out, &cfg).unwrap(), multi_out);

        // (b) The same fragment on a list continuation keeps its hang.
        let hung = "- Note.\n  \\[\n  x =1\\] then =y=.\n";
        let hung_out = format_text(hung, &cfg).unwrap();
        assert_eq!(hung_out, hung, "two-space hang must stay, got:\n{hung_out}");
        assert!(
            hung_out.contains("  \\[\n  x =1\\]"),
            "continuation indent must survive, got:\n{hung_out}"
        );
        assert_eq!(format_text(&hung_out, &cfg).unwrap(), hung_out);

        // (c) `\` is a post character, so `=cmd=` ends and `\[` keeps its break.
        let cmd = "=cmd=\\[x = 1.\\] and =ok=\n";
        let cmd_out = format_text(cmd, &cfg).unwrap();
        assert_eq!(
            cmd_out, "=cmd=\n\\[x = 1.\\] and =ok=\n",
            "break before \\[ must stay, got:\n{cmd_out}"
        );
        let cmd_regions = OrgParser.parse(cmd);
        assert!(
            cmd_regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p == "=cmd=")),
            "=cmd= must end before the fragment, got: {cmd_regions:?}"
        );
        assert!(
            cmd_regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "\\[x = 1.\\]")),
            "\\[x = 1.\\] must be its own structure, got: {cmd_regions:?}"
        );
        assert_eq!(format_text(&cmd_out, &cfg).unwrap(), cmd_out);

        // A `=` inside `\[...\]` does not hide the closer or split on the period.
        let paper = "\\[E =mc^2.\\] in =paper=\n";
        let paper_out = format_text(paper, &cfg).unwrap();
        assert_eq!(
            paper_out, paper,
            "period inside \\[ must not split, got:\n{paper_out}"
        );
        let paper_regions = OrgParser.parse(paper);
        assert!(
            paper_regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("E =mc^2."))),
            "\\[E =mc^2.\\] must be structure, got: {paper_regions:?}"
        );
        assert!(
            paper_regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("=paper="))),
            "=paper= stays after the fragment, got: {paper_regions:?}"
        );
        assert!(
            !paper_regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("mc^2"))),
            "the interior = must not pull the fragment into prose, got: {paper_regions:?}"
        );
        assert_eq!(format_text(&paper_out, &cfg).unwrap(), paper_out);

        // Parent 29950b87 keeps this on one line. The closer is hidden
        // inside `=mc^2.\] in =paper=`, so the sentence after `=paper=.`
        // never breaks.
        let see = "See \\[E =mc^2.\\] in =paper=. Next claim.\n";
        let see_out = format_text(see, &cfg).unwrap();
        assert_eq!(
            see_out, "See \\[E =mc^2.\\] in =paper=.\nNext claim.\n",
            "following sentence must break, got:\n{see_out}"
        );
        assert!(
            !see_out.contains("mc^2.\n"),
            "must not split inside the fragment, got:\n{see_out}"
        );
        assert_eq!(format_text(&see_out, &cfg).unwrap(), see_out);

        // `Result.` sits inside the fragment. Parent keeps a following
        // sentence on that same line; the closer has to end the fragment
        // before `=paper=.` can break.
        let result = "Result is \\[Result. E =mc^2.\\] in =paper=. Next claim.\n";
        let result_out = format_text(result, &cfg).unwrap();
        assert_eq!(
            result_out, "Result is \\[Result. E =mc^2.\\] in =paper=.\nNext claim.\n",
            "Result. must stay inside \\[...\\], got:\n{result_out}"
        );
        assert!(
            !result_out.contains("Result.\n"),
            "must not break at the interior period, got:\n{result_out}"
        );
        assert_eq!(format_text(&result_out, &cfg).unwrap(), result_out);
    }

    #[test]
    fn verbatim_bracket_on_a_list_continuation_stays_prose() {
        use crate::format_text;

        // formats.org inline-token bullet: the second sentence holds
        // `=\[...\]=`. A list continuation used to see that `\[` as display
        // math, so the sentence break changed the region tree and the
        // render check left the line unchanged.
        let input = "- Fragments stay one token. Same-line =\\[...\\]= is Structure\n";
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, "- Fragments stay one token.\n  Same-line =\\[...\\]= is Structure\n",
            "verbatim \\[ must reflow inside the item, got:\n{out}"
        );
        let regions = OrgParser.parse(&out);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("=\\[...\\]="))),
            "verbatim display brackets stay prose, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("\\["))),
            "verbatim \\[ must not become display-math structure, got: {regions:?}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let para = "See =\\[ x = 1. \\]= today. Next claim.\n";
        let para_out = format_text(para, &cfg).unwrap();
        assert!(
            para_out.contains("=\\[ x = 1. \\]="),
            "paragraph verbatim must stay one token, got:\n{para_out}"
        );
        assert!(
            !para_out.contains("x = 1.\n"),
            "must not split inside verbatim \\[, got:\n{para_out}"
        );
        assert!(
            para_out.contains("today.\nNext claim."),
            "sentence after verbatim \\[ must reflow, got:\n{para_out}"
        );
        assert_eq!(format_text(&para_out, &cfg).unwrap(), para_out);
    }

    #[test]
    fn same_line_bracket_display_is_structure() {
        use crate::format_text;

        let input = dvg8_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("x = a.b"))),
            "same-line \\[ x = a.b \\] must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("x = a.b"))),
            "same-line \\[ body must not be Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("today"))),
            "words before Next claim must stay Prose, got: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Next claim"))),
            "Next claim must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("\\[ x = a.b \\]"),
            "same-line \\[ must stay intact, got:\n{out}"
        );
        assert!(
            out.contains("today.\nNext claim."),
            "prose after same-line \\] must still reflow, got:\n{out}"
        );
        assert!(
            !out.contains("x = a.b.\n"),
            "must not split inside same-line display math, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn same_line_bracket_period_does_not_split() {
        use crate::format_text;

        // Isolated from the ticket `a.b` so origin/main cannot pass by
        // treating the fragment as Prose (UAX will not split `a.b`).
        let input = "The root is \\[ x = 1. \\] today. Next claim.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("x = 1."))),
            "same-line \\[ x = 1. \\] must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("x = 1."))),
            "same-line \\[ body must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("\\[ x = 1. \\] today.\nNext claim."),
            "period inside same-line \\[ must not split, trailing prose reflows, got:\n{out}"
        );
        assert!(
            !out.contains("\\[ x = 1.\n"),
            "must not break after the math period, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn same_line_latex_env_does_not_swallow() {
        use crate::format_text;

        let input = dvg8_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("\\begin{equation}") && s.contains("\\end{equation}")
            )),
            "same-line \\begin{{equation}}...\\end{{equation}} must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("This must stay prose") && p.contains("Second sentence")
            )),
            "prose after same-line latex env must stay Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This must stay prose")
            )),
            "same-line latex env must not swallow following prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("\\begin{equation} x = 1 \\end{equation}"),
            "same-line latex env must stay one structure line, got:\n{out}"
        );
        assert!(
            out.contains("This must stay prose.\nSecond sentence."),
            "following prose must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn leftover_start_bracket_still_structure() {
        use crate::format_text;

        let input = "\\[\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n\\]\nAfter. Next.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("This is a long sentence that must stay inside display math")
            )),
            "leftover-start \\[ body must stay Structure, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(
                "\\[\nThis is a long sentence that must stay inside display math and must not reflow as prose.\n\\]"
            ),
            "leftover-start \\[ must stay a structure block, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after leftover-start \\] must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org): planning and clock stay Structure
    /// (snapper-fcvd / GitHub #111).
    fn fcvd_fixture() -> &'static str {
        concat!(
            "* TODO Task\n",
            "DEADLINE: <2026-01-01 Wed>\n",
            "Body starts here. Second sentence.\n",
            "CLOCK: [2026-01-01 Thu 10:00]--[2026-01-01 Thu 11:00] =>  1:00\n",
            "Notes after clock. More notes.\n",
        )
    }

    #[test]
    fn deadline_line_is_structure_not_joined_prose() {
        use crate::format_text;

        let input = "* TODO Task\nDEADLINE: <2026-01-01 Wed>\nBody starts here. Second sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("DEADLINE: <2026-01-01 Wed>")
            )),
            "DEADLINE: must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("DEADLINE:")
            )),
            "DEADLINE: must not join the following paragraph, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Body starts here.") && p.contains("Second sentence.")
            )),
            "prose after DEADLINE: must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("DEADLINE: <2026-01-01 Wed>\nBody starts here."),
            "DEADLINE: must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("DEADLINE: <2026-01-01 Wed> Body starts here."),
            "DEADLINE: must not glue onto the next paragraph, got:\n{out}"
        );
        assert!(
            out.contains("Body starts here.\nSecond sentence."),
            "prose after DEADLINE: must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn clock_line_is_structure_not_joined_prose() {
        use crate::format_text;

        let input = concat!(
            "CLOCK: [2026-01-01 Thu 10:00]--[2026-01-01 Thu 11:00] =>  1:00\n",
            "Notes after clock. More notes.\n",
        );
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("CLOCK:") && s.contains("=>  1:00")
            )),
            "CLOCK: must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("CLOCK:"))),
            "CLOCK: must not join the following paragraph, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Notes after clock.") && p.contains("More notes.")
            )),
            "prose after CLOCK: must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(
                "CLOCK: [2026-01-01 Thu 10:00]--[2026-01-01 Thu 11:00] =>  1:00\nNotes after clock."
            ),
            "CLOCK: must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("=>  1:00 Notes after clock."),
            "CLOCK: must not glue onto the next paragraph, got:\n{out}"
        );
        assert!(
            out.contains("Notes after clock.\nMore notes."),
            "prose after CLOCK: must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn scheduled_and_closed_lines_are_structure() {
        use crate::format_text;

        let input = concat!(
            "* TODO Task\n",
            "SCHEDULED: <2026-01-02 Thu>\n",
            "CLOSED: [2026-01-01 Wed 09:00]\n",
            "Body starts here. Second sentence.\n",
        );
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("SCHEDULED: <2026-01-02 Thu>")
            )),
            "SCHEDULED: must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("CLOSED: [2026-01-01 Wed 09:00]")
            )),
            "CLOSED: must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("SCHEDULED:") || p.contains("CLOSED:")
            )),
            "planning keywords must not join prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(
                "SCHEDULED: <2026-01-02 Thu>\nCLOSED: [2026-01-01 Wed 09:00]\nBody starts here."
            ),
            "planning lines must stay their own lines, got:\n{out}"
        );
        assert!(
            out.contains("Body starts here.\nSecond sentence."),
            "prose after planning must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// GitHub #319 / snapper-svbp: Emacs binds `case-fold-search` t, so
    /// lowercase planning/clock stay Structure and do not join prose.
    fn svbp_lowercase_deadline_fixture() -> &'static str {
        "deadline: <2026-01-01 Wed>\nAfter planning. Next sentence.\n"
    }

    #[test]
    fn lowercase_deadline_is_structure_not_joined_prose() {
        use crate::format_text;

        let input = svbp_lowercase_deadline_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("deadline: <2026-01-01 Wed>")
            )),
            "deadline: must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("deadline:")
            )),
            "deadline: must not join the following paragraph, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After planning.") && p.contains("Next sentence.")
            )),
            "prose after deadline: must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("deadline: <2026-01-01 Wed>\nAfter planning."),
            "deadline: must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("deadline: <2026-01-01 Wed> After planning."),
            "deadline: must not glue onto the next paragraph, got:\n{out}"
        );
        assert!(
            out.contains("After planning.\nNext sentence."),
            "prose after deadline: must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn lowercase_clock_is_structure_not_joined_prose() {
        use crate::format_text;

        let input = "clock: [2026-01-01 Thu 10:00]\nAfter planning. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("clock: [2026-01-01 Thu 10:00]")
            )),
            "clock: must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("clock:"))),
            "clock: must not join the following paragraph, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("clock: [2026-01-01 Thu 10:00]\nAfter planning."),
            "clock: must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("clock: [2026-01-01 Thu 10:00] After planning."),
            "clock: must not glue onto the next paragraph, got:\n{out}"
        );
        assert!(
            out.contains("After planning.\nNext sentence."),
            "prose after clock: must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn mixed_case_planning_and_clock_are_structure() {
        use crate::format_text;

        let input = concat!(
            "* TODO Task\n",
            "Deadline: <2026-01-01 Wed>\n",
            "Scheduled: <2026-01-02 Thu>\n",
            "Closed: [2026-01-01 Wed 09:00]\n",
            "Clock: [2026-01-01 Thu 10:00]\n",
            "After planning. Next sentence.\n",
        );
        let regions = OrgParser.parse(input);
        for token in ["Deadline:", "Scheduled:", "Closed:", "Clock:"] {
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains(token)
                )),
                "{token} must be Structure, got: {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p) if p.contains(token)
                )),
                "{token} must not join prose, got: {regions:?}"
            );
        }
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("Deadline: <2026-01-01 Wed>\nScheduled: <2026-01-02 Thu>\nClosed: [2026-01-01 Wed 09:00]\nClock: [2026-01-01 Thu 10:00]\nAfter planning."),
            "mixed-case planning/clock must stay their own lines, got:\n{out}"
        );
        assert!(
            out.contains("After planning.\nNext sentence."),
            "prose after mixed-case planning must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn fcvd_fixture_planning_and_clock_do_not_join_following_paragraph() {
        use crate::format_text;

        let input = fcvd_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("* TODO Task")
            )),
            "headline must stay Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("DEADLINE: <2026-01-01 Wed>")
            )),
            "fixture DEADLINE: must be Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("CLOCK:")
                        && s.contains("[2026-01-01 Thu 10:00]--[2026-01-01 Thu 11:00]")
            )),
            "fixture CLOCK: must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("DEADLINE:") || p.contains("CLOCK:")
            )),
            "planning/clock must not be Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Body starts here.") && p.contains("Second sentence.")
            )),
            "body after DEADLINE: must stay Prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("Notes after clock.") && p.contains("More notes.")
            )),
            "notes after CLOCK: must stay Prose, got: {regions:?}"
        );

        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("* TODO Task\nDEADLINE: <2026-01-01 Wed>\nBody starts here."),
            "DEADLINE: must remain the line after the headline, got:\n{out}"
        );
        assert!(
            !out.contains("DEADLINE: <2026-01-01 Wed> Body starts here."),
            "DEADLINE: must not glue onto the body, got:\n{out}"
        );
        assert!(
            out.contains("Body starts here.\nSecond sentence."),
            "body after DEADLINE: must reflow, got:\n{out}"
        );
        assert!(
            out.contains(
                "CLOCK: [2026-01-01 Thu 10:00]--[2026-01-01 Thu 11:00] =>  1:00\nNotes after clock."
            ),
            "CLOCK: must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("=>  1:00 Notes after clock."),
            "CLOCK: must not glue onto the notes, got:\n{out}"
        );
        assert!(
            out.contains("Notes after clock.\nMore notes."),
            "notes after CLOCK: must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org / GitHub #309): column-0 diary-sexp
    /// is a diary-sexp element, not a paragraph.
    fn diary_sexp_fixture() -> &'static str {
        concat!(
            "%%(or (diary-date 9 11 2026) (eq 1. 2))\n",
            "After the block. Next.\n",
        )
    }

    #[test]
    fn diary_sexp_line_is_structure_not_joined_prose() {
        use crate::format_text;

        let input = diary_sexp_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("%%(or (diary-date 9 11 2026) (eq 1. 2))")
            )),
            "column-0 diary-sexp must be Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("%%(")
            )),
            "diary-sexp must not join the following paragraph, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("After the block.") && p.contains("Next.")
            )),
            "prose after diary-sexp must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("%%(or (diary-date 9 11 2026) (eq 1. 2))\nAfter the block."),
            "diary-sexp must stay its own line, got:\n{out}"
        );
        assert!(
            !out.contains("%%(or (diary-date 9 11 2026) (eq 1. 2)) After the block."),
            "diary-sexp must not glue onto the next paragraph, got:\n{out}"
        );
        assert!(
            !out.contains("(eq 1.\n") && !out.contains("1.\n 2)"),
            "must not split inside the diary-sexp, got:\n{out}"
        );
        assert!(
            out.contains("After the block.\nNext."),
            "prose after diary-sexp must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn diary_sexp_does_not_change_planning_clock_or_inline_timestamp() {
        use crate::format_text;

        let input = concat!(
            "* TODO Task\n",
            "DEADLINE: <2026-01-01 Wed>\n",
            "%%(or (diary-date 9 11 2026) (eq 1. 2))\n",
            "CLOCK: [2026-01-01 Thu 10:00]--[2026-01-01 Thu 11:00] =>  1:00\n",
            "Meet at <%%(equal (calendar-day-of-week date) 1.)> then leave. Next sentence.\n",
        );
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("DEADLINE: <2026-01-01 Wed>")
            )),
            "DEADLINE: must stay Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("CLOCK:") && s.contains("=>  1:00")
            )),
            "CLOCK: must stay Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("%%(or (diary-date 9 11 2026) (eq 1. 2))")
            )),
            "column-0 diary-sexp must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("DEADLINE:") || p.contains("CLOCK:") || p.contains("%%(or")
            )),
            "planning/clock/diary-sexp must not join prose, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("<%%(equal (calendar-day-of-week date) 1.)>")
                        && p.contains("Next sentence.")
            )),
            "inline <%%(...)> timestamp must stay Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("* TODO Task\nDEADLINE: <2026-01-01 Wed>\n%%(or (diary-date 9 11 2026) (eq 1. 2))\nCLOCK:"),
            "DEADLINE / diary-sexp / CLOCK must stay their own lines, got:\n{out}"
        );
        assert!(
            !out.contains("DEADLINE: <2026-01-01 Wed> %%(") && !out.contains("1. 2)) CLOCK:"),
            "planning/clock must not glue onto the diary-sexp, got:\n{out}"
        );
        assert!(
            out.contains("<%%(equal (calendar-day-of-week date) 1.)>"),
            "inline diary timestamp must stay one token, got:\n{out}"
        );
        assert!(
            !out.contains("date) 1.\n") && !out.contains("1.\n)>"),
            "must not split inside <%%(...)>, got:\n{out}"
        );
        assert!(
            out.contains("then leave.\nNext sentence."),
            "prose after inline timestamp must still reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org / GitHub #112): org-element 5.5
    /// citations are atomic so `p.` inside is not a sentence boundary.
    fn cite_page_locator_fixture() -> &'static str {
        "See [cite/t:see;@foo p. 7;@bar pp. 4;by foo]. Next sentence.\n"
    }

    #[test]
    fn org_cite_page_locator_is_not_a_sentence_boundary() {
        use crate::format_text;

        let cite = "[cite/t:see;@foo p. 7;@bar pp. 4;by foo]";
        let input = cite_page_locator_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(cite) && p.contains("Next sentence.")
            )),
            "citation stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See [cite/t:see;@foo p. 7;@bar pp. 4;by foo].\nNext sentence."),
            "sentence after the citation must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        // max_width 30 wraps through the locator unless [cite...] is atomic.
        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 30,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(cite)),
            "wrap must not cut inside the citation, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("p.\n7"),
            "must not split on p. inside the citation, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("Next sentence."),
            "sentence after the citation must still reflow, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);
    }

    /// Ticket fixture (Format::Org / GitHub #211): org-element radio
    /// targets stay one token so an interior period is not a sentence
    /// boundary. `Next sentence.` still splits.
    fn radio_target_fixture() -> &'static str {
        "See <<<the Fourier. transform>>> in the text. Next sentence.\n"
    }

    #[test]
    fn org_radio_target_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let radio = "<<<the Fourier. transform>>>";
        let input = radio_target_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(radio) && p.contains("Next sentence.")
            )),
            "radio target stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See <<<the Fourier. transform>>> in the text.\nNext sentence."),
            "sentence after the radio target must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("Fourier.\n") && !out.contains("<<<the Fourier.\ntransform>>>"),
            "must not split inside the radio target, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 28,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(radio)),
            "wrap must not cut inside the radio target, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("Fourier.\ntransform"),
            "must not wrap on the interior period, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("Next sentence."),
            "sentence after the radio target must still reflow, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);
    }

    #[test]
    fn org_angle_target_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let target = "<<sec. intro>>";
        let input = "See <<sec. intro>> in the text. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(target) && p.contains("Next sentence.")
            )),
            "angle target stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See <<sec. intro>> in the text.\nNext sentence."),
            "sentence after the angle target must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("sec.\nintro"),
            "must not split inside the angle target, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn org_angle_link_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let link = "<file:fig. 1.png>";
        let input = "See <file:fig. 1.png> today. Next.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains(link) && p.contains("Next.")
            )),
            "angle link stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See <file:fig. 1.png> today.\nNext."),
            "sentence after the angle link must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("fig.\n") && !out.contains("<file:fig.\n"),
            "must not split inside the angle link, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 16,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(link)),
            "wrap must not cut inside the angle link, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("fig.\n1.png") && !wrapped.contains("fig. \n"),
            "must not wrap on the interior period, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("Next."),
            "sentence after the angle link must still reflow, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);
    }

    /// Ticket fixture (Format::Org / GitHub #212): org-element macros
    /// stay one token so an interior period is not a sentence boundary.
    /// `Next sentence.` still splits.
    fn org_macro_fixture() -> &'static str {
        "See {{{cite(Smith. 2020)}}} for the source. Next sentence.\n"
    }

    #[test]
    fn org_macro_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let mac = "{{{cite(Smith. 2020)}}}";
        let input = org_macro_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(mac) && p.contains("Next sentence.")
            )),
            "macro stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See {{{cite(Smith. 2020)}}} for the source.\nNext sentence."),
            "sentence after the macro must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("Smith.\n") && !out.contains("{{{cite(Smith.\n2020)}}}"),
            "must not split inside the macro, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 28,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(mac)),
            "wrap must not cut inside the macro, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("Smith.\n2020"),
            "must not wrap on the interior period, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("Next sentence."),
            "sentence after the macro must still reflow, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);
    }

    /// Ticket fixture (Format::Org / GitHub #214): org-element inline
    /// `src_lang{...}` stays one token so an interior period is not a
    /// sentence boundary. `Next sentence.` still splits. Same class:
    /// `call_name(...)`.
    fn inline_src_fixture() -> &'static str {
        "Use src_python{print(1. 2)} today. Next sentence.\n"
    }

    #[test]
    fn org_inline_src_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let src = "src_python{print(1. 2)}";
        let input = inline_src_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(src) && p.contains("Next sentence.")
            )),
            "inline src stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("Use src_python{print(1. 2)} today.\nNext sentence."),
            "sentence after the inline src must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("1.\n") && !out.contains("print(1.\n2)"),
            "must not split inside the inline src, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 20,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(src)),
            "wrap must not cut inside the inline src, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("1.\n2"),
            "must not wrap on the interior period, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("Next sentence."),
            "sentence after the inline src must still reflow, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);
    }

    #[test]
    fn org_inline_call_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let call = "call_name(1. 2)";
        let input = "Use call_name(1. 2) today. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(call) && p.contains("Next sentence.")
            )),
            "inline babel call stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("Use call_name(1. 2) today.\nNext sentence."),
            "sentence after the inline call must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("1.\n") && !out.contains("call_name(1.\n2)"),
            "must not split inside the inline call, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn org_inline_src_after_leading_underscore_is_not_a_sentence_boundary() {
        use crate::format_text;

        let src = "src_python{print(1. 2)}";
        for input in [
            "See _src_python{print(1. 2)} today. Next sentence.\n",
            "See foo-src_python{print(1. 2)} today. Next sentence.\n",
        ] {
            let regions = OrgParser.parse(input);
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(p)
                        if p.contains(src) && p.contains("Next sentence.")
                )),
                "src after leading _ or hyphen stays inline Prose, got: {regions:?}"
            );
            let out = format_text(input, &org_cfg()).unwrap();
            assert!(
                out.contains("today.\nNext sentence."),
                "sentence after leading-_ src must reflow, got:\n{out}"
            );
            assert!(
                !out.contains("1.\n") && !out.contains("print(1.\n2)"),
                "must not split inside src after leading _ or hyphen, got:\n{out}"
            );
            assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
        }
    }

    #[test]
    fn org_inline_src_after_word_underscore_is_subscript() {
        // GitHub #408 / snapper-kyhx: org-element--object-lex walks
        // object-regexp left to right. `[_^][-{(*+.,[:alnum:]]` matches
        // `_s` first, so `foo_src_python{print(1. 2)}` is two bare
        // subscripts (`_src` + `_python`). Leftover `{print(1. 2)}` is
        // prose and wrap may cut on `1. 2`. Same leftover for
        // `foo_call_name(1. 2)` (`_call` + `_name`). After space,
        // `_src_python{...}` and `foo-src_python{...}` are objects.
        // Brace subscript `H_{2. 0}` is unchanged.
        use crate::format_text;

        let src = "src_python{print(1. 2)}";
        let input = "See foo_src_python{print(1. 2)} today. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(src) && p.contains("Next sentence.")
            )),
            "foo_src leftover stays inline Prose, got: {regions:?}"
        );
        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 20,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            !wrapped.lines().any(|l| l.contains(src)),
            "foo_src leftover braces must not stay atomic, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("1.\n2"),
            "interior period may wrap after word-underscore subscript, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("today.\nNext sentence."),
            "following sentence must still split, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);

        let call = "call_name(1. 2)";
        let call_in = "See foo_call_name(1. 2) today. Next sentence.\n";
        let call_regions = OrgParser.parse(call_in);
        assert!(
            call_regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(call) && p.contains("Next sentence.")
            )),
            "foo_call leftover stays inline Prose, got: {call_regions:?}"
        );
        let call_out = format_text(call_in, &org_cfg()).unwrap();
        assert!(
            call_out.contains("today.\nNext sentence."),
            "following sentence must still split after call leftover, got:\n{call_out}"
        );

        let brace = format_text("See H_{2. 0} today. Next.\n", &wrap_cfg).unwrap();
        assert!(
            brace.lines().any(|l| l.contains("H_{2. 0}")),
            "brace subscript H_{{2. 0}} must stay one token, got:\n{brace}"
        );
        assert!(
            !brace.contains("2.\n0") && !brace.contains("H_{2.\n"),
            "must not wrap inside H_{{2. 0}}, got:\n{brace}"
        );
    }

    /// Ticket fixture (Format::Org / GitHub #338): org-match-substring-regexp
    /// brace subscript stays one wrap token. `Next.` still splits.
    /// Distinct from latex-fragment (snapper-e6tw).
    fn brace_subscript_fixture() -> &'static str {
        "See H_{2. 0} today. Next.\n"
    }

    #[test]
    fn org_brace_subscript_wrap_keeps_interior_punct() {
        use crate::format_text;

        let token = "H_{2. 0}";
        let input = brace_subscript_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains(token) && p.contains("Next.")
            )),
            "brace subscript stays inline Prose, got: {regions:?}"
        );
        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 10,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(token)),
            "wrap must not cut inside the brace subscript, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("2.\n0") && !wrapped.contains("H_{2.\n"),
            "must not wrap on the interior period, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("today.\nNext."),
            "following sentence must still split, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);

        let super_in = "See x^{n. 1} today. Next.\n";
        let super_out = format_text(super_in, &wrap_cfg).unwrap();
        assert!(
            super_out.lines().any(|l| l.contains("x^{n. 1}")),
            "wrap must not cut inside the brace superscript, got:\n{super_out}"
        );
        assert!(
            super_out.contains("today.\nNext."),
            "following sentence must still split after superscript, got:\n{super_out}"
        );

        let tight = format_text("See H_{2.0} today. Next.\n", &wrap_cfg).unwrap();
        assert!(
            tight.lines().any(|l| l.contains("H_{2.0}")),
            "no-space H_{{2.0}} unchanged, got:\n{tight}"
        );
        assert!(
            tight.contains("today.\nNext."),
            "following sentence must still split after no-space form, got:\n{tight}"
        );
    }

    /// Ticket fixture (Format::Org / GitHub #231): org-element inline
    /// footnote references stay one token so an interior period is not
    /// a sentence boundary. `Next sentence.` still splits.
    fn inline_footnote_fixture() -> &'static str {
        "See [fn:: the Fourier. transform] in the notes. Next sentence.\n"
    }

    #[test]
    fn org_inline_footnote_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let note = "[fn:: the Fourier. transform]";
        let input = inline_footnote_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(note) && p.contains("Next sentence.")
            )),
            "inline footnote stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See [fn:: the Fourier. transform] in the notes.\nNext sentence."),
            "sentence after the inline footnote must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("Fourier.\n") && !out.contains("[fn:: the Fourier.\ntransform]"),
            "must not split inside the inline footnote, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 28,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrapped.lines().any(|l| l.contains(note)),
            "wrap must not cut inside the inline footnote, got:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("Fourier.\ntransform"),
            "must not wrap on the interior period, got:\n{wrapped}"
        );
        assert!(
            wrapped.contains("Next sentence."),
            "sentence after the inline footnote must still reflow, got:\n{wrapped}"
        );
        assert_eq!(format_text(&wrapped, &wrap_cfg).unwrap(), wrapped);
    }

    #[test]
    fn named_inline_footnote_interior_punct_is_not_a_sentence_boundary() {
        use crate::format_text;

        let note = "[fn:note: the Fourier. transform]";
        let input = "See [fn:note: the Fourier. transform] in the notes. Next sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains(note) && p.contains("Next sentence.")
            )),
            "named inline footnote stays inline Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("See [fn:note: the Fourier. transform] in the notes.\nNext sentence."),
            "sentence after the named inline footnote must reflow, got:\n{out}"
        );
        assert!(
            !out.contains("Fourier.\n") && !out.contains("[fn:note: the Fourier.\ntransform]"),
            "must not split inside the named inline footnote, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org / GitHub #177): org-comment-regexp
    /// requires space or EOL after `#`. `#foo` is prose.
    fn hash_comment_space_or_eol_fixture() -> &'static str {
        concat!(
            "#not-a-comment This is a long sentence that must reflow as prose. Second sentence.\n",
            "# This is a real comment and must stay frozen.\n",
        )
    }

    #[test]
    fn hash_without_space_is_not_a_comment() {
        assert!(!OrgParser::is_comment(
            "#not-a-comment This is a long sentence that must reflow as prose."
        ));
        assert!(!OrgParser::is_comment("#foo"));
        assert!(!OrgParser::is_comment("#+TITLE: x"));
        assert!(!OrgParser::is_comment("prose"));
        assert!(OrgParser::is_comment("# This is a real comment"));
        assert!(OrgParser::is_comment("#"));
        assert!(OrgParser::is_comment("  # indented comment"));
        assert!(OrgParser::is_comment("\t# tab-indented comment"));
    }

    #[test]
    fn hash_without_space_is_prose_and_splits() {
        use crate::format_text;

        let input = hash_comment_space_or_eol_fixture();
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(p)
                    if p.contains("#not-a-comment")
                        && p.contains("must reflow as prose.")
                        && p.contains("Second sentence.")
            )),
            "#not-a-comment line must be Prose, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("#not-a-comment")
            )),
            "#not-a-comment must not freeze as Structure, got: {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("# This is a real comment and must stay frozen.")
            )),
            "#<space> comment must stay Structure, got: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(p) if p.contains("# This is a real comment")
            )),
            "#<space> comment must not be Prose, got: {regions:?}"
        );

        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains(
                "#not-a-comment This is a long sentence that must reflow as prose.\nSecond sentence."
            ),
            "#not-a-comment prose must split, got:\n{out}"
        );
        assert!(
            !out.contains(
                "#not-a-comment This is a long sentence that must reflow as prose. Second sentence."
            ),
            "#not-a-comment must not stay fused, got:\n{out}"
        );
        assert!(
            out.lines()
                .any(|l| l == "# This is a real comment and must stay frozen."),
            "real comment must stay frozen, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn bare_hash_eol_is_a_comment() {
        use crate::format_text;

        let input = "#\nAfter. Next.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "#")),
            "bare # must be Structure, got: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains('#'))),
            "bare # must not be Prose, got: {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("#\nAfter.\nNext."),
            "bare # stays a comment; following prose reflows, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org / GitHub #169): `file:\S+` must not
    /// swallow trailing `.!?` so `See file:/tmp/foo. Next` is two sentences.
    #[test]
    fn org_file_token_does_not_swallow_trailing_sentence_punct() {
        use crate::format_text;

        let two_line = "See file:/tmp/foo.\nNext sentence.\n";
        let out = format_text(two_line, &org_cfg()).unwrap();
        assert_eq!(
            out, two_line,
            "existing newline must stay two lines, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let same_line = "See file:/tmp/foo. Next sentence.\n";
        let out = format_text(same_line, &org_cfg()).unwrap();
        assert_eq!(
            out, two_line,
            "same-line file: period must split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let bang = "See file:/tmp/foo!\nNext sentence.\n";
        let out = format_text("See file:/tmp/foo! Next sentence.\n", &org_cfg()).unwrap();
        assert_eq!(out, bang, "same-line file: bang must split, got:\n{out}");
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Ticket fixture (Format::Org / GitHub #180): org-footnote-definition-re.
    fn footnote_definition_fixture() -> &'static str {
        concat!(
            "See the claim.[fn:1]\n",
            "\n",
            "[fn:1] This is a long footnote sentence that must stay inside the definition. Second sentence.\n",
        )
    }

    #[test]
    fn footnote_definition_marker_follows_org_footnote_el() {
        assert_eq!(org_footnote_definition_marker_len("[fn:1] "), Some(7));
        assert_eq!(org_footnote_definition_marker_len("[fn:1]"), Some(6));
        assert_eq!(org_footnote_definition_marker_len("[fn:note] "), Some(10));
        assert_eq!(
            org_footnote_definition_marker_len("[fn:foo-bar] body"),
            Some(13)
        );
        assert_eq!(
            org_footnote_definition_marker_len("[fn:foo_bar] body"),
            Some(13)
        );
        assert_eq!(org_footnote_definition_marker_len("  [fn:1] "), None);
        assert_eq!(
            org_footnote_definition_marker_len("See the claim.[fn:1]"),
            None
        );
        assert_eq!(org_footnote_definition_marker_len("[fn:: inline]"), None);
        assert_eq!(
            org_footnote_definition_marker_len("[fn:name: inline]"),
            None
        );
        assert_eq!(org_footnote_definition_marker_len("[fn:]"), None);
        assert_eq!(org_footnote_definition_marker_len("[fn:1:inline]"), None);
        assert_eq!(org_footnote_definition_marker_len("[cite:@foo]"), None);
        assert_eq!(org_footnote_definition_marker_len("[1] old style"), None);
    }

    #[test]
    fn footnote_opener_is_structure_body_is_hung_prose() {
        let regions = OrgParser.parse(footnote_definition_fixture());
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "[fn:1] ")),
            "[fn:1] must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a long footnote sentence that must stay inside the definition.")
                        && s.contains("Second sentence.")
            )),
            "footnote body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a long footnote sentence")
            )),
            "footnote body must not stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("See the claim.[fn:1]")
            )),
            "inline [fn:1] reference must stay Prose, got {regions:?}"
        );
    }

    #[test]
    fn footnote_fixture_body_splits_and_hangs() {
        use crate::format_text;

        let input = footnote_definition_fixture();
        let out = format_text(input, &org_cfg()).unwrap();
        assert_eq!(
            out,
            concat!(
                "See the claim.[fn:1]\n",
                "\n",
                "[fn:1] This is a long footnote sentence that must stay inside the definition.\n",
                "       Second sentence.\n",
            ),
            "footnote opener stays; body hangs and splits, got:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l == "Second sentence."),
            "must not emit a column-0 second sentence, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &org_cfg()).unwrap(),
            out,
            "hung footnote must be identity, got:\n{out}"
        );
    }

    #[test]
    fn named_footnote_is_structure_plus_hung_prose() {
        use crate::format_text;

        let input = "[fn:note] Footnote text. Second sentence.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "[fn:note] ")),
            "[fn:note] must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("Footnote text.") && s.contains("Second sentence.")
            )),
            "[fn:note] body must be Prose, got {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert_eq!(
            out, "[fn:note] Footnote text.\n          Second sentence.\n",
            "[fn:note] body must hang and split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    /// Keyword line, figure link, following prose. The caption stays one line.
    fn caption_fixture() -> &'static str {
        concat!(
            "#+CAPTION: This is a long figure caption that must reflow as prose. Second sentence.\n",
            "[[file:plot.png]]\n",
            "After the figure. More.\n",
        )
    }

    #[test]
    fn format_text_wrap_line_starting_with_emdash_or_arrow_does_not_panic() {
        use crate::format_text;

        let input = concat!(
            "rgpot-core Cargo.toml and pixi.toml (workspace key only\n",
            "— not dependency pins such as nickel).\n",
            "Hartree → eV at the boundary.\n",
            "After. Next.\n",
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("— not dependency"),
            "em-dash wrap line must survive, got:\n{out}"
        );
        assert!(
            out.contains("Hartree → eV"),
            "arrow line must survive, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);

        let wrap_cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 24,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrapped_em = format_text(
            "Fill this line then — more words after the dash.\n",
            &wrap_cfg,
        )
        .unwrap();
        let wrapped_ar = format_text(
            "Fill this line then → more words after the arrow.\n",
            &wrap_cfg,
        )
        .unwrap();
        assert!(
            wrapped_em.contains('—'),
            "wrapped em-dash must survive, got:\n{wrapped_em}"
        );
        assert!(
            wrapped_ar.contains('→'),
            "wrapped arrow must survive, got:\n{wrapped_ar}"
        );
    }

    /// Affiliated caption append: optional `[short]`, one `+`, then `:`.
    /// The base helper `org_caption_marker_len` accepted `#+CAPTION[s]+:`.
    #[test]
    fn caption_marker_follows_org_element_keyword_re() {
        assert!(OrgParser::is_keyword("#+CAPTION: "));
        assert!(OrgParser::is_keyword("#+CAPTION:"));
        assert!(OrgParser::is_keyword("#+caption: text"));
        assert!(OrgParser::is_keyword("#+CAPTION[Short. Title.]: "));
        assert!(OrgParser::is_keyword(
            "#+CAPTION: This is a long figure caption that must reflow as prose."
        ));
        assert!(OrgParser::is_keyword("  #+CAPTION: x"));
        assert!(OrgParser::is_keyword("#+CAPTION+: x"));
        assert!(OrgParser::is_keyword("#+CAPTION[s]+: x"));
        assert!(OrgParser::is_keyword("#+CAPTION[s]+:"));
        assert!(OrgParser::is_keyword(
            "#+caption[short]+: Long caption. Second."
        ));
        assert!(OrgParser::is_keyword("#+CAPTION: α β"));
        assert!(OrgParser::is_keyword("#+caption: α β"));
        assert!(!OrgParser::is_keyword("#+BEGIN_SRC rust"));
        assert!(!OrgParser::is_keyword("See #+CAPTION: x"));
        assert!(!OrgParser::is_keyword("#+CAPTION : x"));
        assert!(!OrgParser::is_keyword("#+CAPTION[s]++: x"));
        assert!(!OrgParser::is_keyword("#+CAPTION[s]"));
        assert!(!OrgParser::is_keyword("1234567—x"));
        assert!(!OrgParser::is_keyword("12345678→x"));
        assert!(!OrgParser::is_keyword(
            "— not dependency pins such as nickel)."
        ));
        let input = "#+CAPTION[s]+: Long caption. Second.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.trim_end() == input.trim_end()
            )),
            "append caption must be one structure line, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Prose(_))),
            "append caption value must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn caption_line_is_whole_structure() {
        let regions = OrgParser.parse(caption_fixture());
        let caption =
            "#+CAPTION: This is a long figure caption that must reflow as prose. Second sentence.";
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim_end() == caption)),
            "#+CAPTION: must stay a whole structure line, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("figure caption")
            )),
            "CAPTION value must not be Prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("[[file:plot.png]]")
            )),
            "figure link line must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("After the figure.") && s.contains("More.")
            )),
            "following prose must still be Prose, got {regions:?}"
        );
    }

    #[test]
    fn caption_fixture_line_is_unchanged() {
        use crate::format_text;

        let input = caption_fixture();
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.lines()
                .any(|l| l.starts_with("#+CAPTION: This is a long figure caption")),
            "CAPTION line must pass through, got:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l.starts_with("           ")),
            "CAPTION must not hang, got:\n{out}"
        );
        assert!(
            out.contains("[[file:plot.png]]\n"),
            "link line must stay, got:\n{out}"
        );
        assert!(
            out.contains("After the figure.\nMore.\n"),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }

    #[test]
    fn caption_dual_short_title_stays_one_line() {
        use crate::format_text;

        let input = "#+CAPTION[Short. Title.]: Long caption. Second.\n";
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.trim_end() == input.trim_end()
            )),
            "dual caption must be one structure line, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Prose(_))),
            "dual caption value must not be Prose, got {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert_eq!(out, input, "dual caption must pass through, got:\n{out}");
    }

    #[test]
    fn name_and_attr_stay_whole_line_structure() {
        use crate::format_text;

        let input = concat!(
            "#+NAME: First sentence. Second sentence.\n",
            "#+ATTR_HTML: :alt First sentence. Second.\n",
            "#+ATTR_LATEX: :width 0.9 :alt First sentence. Second sentence.\n",
            "#+CAPTION: Long caption. Second.\n",
            "[[file:plot.png]]\n",
            "After the figure. More.\n",
        );
        let regions = OrgParser.parse(input);
        for needle in [
            "#+NAME: First sentence. Second sentence.",
            "#+ATTR_HTML: :alt First sentence. Second.",
            "#+ATTR_LATEX: :width 0.9 :alt First sentence. Second sentence.",
            "#+CAPTION: Long caption. Second.",
        ] {
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s.contains(needle))),
                "{needle} must stay Structure, got {regions:?}"
            );
            assert!(
                !regions
                    .iter()
                    .any(|r| matches!(r, Region::Prose(s) if s.contains(needle))),
                "{needle} must not be Prose, got {regions:?}"
            );
        }
        let out = format_text(input, &org_cfg()).unwrap();
        assert!(
            out.contains("#+NAME: First sentence. Second sentence.\n"),
            "#+NAME: must stay whole-line, got:\n{out}"
        );
        assert!(
            out.contains("#+ATTR_HTML: :alt First sentence. Second.\n"),
            "#+ATTR_HTML: must stay whole-line, got:\n{out}"
        );
        assert!(
            out.contains("#+ATTR_LATEX: :width 0.9 :alt First sentence. Second sentence.\n"),
            "#+ATTR_LATEX: must stay whole-line, got:\n{out}"
        );
        assert!(
            out.contains("#+CAPTION: Long caption. Second.\n"),
            "CAPTION must stay one line, got:\n{out}"
        );
        assert!(
            out.contains("After the figure.\nMore."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
    }
}
