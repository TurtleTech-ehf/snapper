//! Native AsciiDoc parser.
//!
//! Paragraphs, list bodies, definition lists, and admonition bodies are
//! prose. Headings, attributes, block titles, comments, macros, and
//! delimited listings stay structure. A `[source]` listing or a backtick
//! fence is a code region so `[code.<lang>]` can reflow its comments.
//! Example, sidebar, quote, and open blocks reflow their interiors.
//!
//! An indented line that does not continue a paragraph or a list is a
//! literal paragraph and stays structure, with every line below it up to the
//! next blank one. List and admonition continuations hang at the marker, with
//! the marker in its own structure slice, so the oracle can join the indented
//! line back into the item.
//!
//! The line rules are those of Asciidoctor 2.0: a delimiter starts at column
//! 0, a block ends at the line that repeats its opener, and the attribute
//! list in front of a block says how the block is read.

use std::collections::HashMap;

use crate::parser::plaintext::{has_edge_blank, sentence_ends_in_wide_blank};
use crate::parser::{
    ByteSpan, FormatParser, Line, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    join_prose_gap,
    span::{is_break_space, trim_line_text},
};

pub struct AsciiDocParser;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delim {
    /// Listing or literal block.
    Verbatim,
    /// Example, sidebar, quote, or open block.
    Compound,
    /// Passthrough, comment, or table.
    Opaque,
    Fence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OpenKind {
    /// Delimited block whose interior is not prose.
    Frozen,
    /// Example, sidebar, quote, or open block.
    Prose,
    /// Source listing or backtick fence. Lines are held until the closer.
    Code { lang: Option<String> },
}

struct OpenBlock<'a> {
    /// The line that ends the block.
    closer: &'a str,
    kind: OpenKind,
    /// Opener line, including its terminator.
    header: ByteSpan,
    /// Index of the opener in the line list. Code lines are emitted from here
    /// when the block never closes.
    start_index: usize,
}

/// What the attribute lists in front of a block say about it.
#[derive(Default)]
struct Pending {
    style: String,
    lang: Option<String>,
    hardbreaks: bool,
}

impl Pending {
    /// Styles whose text is an ordinary paragraph. Any other style is raw
    /// text, or belongs to an extension that reads the lines itself.
    fn is_prose(&self) -> bool {
        const PROSE: &[&str] = &[
            "",
            "normal",
            "example",
            "open",
            "quote",
            "sidebar",
            "abstract",
            "partintro",
            "NOTE",
            "TIP",
            "IMPORTANT",
            "WARNING",
            "CAUTION",
            "discrete",
            "float",
            "appendix",
            "glossary",
            "bibliography",
            "colophon",
            "dedication",
            "preface",
            "index",
            "acknowledgments",
            "part",
            "chapter",
            "horizontal",
            "qanda",
            "arabic",
            "decimal",
            "loweralpha",
            "upperalpha",
            "lowerroman",
            "upperroman",
            "lowergreek",
            "disc",
            "circle",
            "square",
            "none",
            "unstyled",
            "no-bullet",
            "sect1",
            "sect2",
            "sect3",
            "sect4",
            "sect5",
        ];
        PROSE.contains(&self.style.as_str())
    }

    /// Styles that Asciidoctor obeys before it looks for a list or a break.
    fn is_raw(&self) -> bool {
        matches!(
            self.style.as_str(),
            "listing" | "literal" | "source" | "verse"
        )
    }

    fn read(&mut self, line: &str) {
        let Some(inner) = line
            .trim_end()
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            return;
        };
        if inner.starts_with('[') {
            return;
        }
        let mut parts = inner.split(',').map(str::trim);
        let first = parts.next().unwrap_or("");
        if !first.contains('=') {
            let style = first.split(['.', '#', '%']).next().unwrap_or("");
            if !style.is_empty() {
                self.style = style.to_string();
            }
            let second = parts.clone().next().unwrap_or("");
            if !second.is_empty() && !second.contains('=') {
                self.lang = Some(second.trim_matches('"').to_string());
            }
        }
        self.hardbreaks |= inner
            .split([',', '%', '"', '\'', '=', ' ', '.', '#'])
            .any(|word| matches!(word, "hardbreaks" | "hardbreaks-option"));
    }
}

/// Where the document header is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Header {
    /// No title yet. Comments and attributes may come first.
    Before,
    /// Right below the title. The next text line is the author.
    Author,
    /// Below the author: revision and attributes, one per line.
    Inside,
    Done,
}

struct Builder<'a> {
    input: &'a str,
    regions: Vec<SpannedRegion>,
    prose: ProseBuf,
    span: Option<ByteSpan>,
    /// Terminator of the last held line.
    term: Option<ByteSpan>,
    /// The prose hangs below a marker.
    hang: bool,
    /// The marker is that of a definition (`term::`).
    definition: bool,
}

impl Builder<'_> {
    fn flush(&mut self) {
        flush_prose_spanned(&mut self.prose, &mut self.span, &mut self.regions);
        if let Some(term) = self.term.take() {
            self.slice(term.start, term.end);
        }
    }

    /// Flush above a delimiter of `len` characters.
    ///
    /// Lines that are joined into one about as long as the delimiter below
    /// them would turn into a heading with its underline.
    fn flush_above_delimiter(&mut self, len: usize) {
        if self.prose.chars().count().abs_diff(len) < 2 {
            self.keep_held();
        }
        self.flush();
    }

    /// Emit the held lines as they stand.
    fn keep_held(&mut self) {
        if let Some(span) = self.span.take() {
            self.prose.clear();
            self.slice(span.start, span.end);
        }
    }

    fn slice(&mut self, start: usize, end: usize) {
        if start < end {
            self.regions.push(SpannedRegion::structure(
                self.input,
                ByteSpan::new(start, end),
            ));
        }
    }

    /// Emit a whole line as it stands.
    fn keep(&mut self, line: &Line<'_>) {
        self.flush();
        self.hang = false;
        self.slice(line.start, line.end);
    }

    /// Hold `line.text[from..]`. A hard break at its end stays structure.
    fn push(&mut self, line: &Line<'_>, from: usize) {
        let to = hard_break_at(line.text)
            .filter(|at| *at >= from)
            .unwrap_or(line.text.len());
        let piece = &line.text[from..to];
        // A no-break space or a wide space at either end is part of the text.
        let text = trim_line_text(piece);
        if !text.is_empty() {
            if !self.prose.is_empty() {
                join_prose_gap(&mut self.prose);
            }
            self.prose.push_str(text);
            let lead = piece.len() - piece.trim_start_matches(is_break_space).len();
            let start = line.start + from + lead;
            // Extra blanks in front of a hard break stay where they are.
            let end = if to < line.text.len() {
                start + text.len()
            } else {
                line.start + to
            };
            match &mut self.span {
                Some(span) => span.end = end,
                None => {
                    self.slice(line.start + from, start);
                    self.span = Some(ByteSpan::new(start, end));
                }
            }
        }
        if to < line.text.len() {
            self.term = None;
            self.flush();
            self.slice(line.start + to, line.end);
        } else {
            self.term = Some(line.terminator_span());
        }
    }
}

impl FormatParser for AsciiDocParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let lines = iter_lines(input);
        let mut out = Builder {
            input,
            regions: Vec::new(),
            prose: ProseBuf::default(),
            span: None,
            term: None,
            hang: false,
            definition: false,
        };
        // Last line on which each delimiter stands.
        let last_seen: HashMap<&str, usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.text.starts_with(['=', '-']) && delimiter(line.text).is_some())
            .map(|(at, line)| (line.text.trim_end(), at))
            .collect();
        let mut stack: Vec<OpenBlock<'_>> = Vec::new();
        let mut pending = Pending::default();
        let mut header = Header::Before;
        let mut pragma_off = false;
        // Lines that stay as they are up to the next blank line.
        let mut frozen_para = false;
        // The same, but no delimiter and no attribute list ends it.
        let mut raw_para = false;
        // The line above is text of the paragraph this line may go on with.
        let mut in_para = false;
        // First line of the paragraph, when a later line may make it a block.
        let mut risky: Option<&str> = None;
        // `:hardbreaks:` makes every line end of the document a break.
        let mut hardbreaks = false;
        let mut i = 0;

        while i < lines.len() {
            let line = &lines[i];
            let text = line.text;
            i += 1;

            if let Some(at) = stack.iter().position(|open| open.closer == text.trim_end()) {
                close_blocks(&lines, &mut stack, at, i - 1, &mut out);
                (frozen_para, raw_para, in_para) = (false, false, false);
                pending = Pending::default();
                continue;
            }
            match stack.last().map(|open| &open.kind) {
                Some(OpenKind::Frozen) => {
                    out.keep(line);
                    continue;
                }
                Some(OpenKind::Code { .. }) => continue,
                _ => {}
            }

            if is_blank(text) {
                out.flush();
                out.hang = false;
                out.regions.push(SpannedRegion::blank(input, line.span()));
                (frozen_para, raw_para, in_para) = (false, false, false);
                if header != Header::Before {
                    header = Header::Done;
                }
                continue;
            }
            if let Some(on) = adoc_pragma(text) {
                pragma_off = !on;
                out.keep(line);
                continue;
            }
            let in_header = match header {
                Header::Author => true,
                Header::Inside => delimiter(text).is_none(),
                Header::Before | Header::Done => false,
            };
            if pragma_off || in_header {
                if in_header {
                    hardbreaks = hardbreaks_entry(text).unwrap_or(hardbreaks);
                }
                if header == Header::Author && !is_metadata_line(text) {
                    header = Header::Inside;
                }
                out.keep(line);
                continue;
            }

            if raw_para && !plus_continuation(text) {
                out.keep(line);
                continue;
            }

            if !in_para && stack.is_empty() && !frozen_para {
                let underline = lines.get(i).map_or("", |next| next.text);
                // A run of `-` or `=` above a blank line, which no later line
                // closes, is an underline too, however long it is.
                let alone = lines.get(i + 1).is_none_or(|l| is_blank(l.text))
                    && last_seen
                        .get(underline.trim_end())
                        .is_none_or(|at| *at <= i);
                if is_setext_heading(text, underline, alone) {
                    out.keep(line);
                    out.keep(&lines[i]);
                    i += 1;
                    pending = Pending::default();
                    let title = header == Header::Before && underline.starts_with('=');
                    header = if title { Header::Author } else { Header::Done };
                    continue;
                }
            }

            if let Some((delim, closer)) = delimiter(text) {
                out.flush_above_delimiter(text.trim_end().len());
                out.hang = false;
                let kind = kind_of(text, delim, std::mem::take(&mut pending));
                if !matches!(kind, OpenKind::Code { .. }) {
                    out.slice(line.start, line.end);
                }
                stack.push(OpenBlock {
                    closer,
                    kind,
                    header: line.span(),
                    start_index: i - 1,
                });
                (frozen_para, raw_para, in_para) = (false, false, false);
                if !text.starts_with("//") {
                    header = Header::Done;
                }
                continue;
            }

            if plus_continuation(text) {
                out.keep(line);
                (frozen_para, raw_para, in_para) = (false, false, false);
                continue;
            }

            // `[verse]` and the like take the next lines whatever they hold.
            if !in_para && pending.is_raw() && !is_metadata_line(text) {
                (frozen_para, raw_para) = (true, true);
            }
            if frozen_para && !attribute_list_line(text) {
                in_para = true;
                pending = Pending::default();
                header = Header::Done;
                out.keep(line);
                continue;
            }
            if is_structure_line(text) {
                // These lines are gone before the paragraph is read.
                let was_definition = out.hang && out.definition;
                let skipped = comment_line(text) || conditional_line(text);
                // Below the text of an item such a line ends the item or
                // starts a block in it, and which one depends on whether text
                // lines stand between the two. None may come or go.
                if out.hang
                    && (!skipped
                        || (out.definition && comment_line(text))
                        || block_follows(&lines[i..]))
                {
                    out.keep_held();
                }
                out.keep(line);
                if skipped {
                    continue;
                }
                // In the text of a paragraph an attribute entry is text. Below
                // the text of a definition it is not.
                let was_para = std::mem::take(&mut in_para) && !was_definition;
                if attribute_list_line(text) {
                    frozen_para = false;
                    pending.read(text);
                } else if attribute_line(text) && !was_para {
                    hardbreaks = hardbreaks_entry(text).unwrap_or(hardbreaks);
                    while let Some(next) = lines.get(i)
                        && value_goes_on(lines[i - 1].text)
                        && !is_blank(next.text)
                    {
                        out.keep(next);
                        i += 1;
                    }
                    // The value has no end. Leave what follows alone.
                    frozen_para = value_goes_on(lines[i - 1].text);
                } else if !block_title(text) && !was_para {
                    pending = Pending::default();
                    let title = header == Header::Before
                        && text.starts_with(['=', '#'])
                        && text[1..].starts_with([' ', '\t']);
                    header = if title { Header::Author } else { Header::Done };
                }
                continue;
            }
            header = Header::Done;

            let marker = item_marker_len(text);
            let starts_block = !in_para;
            in_para = true;
            if starts_block {
                let block = std::mem::take(&mut pending);
                frozen_para = block.hardbreaks
                    || (marker.is_none() && (!block.is_prose() || leading_ws(text) > 0));
            }
            // ` +` alone breaks the line above it, if that is one of several.
            if text.trim() == "+" {
                out.keep_held();
                frozen_para = true;
            }
            // A definition reads the line below its text as a new block, but
            // not when more text stands between the two.
            let admonition = marker.is_some()
                && dlist_len(text).is_none()
                && adoc_admonition_marker_len(text).is_some();
            if out.hang && (admonition || text.starts_with(['>', '"'])) {
                out.keep_held();
            }
            if starts_block {
                risky = (marker.is_none() && may_open_block_when_joined(text)).then_some(text);
            } else if continues_term(text)
                || risky.is_some_and(|first| completes_block(first, text))
            {
                out.keep_held();
                frozen_para = true;
            }
            if frozen_para || hardbreaks || keeps_line(text) {
                out.keep(line);
                continue;
            }

            let from = match marker {
                Some(marker) => {
                    let body = &text[marker..];
                    // `* +` breaks the line behind the marker.
                    let broken = hard_break_at(text).is_some_and(|at| at < marker);
                    if has_edge_blank(body) || broken {
                        out.keep(line);
                        // Text below an empty item belongs to the item.
                        out.hang = body.trim().is_empty();
                        continue;
                    }
                    out.flush();
                    out.slice(line.start, line.start + marker);
                    out.hang = true;
                    out.definition = dlist_len(&text[leading_ws(text)..]).is_some();
                    marker
                }
                None if out.hang && out.prose.is_empty() => {
                    // The first text line behind a marker or a hard break.
                    let indent = leading_ws(text);
                    out.flush();
                    if text[..indent].contains('\t') {
                        out.keep(line);
                        continue;
                    }
                    out.slice(line.start, line.start + indent);
                    out.hang = indent > 0;
                    indent
                }
                // `* One.` above `Two.` at column 0 is one item. The author
                // chose that layout, so the sentences below stay there.
                None if out.hang && leading_ws(text) == 0 && out.prose.ends_with_sentence() => {
                    out.flush();
                    out.hang = false;
                    0
                }
                None if leading_ws(text) > 0 && !out.hang => {
                    out.keep(line);
                    continue;
                }
                None => 0,
            };
            // A hard break ends the held text before its next line is known.
            if out.hang && hard_break_at(text).is_some() && block_follows(&lines[i..]) {
                out.keep_held();
                out.keep(line);
                continue;
            }
            out.push(line, from);
        }

        out.flush();
        if let Some(open) = stack.last()
            && matches!(open.kind, OpenKind::Code { .. })
        {
            for line in &lines[open.start_index..] {
                out.slice(line.start, line.end);
            }
        }
        out.regions
    }
}

/// Close the block at `at`, and with it every block that is still open inside.
fn close_blocks(
    lines: &[Line<'_>],
    stack: &mut Vec<OpenBlock<'_>>,
    at: usize,
    closer_index: usize,
    out: &mut Builder<'_>,
) {
    let closer = &lines[closer_index];
    let innermost = stack.len() - 1;
    if let Some(open) = stack.last_mut()
        && let OpenKind::Code { lang } = &mut open.kind
    {
        if at == innermost {
            out.regions.push(SpannedRegion::code(
                out.input,
                lang.take(),
                open.header,
                ByteSpan::new(open.header.end, closer.start),
                closer.span(),
            ));
            stack.truncate(at);
            return;
        }
        // The outer block ends first. Its lines were never a listing.
        for line in &lines[open.start_index..closer_index] {
            out.slice(line.start, line.end);
        }
    }
    out.keep(closer);
    stack.truncate(at);
}

/// The next line that is not a comment or a conditional is not text.
fn block_follows(lines: &[Line<'_>]) -> bool {
    lines
        .iter()
        .map(|line| line.text)
        .find(|text| !comment_line(text) && !conditional_line(text))
        .is_some_and(is_structure_line)
}

/// Lines that are text but must not be joined or split.
fn keeps_line(text: &str) -> bool {
    // A Markdown quote marks each of its lines.
    text.starts_with('>')
        // `-- Author` is the last line of a quotation.
        || text.starts_with("-- ")
        // The backslash of `\\ifdef::a[]` is dropped only on a line of its own.
        || text.starts_with("\\if")
        || text.starts_with("\\endif::")
        || text.starts_with("\\include::")
        || has_edge_blank(text)
        || sentence_ends_in_wide_blank(text)
}

/// The first line of a paragraph lets a line below it open a block once the
/// two are joined: `[quote,` above `Author]`, `-` above `text`.
fn may_open_block_when_joined(first: &str) -> bool {
    let first = first.trim();
    let word = first.split([' ', '\t', '[']).next().unwrap_or("");
    first.starts_with(['[', ':'])
        || word.contains("::")
        || (word.len() == first.len() && adoc_line_opens_block(&format!("{first} x")))
}

/// `:: text` below a word would turn the word into the term of a definition.
fn continues_term(line: &str) -> bool {
    line.starts_with("::") || line.starts_with(";;")
}

/// `line` finishes such a block.
fn completes_block(first: &str, line: &str) -> bool {
    let line = line.trim();
    match first.trim_start().chars().next() {
        Some('[') => line.ends_with(']'),
        Some(':') => line.contains(':'),
        _ => !first.contains("::") || line.ends_with(']'),
    }
}

fn kind_of(line: &str, delim: Delim, pending: Pending) -> OpenKind {
    match delim {
        Delim::Compound if pending.is_prose() => OpenKind::Prose,
        Delim::Compound | Delim::Opaque => OpenKind::Frozen,
        Delim::Fence => OpenKind::Code {
            lang: fence_lang(line).or(pending.lang),
        },
        Delim::Verbatim => {
            let listing = matches!(pending.style.as_str(), "" | "listing");
            if pending.style == "source" || (listing && pending.lang.is_some()) {
                OpenKind::Code { lang: pending.lang }
            } else {
                OpenKind::Frozen
            }
        }
    }
}

/// Block that `line` opens, and the line that closes it.
fn delimiter(line: &str) -> Option<(Delim, &str)> {
    let t = line.trim_end();
    if t == "--" {
        return Some((Delim::Compound, t));
    }
    if let Some(info) = t.strip_prefix("```") {
        // Four backticks open nothing in Asciidoctor. Markdown closes them
        // with four, and the text between them is code either way.
        let ticks = 3 + info.bytes().take_while(|&b| b == b'`').count();
        return (ticks == 3 || ticks == t.len()).then(|| (Delim::Fence, &t[..ticks]));
    }
    if t.len() < 4 {
        return None;
    }
    if let Some(rest) = t.strip_prefix(['|', '!', ',', ':'])
        && rest.bytes().all(|b| b == b'=')
    {
        return Some((Delim::Opaque, t));
    }
    let first = t.bytes().next()?;
    let kind = match first {
        b'-' | b'.' => Delim::Verbatim,
        b'=' | b'*' | b'_' => Delim::Compound,
        b'+' | b'/' => Delim::Opaque,
        _ => return None,
    };
    t.bytes().all(|b| b == first).then_some((kind, t))
}

fn fence_lang(line: &str) -> Option<String> {
    let info = line.trim_end().trim_start_matches('`');
    let lang = info.split(',').next().unwrap_or("").trim();
    (!lang.is_empty()).then(|| lang.to_string())
}

fn plus_continuation(line: &str) -> bool {
    line.trim_end() == "+"
}

/// Byte index of the ` +` hard break, when the line has text before it.
fn hard_break_at(text: &str) -> Option<usize> {
    let end = text.trim_end();
    let head = end.strip_suffix(" +").or_else(|| end.strip_suffix("\t+"))?;
    if head.trim().is_empty() {
        None
    } else {
        Some(head.len())
    }
}

/// A title with a line of `=`, `-`, `~`, `^`, or `+` below it.
///
/// The two may differ in length by one character. `Text` above `----` is a
/// heading, `See the listing` above `----` is a paragraph and a listing.
fn is_setext_heading(title: &str, underline: &str, any_length: bool) -> bool {
    let (title, underline) = (title.trim_end(), underline.trim_end());
    let Some(first) = underline.chars().next() else {
        return false;
    };
    let near = title.chars().count().abs_diff(underline.len()) < 2;
    let free =
        any_length && leading_ws(title) == 0 && matches!(first, '=' | '-') && underline.len() > 3;
    matches!(first, '=' | '-' | '~' | '^' | '+')
        && underline.chars().all(|c| c == first)
        && (near || free)
        && title.contains(char::is_alphanumeric)
        && !title.starts_with('.')
        && !is_structure_line(title)
}

fn is_structure_line(line: &str) -> bool {
    title_line(line)
        || attribute_line(line)
        || block_title(line)
        || comment_line(line)
        || layout_break(line)
        || attribute_list_line(line)
        || block_macro(line)
}

/// Lines that may stand between an attribute list and its block.
fn is_metadata_line(line: &str) -> bool {
    attribute_line(line)
        || block_title(line)
        || comment_line(line)
        || attribute_list_line(line)
        || conditional_line(line)
}

/// Column-0 heading: one or more `=` then a space and a title.
pub(crate) fn adoc_heading_line(line: &str) -> bool {
    let rest = line.trim_start_matches('=');
    rest.len() < line.len() && rest.starts_with([' ', '\t']) && !rest.trim().is_empty()
}

/// A heading, also with the `#` marks of Markdown.
fn title_line(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    let marks = line.len() - rest.len();
    adoc_heading_line(line)
        || ((1..=6).contains(&marks) && rest.starts_with([' ', '\t']) && !rest.trim().is_empty())
}

/// `:name: value` or `:!name:`.
fn attribute_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix(':') else {
        return false;
    };
    let name = rest.strip_prefix('!').unwrap_or(rest);
    let Some(end) = name.find(':') else {
        return false;
    };
    let value = &name[end + 1..];
    name.starts_with(|c: char| c == '_' || c.is_alphanumeric())
        && (value.is_empty() || value.starts_with([' ', '\t']))
}

/// The value of an attribute goes on below a line that ends in ` \` or ` +`.
fn value_goes_on(line: &str) -> bool {
    let line = line.trim_end();
    line.ends_with(" \\") || line.ends_with(" +")
}

/// `:hardbreaks:` and `:hardbreaks-option:` set or unset, else `None`.
fn hardbreaks_entry(line: &str) -> Option<bool> {
    let name = line.strip_prefix(':')?.split(':').next()?;
    let plain = name.trim_matches('!');
    matches!(plain, "hardbreaks" | "hardbreaks-option").then_some(plain == name)
}

/// `.Title`, and `..gitignore` for a title that starts with a dot.
fn block_title(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('.') else {
        return false;
    };
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    !rest.is_empty() && !rest.starts_with(['.', ' ', '\t'])
}

fn comment_line(line: &str) -> bool {
    line.starts_with("//") && !line.starts_with("///")
}

/// `'''`, `<<<`, and the thematic breaks of Markdown (`---`, `* * *`).
fn layout_break(line: &str) -> bool {
    let t = line.trim_end();
    if t.len() < 3 {
        return false;
    }
    if t.bytes().all(|b| b == b'\'') || t.bytes().all(|b| b == b'<') {
        return true;
    }
    let t = t.trim_start_matches(' ');
    if line.starts_with("    ") {
        return false;
    }
    let Some(mark) = t.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    let gap = t[1..].len() - t[1..].trim_start_matches(' ').len();
    let part = |i: usize, c: char| {
        if i.is_multiple_of(gap + 1) {
            c == mark
        } else {
            c == ' '
        }
    };
    t.len() == 3 + 2 * gap && t.chars().enumerate().all(|(i, c)| part(i, c))
}

/// `[quote, Author]`, `[%header]`, or `[[id]]` alone on a line.
fn attribute_list_line(line: &str) -> bool {
    let Some(inner) = line
        .trim_end()
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };
    let first = inner.trim_start_matches('[').chars().next();
    let anchor = inner.starts_with('[');
    if anchor && !inner.ends_with(']') {
        return false;
    }
    first.is_none_or(|c| {
        c == '_' || c.is_alphanumeric() || ".#%{,\"\'".contains(c) || (anchor && c == ']')
    })
}

fn conditional_line(line: &str) -> bool {
    ["ifdef::", "ifndef::", "ifeval::", "endif::"]
        .iter()
        .any(|name| line.starts_with(name))
}

fn block_macro(line: &str) -> bool {
    let t = line.trim_end();
    let Some((name, rest)) = t.split_once("::") else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        && t.ends_with(']')
        && rest.contains('[')
}

fn adoc_pragma(line: &str) -> Option<bool> {
    let t = line.trim();
    let rest = t.strip_prefix("//")?.trim();
    match rest {
        "snapper:on" => Some(true),
        "snapper:off" => Some(false),
        _ => None,
    }
}

/// Marker of an item that has text on its line. Asciidoctor reads `1.` alone
/// as text. Only a term may stand alone.
fn item_marker_len(line: &str) -> Option<usize> {
    let item = &line[leading_ws(line)..];
    let has_text = |len: &usize| {
        !line[*len..].trim().is_empty()
            || dlist_len(item).is_some()
            || checklist_len(item).is_some()
    };
    marker_len(line).filter(has_text)
}

fn marker_len(line: &str) -> Option<usize> {
    adoc_list_marker_len(line)
        .or_else(|| adoc_admonition_marker_len(line).filter(|_| leading_ws(line) == 0))
}

/// Byte length of a list, callout, checklist, or definition marker,
/// including the blanks behind it. `None` when `line` is not a marker. The
/// length covers a leading indent.
pub(crate) fn adoc_list_marker_len(line: &str) -> Option<usize> {
    if line.contains('\n') {
        return None;
    }
    let indent = leading_ws(line);
    let rest = &line[indent..];
    let body = checklist_len(rest)
        .or_else(|| ordered_len(rest))
        .or_else(|| bullet_len(rest))
        .or_else(|| callout_len(rest).filter(|_| indent == 0))
        .or_else(|| dlist_len(rest))?;
    Some(indent + body)
}

/// Byte length of `NOTE:` / `TIP:` / `IMPORTANT:` / `WARNING:` / `CAUTION:`,
/// including the blanks when the body follows on the same line.
pub(crate) fn adoc_admonition_marker_len(line: &str) -> Option<usize> {
    if line.contains('\n') {
        return None;
    }
    let indent = leading_ws(line);
    let rest = &line[indent..];
    ["NOTE:", "TIP:", "IMPORTANT:", "WARNING:", "CAUTION:"]
        .iter()
        .filter(|name| rest.starts_with(**name))
        .find_map(|name| marker_with_blanks(rest, name.len(), true))
        .map(|len| indent + len)
}

/// `len` plus the blanks behind it. Without one the marker is only text,
/// unless it stands alone on its line and `alone` allows that.
fn marker_with_blanks(rest: &str, len: usize, alone: bool) -> Option<usize> {
    let blanks = leading_ws(&rest[len..]);
    (blanks > 0 || (alone && rest.len() == len)).then_some(len + blanks)
}

fn checklist_len(rest: &str) -> Option<usize> {
    let bullet = bullet_len(rest)?;
    let boxed = &rest[bullet..];
    ["[ ]", "[x]", "[X]", "[*]"]
        .iter()
        .find(|mark| boxed.starts_with(**mark))?;
    marker_with_blanks(boxed, 3, true).map(|len| bullet + len)
}

/// `1.`, `a.`, `iv)`, and `..`.
fn ordered_len(rest: &str) -> Option<usize> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        return rest[digits..]
            .starts_with('.')
            .then(|| marker_with_blanks(rest, digits + 1, true))?;
    }
    let bytes = rest.as_bytes();
    if bytes.first()?.is_ascii_alphabetic() && bytes.get(1) == Some(&b'.') {
        return marker_with_blanks(rest, 2, false);
    }
    let roman = rest
        .bytes()
        .take_while(|b| matches!(b, b'i' | b'v' | b'x' | b'I' | b'V' | b'X'))
        .count();
    if roman > 0 && bytes.get(roman) == Some(&b')') {
        return marker_with_blanks(rest, roman + 1, false);
    }
    None
}

fn bullet_len(rest: &str) -> Option<usize> {
    let mark = rest.chars().next()?;
    let len = match mark {
        '-' | '\u{2022}' => mark.len_utf8(),
        '*' | '.' => rest.len() - rest.trim_start_matches(mark).len(),
        _ => return None,
    };
    marker_with_blanks(rest, len, false)
}

fn callout_len(rest: &str) -> Option<usize> {
    let (number, _) = rest.strip_prefix('<')?.split_once('>')?;
    let valid = number == "." || (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
    if !valid {
        return None;
    }
    marker_with_blanks(rest, number.len() + 2, true)
}

/// `term::`, `term:::`, `term::::`, or `term;;` in front of a blank or the
/// end of the line. The first one that fits ends the term.
fn dlist_len(rest: &str) -> Option<usize> {
    if rest.starts_with("//") && !rest.starts_with("///") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut from = rest.chars().next()?.len_utf8();
    while let Some(at) = rest[from..].find([':', ';']).map(|at| from + at) {
        let mark = bytes[at];
        let run = bytes[at..].iter().take_while(|&&b| b == mark).count();
        let fits = if mark == b':' { run >= 2 } else { run == 2 };
        let end = at + run;
        if fits && let Some(len) = marker_with_blanks(rest, end, true) {
            return Some(len);
        }
        from = end;
    }
    None
}

/// A line of wide spaces holds text.
fn is_blank(line: &str) -> bool {
    line.trim_matches([' ', '\t']).is_empty()
}

fn leading_ws(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// Tag for an AsciiDoc line that would open a block at column 0.
///
/// Delimiters (`----`, `====`, `....`) win over a heading or a list.
/// `NOTE:` and the other admonition labels are their own tag.
pub(crate) fn adoc_line_start_tag(line: &str) -> Option<&'static str> {
    if line.trim().is_empty() {
        return None;
    }
    if delimiter(line).is_some() {
        return Some("delim");
    }
    if is_structure_line(line) || plus_continuation(line) || keeps_line(line) {
        return Some("structure");
    }
    if adoc_list_marker_len(line).is_some() {
        return Some("list");
    }
    if adoc_admonition_marker_len(line).is_some() {
        return Some("admonition");
    }
    None
}

/// True when a wrapped line would be parsed as a new AsciiDoc block.
pub(crate) fn adoc_line_opens_block(line: &str) -> bool {
    adoc_line_start_tag(line).is_some()
}

/// Content signal for documents with no prose extension.
///
/// A block macro (`include::`, `image::`, `video::`, `audio::`) is enough.
/// A column-0 heading counts only together with an attribute line, so a
/// plaintext note that starts with `= ` stays plaintext.
pub(crate) fn looks_like_asciidoc(text: &str) -> bool {
    let mut heading = false;
    let mut attribute = false;
    for line in text.lines() {
        let t = line.trim();
        if (t.starts_with("include::")
            || t.starts_with("image::")
            || t.starts_with("video::")
            || t.starts_with("audio::"))
            && block_macro(t)
        {
            return true;
        }
        if adoc_heading_line(line) {
            heading = true;
        }
        if attribute_line(t) {
            attribute = true;
        }
        if heading && attribute {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Format;
    use crate::oracle;
    use crate::parser::Region;
    use crate::{FormatConfig, format_text};

    fn format_adoc(input: &str) -> String {
        let cfg = FormatConfig {
            format: Format::AsciiDoc,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap_or_else(|err| panic!("format: {err}"));
        let again = format_text(&out, &cfg).unwrap_or_else(|err| panic!("second: {err}"));
        assert_eq!(out, again, "not idempotent:\n{out}");
        assert!(
            oracle::matches(Format::AsciiDoc, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}\n in regions={:?}\n out regions={:?}",
            AsciiDocParser.parse(input),
            AsciiDocParser.parse(&out)
        );
        out
    }

    #[test]
    fn paragraph_splits_sentences() {
        let out = format_adoc("The method is stable. It converges in three steps.\n");
        assert_eq!(out, "The method is stable.\nIt converges in three steps.\n");
    }

    #[test]
    fn list_and_admonition_hang() {
        let out = format_adoc("* The baseline is slower. It uses more memory.\n");
        assert_eq!(out, "* The baseline is slower.\n  It uses more memory.\n");
        let note = format_adoc("NOTE: Keep the warning together. The next claim hangs.\n");
        assert_eq!(
            note,
            "NOTE: Keep the warning together.\n      The next claim hangs.\n"
        );
    }

    #[test]
    fn nested_marker_and_definition_hang() {
        let out = format_adoc("** Inner item. Second sentence.\n");
        assert_eq!(out, "** Inner item.\n   Second sentence.\n");
        let term = format_adoc("CPU:: The chip. It runs.\n");
        assert_eq!(term, "CPU:: The chip.\n      It runs.\n");
    }

    #[test]
    fn listing_stays_frozen_and_source_is_code() {
        let listing = "----\nKeep this. Together.\n----\n";
        assert_eq!(format_adoc(listing), listing);
        let input = "[source,rust]\n----\nfn answer() {}\n// Keep this. Together.\n----\n";
        assert_eq!(format_adoc(input), input);
        let regions = AsciiDocParser.parse(input);
        assert!(
            regions.iter().any(|region| matches!(
                region,
                Region::Code {
                    lang: Some(lang),
                    ..
                } if lang == "rust"
            )),
            "{regions:?}"
        );
    }

    #[test]
    fn example_interior_reflows_and_literal_does_not() {
        let out = format_adoc("====\nInside the example. Second sentence.\n====\n");
        assert_eq!(out, "====\nInside the example.\nSecond sentence.\n====\n");
        let literal = "See the block.\n\n  This stays. Together.\n";
        let formatted = format_adoc(literal);
        assert!(
            formatted.contains("  This stays. Together.\n"),
            "{formatted}"
        );
        assert!(formatted.contains("See the block.\n"), "{formatted}");
    }

    #[test]
    fn heading_attribute_and_macro_stay() {
        let input = "= A short note\n:author: A. Writer\n\ninclude::chapter.adoc[]\n\nHello there. Next claim.\n";
        let out = format_adoc(input);
        assert!(
            out.starts_with("= A short note\n:author: A. Writer\n"),
            "{out}"
        );
        assert!(out.contains("include::chapter.adoc[]\n"), "{out}");
        assert!(out.contains("Hello there.\nNext claim.\n"), "{out}");
    }

    #[test]
    fn pragma_off_keeps_the_fused_sentence() {
        let input = "// snapper:off\nKeep this. Together.\n// snapper:on\nSplit this. Now.\n";
        let out = format_adoc(input);
        assert!(out.contains("Keep this. Together.\n"), "{out}");
        assert!(out.contains("Split this.\nNow.\n"), "{out}");
    }

    #[test]
    fn checklist_marker_includes_the_box() {
        assert_eq!(adoc_list_marker_len("* [ ] Item"), Some("* [ ] ".len()));
        assert_eq!(adoc_list_marker_len("<1> Step"), Some("<1> ".len()));
        assert_eq!(
            adoc_admonition_marker_len("WARNING: Careful"),
            Some("WARNING: ".len())
        );
        assert_eq!(adoc_list_marker_len("1. Item"), Some("1. ".len()));
        assert_eq!(adoc_list_marker_len("12. Item"), Some("12. ".len()));
    }

    #[test]
    fn hardbreaks_attribute_does_not_add_a_break() {
        let input = "[%hardbreaks]\nKeep this. Together.\n";
        assert_eq!(format_adoc(input), input);
    }

    #[test]
    fn source_on_an_open_block_does_not_reflow() {
        let input = "[source]\n--\nKeep this. Together.\n--\n";
        assert_eq!(format_adoc(input), input);
    }

    #[test]
    fn a_tab_hard_break_stays_on_the_line() {
        let input = "Keep this. Together.\t+\nNext line. Second sentence.\n";
        let out = format_adoc(input);
        assert!(
            out.contains("Together.\t+\n"),
            "the tab hard break must stay attached, got {out:?}"
        );
        assert!(out.contains("Next line.\nSecond sentence.\n"), "{out:?}");
    }

    #[test]
    fn lowercase_starts_does_not_split_inside_a_link() {
        use crate::sentence::SentenceSplitter;
        let splitter = crate::sentence::unicode::UnicodeSentenceSplitter::new()
            .with_format(Format::AsciiDoc)
            .with_lowercase_starts(true);
        let sample = "See link:https://example.com[a. b] now.";
        assert_eq!(
            splitter.split(sample),
            vec![sample.to_string()],
            "a period inside the link text must not open a sentence"
        );
        let cfg = FormatConfig {
            format: Format::AsciiDoc,
            lowercase_starts: true,
            ..Default::default()
        };
        let input = "See link:https://example.com[a. b] now. Next sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, "See link:https://example.com[a. b] now.\nNext sentence.\n",
            "the break belongs after the macro, got {out:?}"
        );
    }

    #[test]
    fn plus_continuations_and_hard_breaks_stay() {
        let cont = "* item\n+\nThis is a continuation. It is a new paragraph.\n";
        let out = format_adoc(cont);
        assert!(out.contains("\n+\nThis is a continuation.\n"), "{out}");
        assert!(!out.contains("+ This"), "{out}");
        assert!(out.contains("It is a new paragraph.\n"), "{out}");

        let hard = "Keep this. Together. +\nNext line. Second sentence.\n";
        let out = format_adoc(hard);
        assert!(out.contains("Together. +\n"), "{out}");
        assert!(out.contains("Next line.\nSecond sentence.\n"), "{out}");
    }

    #[test]
    fn styled_paragraphs_stay_frozen() {
        for style in ["listing", "literal", "source", "verse"] {
            let input =
                format!("[{style}]\nKeep this. Together.\n\nNormal paragraph. Second sentence.\n");
            let out = format_adoc(&input);
            assert!(
                out.contains(&format!("[{style}]\nKeep this. Together.\n")),
                "{style}: {out}"
            );
            assert!(
                out.contains("Normal paragraph.\nSecond sentence.\n"),
                "{style}: {out}"
            );
        }
    }

    #[test]
    fn numbered_lists_hang() {
        let out = format_adoc("1. The baseline is slower. It uses more memory.\n");
        assert_eq!(out, "1. The baseline is slower.\n   It uses more memory.\n");
        let wider = format_adoc("12. The baseline is slower. It uses more memory.\n");
        assert_eq!(
            wider,
            "12. The baseline is slower.\n    It uses more memory.\n"
        );
    }

    #[test]
    fn a_longer_run_does_not_close_a_listing() {
        let input =
            "----\nA sentence. Another sentence.\n------\nstill inside. Still one line.\n----\n";
        assert_eq!(format_adoc(input), input);
    }

    #[test]
    fn a_two_line_heading_does_not_open_a_block() {
        let input = "Document Title\n----\n\nA sentence. Another sentence.\n";
        let out = format_adoc(input);
        assert!(out.starts_with("Document Title\n----\n"), "{out}");
        assert!(out.contains("A sentence.\nAnother sentence.\n"), "{out}");

        let listing = "Title\n----\n\n----\nKeep this. Together.\n----\n";
        assert_eq!(format_adoc(listing), listing);
    }

    #[test]
    fn detection_needs_a_macro_or_a_heading_and_attribute() {
        assert!(looks_like_asciidoc("include::chapter.adoc[]\n"));
        assert!(looks_like_asciidoc(
            "= Title\n:author: A. Writer\n\nHello.\n"
        ));
        assert!(!looks_like_asciidoc("= Title\n\nHello. World.\n"));
        assert!(!looks_like_asciidoc("Hello. World.\n"));
        assert_eq!(
            Format::detect(Some(std::path::Path::new("note.adoc")), "Hello. World.\n"),
            Format::AsciiDoc
        );
        assert_eq!(
            Format::detect(
                Some(std::path::Path::new("note.txt")),
                "= Title\n:author: A.\n"
            ),
            Format::Plaintext
        );
        assert_eq!(
            Format::detect(None, "= Title\n:author: A. Writer\n\nHello. World.\n"),
            Format::AsciiDoc
        );
    }
}
