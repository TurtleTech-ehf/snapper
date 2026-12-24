use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;

use crate::config::CodeLang;
use crate::format::Format;
use crate::parser::markdown::{continuation_prefix, footnote_hang};
use crate::parser::span::{is_break_space, trim_line_text};
use crate::parser::{ByteSpan, ProseBuf, Region, RegionOrigin, SpannedRegion, join_prose_gap};
use crate::sentence::unicode::atomic_inline_spans_in_format;
use crate::sentence::{SentenceSplitter, keep_wide_spaces};

/// Configuration for the reflow engine.
pub struct ReflowConfig<'a> {
    /// Maximum line width. 0 means unlimited.
    pub max_width: usize,
    /// Per-language code-block configuration (borrowed from `FormatConfig`).
    pub code: Option<&'a HashMap<String, CodeLang>>,
    /// When `true`, the per-language `formatter` runs after comment reflow.
    pub format_code: bool,
    /// Prefer soft breaks after independent-clause punctuation (`,`, `;`,
    /// `:`, em dash, `--`). When `max_width` is 0, every such mark that is
    /// already followed by whitespace starts a new line. When `max_width`
    /// is greater than 0, overflowing sentences prefer those marks.
    pub clause_breaks: bool,
    /// Markup format of the document being reflowed. Wrap-created line
    /// starts that the format parser would read as a new block are
    /// escaped (Markdown) or the cut is skipped (Org and the rest).
    pub format: Format,
}

impl Default for ReflowConfig<'_> {
    fn default() -> Self {
        Self {
            max_width: 0,
            code: None,
            format_code: false,
            clause_breaks: false,
            format: Format::Plaintext,
        }
    }
}

/// Minimum region count before parallelizing reflow (large multi-MB org/md files).
#[cfg(feature = "cli")]
const PARALLEL_REGION_THRESHOLD: usize = 32;

/// Reflow a sequence of regions, applying sentence breaks to Prose regions.
///
/// With the `cli` feature, files that parse into many regions (typical large
/// Org/Markdown trees) reflow independent regions in parallel via rayon, then
/// concatenate in order.
pub fn reflow(
    regions: &[Region],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> String {
    #[cfg(feature = "cli")]
    {
        if regions.len() >= PARALLEL_REGION_THRESHOLD {
            return reflow_parallel(regions, splitter, config);
        }
    }
    reflow_sequential(regions, splitter, config)
}

/// Start and end of a piece of the source, and the text that replaces it.
pub(crate) type Rewrite = (usize, usize, String);

/// Why splice could not proceed. Callers fail closed (original document
/// or an error) instead of skipping the bad range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SpliceError(pub String);

/// Reflow using parser-recorded byte ranges: non-prose is copied from
/// `source`, and only prose (plus rewritten comment spans inside code)
/// is rewritten. Missing origins or invalid spans are errors.
pub fn reflow_spanned(
    source: &str,
    spanned: &[SpannedRegion],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> Result<String, SpliceError> {
    if spanned.is_empty() {
        return Ok(String::new());
    }
    if let Some((i, _)) = spanned.iter().enumerate().find(|(_, s)| s.origin.is_none()) {
        return Err(SpliceError(format!("region {i} has no source origin")));
    }
    splice(source, spanned, splitter, config)
}

fn splice(
    source: &str,
    spanned: &[SpannedRegion],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> Result<String, SpliceError> {
    let rewrites = region_rewrites(source, spanned, splitter, config)?;
    apply_rewrites(source, &rewrites)
}

/// Prose and rewritten code-body replacements, in source order.
///
/// A span whose text did not change is omitted. Callers that salvage a
/// rejected document try each entry on its own.
pub(crate) fn region_rewrites(
    source: &str,
    spanned: &[SpannedRegion],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> Result<Vec<Rewrite>, SpliceError> {
    let all = 0..usize::MAX;
    let all = std::slice::from_ref(&all);
    region_rewrites_within(source, spanned, splitter, config, all)
}

/// The replacements of [`region_rewrites`] for the lines in `within`, which
/// are in order and disjoint. A paragraph that is only partly there is split
/// in those lines alone.
pub(crate) fn region_rewrites_within(
    source: &str,
    spanned: &[SpannedRegion],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
    within: &[Range<usize>],
) -> Result<Vec<Rewrite>, SpliceError> {
    let regions: Vec<Region> = spanned.iter().map(|s| s.region.clone()).collect();
    let mut rewrites: Vec<Rewrite> = Vec::new();
    for (idx, sr) in spanned.iter().enumerate() {
        let origin = sr
            .origin
            .as_ref()
            .ok_or_else(|| SpliceError(format!("region {idx} has no source origin")))?;
        match (&sr.region, origin) {
            (Region::Prose(text), RegionOrigin::Whole(span)) => {
                if sr.line_preserving {
                    continue;
                }
                if !covered(within, span) {
                    for lines in ranges_touching(within, span) {
                        let part = span.start.max(lines.start)..span.end.min(lines.end);
                        for lines in joined_lines(source, part, config.format) {
                            rewrites.extend(rewrite_lines(
                                source,
                                &regions[..=idx],
                                lines,
                                span.start,
                                splitter,
                                config,
                            ));
                        }
                    }
                    continue;
                }
                let written = source.get(span.start..span.end);
                let hang = paragraph_hang(&regions, idx, written, config.format);
                let mut replacement = reflow_prose(text, idx, &hang, &regions, splitter, config);
                // The source line goes on after this prose, with a comment,
                // an `\end{...}` or a display. A newline here would start a
                // line with it, and TeX reads that newline as a blank.
                if config.format == Format::Latex
                    && line_goes_on(source, span.end)
                    && replacement.ends_with('\n')
                {
                    replacement.pop();
                    if replacement.ends_with('\r') {
                        replacement.pop();
                    }
                }
                if written != Some(replacement.as_str()) {
                    rewrites.push((span.start, span.end, replacement));
                }
            }
            (
                Region::Code { lang, body, .. },
                RegionOrigin::Code {
                    body: body_span, ..
                },
            ) if covered(within, body_span) => {
                let code_cfg = lang
                    .as_deref()
                    .and_then(|l| config.code.and_then(|m| m.get(l)));
                if let Some(cfg) = code_cfg {
                    let reflowed = crate::code_block::reflow_code_body(
                        lang.as_deref().unwrap_or(""),
                        body,
                        cfg,
                        splitter,
                        config.format_code,
                    );
                    if reflowed != *body {
                        rewrites.push((body_span.start, body_span.end, reflowed));
                    }
                }
            }
            _ => {}
        }
    }
    rewrites.sort_by_key(|(start, _, _)| *start);
    Ok(rewrites)
}

/// Those of `ranges`, in order and disjoint, that share bytes with `span`.
fn ranges_touching<'a>(ranges: &'a [Range<usize>], span: &ByteSpan) -> &'a [Range<usize>] {
    let first = ranges.partition_point(|range| range.end <= span.start);
    let count = ranges[first..].partition_point(|range| range.start < span.end);
    &ranges[first..first + count]
}

/// True when one of `ranges` holds all of `span`.
fn covered(ranges: &[Range<usize>], span: &ByteSpan) -> bool {
    ranges_touching(ranges, span)
        .iter()
        .any(|range| range.start <= span.start && span.end <= range.end)
}

/// The runs of `lines` that a reader joins. TeX drops the end of a line behind
/// a `%`, so the next line cannot move up to it.
fn joined_lines(source: &str, lines: Range<usize>, format: Format) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut from = lines.start;
    let mut at = lines.start;
    for line in source[lines.clone()].split_inclusive('\n') {
        at += line.len();
        let commented = format == Format::Latex
            && line.trim_end().strip_suffix('%').is_some_and(|before| {
                (before.len() - before.trim_end_matches('\\').len()).is_multiple_of(2)
            });
        if commented || at == lines.end {
            runs.push(from..at);
            from = at;
        }
    }
    runs
}

/// The replacement for `lines`, a part of the paragraph in the last of
/// `regions` that starts at `start`. What stands in front of the text of its
/// first line stays, and goes in front of the lines that are added.
fn rewrite_lines(
    source: &str,
    regions: &[Region],
    lines: Range<usize>,
    start: usize,
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> Option<Rewrite> {
    let idx = regions.len().checked_sub(1)?;
    let part = source.get(lines.clone())?;
    let mut hang = paragraph_hang(regions, idx, None, config.format);
    let quoted = config.format == Format::Markdown && hang.contains('>');
    let words = |line: &str| {
        line.trim_start_matches(|c| matches!(c, ' ' | '\t') || (quoted && c == '>'))
            .len()
    };
    let mut from = lines.start;
    if start < lines.start {
        let first = part.lines().next()?;
        let prefix = &first[..first.len() - words(first)];
        from += prefix.len();
        if config.format == Format::Markdown {
            hang = prefix.to_string();
        }
    }
    let mut text = ProseBuf::default();
    for (n, line) in source[from..lines.end].lines().enumerate() {
        let line = if n == 0 {
            line
        } else {
            &line[line.len() - words(line)..]
        };
        join_prose_gap(&mut text);
        text.push_str(trim_line_text(line));
    }
    if text.is_empty() {
        return None;
    }
    let written = reflow_prose(text.as_str(), idx, &hang, regions, splitter, config);
    let mut replacement = written.trim_end_matches('\n').to_string();
    if part.ends_with('\n') {
        replacement.push('\n');
    }
    (source[from..lines.end] != replacement).then_some((from, lines.end, replacement))
}

/// True when `at` is inside a line of `source`: neither its end nor the
/// start of the next one.
fn line_goes_on(source: &str, at: usize) -> bool {
    let line_ends = ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'];
    let (before, after) = source.split_at(at);
    !before.ends_with(line_ends) && !after.is_empty() && !after.starts_with(line_ends)
}

pub(crate) fn apply_rewrites(source: &str, rewrites: &[Rewrite]) -> Result<String, SpliceError> {
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for (start, end, repl) in rewrites {
        if *start < cursor
            || *end > source.len()
            || *start > *end
            || source.get(*start..*end).is_none()
        {
            return Err(SpliceError(format!(
                "invalid splice span {start}..{end} (cursor={cursor}, len={})",
                source.len()
            )));
        }
        out.push_str(&source[cursor..*start]);
        out.push_str(repl);
        cursor = *end;
    }
    out.push_str(&source[cursor..]);
    Ok(out)
}

fn reflow_sequential(
    regions: &[Region],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> String {
    let mut output = String::new();
    for (idx, region) in regions.iter().enumerate() {
        output.push_str(&reflow_one(region, idx, regions, splitter, config));
    }
    output
}

#[cfg(feature = "cli")]
fn reflow_parallel(
    regions: &[Region],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> String {
    use rayon::prelude::*;
    // Indexed parallel map preserves order on collect.
    let parts: Vec<String> = regions
        .par_iter()
        .enumerate()
        .map(|(idx, region)| reflow_one(region, idx, regions, splitter, config))
        .collect();
    let mut output = String::new();
    for p in parts {
        output.push_str(&p);
    }
    output
}

fn reflow_one(
    region: &Region,
    idx: usize,
    regions: &[Region],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> String {
    let mut output = String::new();
    match region {
        Region::Structure(s) => output.push_str(s),
        Region::BlankLines(s) => output.push_str(s),
        Region::Code {
            lang,
            header,
            body,
            footer,
        } => {
            output.push_str(header);
            let code_cfg = lang
                .as_deref()
                .and_then(|l| config.code.and_then(|m| m.get(l)));
            let reflowed = if let Some(cfg) = code_cfg {
                crate::code_block::reflow_code_body(
                    lang.as_deref().unwrap_or(""),
                    body,
                    cfg,
                    splitter,
                    config.format_code,
                )
            } else {
                body.clone()
            };
            output.push_str(&reflowed);
            output.push_str(footer);
        }
        Region::Prose(text) => {
            let hang = paragraph_hang(regions, idx, None, config.format);
            output.push_str(&reflow_prose(text, idx, &hang, regions, splitter, config));
        }
    }
    output
}

/// Text after this paragraph, for the quote probe only.
///
/// A paragraph with no apostrophe does not ask. The copy stops at the
/// first quote or at the raw cap, so a closer past a blank line is visible
/// and a long document is not copied once per paragraph.
fn quote_tail_after(text: &str, regions: &[Region], idx: usize) -> String {
    if !tail_can_change_the_split(text) {
        return String::new();
    }
    let mut tail = String::new();
    for region in regions.iter().skip(idx + 1) {
        let stop = match region {
            Region::Prose(text) | Region::Structure(text) | Region::BlankLines(text) => {
                append_until_quote(&mut tail, text)
            }
            Region::Code {
                header,
                body,
                footer,
                ..
            } => {
                append_until_quote(&mut tail, header)
                    || append_until_quote(&mut tail, body)
                    || append_until_quote(&mut tail, footer)
            }
        };
        if stop {
            break;
        }
    }
    tail
}

/// True when the text after this paragraph can change how it splits.
///
/// The probe reads the tail for a closer. A paragraph whose last
/// non-space byte is a `'` after an ASCII byte that is not a letter, a
/// digit, `'` or a backslash ends on a quote event in every window, so a
/// closer past the blank line adds nothing. A backtick keeps the tail, as
/// the closer count of the paragraph reads it. Skipping the copy means a
/// document of short closed quotations pays no allocation per paragraph.
fn tail_can_change_the_split(text: &str) -> bool {
    let bytes = text.as_bytes();
    if !bytes.contains(&b'\'') {
        return false;
    }
    if bytes.contains(&b'`') {
        return true;
    }
    let trimmed = text.trim_end().as_bytes();
    let [.., before, b'\''] = trimmed else {
        return true;
    };
    !(before.is_ascii() && !before.is_ascii_alphanumeric() && *before != b'\'' && *before != b'\\')
}

fn append_until_quote(tail: &mut String, piece: &str) -> bool {
    let room = crate::sentence::unicode::LOOKAHEAD_RAW_MAX.saturating_sub(tail.len());
    if room == 0 {
        return true;
    }
    let bytes = piece.as_bytes();
    let scan = bytes.len().min(room);
    if let Some(at) = bytes[..scan].iter().position(|byte| *byte == b'\'') {
        let end = at + 1;
        tail.push_str(&piece[..end]);
        return true;
    }
    if piece.len() <= room && piece.is_char_boundary(piece.len()) {
        tail.push_str(piece);
        return false;
    }
    let mut end = room.min(piece.len());
    while end > 0 && !piece.is_char_boundary(end) {
        end -= 1;
    }
    tail.push_str(&piece[..end]);
    true
}

/// What the later lines of the paragraph in region `idx` start with.
/// `written` is the paragraph as it stands in the source, when that is known.
fn paragraph_hang(regions: &[Region], idx: usize, written: Option<&str>, format: Format) -> String {
    let Some(Region::Structure(prefix)) = idx.checked_sub(1).and_then(|i| regions.get(i)) else {
        return String::new();
    };
    if format != Format::Markdown {
        return hanging_prefix(prefix);
    }
    written
        .and_then(|text| footnote_hang(prefix, text))
        .or_else(|| continuation_prefix(prefix))
        .unwrap_or_default()
}

fn reflow_prose(
    text: &str,
    idx: usize,
    hang: &str,
    regions: &[Region],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> String {
    let mut output = String::new();
    let hanging = hang.chars().count();
    let tail = quote_tail_after(text, regions, idx);
    let mut sentences = splitter.split_with_tail(text, &tail);
    if config.format == Format::Markdown {
        if hanging > 0 {
            glue_md_same_line_ol_opener(&mut sentences, text);
        }
        // A continuation that starts with a block marker (`1.`, `- `, `# `,
        // `> `, a setext underline) is reread as a new block. Keep the
        // marker on the previous sentence.
        glue_md_continuation_block_markers(&mut sentences);
    }
    if config.format == Format::Typst {
        // A sentence that starts a heading, list, code call, or line
        // comment would be reread as structure on the next pass.
        glue_typst_attached_lines(&mut sentences);
    }
    if config.format == Format::AsciiDoc {
        glue_adoc_attached_lines(&mut sentences);
    }
    if config.format == Format::Org {
        // A sentence that is only `[[target]]` becomes its own structure
        // line. Keep it on the previous sentence so the wrap leaves the
        // link with the words before it.
        glue_org_trailing_bracket_link(&mut sentences);
    }
    if hang.is_empty() {
        split_lone_marker_first_word(&mut sentences, config.format);
    }
    // A later sentence whose first emitted line would open a block stays
    // on the previous sentence. Width 0 never calls skip-cut.
    glue_column0_hazard_sentences(&mut sentences, config.format, hang);
    glue_inline_block_openers(&mut sentences, text, config.format);
    let sentences = keep_wide_spaces(text, sentences);
    let nsent = sentences.len();
    for (i, sentence) in sentences.iter().enumerate() {
        // A space at the end of a sentence becomes a line ending. The next
        // parse drops that space, so the first pass must not write it.
        // A mid-line TeX space is put back below when no newline follows.
        let sentence = drop_space_before_newline(sentence.trim_end_matches([' ', '\t']));
        // A Typst comment or hash expression owns its newline. Wrapping
        // after it would be a new region on the next parse.
        let typst_closed = config.format == Format::Typst
            && crate::parser::typst::typst_line_owns_its_newline(&sentence);
        if !typst_closed && (config.max_width > 0 || config.clause_breaks) {
            let layout = WrapLayout {
                initial_column: if i == 0 { hanging } else { 0 },
                first_indent: if i == 0 { "" } else { hang },
                subsequent_indent: hang,
            };
            let wrapped = wrap_prose(
                &sentence,
                config.max_width,
                config.clause_breaks,
                config.format,
                layout,
            );
            output.push_str(&wrapped);
        } else {
            if hanging > 0 && i > 0 {
                output.push_str(hang);
            }
            if hanging > 0 {
                output.push_str(&hang_internal_newlines(&sentence, hang, config.format));
            } else {
                output.push_str(&sentence);
            }
        }
        if i + 1 < nsent {
            output.push('\n');
        }
    }
    if !sentences.is_empty() {
        // No forced paragraph break before inline islands (math/code) or
        // tight punctuation structures — those continue the same line.
        let suppress = match regions.get(idx + 1) {
            Some(Region::Structure(s)) if suppress_prose_trailing_newline(s) => true,
            // A hard break at end of file has no line terminator, so the
            // structure is `"  "` or `"\"` rather than `"  \n"` / `"\\\n"`.
            // Do not insert a newline before those bytes.
            Some(Region::Structure(s))
                if config.format == Format::Markdown && markdown_eof_hard_break(s) =>
            {
                true
            }
            Some(Region::Structure(s))
                if s.trim_start().starts_with('%') && text.ends_with([' ', '\t']) =>
            {
                true
            }
            _ => false,
        };
        // The splitter drops a trailing space. Put it back when the next
        // bytes keep that space: a LaTeX comment on this line (`word %`),
        // or a Markdown `\` break (`word \`). A following newline would
        // make the space a line ending, and the next parse would drop it.
        let restore_kept_space = matches!(
            regions.get(idx + 1),
            Some(Region::Structure(s))
                if text.ends_with([' ', '\t'])
                    && (s.trim_start().starts_with('%')
                        || (config.format == Format::Markdown && markdown_backslash_break(s)))
        );
        if restore_kept_space && !output.ends_with(is_break_space) {
            let trail: String = text
                .chars()
                .rev()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            output.push_str(&trail);
        }
        if !suppress {
            output.push('\n');
        }
    }
    output
}

/// True when `word` ends with independent-clause punctuation (sembr rule 5),
/// ignoring trailing closing quotes and brackets. Words come from whitespace
/// splitting, so a match always marks a lossless break site: the punctuation
/// is followed by real whitespace in the source.
fn ends_with_clause_punct(word: &str) -> bool {
    let core = word.trim_end_matches(['"', '\'', ')', ']', '}']);
    core.ends_with(',')
        || core.ends_with(';')
        || core.ends_with(':')
        || core.ends_with('\u{2014}') // em dash —
        || core.ends_with("--")
}

/// Wrap `sentence` under `max_width`, preferring breaks after clause
/// punctuation (sembr rule 5). When `max_width` is 0, every independent
/// clause is placed on its own line. When `max_width` is greater than 0,
/// a sentence that already fits stays on one line and overflow prefers
/// a clause boundary. Breaks only ever land at whitespace outside atomic
/// tokens, so links, inline code, `$math$`, and tokens like `1,000`,
/// `10:30`, URLs, and `--flags` are never split apart.
pub fn wrap_with_clause_breaks(sentence: &str, max_width: usize) -> String {
    wrap_prose(
        sentence,
        max_width,
        true,
        Format::Plaintext,
        WrapLayout::default(),
    )
}

/// Wrap one sentence with no hanging indent (pandoc AST reflow).
#[cfg_attr(not(feature = "pandoc"), allow(dead_code))]
pub(crate) fn wrap_sentence_plain(
    sentence: &str,
    max_width: usize,
    clause_breaks: bool,
    format: Format,
) -> String {
    wrap_prose(
        sentence,
        max_width,
        clause_breaks,
        format,
        WrapLayout::default(),
    )
}

#[derive(Default)]
struct WrapLayout<'a> {
    /// Columns already occupied on the first emitted line (list marker).
    initial_column: usize,
    /// Prefix for the first emitted line (subsequent sentences of a hang).
    first_indent: &'a str,
    /// Prefix for wrap-created lines. Interrupt is tested on the content
    /// after this indent; column-0 escape is the no-hang fallback.
    subsequent_indent: &'a str,
}

fn wrap_prose(
    sentence: &str,
    max_width: usize,
    clause_breaks: bool,
    format: Format,
    layout: WrapLayout<'_>,
) -> String {
    if max_width == 0 {
        if !clause_breaks {
            return sentence.to_string();
        }
        return break_at_clause_punct(sentence, format, layout).join("\n");
    }
    wrap_atomic_words(sentence, max_width, clause_breaks, format, layout).join("\n")
}

/// The sentence with each newline read as a space, when that shows a span.
///
/// A newline that stays inside one sentence hides an Org emphasis span,
/// because the span pattern cannot cross it. The wrap then writes a
/// space, and the next call sees the span. The two calls disagree on
/// the words. A sentence whose spans do not change keeps its bytes, so
/// a strike whose closer has no border is left alone.
fn newlines_as_spaces(text: &str, format: Format) -> Option<String> {
    if format != Format::Org || !text.contains('\n') {
        return None;
    }
    let flat = text.replace('\n', " ");
    let same = atomic_inline_spans_in_format(&flat, Some(format))
        == atomic_inline_spans_in_format(text, Some(format));
    (!same).then_some(flat)
}

/// Words with links, images, inline code, autolinks, math, and Org
/// `[[...]]` kept whole (internal spaces do not split). Adjacent non-space
/// text glues to a token so `foo[a](b)bar` is one word. A no-break space is
/// text too. Between two blanks it stays with a word next to it, because a
/// line with nothing else on it reads as a blank line.
///
/// The byte ranges are in order. The text between two ranges is the gap
/// the source had between those words.
fn split_atomic_ranges(text: &str, format: Format) -> Vec<(usize, usize)> {
    let spans = atomic_inline_spans_in_format(text, Some(format));
    let mut words: Vec<(usize, usize)> = Vec::new();
    let wordless = |(from, to): (usize, usize)| text[from..to].trim().is_empty();
    let mut add = |word: (usize, usize)| match words.last_mut() {
        Some(last)
            if wordless(*last) || (wordless(word) && !text[last.1..word.0].contains('\n')) =>
        {
            last.1 = word.1;
        }
        _ => words.push(word),
    };
    let mut buf_start: Option<usize> = None;
    let mut buf_end = 0usize;
    let mut pos = 0usize;
    let mut span_i = 0usize;

    while pos < text.len() {
        if span_i < spans.len() && pos >= spans[span_i].1 {
            span_i += 1;
            continue;
        }
        if span_i < spans.len() && pos == spans[span_i].0 {
            let end = spans[span_i].1;
            if buf_start.is_none() {
                buf_start = Some(pos);
            }
            buf_end = end;
            pos = end;
            span_i += 1;
            continue;
        }
        let rest_end = if span_i < spans.len() {
            spans[span_i].0
        } else {
            text.len()
        };
        if pos < rest_end {
            let gap = &text[pos..rest_end];
            for (i, ch) in gap.char_indices() {
                if is_break_space(ch) {
                    if let Some(start) = buf_start.take() {
                        add((start, buf_end));
                    }
                } else {
                    let abs = pos + i;
                    if buf_start.is_none() {
                        buf_start = Some(abs);
                    }
                    buf_end = abs + ch.len_utf8();
                }
            }
        }
        pos = rest_end;
    }
    if let Some(start) = buf_start {
        add((start, buf_end));
    }
    words
}

#[cfg(test)]
fn split_atomic_words(text: &str, format: Format) -> Vec<&str> {
    split_atomic_ranges(text, format)
        .into_iter()
        .map(|(from, to)| &text[from..to])
        .collect()
}

fn is_ordered_list_marker(word: &str) -> bool {
    let Some((b'.' | b')', digits)) = word.as_bytes().split_last() else {
        return false;
    };
    // Markdown-only caller. CommonMark 0.31.2 sec 5.2: 1–9 arabic digits.
    (1..=9).contains(&digits.len()) && digits.iter().all(|b| b.is_ascii_digit())
}

/// Org ordered item. Emacs `org-item-re` is `[0-9]+`, not CommonMark's
/// 1–9 digit cap (`md_ordered_list_start`).
pub(crate) fn ordered_list_start(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return false;
    }
    matches!(bytes.get(i), Some(b'.') | Some(b')'))
        && matches!(bytes.get(i + 1), Some(b' ') | Some(b'\t') | None)
}

pub(crate) fn thematic_or_setext_token(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    if !first.is_empty() {
        let b = first.as_bytes()[0];
        let solid = first.bytes().all(|c| c == b);
        // CommonMark setext underlines are one or more `=` or `-`.
        // Thematic breaks (`*`, `_`, and `-` of length >= 3) stay below.
        if solid && matches!(b, b'=' | b'-') {
            return true;
        }
        if solid && first.len() >= 3 && matches!(b, b'*' | b'_') {
            return true;
        }
    }
    // Spaced CM 4.1 prefix (`_ _ _ extra`) so wrap does not start an HR.
    let mut toks = text.split_whitespace();
    if let (Some(a), Some(b), Some(c)) = (toks.next(), toks.next(), toks.next())
        && a.len() == 1
        && a == b
        && b == c
    {
        let ch = a.as_bytes()[0];
        if matches!(ch, b'-' | b'*' | b'_') {
            return true;
        }
    }
    md_thematic_break(text)
}

/// CommonMark 0.31.2 §4.1: 0–3 spaces, then three or more matching
/// `-` / `*` / `_` with optional spaces or tabs between them.
fn md_thematic_break(line: &str) -> bool {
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

pub(crate) fn atx_heading_start(text: &str) -> bool {
    let n = text.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&n) && (text.len() == n || matches!(text.as_bytes()[n], b' ' | b'\t'))
}

pub(crate) fn md_list_start(text: &str) -> bool {
    // CommonMark 5.2 / GitHub #326 / #337: marker then space, tab, two
    // spaces at EOL, or empty rest. Wrap must not create a column-0 lone
    // `-` / `*` / `+` (setext or list).
    text == "-"
        || text == "*"
        || text == "+"
        || text.starts_with("- ")
        || text.starts_with("* ")
        || text.starts_with("+ ")
        || text.starts_with("-\t")
        || text.starts_with("*\t")
        || text.starts_with("+\t")
        || md_ordered_list_start(text)
}

/// CommonMark 0.31.2 sec 5.2: 1–9 arabic digits, then `.`/`)`.
/// Ten or more digits is prose, so wrap must not escape it as a marker.
pub(crate) fn md_ordered_list_start(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i > 9 {
        return false;
    }
    matches!(bytes.get(i), Some(b'.') | Some(b')'))
        && matches!(bytes.get(i + 1), Some(b' ') | Some(b'\t') | None)
}

pub(crate) fn md_link_ref_def(text: &str) -> bool {
    text.starts_with('[') && text.contains("]:")
}

/// CommonMark autolink after a leading `<`: scheme `:` (e.g. `https:`) or
/// `local@host`. The inner run stops at `>` or whitespace.
fn md_autolink_after_lt(rest: &str) -> bool {
    let inner_end = rest
        .find(|c: char| c == '>' || c.is_whitespace())
        .unwrap_or(rest.len());
    let inner = &rest[..inner_end];
    if inner.is_empty() {
        return false;
    }
    if let Some(colon) = inner.find(':') {
        let scheme = &inner[..colon];
        return !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
    }
    if let Some(at) = inner.find('@') {
        let local = &inner[..at];
        let host = &inner[at + 1..];
        return !local.is_empty() && !host.is_empty() && !host.contains('@');
    }
    false
}

pub(crate) fn md_html_opener(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    // Autolinks are inlines. Escaping `<https://...>` or `<user@host>`
    // as an HTML block opener injects `\` and kills the autolink.
    if md_autolink_after_lt(rest) {
        return false;
    }
    rest.starts_with('!')
        || rest.starts_with('?')
        || rest.starts_with('/')
        || rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

/// True when a wrap-created backslash on `word` would break an inline
/// token (autolink, link, image, code, math, Org link). Prefer skip-cut.
fn escape_would_corrupt_inline(word: &str) -> bool {
    if let Some(rest) = word.strip_prefix('<')
        && md_autolink_after_lt(rest)
    {
        return true;
    }
    (word.starts_with('[') && word.contains("]("))
        || word.starts_with("![")
        || word.starts_with('`')
        || (word.starts_with('$') && word.ends_with('$') && word.len() >= 2)
        || word.starts_with("[[")
}

/// True when `line` at column 0 is a new block in `format`'s grammar.
/// Already-escaped Markdown (`\-`, `\[ref]:`) does not match. A leading
/// `\` is not an escape in LaTeX (`\begin`, `\section`).
fn line_opens_block(format: Format, line: &str) -> bool {
    crate::line_start::classify_line_start(format, line).is_some()
}

/// First whitespace token is `:NAME:` or `:END:`.
/// org-element drawer begin is the whole line; wrap leftover after the
/// name is not a drawer, so skip-cut prefix-matches the token (snapper-8jgg).
pub(crate) fn org_drawer_first_token(line: &str) -> bool {
    let t = line.trim_start_matches([' ', '\t']);
    let token = t.split([' ', '\t']).next().unwrap_or("");
    crate::parser::org::is_org_drawer_begin(token) || token.eq_ignore_ascii_case(":END:")
}

/// org-element planning (`DEADLINE:`/`SCHEDULED:`/`CLOSED:`) or clock (`CLOCK:`).
/// `org-element--current-element` binds `case-fold-search` t, so prefixes
/// compare ignore ASCII case (GitHub #319).
pub(crate) fn org_planning_or_clock(line: &str) -> bool {
    if crate::parser::org::org_planning_line(line) || crate::parser::org::org_clock_line(line) {
        return true;
    }
    // Wrap skip-cut uses the KEY prefix so wrap cannot park
    // `DEADLINE: extra words` at column 0 (no timestamp).
    let t = line.trim_start_matches([' ', '\t']);
    const KEYS: [&str; 4] = ["DEADLINE:", "SCHEDULED:", "CLOSED:", "CLOCK:"];
    KEYS.iter().any(|k| {
        t.as_bytes()
            .get(..k.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(k.as_bytes()))
    })
}

/// org-element fixed-width: colon then a space, or a lone colon.
pub(crate) fn org_fixed_width(line: &str) -> bool {
    let t = line.trim_start_matches([' ', '\t']);
    t == ":" || t.starts_with(": ")
}

/// org-element horizontal rule: five or more hyphens.
pub(crate) fn org_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 5 && t.bytes().all(|b| b == b'-')
}

/// Markdown backslash-escape for the first word of a wrap-created line.
/// Already-escaped words are left alone so a second pass does not
/// accumulate backslashes. Gated on Markdown only.
fn escape_md_first_word(word: &str) -> String {
    if word.starts_with('\\') {
        return word.to_string();
    }
    if is_ordered_list_marker(word) {
        let (digits, delim) = word.split_at(word.len() - 1);
        return format!("{digits}\\{delim}");
    }
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    format!("\\{first}{}", chars.as_str())
}

// Characters of words a block question actually reads. The count exists
// so a test can show that a longer paragraph does more work in proportion
// to its length. Production builds do not keep it.
#[cfg(test)]
thread_local! {
    static BLOCK_CHARS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn note_chars(n: usize) {
    #[cfg(test)]
    BLOCK_CHARS.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
    #[cfg(not(test))]
    {
        let _ = n;
    }
}

#[cfg(test)]
fn take_block_chars() -> u64 {
    BLOCK_CHARS.with(|cell| {
        let n = cell.get();
        cell.set(0);
        n
    })
}

/// The words of one paragraph and what its suffixes say about blocks,
/// worked out at the first question.
///
/// `opens_block` is called once per output line and, when a cut would
/// open a block, once per skipped word. Joining each suffix from scratch
/// reads the paragraph once per line. The tables answer those suffixes
/// after a single read. They belong to this value: a wrap inside a wrap,
/// or a question about some other slice, cannot see them.
struct Tail<'a> {
    words: &'a [&'a str],
    format: Format,
    /// `opens[i]` is the block answer for the suffix that starts at `i`,
    /// for the markers the table knows. Empty until the first such question.
    opens: OnceCell<Vec<bool>>,
    /// `newlines[i]` is true when word `i` or a later word contains a newline.
    newlines: OnceCell<Vec<bool>>,
}

impl<'a> Tail<'a> {
    fn new(words: &'a [&'a str], format: Format) -> Self {
        Self {
            words,
            format,
            opens: OnceCell::new(),
            newlines: OnceCell::new(),
        }
    }

    /// True when the line formed by the words from `from` on opens a block.
    fn opens_block(&self, from: usize) -> bool {
        let Some(words) = self.words.get(from..) else {
            return false;
        };
        block_from_words(words, self.format, Some(self), from)
    }

    fn suffix_has_newline(&self, from: usize) -> bool {
        let words = self.words;
        let any = self.newlines.get_or_init(|| newline_suffix(words));
        any.get(from).copied().unwrap_or(false)
    }

    fn cached_opens(&self, from: usize) -> Option<bool> {
        let words = self.words;
        let format = self.format;
        let opens = self.opens.get_or_init(|| build_suffix_opens(words, format));
        opens.get(from).copied()
    }
}

/// `true` at `i` when word `i` or a later word contains a newline.
fn newline_suffix(words: &[&str]) -> Vec<bool> {
    let n = words.len();
    let mut any = vec![false; n + 1];
    for i in (0..n).rev() {
        note_chars(words[i].chars().count());
        any[i] = words[i].contains('\n') || words[i].contains('\r') || any[i + 1];
    }
    any
}

/// True when the line formed by `words` opens a block.
///
/// A letter, digit, or apostrophe cannot grow into a block start when
/// later words are joined with spaces, so that line is the first word.
/// An alphabetic enumerator (`a.`, `iv.`) needs the next word and nothing
/// after it. A marker that stays open for any continuation is the same.
/// The few markers whose closer can sit on a later word (`__`, `[`, a
/// lone `=`) read a suffix table instead of joining the tail again.
///
/// This builds no table. A line that is not a suffix of the paragraph
/// uses it, and so does a caller that has no [`Tail`].
fn joined_opens_block(words: &[&str], format: Format) -> bool {
    block_from_words(words, format, None, 0)
}

/// The block question, in the order a joined line used to be read.
///
/// `tail` is the paragraph that `words` is a suffix of, starting at
/// `from`. Without it the same questions run on `words` alone and no
/// table is built.
fn block_from_words(words: &[&str], format: Format, tail: Option<&Tail<'_>>, from: usize) -> bool {
    if format == Format::Plaintext || words.is_empty() {
        return false;
    }
    let first = words[0];
    // These stops are the old join, in the same order. A newline later in
    // the slice does not change them: `a. Item` is decided before that
    // newline is read.
    if words.len() == 1 {
        return opens_prefix(words, 1, format);
    }
    if follower_can_arm_enumerator(first) {
        return opens_prefix(words, 2, format);
    }
    if !later_words_can_change_block(first) {
        return opens_prefix(words, 1, format);
    }
    // A word can hold a newline (`[\nlink]`). The joined line is then more
    // than one line, and a prefix that is stable on a single line is not.
    if suffix_has_newline(words, tail, from) {
        return opens_unbounded(words, format, tail, from);
    }
    if let Some(answer) = answer_from_ends(words, format) {
        return answer;
    }
    if let Some(n) = stable_word_count(first, format) {
        return opens_prefix(words, n.min(words.len()), format);
    }
    opens_unbounded(words, format, tail, from)
}

fn suffix_has_newline(words: &[&str], tail: Option<&Tail<'_>>, from: usize) -> bool {
    if let Some(tail) = tail {
        return tail.suffix_has_newline(from);
    }
    words
        .iter()
        .any(|word| word.contains('\n') || word.contains('\r'))
}

/// `{% … %}` is the first word and the last word. The words between them
/// do not change the answer, so a Jinja line does not build its tail.
fn answer_from_ends(words: &[&str], format: Format) -> Option<bool> {
    if format != Format::Rst {
        return None;
    }
    let first = words[0];
    if !first.starts_with("{%") {
        return None;
    }
    let last = words[words.len() - 1];
    let mut looked = first.chars().count();
    if words.len() > 1 {
        looked = looked.saturating_add(last.chars().count());
    }
    note_chars(looked);
    Some(last.ends_with("%}"))
}

/// How many leading words decide the block, when a longer line cannot
/// change that decision. `None` means the rest of the line still can.
fn stable_word_count(first: &str, format: Format) -> Option<usize> {
    if follower_can_arm_enumerator(first) {
        return Some(2);
    }
    if !later_words_can_change_block(first) {
        return Some(1);
    }
    match format {
        Format::Plaintext => Some(1),
        Format::Markdown => markdown_stable(first),
        Format::Org => org_stable(first),
        // `\begin {itemize}` is the same command as `\begin{itemize}`.
        // The brace is the next word, and a third word cannot open or
        // close it. `\item` and `\section` are already openers alone.
        Format::Latex => {
            if matches!(first, "\\begin" | "\\end") {
                Some(2)
            } else {
                Some(1)
            }
        }
        Format::Rst => rst_stable(first),
        Format::Typst => typst_stable(first),
        Format::AsciiDoc => adoc_stable(first),
    }
}

fn markdown_stable(first: &str) -> Option<usize> {
    if markdown_needs_rest(first) {
        None
    } else {
        Some(1)
    }
}

/// `_`, `__`, and `**` are thematic breaks only together with the rest of
/// the line. `[` is a footnote or a link reference once some word holds `]:`.
fn markdown_needs_rest(first: &str) -> bool {
    let bytes = first.as_bytes();
    let Some(&byte) = bytes.first() else {
        return false;
    };
    if matches!(byte, b'_' | b'*') && bytes.iter().all(|c| *c == byte) {
        // `*` and `***` are already a list or a break. `**` is not.
        // `___` is already a break. `_` and `__` are not.
        if byte == b'*' && first.len() != 2 {
            return false;
        }
        if byte == b'_' && first.len() >= 3 {
            return false;
        }
        return true;
    }
    byte == b'[' && !first.contains("]:")
}

fn org_stable(first: &str) -> Option<usize> {
    // An unclosed `@@snippet` or `[[link` can finish on a later word.
    if first.starts_with("@@") && !crate::parser::org::org_export_snippet_starts(first) {
        return None;
    }
    if first.starts_with("[[") && !crate::parser::org::org_standalone_bracket_link(first) {
        return None;
    }
    // A rule, a table rule, a line break, and a finished bracket link are
    // the whole line. One following word closes them, and a third word
    // cannot open them again.
    if org_horizontal_rule(first)
        || crate::parser::org::org_table_rule_line(first)
        || crate::parser::org::org_line_break_at(first) == Some(0)
        || crate::parser::org::org_standalone_bracket_link(first)
    {
        return Some(2);
    }
    Some(1)
}

fn rst_stable(first: &str) -> Option<usize> {
    // A lone `=` grows into a simple table when later words are `=` too.
    // `{%` is decided from the ends, but a cut that appends one word still
    // has to see that word.
    if first == "=" || first.starts_with("{%") {
        return None;
    }
    if first.starts_with(':')
        && !crate::parser::rst::is_underline(first)
        && !crate::parser::rst::is_rst_field_list_line(first)
    {
        return None;
    }
    // `-a` is an option column at the end of the line. One following word
    // with a single space is prose, and further words stay prose.
    if crate::parser::rst::rst_list_marker_len(first).is_none()
        && !crate::parser::rst::is_underline(first)
        && crate::parser::rst::rst_option_column_len(first).is_some()
    {
        return Some(2);
    }
    Some(1)
}

fn typst_stable(first: &str) -> Option<usize> {
    // A term's colon, a `#` expression, and a display equation can close
    // on a later word.
    if first.starts_with(['/', '#', '$']) {
        None
    } else {
        Some(1)
    }
}

fn adoc_stable(first: &str) -> Option<usize> {
    // `-` and `*` alone are prose. Any following word makes a list, and
    // the list wins over a definition marker later on the line.
    if matches!(first, "-" | "*" | "\u{2022}") {
        return Some(2);
    }
    if !first.is_empty() && first.bytes().all(|b| b == b'=') {
        // `====` is a delimiter and `==== Title` is a heading. A shorter
        // run becomes a heading once a word follows, and stays one.
        return if first.len() >= 4 { Some(1) } else { Some(2) };
    }
    if first.len() >= 2 && first.bytes().all(|b| b == b'*') {
        // `** item` is a list. `****` is also a delimiter, so it is a
        // block with or without a follower.
        return if first.len() >= 4 { Some(1) } else { Some(2) };
    }
    None
}

fn opens_prefix(words: &[&str], n: usize, format: Format) -> bool {
    if n <= 1 {
        let word = words.first().copied().unwrap_or("");
        note_chars(word.chars().count());
        return line_opens_block(format, word);
    }
    let mut probe = String::new();
    for (i, word) in words.iter().take(n).enumerate() {
        if i > 0 {
            probe.push(' ');
        }
        probe.push_str(word);
    }
    note_chars(probe.chars().count());
    line_opens_block(format, &probe)
}

fn opens_unbounded(words: &[&str], format: Format, tail: Option<&Tail<'_>>, from: usize) -> bool {
    // The suffix table describes a single line. A word that holds a
    // newline makes more than one, so that line is joined and classified.
    // The paragraph's newline table is that fact for every suffix. Walking
    // the suffix to rediscover it would read the paragraph once per line.
    let single_line = match tail {
        Some(tail) => !tail.suffix_has_newline(from),
        None => words
            .iter()
            .all(|word| !word.contains('\n') && !word.contains('\r')),
    };
    if single_line {
        if let Some(answer) = cached_suffix_opens(words, format, tail, from) {
            return answer;
        }
    }
    let candidate = words.join(" ");
    note_chars(candidate.chars().count());
    line_opens_block(format, &candidate)
}

fn cache_handles(first: &str, format: Format) -> bool {
    match format {
        Format::Markdown => markdown_needs_rest(first),
        Format::Rst => first == "=",
        _ => false,
    }
}

fn cached_suffix_opens(
    words: &[&str],
    format: Format,
    tail: Option<&Tail<'_>>,
    from: usize,
) -> Option<bool> {
    let first = words.first().copied().unwrap_or("");
    if !cache_handles(first, format) {
        return None;
    }
    tail?.cached_opens(from)
}

fn build_suffix_opens(words: &[&str], format: Format) -> Vec<bool> {
    match format {
        Format::Markdown => build_md_suffix_opens(words),
        Format::Rst => build_rst_suffix_opens(words),
        _ => Vec::new(),
    }
}

fn build_md_suffix_opens(words: &[&str]) -> Vec<bool> {
    let n = words.len();
    let mut closer = vec![n; n + 1];
    let mut pure_ok = vec![true; n + 1];
    let mut pure_char: Vec<Option<u8>> = vec![None; n + 1];
    let mut pure_count = vec![0usize; n + 1];
    for i in (0..n).rev() {
        note_chars(words[i].chars().count());
        if words[i].contains("]:") {
            closer[i] = i;
        } else {
            closer[i] = closer[i + 1];
        }
        pure_ok[i] = false;
        if let Some(ch) = solid_thematic_byte(words[i])
            && pure_ok[i + 1]
            && pure_char[i + 1].is_none_or(|c| c == ch)
        {
            pure_ok[i] = true;
            pure_char[i] = Some(ch);
            pure_count[i] = pure_count[i + 1] + words[i].len();
        }
    }
    let mut opens = vec![false; n];
    for i in 0..n {
        opens[i] = md_suffix_opens(words, i, closer[i], pure_ok[i], pure_char[i], pure_count[i]);
    }
    opens
}

fn solid_thematic_byte(word: &str) -> Option<u8> {
    let byte = *word.as_bytes().first()?;
    if matches!(byte, b'-' | b'*' | b'_') && word.bytes().all(|c| c == byte) {
        Some(byte)
    } else {
        None
    }
}

fn md_suffix_opens(
    words: &[&str],
    i: usize,
    closer: usize,
    pure_ok: bool,
    pure_char: Option<u8>,
    pure_count: usize,
) -> bool {
    let first = words[i];
    if first.starts_with("```") || first.starts_with("~~~") || first.starts_with('>') {
        return true;
    }
    if atx_heading_start(first) || md_list_start(first) {
        return true;
    }
    if thematic_suffix(words, i, pure_ok, pure_char, pure_count) {
        return true;
    }
    // A line that starts with `:` is a definition, or a pandoc div when
    // the colon run is long enough. Both are blocks, so the rest of the
    // line does not change the boolean.
    if first.starts_with(':') {
        return true;
    }
    if first.starts_with('[') && closer < words.len() {
        return true;
    }
    md_html_opener(first) || first.starts_with("$$") || first.starts_with('|')
}

fn thematic_suffix(
    words: &[&str],
    i: usize,
    pure_ok: bool,
    pure_char: Option<u8>,
    pure_count: usize,
) -> bool {
    let first = words[i];
    if let Some(byte) = solid_thematic_byte(first) {
        if matches!(byte, b'-' | b'=') {
            return true;
        }
        if first.len() >= 3 {
            return true;
        }
    } else if let Some(byte) = first.as_bytes().first().copied()
        && matches!(byte, b'=' | b'-')
        && first.bytes().all(|c| c == byte)
    {
        // `=` is not a thematic marker in the pure-run table, but a solid
        // first token of `=` or `-` is a break even when more words follow.
        return true;
    }
    if i + 2 < words.len() {
        let (a, b, c) = (words[i], words[i + 1], words[i + 2]);
        if a.len() == 1 && a == b && b == c && matches!(a.as_bytes()[0], b'-' | b'*' | b'_') {
            return true;
        }
    }
    pure_ok && pure_count >= 3 && matches!(pure_char, Some(b'-' | b'*' | b'_'))
}

fn build_rst_suffix_opens(words: &[&str]) -> Vec<bool> {
    let n = words.len();
    let mut equals_to_end = vec![true; n + 1];
    let mut chars = vec![0usize; n + 1];
    for i in (0..n).rev() {
        note_chars(words[i].chars().count());
        let marks = !words[i].is_empty() && words[i].bytes().all(|b| b == b'=');
        equals_to_end[i] = marks && equals_to_end[i + 1];
        chars[i] = chars[i + 1] + words[i].len();
    }
    let mut opens = vec![false; n];
    for i in 0..n {
        if words[i] != "=" {
            continue;
        }
        let count = n - i;
        let joined_len = chars[i] + count.saturating_sub(1);
        // A simple table is two or more `=` groups with a space between
        // them. A single `=` is prose. Anything that is not `=` closes it,
        // and an underline is a longer first token, not this word.
        opens[i] = equals_to_end[i] && count >= 2 && joined_len >= 3;
    }
    opens
}

/// `a.` and `iv.` become RST enumerators only once a word follows.
fn follower_can_arm_enumerator(word: &str) -> bool {
    let bytes = word.as_bytes();
    let Some((&last, head)) = bytes.split_last() else {
        return false;
    };
    if last != b'.' && last != b')' {
        return false;
    }
    let head = head.strip_prefix(b"(").unwrap_or(head);
    !head.is_empty() && head.iter().all(|byte| byte.is_ascii_alphabetic())
}

/// Later words change a block decision only for a marker-like first byte.
fn later_words_can_change_block(first: &str) -> bool {
    let Some(&byte) = first.as_bytes().first() else {
        return false;
    };
    !byte.is_ascii_alphanumeric() && byte != b'\'' && byte != b'"'
}

/// Skip a cut that would make the next line open a new block. Markdown
/// usually escapes instead; skip-cut still wins when `\` would corrupt
/// an inline token (autolink, link, code, math).
fn skip_block_opening_cut(tail: &Tail<'_>, start: usize, mut break_at: usize) -> usize {
    while break_at < tail.words.len() && break_at > start {
        if !tail.opens_block(break_at) {
            break;
        }
        if tail.format == Format::Markdown && !escape_would_corrupt_inline(tail.words[break_at]) {
            break;
        }
        break_at += 1;
    }
    break_at
}

/// pulldown treats `* 0. A.` as a nested ordered list. A wrap or sembr
/// hang after the opener (`* 0.\n  A.`) is a continuation paragraph and
/// the HTML oracle vetoes. Keep the opener with the next word instead of
/// inventing a nested `0. ` Structure.
fn skip_md_same_line_ol_opener_cut(
    words: &[&str],
    start: usize,
    break_at: usize,
    format: Format,
    first: bool,
    layout: &WrapLayout<'_>,
) -> usize {
    if format == Format::Markdown
        && first
        && layout.first_indent.is_empty()
        && !layout.subsequent_indent.is_empty()
        && break_at == start + 1
        && break_at < words.len()
        && is_ordered_list_marker(words[start])
    {
        return break_at + 1;
    }
    break_at
}

/// True when list-item prose starts with a same-line ordered list opener
/// (`0. A.`). A source that is already hung (`0.\nA.`) stays hung.
fn md_same_line_ol_opener(text: &str) -> bool {
    let t = text.trim_start();
    let bytes = t.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return false;
    }
    if !matches!(bytes.get(i), Some(b'.') | Some(b')')) {
        return false;
    }
    i += 1;
    matches!(bytes.get(i), Some(b' ') | Some(b'\t'))
        && bytes.get(i + 1).is_some_and(|b| !b.is_ascii_whitespace())
}

/// Keep an AsciiDoc block opener on the sentence before it.
///
/// A later sentence that begins with a heading, list, admonition, or
/// delimiter would be reread as structure. The first sentence stays.
fn glue_adoc_attached_lines(sentences: &mut Vec<String>) {
    let mut i = 1usize;
    while i < sentences.len() {
        let trimmed = sentences[i].trim_start();
        if !crate::parser::asciidoc::adoc_line_opens_block(trimmed) {
            i += 1;
            continue;
        }
        let extra = sentences.remove(i).trim().to_string();
        let prev = sentences[i - 1].trim_end().to_string();
        sentences[i - 1] = if prev.is_empty() {
            extra
        } else {
            format!("{prev} {extra}")
        };
    }
}

/// Keep a Typst block opener on the sentence before it.
///
/// A later sentence that begins with `=`, `- `, `#`, or `//` is reread as
/// a heading, list item, code line, or comment. The first sentence of the
/// paragraph is left alone.
fn glue_typst_attached_lines(sentences: &mut Vec<String>) {
    let mut i = 1usize;
    while i < sentences.len() {
        let trimmed = sentences[i].trim_start();
        let prev_owns_newline =
            crate::parser::typst::typst_line_owns_its_newline(&sentences[i - 1]);
        if !prev_owns_newline && !crate::parser::typst::typst_line_opens_block(trimmed) {
            i += 1;
            continue;
        }
        let extra = sentences.remove(i).trim().to_string();
        let prev = sentences[i - 1].trim_end().to_string();
        sentences[i - 1] = if prev.is_empty() {
            extra
        } else {
            format!("{prev} {extra}")
        };
    }
}

/// Move a leading block marker off a continuation sentence and onto the
/// previous one. The first sentence of the paragraph is left alone.
fn glue_md_continuation_block_markers(sentences: &mut Vec<String>) {
    let mut i = 1usize;
    while i < sentences.len() {
        let Some((token, rest)) = md_continuation_block_token(sentences[i].trim()) else {
            i += 1;
            continue;
        };
        let token = token.to_string();
        let rest = rest.to_string();
        let prev = sentences[i - 1].trim_end();
        sentences[i - 1] = if prev.is_empty() {
            token
        } else {
            format!("{prev} {token}")
        };
        if rest.is_empty() {
            sentences.remove(i);
        } else {
            sentences[i] = rest;
        }
    }
}

/// Token that CommonMark would read as a block start if it opened a line.
/// The returned token excludes the following whitespace. The rest is the
/// remainder of the sentence, or empty when the line is only the marker
/// or a setext underline.
fn md_continuation_block_token(sent: &str) -> Option<(&str, &str)> {
    let s = sent.trim();
    if s.is_empty() {
        return None;
    }
    if is_setext_underline(s) {
        return Some((s, ""));
    }
    if let Some(end) = ordered_marker_end(s) {
        return Some((&s[..end], s[end..].trim_start()));
    }
    for prefix in ["- ", "+ ", "* ", "-\t", "+\t", "*\t"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return Some((&s[..1], rest.trim_start()));
        }
    }
    if matches!(s, "*" | "+") {
        return Some((s, ""));
    }
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && matches!(s.as_bytes().get(hashes), Some(b' ' | b'\t')) {
        return Some((&s[..hashes], s[hashes..].trim_start()));
    }
    if let Some(rest) = s.strip_prefix("> ").or_else(|| s.strip_prefix(">\t")) {
        return Some((">", rest.trim_start()));
    }
    if s == ">" {
        return Some((">", ""));
    }
    None
}

fn is_setext_underline(s: &str) -> bool {
    let t = s.trim();
    let Some(&b) = t.as_bytes().first() else {
        return false;
    };
    (b == b'-' || b == b'=') && t.bytes().all(|c| c == b)
}

/// End index of a CommonMark ordered-list marker (`1.` / `1)`), when the
/// marker is the whole line or is followed by whitespace.
fn ordered_marker_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i > 9 {
        return None;
    }
    if !matches!(bytes.get(i), Some(b'.') | Some(b')')) {
        return None;
    }
    let end = i + 1;
    match bytes.get(end) {
        None | Some(b' ' | b'\t') => Some(end),
        _ => None,
    }
}

/// Join a same-line Markdown `0.` / `1)` opener onto the next sentence so
/// sembr does not hang after the opener.
fn glue_md_same_line_ol_opener(sentences: &mut Vec<String>, source: &str) {
    if sentences.len() < 2 || !md_same_line_ol_opener(source) {
        return;
    }
    if !is_ordered_list_marker(sentences[0].trim()) {
        return;
    }
    let rest = sentences[1].trim_start();
    sentences[0] = format!("{} {rest}", sentences[0].trim());
    sentences.remove(1);
}

fn emit_wrapped_line(
    tail: &Tail<'_>,
    start: usize,
    break_at: usize,
    indent: &str,
    may_escape: bool,
) -> String {
    let words = tail.words;
    let format = tail.format;
    let mut line = indent.to_string();
    let slice = &words[start..break_at];
    // The escape decision reads the words of this line. Joining them only
    // to ask whether the first word opens a block repeated the line once
    // per output line, including lines that are not escaped. A line that
    // runs to the end of the paragraph is a suffix of it, so the paragraph
    // table answers. Any other line is a different slice and builds nothing.
    let escape_first = may_escape && format == Format::Markdown && {
        slice.first().is_some_and(|_| {
            if break_at == words.len() {
                tail.opens_block(start)
            } else {
                joined_opens_block(slice, format)
            }
        })
    };
    for (i, word) in slice.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        if i == 0 && escape_first {
            line.push_str(&escape_md_first_word(word));
        } else {
            line.push_str(word);
        }
    }
    line
}

fn sentence_join_kind(kind: crate::line_start::LineStart) -> bool {
    use crate::line_start::LineStart::{
        AdocAdmonition, LatexItem, MdDiv, OrgBegin, OrgBracketLink, OrgBullet, OrgDiary, OrgDrawer,
        OrgExport, OrgFixed, OrgFootnote, OrgHeading, OrgKeyword, OrgLineBreak, OrgMath,
        OrgOrdered, OrgPlainLink, OrgPlanning, OrgRule, OrgTable, OrgTableRule, RstDirective,
        TypstHeading,
    };
    // Org has no escape for a line-start word, so every org class is
    // joined. Other formats join only the classes a sentence break can
    // invent without the hanging marker already owning the line.
    matches!(
        kind,
        OrgDiary
            | OrgTable
            | OrgTableRule
            | OrgKeyword
            | OrgHeading
            | OrgBullet
            | OrgMath
            | OrgExport
            | OrgFootnote
            | OrgBracketLink
            | OrgPlainLink
            | OrgBegin
            | OrgDrawer
            | OrgFixed
            | OrgRule
            | OrgPlanning
            | OrgLineBreak
            | OrgOrdered
            | MdDiv
            | LatexItem
            | RstDirective
            | TypstHeading
            | AdocAdmonition
    )
}

/// Keep a lone first word on its own line when a space after it would
/// open a block.
///
/// The parsers join the physical lines of a paragraph with a space, so
/// a source line that is only `-` reaches the splitter as `- %` and the
/// first emitted line becomes a list item. A source line holding both
/// words would have been that block already, so the break was in the
/// source. Cut the first sentence after the word. Both the sentence
/// path and the wrap path then print the word alone. A rest that
/// opens a block itself, or a word that is already a block opener,
/// leaves the sentence as it is.
fn split_lone_marker_first_word(sentences: &mut Vec<String>, format: Format) {
    let Some(first) = sentences.first() else {
        return;
    };
    // A paragraph that does not open a block never splits here. The
    // word scan walks the whole sentence, so it stays behind this check.
    let line = first.lines().next().unwrap_or("");
    if !line_opens_block(format, line) {
        return;
    }
    let ranges = split_atomic_ranges(first, format);
    if ranges.len() < 2 || line_opens_block(format, &first[ranges[0].0..ranges[0].1]) {
        return;
    }
    let offset = ranges[1].0;
    let Some(rest) = first.get(offset..) else {
        return;
    };
    if line_opens_block(format, rest.lines().next().unwrap_or("")) {
        return;
    }
    let head = first[ranges[0].0..ranges[0].1].to_string();
    let rest = rest.to_string();
    sentences[0] = head;
    sentences.insert(1, rest);
}

/// Join a later sentence when the line that would be emitted opens a block.
///
/// The first sentence of the paragraph stays. `hang` is the continuation
/// prefix, so an indented line is classified the way it is written.
/// Width 0 does not call skip-cut, so this join is the sentence-break guard.
fn glue_column0_hazard_sentences(sentences: &mut Vec<String>, format: Format, hang: &str) {
    let mut i = 1usize;
    while i < sentences.len() {
        let first = sentences[i].lines().next().unwrap_or("");
        let emitted = if hang.is_empty() {
            first.to_string()
        } else {
            format!("{hang}{first}")
        };
        let emitted_kind = crate::line_start::classify_line_start(format, &emitted);
        let bare_kind = crate::line_start::classify_line_start(format, first);
        let hang_kind = crate::line_start::classify_line_start(format, hang);
        // A quote or list continuation wears the hanging marker. That
        // class is the same block, not a new line start. Wrap skip-cut
        // covers a width break; this join covers a sentence break.
        let join = bare_kind.is_some_and(sentence_join_kind)
            || (emitted_kind.is_some_and(sentence_join_kind) && bare_kind.is_some());
        if !join || (bare_kind.is_none() && hang_kind.is_some() && emitted_kind == hang_kind) {
            i += 1;
            continue;
        }
        let extra = sentences.remove(i).trim().to_string();
        let prev = sentences[i - 1].trim_end().to_string();
        sentences[i - 1] = if prev.is_empty() {
            extra
        } else {
            format!("{prev} {extra}")
        };
    }
}

/// Keep a sentence that would open a block on the line before it.
///
/// A break in front of `| x`, `~~~` or `$$` starts a block that `source`
/// does not have, and so does one in front of `3)` in RST. A line that
/// already starts there in `source` opened nothing, so that break stays.
fn glue_inline_block_openers(sentences: &mut Vec<String>, source: &str, format: Format) {
    let mut rest = source;
    let mut lines: Vec<String> = Vec::with_capacity(sentences.len());
    for sentence in sentences.drain(..) {
        let start = rest.trim_start();
        let gap = &rest[..rest.len() - start.len()];
        rest = skip_words(start, &sentence);
        let first = sentence.lines().next().unwrap_or("");
        match lines.last_mut() {
            Some(line)
                if !gap.contains('\n')
                    && crate::line_start::classify_line_start(format, first).is_some() =>
            {
                line.push_str(gap);
                line.push_str(&sentence);
            }
            _ => lines.push(sentence),
        }
    }
    *sentences = lines;
}

/// What follows in `text` after as many visible characters as `words` has.
/// Splitting moves blanks and nothing else, so the count finds the place.
fn skip_words<'a>(text: &'a str, words: &str) -> &'a str {
    let visible = |c: &char| !c.is_whitespace();
    let Some(last) = words.chars().filter(visible).count().checked_sub(1) else {
        return text;
    };
    text.char_indices()
        .filter(|(_, c)| visible(c))
        .nth(last)
        .map_or("", |(at, c)| &text[at + c.len_utf8()..])
}

/// Join a sentence that is only `[[target]]` or `[[target][desc]]`.
///
/// That sentence would be its own org structure line. It stays with the
/// previous sentence so the link is not emitted alone.
fn glue_org_trailing_bracket_link(sentences: &mut Vec<String>) {
    let mut i = 1usize;
    while i < sentences.len() {
        if !crate::parser::org::org_standalone_bracket_link(sentences[i].trim()) {
            i += 1;
            continue;
        }
        let link = sentences.remove(i).trim().to_string();
        let prev = sentences[i - 1].trim_end().to_string();
        sentences[i - 1] = if prev.is_empty() {
            link
        } else {
            format!("{prev} {link}")
        };
    }
}

/// A width cut that leaves only `[[target]]` or `[[target][desc]]` is an
/// org structure line. The source word was inside a paragraph, so the
/// render check fails and salvage reparses the whole file once per prose
/// region. Keep one following word on that line. The line may exceed
/// `max_width`; a bracket link is one atomic word and cannot be split.
fn keep_word_after_org_bracket_link(tail: &Tail<'_>, start: usize, break_at: usize) -> usize {
    let words = tail.words;
    let format = tail.format;
    if format != Format::Org || break_at >= words.len() || break_at <= start {
        return break_at;
    }
    let slice = &words[start..break_at];
    let first = slice[0];
    let last = slice[slice.len() - 1];
    // A standalone link is the whole line and may contain spaces in the
    // description. A line that does not start with `[[` and end with `]]`
    // is not one, so the words in between stay unread.
    if !first.starts_with("[[") || !last.ends_with("]]") {
        return break_at;
    }
    let candidate = slice.join(" ");
    note_chars(candidate.chars().count());
    if !crate::parser::org::org_standalone_bracket_link(&candidate) {
        return break_at;
    }
    skip_block_opening_cut(tail, start, break_at + 1)
}

/// A width cut that ends on `\\` turns that word into an org line break.
/// Keep the next word on the line so `\\` stays in the middle.
fn keep_word_after_org_line_break(tail: &Tail<'_>, start: usize, break_at: usize) -> usize {
    let words = tail.words;
    let format = tail.format;
    if format != Format::Org || break_at >= words.len() || break_at <= start {
        return break_at;
    }
    // `\\` is a line break when it ends the line. The join adds nothing
    // after the last word, so the earlier words do not matter.
    let last = words[break_at - 1];
    note_chars(last.chars().count());
    if crate::parser::org::org_line_break_at(last).is_none() {
        return break_at;
    }
    skip_block_opening_cut(tail, start, break_at + 1)
}

/// A width cut that leaves only a run of five or more dashes on a line
/// makes an org horizontal rule. Keep a neighbouring word on that line:
/// the next one, or, when the run is the last word, keep the run here.
fn keep_word_with_org_rule(tail: &Tail<'_>, start: usize, break_at: usize) -> usize {
    let words = tail.words;
    let format = tail.format;
    if format != Format::Org || break_at >= words.len() || break_at <= start {
        return break_at;
    }
    if break_at + 1 == words.len() {
        note_chars(words[break_at].chars().count());
        if org_horizontal_rule(words[break_at]) {
            return words.len();
        }
    }
    // A horizontal rule cannot contain a space. Two or more words are not
    // a rule, so only a one-word line is read.
    if break_at != start + 1 {
        return break_at;
    }
    note_chars(words[start].chars().count());
    if !org_horizontal_rule(words[start]) {
        return break_at;
    }
    skip_block_opening_cut(tail, start, break_at + 1)
}

/// A width cut that ends on `::` opens an RST literal block.
/// Keep the next word on the line so `::` stays in the middle.
fn keep_word_after_rst_literal(tail: &Tail<'_>, start: usize, break_at: usize) -> usize {
    let words = tail.words;
    let format = tail.format;
    if format != Format::Rst || break_at >= words.len() || break_at <= start {
        return break_at;
    }
    // `::` ends the last word. The join adds no trailing space, so the
    // words before that word do not change the answer.
    let last = words[break_at - 1];
    note_chars(last.chars().count());
    if !last.trim_end().ends_with("::") {
        return break_at;
    }
    skip_block_opening_cut(tail, start, break_at + 1)
}

/// Insert a newline after every independent-clause mark that is already
/// followed by whitespace. A sentence with no such mark stays one line.
/// Hang and interrupt handling match the `max_width` wrap path.
fn break_at_clause_punct(text: &str, format: Format, layout: WrapLayout<'_>) -> Vec<String> {
    let flat = newlines_as_spaces(text, format);
    let text = flat.as_deref().unwrap_or(text);
    let ranges = split_atomic_ranges(text, format);
    let words: Vec<&str> = ranges.iter().map(|&(from, to)| &text[from..to]).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let tail = Tail::new(&words, format);
    let mut lines = Vec::new();
    let mut start = 0;
    while start < words.len() {
        let first = start == 0;
        let indent = if first {
            layout.first_indent
        } else {
            layout.subsequent_indent
        };
        // First line of the first sentence (marker already emitted) is not
        // wrap-created. Later sentences and wrap-created lines may escape.
        let may_escape = format == Format::Markdown && !(first && layout.first_indent.is_empty());

        let last_breakable = words.len().saturating_sub(1);
        let mut break_at = words[start..last_breakable]
            .iter()
            .position(|w| ends_with_clause_punct(w))
            .map_or(words.len(), |i| start + i + 1);
        break_at = skip_block_opening_cut(&tail, start, break_at);
        break_at = skip_md_same_line_ol_opener_cut(&words, start, break_at, format, first, &layout);
        break_at = keep_word_after_org_bracket_link(&tail, start, break_at);
        break_at = keep_word_after_org_line_break(&tail, start, break_at);
        break_at = keep_word_with_org_rule(&tail, start, break_at);
        break_at = keep_word_after_rst_literal(&tail, start, break_at);
        break_at =
            cut_before_newline_that_opens_block(text, &words, &ranges, start, break_at, format);
        lines.push(emit_wrapped_line(
            &tail, start, break_at, indent, may_escape,
        ));
        start = break_at;
    }
    lines
}

/// Greedy wrap over atomic words. Forced breaks prefer the last clause
/// punctuation on the line. A wrap that would start a new block is
/// escaped in Markdown or skipped (loop) in other formats. The first
/// line of a list item is not escaped. Interrupt is tested on content
/// after hanging indent.
fn wrap_atomic_words(
    text: &str,
    max_width: usize,
    prefer_clause: bool,
    format: Format,
    layout: WrapLayout<'_>,
) -> Vec<String> {
    let flat = newlines_as_spaces(text, format);
    let text = flat.as_deref().unwrap_or(text);
    let ranges = split_atomic_ranges(text, format);
    let words: Vec<&str> = ranges.iter().map(|&(from, to)| &text[from..to]).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let tail = Tail::new(&words, format);
    let mut lines = Vec::new();
    let mut start = 0;
    while start < words.len() {
        let first = start == 0;
        let indent = if first {
            layout.first_indent
        } else {
            layout.subsequent_indent
        };
        let prefix_width = if first {
            layout.initial_column + layout.first_indent.chars().count()
        } else {
            layout.subsequent_indent.chars().count()
        };
        // First line of the first sentence (marker already emitted) is not
        // wrap-created. Later sentences and wrap-created lines may escape.
        let may_escape = format == Format::Markdown && !(first && layout.first_indent.is_empty());

        let mut end = start;
        let mut line_len = prefix_width;
        while end < words.len() {
            // The escape decision reads the first word of the remaining
            // line, or a short prefix of it. Joining the whole tail here
            // repeated the paragraph once per output line.
            let displayed = if may_escape && end == start && tail.opens_block(end) {
                Cow::Owned(escape_md_first_word(words[end]))
            } else {
                Cow::Borrowed(words[end])
            };
            let wlen = displayed.chars().count();
            let next_len = if end == start {
                line_len + wlen
            } else {
                line_len + 1 + wlen
            };
            if next_len > max_width && end > start {
                break;
            }
            line_len = next_len;
            end += 1;
            if end == start + 1 && line_len > max_width {
                break;
            }
        }
        let mut break_at = end;
        if prefer_clause && end < words.len() {
            for j in (start..end).rev() {
                if ends_with_clause_punct(words[j]) {
                    break_at = j + 1;
                    break;
                }
            }
        }
        break_at = skip_block_opening_cut(&tail, start, break_at);
        break_at = skip_md_same_line_ol_opener_cut(&words, start, break_at, format, first, &layout);
        break_at = keep_word_after_org_bracket_link(&tail, start, break_at);
        break_at = keep_word_after_org_line_break(&tail, start, break_at);
        break_at = keep_word_with_org_rule(&tail, start, break_at);
        break_at = keep_word_after_rst_literal(&tail, start, break_at);
        break_at =
            cut_before_newline_that_opens_block(text, &words, &ranges, start, break_at, format);
        lines.push(emit_wrapped_line(
            &tail, start, break_at, indent, may_escape,
        ));
        start = break_at;
    }
    lines
}

/// Keep a newline when a space in its place would open a block.
///
/// Typst and AsciiDoc leave a lone dash on its own line. A wrap or a
/// clause break splits on that newline and would join the next word
/// with a space. `- %` is a list the source did not have. Cut before
/// the second word. A gap that is only a space stays a wrap point.
fn cut_before_newline_that_opens_block(
    text: &str,
    words: &[&str],
    ranges: &[(usize, usize)],
    start: usize,
    break_at: usize,
    format: Format,
) -> usize {
    let end = break_at.min(words.len());
    if start + 1 >= end {
        return break_at;
    }
    for at in (start + 1)..end {
        let Some(&(_, prev_to)) = ranges.get(at - 1) else {
            continue;
        };
        let Some(&(next_from, _)) = ranges.get(at) else {
            continue;
        };
        let Some(gap) = text.get(prev_to..next_from) else {
            continue;
        };
        if !gap.contains('\n') {
            continue;
        }
        let next = words[at];
        // A Markdown definition starts with `:`. A wrap must not pull
        // that word onto the line above.
        let definition = format == Format::Markdown && next.starts_with(':');
        if definition || space_join_of_words(&words[start..at], next, format) {
            return at;
        }
    }
    break_at
}

/// `space_join_opens_block` on the words of one line.
///
/// The line is the joined words. When that line already opens a block,
/// the join stays. When the block decision is stable before `next`, a
/// further word cannot open one, so the tail is not rebuilt.
fn space_join_of_words(left: &[&str], next: &str, format: Format) -> bool {
    if left.is_empty() {
        return false;
    }
    // AsciiDoc `Hello ::` becomes a definition on the last word, and a
    // word can hold a newline (`[\nlink]`). Those lines are joined.
    // Everything else is decided by a prefix, so the tail stays unread.
    let internal_newline = left
        .iter()
        .any(|word| word.contains('\n') || word.contains('\r'));
    if format != Format::AsciiDoc && !internal_newline {
        let first = left[0];
        let letter = !later_words_can_change_block(first) && !follower_can_arm_enumerator(first);
        if letter {
            return false;
        }
        if let Some(n) = stable_word_count(first, format)
            && left.len() >= n
        {
            // The block decision no longer changes, so a further word cannot
            // open a line that was prose or close one that already opened.
            return false;
        }
    }
    let probe = left.join(" ");
    note_chars(probe.chars().count().saturating_add(next.chars().count()));
    crate::line_start::space_join_opens_block(format, &probe, next)
}

/// Repeat list/quote hang after source newlines left inside one sentence.
///
/// Compact RST list joins insert a newline after sentence punct (`No.`,
/// `etc.`) or inside an open quote, `()`, or an open RST inline literal;
/// abbreviation/delimiter merge then keeps that as one sentence, so
/// splice would otherwise emit the continuation flush-left
/// (GitHub #129, #130, #131, #143).
fn hang_internal_newlines(text: &str, hang: &str, format: Format) -> String {
    if hang.is_empty() || !text.contains('\n') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + hang.len());
    let bytes = text.as_bytes();
    // One walk decides every newline. A fresh scan from the start would
    // read the sentence once per line.
    let mut raw = (format == Format::Typst).then(|| crate::parser::typst::RawCursor::new(text));
    for (i, c) in text.char_indices() {
        out.push(c);
        // A newline inside a Typst raw span is raw text. Hanging spaces
        // would change what the raw contains.
        let raw_newline = raw.as_mut().is_some_and(|raw| raw.covers(i));
        if c == '\n' && i + 1 < bytes.len() && !raw_newline {
            out.push_str(hang);
        }
    }
    out
}

/// True when `s` is a list or quote marker that continuation lines hang from.
pub(crate) fn is_hanging_marker(s: &str) -> bool {
    !hanging_prefix(s).is_empty()
}

/// Prefix emitted on continuation lines after a list or quote marker.
/// Lists hang with spaces of marker width; Markdown quotes repeat the
/// quote prefix (`> `, `> > `, `>> `, including leading indent). Empty
/// when `s` is not a marker (headings, fences, inline islands).
fn hanging_prefix(s: &str) -> String {
    if is_quote_marker(s) {
        return s.to_string();
    }
    // RST list continuation paragraphs emit the hang spaces as Structure.
    // Typst content blocks do the same with the body's leading indent.
    if !s.is_empty() && !s.contains('\n') && s.bytes().all(|b| b == b' ') {
        return s.to_string();
    }
    if crate::parser::typst::typst_term_marker_len(s) == Some(s.len()) {
        return " ".repeat(s.chars().count());
    }
    let width = hanging_indent_width(s);
    if width > 0 {
        " ".repeat(width)
    } else {
        String::new()
    }
}

/// True when `s` is a Markdown quote marker: optional indent plus `>`
/// runs (`> `, `> > `, `>> `).
fn is_quote_marker(s: &str) -> bool {
    if s.is_empty() || s.contains('\n') {
        return false;
    }
    let trimmed = s.trim_start_matches(' ');
    !trimmed.is_empty() && trimmed.contains('>') && trimmed.bytes().all(|b| b == b'>' || b == b' ')
}

/// Column width of a list marker that continuation lines hang at with
/// spaces. Zero for quotes and non-markers.
fn hanging_indent_width(s: &str) -> usize {
    // A tab is the same item gap as a space (`-\t`). Without a hang the
    // next sentence starts at column 0 and leaves the item.
    if s.is_empty() || s.contains('\n') || !s.ends_with([' ', '\t']) {
        return 0;
    }
    let trimmed = s.trim_start();
    if trimmed.len() < 2 {
        return 0;
    }
    // RST option column (`-a            `, `--long        `): hang at
    // the full column so the description stays aligned (GitHub #89).
    if crate::parser::rst::rst_option_column_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // RST Docutils enumerators (`a. `, `(1) `, `i. `, `#. `) hang at
    // marker width like `1. ` (GitHub #91). Same-line nested markers
    // (`- - `) hang at the inner item so the continuation stays inside
    // it (GitHub #125).
    if crate::parser::rst::rst_list_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // RST line-block opener (`| `, `  |   `): hang at marker width so
    // SemBr continuations stay in the line (GitHub #174).
    if crate::parser::rst::rst_line_block_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // RST footnote/citation (`.. [1] `, `.. [CIT2002] `): hang at
    // marker width so the body stays a hung paragraph (GitHub #175).
    if crate::parser::rst::rst_footnote_citation_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // RST specific admonition (`.. note:: `): hang at marker width so
    // same-line body stays a hung paragraph (GitHub #349).
    if crate::parser::rst::rst_admonition_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // RST SubstitutionDef (`.. |name| replace:: `): hang at marker
    // width so the same-line replace body stays a hung paragraph
    // (GitHub #417).
    if crate::parser::rst::rst_substitution_replace_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // RST field marker (`:Author: `, `:py:mod: `): hang at marker
    // width so the body stays a hung paragraph (GitHub #341).
    if crate::parser::rst::rst_field_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // Org footnote definition (`[fn:1] `, `[fn:note] `): hang at
    // marker width so the body stays a hung paragraph (GitHub #180).
    if crate::parser::org::org_footnote_definition_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // `#+CAPTION:` is a keyword line, not a hang marker. A whole
    // keyword stays one structure region (see the org parser).
    // Org item tag (`- tag :: `): hang at the tag so the description
    // stays on the item and a period in the tag does not split it.
    if let Some(width) = crate::parser::org::org_item_tag_hang_width(s) {
        return width;
    }
    // Markdown definition marker (`: ` / `  : `): hang at marker width
    // so the body stays inside the definition (GitHub #210).
    if crate::parser::markdown::md_definition_list_marker_len(s) == Some(s.len()) {
        return s.chars().count();
    }
    // AsciiDoc lists (`** `, `. `, `<1> `), checklists, definition
    // markers (`term:: `), and admonitions (`NOTE: `) hang at the marker.
    // `* ` and `- ` also match the generic bullet arm below.
    if crate::parser::asciidoc::adoc_list_marker_len(s) == Some(s.len())
        || crate::parser::asciidoc::adoc_admonition_marker_len(s) == Some(s.len())
    {
        return s.chars().count();
    }
    // Parser markers are `core` plus one or more trailing spaces; leading
    // indent is part of the hang so nested `   - ` continues at column 5.
    // Extra spaces after `*` (`*  Candidate:`) stay in the hang so a
    // three-space body is not a Docutils block quote (GitHub #133).
    // RST `#.` is an auto-enumerator (GitHub #60); digits-only would miss it.
    let core = &trimmed[..trimmed.len() - 1];
    let is_bullet = matches!(core, "-" | "*" | "+");
    let is_rst_autoenum = core == "#.";
    let is_ordered = (core.ends_with('.') || core.ends_with(')'))
        && core.len() > 1
        && core[..core.len() - 1].bytes().all(|b| b.is_ascii_digit());
    // Pandoc example list (`(@) `, `(@good) `). Not an ordered marker:
    // the body after `@` is a label, not digits.
    let is_example = core.starts_with("(@")
        && core.ends_with(')')
        && core.len() >= 3
        && core[2..core.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric());
    // LaTeX `\item` / `\item[label]` (not `\itemize`).
    if is_bullet || is_ordered || is_example || is_rst_autoenum || is_latex_item_core(core) {
        s.chars().count()
    } else {
        0
    }
}

fn is_latex_item_core(core: &str) -> bool {
    let rest = match core.strip_prefix("\\item") {
        Some(r) => r,
        None => return false,
    };
    if rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    rest.starts_with('[') && rest.ends_with(']') && !rest[1..rest.len() - 1].contains(['[', ']'])
}

/// A Markdown hard break whose mark is one backslash.
///
/// Spaces in front of that mark are text. Two spaces that are themselves
/// the break are a different structure and do not match here.
fn markdown_backslash_break(s: &str) -> bool {
    let body = s.strip_suffix('\n').unwrap_or(s);
    body == "\\"
}

/// Markdown hard break that ends the file, with no `\n` or `\r\n` yet.
///
/// Two trailing spaces or an odd trailing backslash are a break there, too,
/// and its span stops at EOF. `"  \n"` and `"\\\n"` stay on
/// [`is_hard_break_structure`].
fn markdown_eof_hard_break(s: &str) -> bool {
    if s.contains('\n') || s.contains('\r') {
        return false;
    }
    if s == "\\" {
        return true;
    }
    s.len() >= 2 && s.bytes().all(|b| b == b' ')
}

/// Hard-break Structure payloads: Markdown two-or-more spaces plus
/// newline, Markdown `\\\n`, or Org `\\\\[ \t]*$` plus the terminator.
fn is_hard_break_structure(s: &str) -> bool {
    if crate::parser::org::is_org_line_break_structure(s) {
        return true;
    }
    if is_asciidoc_hard_break(s) {
        return true;
    }
    let Some(body) = s.strip_suffix('\n') else {
        return false;
    };
    if body == "\\" {
        return true;
    }
    body.len() >= 2 && body.bytes().all(|b| b == b' ')
}

/// AsciiDoc keeps a trailing ` +` on the line. The prose rewrite must not
/// insert a newline in front of that structure.
fn is_asciidoc_hard_break(s: &str) -> bool {
    let body = s.strip_suffix('\n').unwrap_or(s);
    let body = body.strip_suffix('\r').unwrap_or(body);
    body == " +" || body == "\t+"
}

/// Drop spaces and tabs that sit immediately before a newline.
///
/// The next parse trims a line ending, so the first pass must not write
/// that space (`- n. P al. \n}`).
fn drop_space_before_newline(sentence: &str) -> String {
    if !sentence.contains('\n') {
        return sentence.to_string();
    }
    let mut out = String::with_capacity(sentence.len());
    let mut rest = sentence;
    while let Some(at) = rest.find('\n') {
        let (head, tail) = rest.split_at(at);
        out.push_str(head.trim_end_matches([' ', '\t']));
        out.push('\n');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// True when `s` is only a line break.
///
/// `\n` is the usual break. A bare carriage return, a CRLF pair,
/// U+0085, U+2028, and U+2029 are the same break. A newline in front
/// of that structure is a blank line (`- r\rs`).
fn is_only_line_break(s: &str) -> bool {
    matches!(s, "\n" | "\r" | "\r\n" | "\u{85}" | "\u{2028}" | "\u{2029}")
}

fn suppress_prose_trailing_newline(s: &str) -> bool {
    if is_only_line_break(s) || s.starts_with('}') || s.starts_with(']') || s.starts_with(')') {
        return true;
    }
    if is_hard_break_structure(s) {
        return true;
    }
    // Islands may carry a leading space for glue after reflow trims prose.
    let t = s.trim();
    // `inducing \begin{equation}` keeps the space. A newline would make
    // `\begin` a line start the source did not have.
    if s.starts_with([' ', '\t']) && t.starts_with("\\begin{") {
        return true;
    }
    // Mid-line `\[` / `\[ ... \]` (snapper-ep2t). Start-of-line `\[` has
    // no glue space, so a preceding sentence still gets its newline.
    if s.starts_with([' ', '\t']) && s.trim_start().starts_with("\\[") {
        return true;
    }
    // Inline math: single-line `$...$` (not display `$$...$$`).
    if t.starts_with('$') && !t.starts_with("$$") && !t.contains('\n') {
        return true;
    }
    // Inline code island: single-line `...` (optional trailing space already trimmed).
    let code = t.trim_end_matches(' ');
    code.starts_with('`') && code.ends_with('`') && code.len() >= 2 && !code.contains('\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_quote_at_the_paragraph_end_asks_for_no_tail() {
        for text in [
            "'See d'Artagnan today. He left.'",
            "'See d'Artagnan today. He left.'\n",
            "He said (l'Homme!)'  \n",
        ] {
            assert!(!tail_can_change_the_split(text), "{text:?}");
        }
        for text in [
            "No apostrophe here.",
            "'See d'Artagnan today. He left.",
            "Ask l'Homme",
            "'a d'A''",
            "it's d'A\\'",
            "`x` and 'See d'Artagnan.'",
            "'",
            "caf\u{e9}'",
        ] {
            let want = text.contains('\'');
            assert_eq!(tail_can_change_the_split(text), want, "{text:?}");
        }
    }

    #[test]
    fn a_tail_changes_nothing_when_the_paragraph_ends_on_a_plain_quote() {
        use crate::sentence::SentenceSplitter;
        let splitter = crate::sentence::unicode::UnicodeSentenceSplitter::new();
        let long = "x".repeat(9000);
        for text in [
            "'See d'Artagnan today. He left.'",
            "'Come at six o'clock sharp. He left.'",
            "'Ask l'Homme once. He left.'",
            "'See d'Artagnan today. 'He left.'",
        ] {
            assert!(!tail_can_change_the_split(text), "{text:?}");
            for tail in [
                "",
                "\n\n'",
                "\n\nTail sentence.'",
                "\n\nNext d'Artagnan.",
                long.as_str(),
            ] {
                assert_eq!(
                    splitter.split_with_tail(text, tail),
                    splitter.split(text),
                    "{text:?} tail {tail:?}"
                );
            }
        }
    }
    use crate::sentence::unicode::UnicodeSentenceSplitter;

    fn reflow_text(input: &str) -> String {
        let regions = vec![Region::Prose(input.to_string())];
        let config = ReflowConfig::default();
        reflow(&regions, &UnicodeSentenceSplitter::new(), &config)
    }

    #[test]
    fn block_decision_matches_the_joined_line() {
        let samples: &[(&[&str], Format)] = &[
            (&["'d'A", "next"], Format::Plaintext),
            (&["'d'A", "next"], Format::Org),
            (&["Hello", "there"], Format::Markdown),
            (&["-", "item"], Format::Markdown),
            (&["-", "item"], Format::Org),
            (&["[[link]]", "more"], Format::Org),
            (&["1.", "Next"], Format::Org),
            (&["===", "title"], Format::Rst),
            (&["[^a]:", "body"], Format::Markdown),
            (&[">", "quote"], Format::Markdown),
            (&["\\begin{equation}"], Format::Latex),
            (&["NOTE:", "Keep", "the", "warning"], Format::AsciiDoc),
            (&["WARNING:", "Careful"], Format::AsciiDoc),
            (&["CAUTION:", "Stop"], Format::AsciiDoc),
            (&["1.", "Next"], Format::Rst),
            (&["(1)", "Next"], Format::Rst),
            (&["a.", "Item"], Format::Rst),
            (&["#.", "Item"], Format::Rst),
            (&["i.", "Step"], Format::Rst),
        ];
        for (words, format) in samples {
            let joined = words.join(" ");
            let slow = line_opens_block(*format, &joined);
            let fast = joined_opens_block(words, *format);
            assert_eq!(fast, slow, "{format:?} {words:?} joined={joined:?}");
        }
    }

    #[test]
    fn a_real_org_span_hidden_by_a_newline_reads_as_a_space() {
        let text = "See +kept today and several extra words.\nmore+ next";
        let expected = text.replace('\n', " ");
        let flat = newlines_as_spaces(text, Format::Org);
        assert_eq!(flat.as_deref(), Some(expected.as_str()));
        let hidden = "on't '+it's d'Artagnan today.\nit's \"+it's";
        assert!(newlines_as_spaces(hidden, Format::Org).is_none());
        assert!(newlines_as_spaces(text, Format::Markdown).is_none());
        assert!(newlines_as_spaces("one.\ntwo three", Format::Org).is_none());
    }

    #[test]
    fn the_typst_doc_comment_is_not_attached_to_asciidoc() {
        let src = include_str!("reflow.rs");
        let adoc = src
            .find("fn glue_adoc_attached_lines")
            .expect("asciidoc glue");
        let before = &src[..adoc];
        let block_start = before.rfind("\n\n").map(|i| i + 2).unwrap_or(0);
        let comment = before[block_start..].trim();
        assert!(
            !comment.contains("Typst"),
            "the Typst rustdoc is attached to the AsciiDoc function:\n{comment}"
        );
        assert!(
            comment.contains("AsciiDoc"),
            "the AsciiDoc function should document itself, got {comment}"
        );
    }

    #[test]
    fn continuation_block_marker_stays_on_the_previous_sentence() {
        let mut enumerated = vec![
            "All set.".to_string(),
            "1.".to_string(),
            "Then foo happens.".to_string(),
        ];
        glue_md_continuation_block_markers(&mut enumerated);
        assert_eq!(
            enumerated,
            vec!["All set. 1.".to_string(), "Then foo happens.".to_string()]
        );

        let mut dashed = vec!["Done.".to_string(), "- not a list.".to_string()];
        glue_md_continuation_block_markers(&mut dashed);
        assert_eq!(
            dashed,
            vec!["Done. -".to_string(), "not a list.".to_string()]
        );

        let mut first = vec!["1. Then foo happens.".to_string()];
        glue_md_continuation_block_markers(&mut first);
        assert_eq!(first, vec!["1. Then foo happens.".to_string()]);
    }

    #[test]
    fn missing_origin_is_error() {
        let spanned = vec![crate::parser::SpannedRegion::unspanned(Region::Prose(
            "Hi.".into(),
        ))];
        let err = reflow_spanned(
            "Hi.",
            &spanned,
            &UnicodeSentenceSplitter::new(),
            &ReflowConfig::default(),
        )
        .unwrap_err();
        assert!(err.0.contains("origin"), "{err}");
    }

    #[test]
    fn invalid_span_is_error() {
        use crate::parser::{ByteSpan, RegionOrigin, SpannedRegion};
        let spanned = vec![SpannedRegion {
            region: Region::Prose("Hi.".into()),
            origin: Some(RegionOrigin::Whole(ByteSpan::new(0, 99))),
            line_preserving: false,
        }];
        let err = reflow_spanned(
            "Hi.",
            &spanned,
            &UnicodeSentenceSplitter::new(),
            &ReflowConfig::default(),
        )
        .unwrap_err();
        assert!(err.0.contains("invalid splice span"), "{err}");
    }

    #[test]
    fn simple_reflow() {
        let result = reflow_text("Hello world. This is a test. Another sentence.");
        assert_eq!(result, "Hello world.\nThis is a test.\nAnother sentence.\n");
    }

    #[test]
    fn org_verse_two_sentence_line_stays_one_physical_line() {
        let regions = vec![
            Region::Structure("#+BEGIN_VERSE\n".into()),
            Region::Structure("First line. Second line.\n".into()),
            Region::Structure("#+END_VERSE\n".into()),
            Region::Prose("After the block. Next.".into()),
        ];
        let config = ReflowConfig {
            format: Format::Org,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert_eq!(
            result,
            concat!(
                "#+BEGIN_VERSE\n",
                "First line. Second line.\n",
                "#+END_VERSE\n",
                "After the block.\n",
                "Next.\n",
            ),
            "verse body is Structure; after-block still splits, got:\n{result}"
        );
    }

    #[test]
    fn org_quote_two_sentence_line_still_splits() {
        let regions = vec![
            Region::Structure("#+BEGIN_QUOTE\n".into()),
            Region::Prose("Quoted one. Quoted two.".into()),
            Region::Structure("#+END_QUOTE\n".into()),
        ];
        let config = ReflowConfig {
            format: Format::Org,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert_eq!(
            result, "#+BEGIN_QUOTE\nQuoted one.\nQuoted two.\n#+END_QUOTE\n",
            "quote inner must still split, got:\n{result}"
        );
    }

    #[test]
    fn idempotent() {
        let input = "Hello world.\nThis is a test.\nAnother sentence.";
        let first = reflow_text(input);
        let second = reflow_text(&first);
        assert_eq!(first, second, "reflow must be idempotent");
    }

    #[test]
    fn preserves_structure() {
        let regions = vec![
            Region::Structure("#+TITLE: Test\n".to_string()),
            Region::BlankLines("\n".to_string()),
            Region::Prose("First sentence. Second sentence.".to_string()),
        ];
        let config = ReflowConfig::default();
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert_eq!(
            result,
            "#+TITLE: Test\n\nFirst sentence.\nSecond sentence.\n"
        );
    }

    #[test]
    fn hanging_prefix_quote_repeats_marker_list_uses_spaces() {
        assert_eq!(hanging_prefix("> "), "> ");
        assert_eq!(hanging_prefix(">"), ">");
        assert_eq!(hanging_prefix(">> "), ">> ");
        assert_eq!(hanging_prefix(">>"), ">>");
        assert_eq!(hanging_prefix("  > "), "  > ");
        assert_eq!(hanging_prefix("- "), "  ");
        assert_eq!(hanging_indent_width("- - "), 4);
        assert_eq!(hanging_prefix("- - "), "    ");
        assert_eq!(hanging_indent_width("*  "), 3);
        assert_eq!(hanging_prefix("*  "), "   ");
        assert_eq!(hanging_prefix("1. "), "   ");
        assert_eq!(hanging_prefix("#. "), "   ");
        assert_eq!(hanging_prefix("a. "), "   ");
        assert_eq!(hanging_prefix("(1) "), "    ");
        assert_eq!(hanging_prefix("i. "), "   ");
        assert_eq!(hanging_prefix("\\item "), "      ");
        assert_eq!(hanging_prefix("  "), "  ");
        assert_eq!(hanging_prefix(": "), "  ");
        assert_eq!(hanging_prefix("  : "), "    ");
        assert_eq!(hanging_indent_width("  "), 0);
        assert_eq!(hanging_indent_width("> "), 0);
        assert_eq!(hanging_indent_width("- "), 2);
        assert_eq!(hanging_indent_width("#. "), 3);
        assert_eq!(hanging_indent_width("\\item "), 6);
        assert_eq!(hanging_indent_width(": "), 2);
        assert_eq!(hanging_indent_width("  : "), 4);
    }

    #[test]
    fn md_same_line_ol_opener_detects_compact_not_hung() {
        assert!(md_same_line_ol_opener("0. A."));
        assert!(md_same_line_ol_opener("1) Next."));
        assert!(!md_same_line_ol_opener("0.\nA."));
        assert!(!md_same_line_ol_opener("0."));
        assert!(!md_same_line_ol_opener("Hello. 0. A."));
    }

    #[test]
    fn md_ordered_list_start_caps_at_nine_digits() {
        assert!(md_ordered_list_start("123456789. "));
        assert!(!md_ordered_list_start("1234567890. "));
        assert!(is_ordered_list_marker("123456789."));
        assert!(!is_ordered_list_marker("1234567890."));
    }

    #[test]
    fn quote_wrap_lines_repeat_prefix_under_max_width() {
        let regions = vec![
            Region::Structure("> ".to_string()),
            Region::Prose("One two three four five six seven eight.".to_string()),
            Region::Structure("\n".to_string()),
        ];
        let config = ReflowConfig {
            max_width: 20,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        let lines: Vec<&str> = result.lines().filter(|l| !l.is_empty()).collect();
        assert!(lines.len() > 1, "must wrap: {result:?}");
        for line in &lines {
            assert!(line.starts_with("> "), "quote wrap keeps `>`: {result:?}");
            assert!(
                line.chars().count() <= 20,
                "prefix counts toward width: {line:?}"
            );
        }
        assert!(
            !result.contains("\n  "),
            "quotes do not space-hang: {result:?}"
        );
    }

    #[test]
    fn max_width_wrapping() {
        let regions = vec![Region::Prose(
            "This is a very long sentence that should be wrapped at a reasonable width for readability in narrow terminals.".to_string(),
        )];
        let config = ReflowConfig {
            max_width: 40,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        // Every line should be <= 40 chars
        for line in result.lines() {
            assert!(
                line.len() <= 40,
                "Line too long: {} chars: {:?}",
                line.len(),
                line
            );
        }
    }

    #[test]
    fn clause_breaks_prefer_commas_under_max_width() {
        // Issue #7 sample: max_width=80 with clause breaks should land soft
        // breaks after the independent-clause commas rather than packing
        // mid-phrase as greedy wrap without clause preference does.
        let sentence = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";
        let wrapped = wrap_with_clause_breaks(sentence, 80);
        let expected = "\
It contains rules which govern how the Objectives are orchestrated,
along with rules which can automatically activate the Objectives in the plan,
without additional human intervention.";
        assert_eq!(
            wrapped, expected,
            "clause-first wrap:\n--- got ---\n{wrapped}\n--- expected ---\n{expected}"
        );
        for line in wrapped.lines() {
            assert!(
                line.chars().count() <= 80,
                "line exceeds max_width: {line:?}"
            );
        }
    }

    #[test]
    fn clause_breaks_off_packs_past_first_comma() {
        let sentence = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";
        let regions = vec![Region::Prose(sentence.to_string())];
        let config = ReflowConfig {
            max_width: 80,
            clause_breaks: false,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        // Greedy wrap packs past the first comma; clause_breaks would break there.
        assert!(
            result.contains("orchestrated, along with\n"),
            "control path still packs past the first comma: {result:?}"
        );
        assert!(result.contains('\n'));
    }

    #[test]
    fn clause_breaks_via_reflow_config() {
        let sentence = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";
        let regions = vec![Region::Prose(sentence.to_string())];
        let config = ReflowConfig {
            max_width: 80,
            clause_breaks: true,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert!(
            result.contains("orchestrated,\nalong with"),
            "reflow with clause_breaks must break after first comma: {result:?}"
        );
        assert!(
            result.contains("plan,\nwithout"),
            "reflow with clause_breaks must break after second comma: {result:?}"
        );
    }

    #[test]
    fn clause_breaks_handles_semicolon_colon_emdash() {
        let s = "First clause; second clause: third clause — fourth clause.";
        // Fits under the limit: no break is forced, the sentence stays whole.
        assert_eq!(wrap_with_clause_breaks(s, 80), s);
        // Forced under a tight limit: every break lands after clause punctuation.
        assert_eq!(
            wrap_with_clause_breaks(s, 20),
            "First clause;\nsecond clause:\nthird clause —\nfourth clause."
        );
    }

    #[test]
    fn clause_breaks_leave_fitting_sentences_alone() {
        let regions = vec![Region::Prose(
            "Hello, world. Short, sweet, and done.".to_string(),
        )];
        let config = ReflowConfig {
            max_width: 80,
            clause_breaks: true,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert_eq!(result, "Hello, world.\nShort, sweet, and done.\n");
    }

    #[test]
    fn clause_breaks_never_split_inside_tokens() {
        // Clause punctuation not followed by whitespace stays inside its
        // token; a break there would render as an inserted space.
        let s = "Totals reached 1,000,000 by 10:30 via https://example.com/a,b using --clause-breaks and rock—paper logic in a sentence long enough to need wrapping.";
        let wrapped = wrap_with_clause_breaks(s, 30);
        let rejoined: Vec<&str> = wrapped.split_whitespace().collect();
        let original: Vec<&str> = s.split_whitespace().collect();
        assert_eq!(rejoined, original, "wrapping must be lossless: {wrapped:?}");
        for token in [
            "1,000,000",
            "10:30",
            "https://example.com/a,b",
            "--clause-breaks",
            "rock—paper",
        ] {
            assert!(
                wrapped.lines().any(|l| l.contains(token)),
                "{token:?} must stay on a single line: {wrapped:?}"
            );
        }
    }

    #[test]
    fn clause_breaks_idempotent() {
        let sentence = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";
        let config = ReflowConfig {
            max_width: 80,
            clause_breaks: true,
            ..Default::default()
        };
        let splitter = UnicodeSentenceSplitter::new();
        let first = reflow(&[Region::Prose(sentence.to_string())], &splitter, &config);
        let second = reflow(
            &[Region::Prose(first.trim_end().to_string())],
            &splitter,
            &config,
        );
        assert_eq!(first, second, "clause-break reflow must be idempotent");
    }

    #[test]
    fn long_clause_still_word_wraps() {
        let long = "This is a deliberately long independent clause without internal punctuation that must still wrap under a tight max width constraint for the test.";
        let wrapped = wrap_with_clause_breaks(long, 40);
        for line in wrapped.lines() {
            assert!(
                line.chars().count() <= 40,
                "overlong clause must still wrap: {line:?}"
            );
        }
        assert!(wrapped.contains('\n'));
    }

    const ISSUE7: &str = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";

    const ISSUE7_CLAUSES: &str = "\
It contains rules which govern how the Objectives are orchestrated,
along with rules which can automatically activate the Objectives in the plan,
without additional human intervention.";

    const UDHR: &str = "All human beings are born free and equal in dignity and rights. They are endowed with reason and conscience and should act towards one another in a spirit of brotherhood.";

    /// SemBr spec sample: sentence breaks only. The spec's extra break after
    /// "conscience" is rule 6 (dependent clause, no punct) and is not inserted.
    const UDHR_SENTENCES: &str = "\
All human beings are born free and equal in dignity and rights.
They are endowed with reason and conscience and should act towards one another in a spirit of brotherhood.
";

    fn reflow_clauses(input: &str) -> String {
        let regions = vec![Region::Prose(input.to_string())];
        let config = ReflowConfig {
            clause_breaks: true,
            ..Default::default()
        };
        reflow(&regions, &UnicodeSentenceSplitter::new(), &config)
    }

    #[test]
    fn clause_breaks_unlimited_issue7_sample() {
        assert_eq!(wrap_with_clause_breaks(ISSUE7, 0), ISSUE7_CLAUSES);
        let result = reflow_clauses(ISSUE7);
        assert_eq!(result, format!("{ISSUE7_CLAUSES}\n"));
    }

    #[test]
    fn clause_breaks_unlimited_udhr_one_clause_stays() {
        let result = reflow_clauses(UDHR);
        assert_eq!(result, UDHR_SENTENCES);
        assert!(
            !result.contains("conscience\n"),
            "rule 6 conscience break is not inserted: {result:?}"
        );
        let second = result.lines().nth(1).expect("second sentence");
        assert!(
            second.contains("conscience and should"),
            "second sentence stays one independent clause: {result:?}"
        );
    }

    #[test]
    fn clause_breaks_unlimited_off_by_default() {
        let result = reflow_text("Hello, world.");
        assert_eq!(result, "Hello, world.\n");
    }

    #[test]
    fn clause_breaks_unlimited_breaks_fitting_multi_clause() {
        // max_width=0 plus clause_breaks breaks even when the sentence fits.
        let result = reflow_clauses("Hello, world.");
        assert_eq!(result, "Hello,\nworld.\n");
        let result = reflow_clauses("Short, sweet, and done.");
        assert_eq!(result, "Short,\nsweet,\nand done.\n");
    }

    #[test]
    fn clause_breaks_unlimited_semicolon_colon_emdash() {
        let s = "First clause; second clause: third clause — fourth clause -- fifth.";
        assert_eq!(
            wrap_with_clause_breaks(s, 0),
            "First clause;\nsecond clause:\nthird clause —\nfourth clause --\nfifth."
        );
    }

    #[test]
    fn clause_breaks_unlimited_never_split_inside_tokens() {
        let s = "Totals reached 1,000,000 by 10:30 via https://example.com/a,b using --clause-breaks and rock—paper logic, then continued.";
        let wrapped = wrap_with_clause_breaks(s, 0);
        assert_eq!(
            wrapped,
            "Totals reached 1,000,000 by 10:30 via https://example.com/a,b using --clause-breaks and rock—paper logic,\nthen continued."
        );
        let rejoined: Vec<&str> = wrapped.split_whitespace().collect();
        let original: Vec<&str> = s.split_whitespace().collect();
        assert_eq!(rejoined, original, "breaking must be lossless: {wrapped:?}");
        for token in [
            "1,000,000",
            "10:30",
            "https://example.com/a,b",
            "--clause-breaks",
            "rock—paper",
        ] {
            assert!(
                wrapped.lines().any(|l| l.contains(token)),
                "{token:?} must stay on a single line: {wrapped:?}"
            );
        }
    }

    #[test]
    fn clause_breaks_unlimited_no_render_change_latex_ref() {
        // Preamble is structure; wrap the sentence in a document body.
        let input =
            "\\begin{document}\nSee Eq.~\\ref{eq:diff}, then the next clause.\n\\end{document}\n";
        let config = crate::FormatConfig {
            format: crate::format::Format::Latex,
            clause_breaks: true,
            ..Default::default()
        };
        let result = crate::format_text(input, &config).unwrap();
        assert_eq!(
            result,
            "\\begin{document}\nSee Eq.~\\ref{eq:diff},\nthen the next clause.\n\\end{document}\n"
        );
        assert!(
            result.contains("Eq.~\\ref{eq:diff}"),
            "LaTeX ~ must stay attached: {result:?}"
        );
    }

    #[test]
    fn clause_breaks_unlimited_no_render_change_markdown_link() {
        let input = "See [the example site](https://ex.com/a,b), then more.\n";
        let config = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            clause_breaks: true,
            ..Default::default()
        };
        let result = crate::format_text(input, &config).unwrap();
        assert_eq!(
            result,
            "See [the example site](https://ex.com/a,b),\nthen more.\n"
        );
        assert!(
            result.contains("[the example site](https://ex.com/a,b)"),
            "markdown link must stay atomic: {result:?}"
        );
    }

    #[test]
    fn clause_breaks_unlimited_no_render_change_hyphenated_words() {
        let input = "This well-known state-of-the-art method works, then more.";
        let result = reflow_clauses(input);
        assert_eq!(
            result,
            "This well-known state-of-the-art method works,\nthen more.\n"
        );
        assert!(result.contains("well-known"));
        assert!(result.contains("state-of-the-art"));
        assert!(
            !result.contains("well-\n"),
            "must not break inside a hyphenated word: {result:?}"
        );
    }

    #[test]
    fn clause_breaks_unlimited_hanging_indent() {
        let regions = vec![
            Region::Structure("- ".to_string()),
            Region::Prose(ISSUE7.to_string()),
            Region::Structure("\n".to_string()),
        ];
        let config = ReflowConfig {
            clause_breaks: true,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert_eq!(
            result,
            "\
- It contains rules which govern how the Objectives are orchestrated,
  along with rules which can automatically activate the Objectives in the plan,
  without additional human intervention.
"
        );
    }

    #[test]
    fn clause_breaks_unlimited_quote_repeats_prefix() {
        let regions = vec![
            Region::Structure("> ".to_string()),
            Region::Prose("First clause, second clause.".to_string()),
            Region::Structure("\n".to_string()),
        ];
        let config = ReflowConfig {
            clause_breaks: true,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert_eq!(result, "> First clause,\n> second clause.\n");
    }

    #[test]
    fn clause_breaks_unlimited_idempotent() {
        let first = reflow_clauses(ISSUE7);
        let second = reflow_clauses(first.trim_end());
        assert_eq!(
            first, second,
            "unlimited clause-break reflow must be idempotent"
        );
        let again = crate::format_text(
            &first,
            &crate::FormatConfig {
                format: crate::format::Format::Plaintext,
                clause_breaks: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(first, again);
    }

    #[test]
    fn clause_breaks_under_max_width_still_leaves_fitting_alone() {
        // max_width > 0 keeps the wrap-prefer path: a fitting sentence
        // is not force-broken even when clause_breaks is on.
        assert_eq!(
            wrap_with_clause_breaks("Hello, world.", 80),
            "Hello, world."
        );
        assert_eq!(wrap_with_clause_breaks(ISSUE7, 80), ISSUE7_CLAUSES);
    }

    fn reflow_regions(regions: Vec<Region>) -> String {
        reflow(
            &regions,
            &UnicodeSentenceSplitter::new(),
            &ReflowConfig::default(),
        )
    }

    #[test]
    fn hanging_indent_width_markers_only() {
        assert_eq!(hanging_indent_width("- "), 2);
        assert_eq!(hanging_indent_width("* "), 2);
        assert_eq!(hanging_indent_width("+ "), 2);
        assert_eq!(hanging_indent_width("1. "), 3);
        assert_eq!(hanging_indent_width("10. "), 4);
        assert_eq!(hanging_indent_width("1) "), 3);
        assert_eq!(hanging_indent_width("#. "), 3);
        assert_eq!(hanging_indent_width("a. "), 3);
        assert_eq!(hanging_indent_width("(1) "), 4);
        assert_eq!(hanging_indent_width("i. "), 3);
        assert_eq!(hanging_indent_width("   - "), 5);
        assert_eq!(hanging_indent_width("  * "), 4);
        assert_eq!(hanging_prefix("  * "), "    ");
        assert_eq!(hanging_indent_width("*  "), 3);
        assert_eq!(hanging_prefix("*  "), "   ");
        // Quotes are a prefix hang, not a space-hang bullet.
        assert_eq!(hanging_indent_width("> "), 0);
        assert_eq!(hanging_indent_width("> > "), 0);
        assert_eq!(hanging_prefix("> "), "> ");
        assert_eq!(hanging_prefix(">"), ">");
        assert_eq!(hanging_prefix("> > "), "> > ");
        assert_eq!(hanging_prefix(">>"), ">>");
        assert_eq!(hanging_prefix("  > "), "  > ");
        assert_eq!(hanging_prefix("- "), "  ");
        assert_eq!(hanging_indent_width("- - "), 4);
        assert_eq!(hanging_prefix("- - "), "    ");
        assert_eq!(hanging_prefix("1. "), "   ");
        assert_eq!(hanging_prefix("#. "), "   ");
        assert_eq!(hanging_prefix("a. "), "   ");
        assert_eq!(hanging_prefix("(1) "), "    ");
        assert_eq!(hanging_prefix("i. "), "   ");
        assert_eq!(hanging_prefix("\\item "), "      ");
        assert_eq!(hanging_prefix("  "), "  ");
        assert_eq!(hanging_prefix(": "), "  ");
        assert_eq!(hanging_prefix("  : "), "    ");
        assert_eq!(hanging_indent_width(": "), 2);
        assert_eq!(hanging_indent_width("  : "), 4);
        assert_eq!(hanging_indent_width("  "), 0);
        assert_eq!(hanging_indent_width("\n"), 0);
        assert_eq!(hanging_indent_width("#+TITLE: Test\n"), 0);
        assert_eq!(hanging_indent_width("$x$"), 0);
        assert_eq!(hanging_indent_width("`code`"), 0);
        assert_eq!(hanging_indent_width("## heading\n"), 0);
        assert_eq!(hanging_indent_width("\\item "), 6);
        assert_eq!(hanging_indent_width("\\item[Term] "), 12);
        assert_eq!(hanging_indent_width("\\itemize "), 0);
        assert_eq!(hanging_indent_width("-a            "), 14);
        assert_eq!(hanging_indent_width("--long        "), 14);
        assert_eq!(hanging_prefix("-a            "), "              ");
        assert_eq!(hanging_prefix("--long        "), "              ");
        assert_eq!(hanging_indent_width("| "), 2);
        assert_eq!(hanging_prefix("| "), "  ");
        assert_eq!(hanging_indent_width("|   "), 4);
        assert_eq!(hanging_prefix("|   "), "    ");
        assert_eq!(hanging_indent_width("  | "), 4);
        assert_eq!(hanging_indent_width("|"), 0);
        assert_eq!(hanging_indent_width(".. [1] "), 7);
        assert_eq!(hanging_indent_width(".. [#] "), 7);
        assert_eq!(hanging_indent_width(".. [*] "), 7);
        assert_eq!(hanging_indent_width(".. [CIT2002] "), 13);
        assert_eq!(hanging_prefix(".. [1] "), "       ");
        assert_eq!(hanging_prefix(".. [CIT2002] "), "             ");
        assert_eq!(hanging_indent_width(".. note:: "), 10);
        assert_eq!(hanging_prefix(".. note:: "), "          ");
        assert_eq!(hanging_indent_width(".. warning:: "), 13);
        assert_eq!(hanging_indent_width(".. figure:: "), 0);
        assert_eq!(hanging_indent_width(".. |v| replace:: "), 17);
        assert_eq!(hanging_prefix(".. |v| replace:: "), "                 ");
        assert_eq!(hanging_indent_width(".. |v| image:: "), 0);
        assert_eq!(hanging_indent_width("[fn:1] "), 7);
        assert_eq!(hanging_indent_width("[fn:note] "), 10);
        assert_eq!(hanging_prefix("[fn:1] "), "       ");
        assert_eq!(hanging_prefix("[fn:note] "), "          ");
        assert_eq!(hanging_indent_width("#+CAPTION: "), 0);
        assert_eq!(hanging_prefix("#+CAPTION: "), "");
        assert_eq!(hanging_indent_width("#+CAPTION[Short. Title.]: "), 0);
        assert_eq!(hanging_prefix("#+CAPTION[Short. Title.]: "), "");
        assert_eq!(hanging_indent_width("#+NAME: "), 0);
        assert_eq!(hanging_indent_width("#+ATTR_HTML: "), 0);
        assert_eq!(hanging_indent_width("#+ATTR_LATEX: "), 0);
    }

    #[test]
    fn list_hanging_indent_second_sentence() {
        let result = reflow_regions(vec![
            Region::Structure("- ".to_string()),
            Region::Prose("One. Two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "- One.\n  Two.\n");
    }

    #[test]
    fn pandoc_example_list_hangs_second_sentence() {
        let result = reflow_regions(vec![
            Region::Structure("(@) ".to_string()),
            Region::Prose("Example one. Second sentence.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "(@) Example one.\n    Second sentence.\n");
    }

    #[test]
    fn md_definition_list_hangs_second_sentence() {
        let result = reflow_regions(vec![
            Region::Structure("Term\n".to_string()),
            Region::Structure(": ".to_string()),
            Region::Prose(
                "This is a long definition sentence that must hang. Second sentence.".to_string(),
            ),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                "Term\n",
                ": This is a long definition sentence that must hang.\n",
                "  Second sentence.\n",
            )
        );
        assert!(
            !result.contains("\nSecond sentence."),
            "second sentence must not land at column 0, got:\n{result}"
        );
    }

    #[test]
    fn rst_same_line_note_hangs_second_sentence() {
        let result = reflow_regions(vec![
            Region::Structure(".. note:: ".to_string()),
            Region::Prose(
                "This is a long note sentence that must reflow. Second sentence.".to_string(),
            ),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                ".. note:: This is a long note sentence that must reflow.\n",
                "          Second sentence.\n",
            )
        );
        assert!(
            !result.contains("\nSecond sentence."),
            "second sentence must hang, got:\n{result}"
        );
    }

    #[test]
    fn rst_substitution_replace_hangs_second_sentence() {
        let result = reflow_regions(vec![
            Region::Structure(".. |v| replace:: ".to_string()),
            Region::Prose("fig. 1 is here. After.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                ".. |v| replace:: fig. 1 is here.\n",
                "                 After.\n",
            )
        );
        assert!(
            !result.contains("\nAfter."),
            "After. must hang inside the replace body, got:\n{result}"
        );
    }

    #[test]
    fn org_footnote_definition_hangs_second_sentence() {
        let result = reflow_regions(vec![
            Region::Structure("[fn:1] ".to_string()),
            Region::Prose(
                "This is a long footnote sentence that must stay inside the definition. Second sentence."
                    .to_string(),
            ),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "[fn:1] This is a long footnote sentence that must stay inside the definition.\n       Second sentence.\n"
        );
    }

    #[test]
    fn org_caption_keyword_is_not_a_hang_marker() {
        let line = concat!(
            "#+CAPTION: This is a long figure caption that must reflow as prose. ",
            "Second sentence.\n",
        );
        let result = reflow_regions(vec![Region::Structure(line.to_string())]);
        assert_eq!(result, line);
    }

    #[test]
    fn rst_abbrev_list_internal_newline_keeps_hang() {
        let result = reflow_regions(vec![
            Region::Structure("* ".to_string()),
            Region::Prose("**Answer**: No.\nA second sentence.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("* ".to_string()),
            Region::Prose("Uses queues, caches, etc.\nAnother sentence.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                "* **Answer**: No.\n",
                "  A second sentence.\n",
                "* Uses queues, caches, etc.\n",
                "  Another sentence.\n",
            )
        );
    }

    #[test]
    fn rst_open_literal_list_keeps_hang_on_internal_newline() {
        // GitHub #143: an open ``not valid.`` stays one sentence, so
        // compact-hang newlines must still get the two-space prefix
        // (including the following sentence in the same item).
        let result = reflow_regions(vec![
            Region::Structure("- ".to_string()),
            Region::Prose(
                "The error is ``not valid.\nChoose from: one, two`` and continue.\nA separate sentence."
                    .to_string(),
            ),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                "- The error is ``not valid.\n",
                "  Choose from: one, two`` and continue.\n",
                "  A separate sentence.\n",
            )
        );
    }

    #[test]
    fn rst_nested_same_line_list_hangs_at_inner_width() {
        let result = reflow_regions(vec![
            Region::Structure("- - ".to_string()),
            Region::Prose(
                "Document typed fixture exports. The package already includes ``py.typed``."
                    .to_string(),
            ),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                "- - Document typed fixture exports.\n",
                "    The package already includes ``py.typed``.\n",
            )
        );
    }

    #[test]
    fn rst_open_paren_list_keeps_hang_on_internal_newline() {
        // GitHub #131: `(priority.` stays one sentence, so the
        // compact-hang newline must still get the two-space prefix.
        let result = reflow_regions(vec![
            Region::Structure("- ".to_string()),
            Region::Prose(
                "Ordering (smaller indices mean higher priority.\nRecurse to the left side of the array)"
                    .to_string(),
            ),
            Region::Structure("\n".to_string()),
            Region::Structure("- ".to_string()),
            Region::Prose("Next item.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                "- Ordering (smaller indices mean higher priority.\n",
                "  Recurse to the left side of the array)\n",
                "- Next item.\n",
            )
        );
    }

    #[test]
    fn rst_open_quote_list_keeps_hang_on_internal_newline() {
        // GitHub #130: `"First sentence.` stays one sentence, so the
        // compact-hang newline must still get the two-space prefix.
        let result = reflow_regions(vec![
            Region::Structure("* ".to_string()),
            Region::Prose("\"First sentence.\nSecond sentence.\"".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("* ".to_string()),
            Region::Prose("Next item.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "* \"First sentence.\n  Second sentence.\"\n* Next item.\n"
        );
    }

    #[test]
    fn space_hang_structure_continues_sentences() {
        let result = reflow_regions(vec![
            Region::Structure("  ".to_string()),
            Region::Prose("Second. Third.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "  Second.\n  Third.\n");
    }

    #[test]
    fn numbered_list_hanging_indent() {
        let result = reflow_regions(vec![
            Region::Structure("1. ".to_string()),
            Region::Prose("One. Two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "1. One.\n   Two.\n");
    }

    #[test]
    fn rst_alpha_roman_paren_enumerator_hanging_indent() {
        let result = reflow_regions(vec![
            Region::Structure("a. ".to_string()),
            Region::Prose("Alpha item. Second sentence.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("(1) ".to_string()),
            Region::Prose("Paren arabic. Second sentence.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("i. ".to_string()),
            Region::Prose("Roman item. Second sentence.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            concat!(
                "a. Alpha item.\n",
                "   Second sentence.\n",
                "(1) Paren arabic.\n",
                "    Second sentence.\n",
                "i. Roman item.\n",
                "   Second sentence.\n",
            )
        );
    }

    #[test]
    fn rst_autoenum_list_hanging_indent() {
        let result = reflow_regions(vec![
            Region::Structure("#. ".to_string()),
            Region::Prose("First sentence. Second sentence.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "#. First sentence.\n   Second sentence.\n");
    }

    #[test]
    fn latex_item_list_hanging_indent() {
        let result = reflow_regions(vec![
            Region::Structure("\\item ".to_string()),
            Region::Prose("One. Two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "\\item One.\n      Two.\n");
    }

    #[test]
    fn rst_option_list_hanging_indent() {
        let result = reflow_regions(vec![
            Region::Structure("-a            ".to_string()),
            Region::Prose("Output all. Keep this aligned.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "-a            Output all.\n              Keep this aligned.\n"
        );
    }

    #[test]
    fn quote_hanging_indent() {
        let result = reflow_regions(vec![
            Region::Structure("> ".to_string()),
            Region::Prose("One. Two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "> One.\n> Two.\n");
    }

    #[test]
    fn nested_quote_repeats_full_prefix() {
        let result = reflow_regions(vec![
            Region::Structure("> ".to_string()),
            Region::Prose("Quoted one. Quoted two.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("> > ".to_string()),
            Region::Prose("Nested one. Nested two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "> Quoted one.\n> Quoted two.\n> > Nested one.\n> > Nested two.\n"
        );
    }

    #[test]
    fn nested_list_items_do_not_flatten() {
        let result = reflow_regions(vec![
            Region::Structure("1. ".to_string()),
            Region::Prose("Parent one. Parent two.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("   - ".to_string()),
            Region::Prose("Child one. Child two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "1. Parent one.\n   Parent two.\n   - Child one.\n     Child two.\n"
        );
        assert!(
            result.contains("\n   - Child one."),
            "nested marker must stay its own item: {result:?}"
        );
    }

    #[test]
    fn org_indented_star_list_hangs_child_prose() {
        let result = reflow_regions(vec![
            Region::Structure("- ".to_string()),
            Region::Prose("Parent one. Parent two.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("  * ".to_string()),
            Region::Prose("Child one. Child two.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "- Parent one.\n  Parent two.\n  * Child one.\n    Child two.\n"
        );
    }

    #[test]
    fn adjacent_list_items_are_not_merged() {
        let result = reflow_regions(vec![
            Region::Structure("- ".to_string()),
            Region::Prose("First item. More first.".to_string()),
            Region::Structure("\n".to_string()),
            Region::Structure("- ".to_string()),
            Region::Prose("Second item. More second.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(
            result,
            "- First item.\n  More first.\n- Second item.\n  More second.\n"
        );
    }

    #[test]
    fn single_sentence_list_item_has_no_extra_indent() {
        let result = reflow_regions(vec![
            Region::Structure("- ".to_string()),
            Region::Prose("Only one sentence.".to_string()),
            Region::Structure("\n".to_string()),
        ]);
        assert_eq!(result, "- Only one sentence.\n");
    }

    #[test]
    fn wrap_lines_under_list_also_hang() {
        let regions = vec![
            Region::Structure("- ".to_string()),
            Region::Prose(
                "This is a deliberately long first sentence that must wrap. Short.".to_string(),
            ),
            Region::Structure("\n".to_string()),
        ];
        let config = ReflowConfig {
            max_width: 32,
            ..Default::default()
        };
        let result = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        let lines: Vec<&str> = result.lines().collect();
        assert!(
            lines[0].starts_with("- "),
            "first line keeps marker: {result:?}"
        );
        for line in &lines[1..] {
            assert!(
                line.starts_with("  "),
                "wrap/continuation must hang at marker width: {result:?}"
            );
            assert!(
                !line.starts_with("- "),
                "must not invent a new list item: {result:?}"
            );
        }
        for line in &lines {
            assert!(
                line.chars().count() <= 32,
                "line exceeds max_width: {line:?}"
            );
        }
    }

    fn wrap_sentence(sentence: &str, max_width: usize, clause_breaks: bool) -> String {
        let regions = vec![Region::Prose(sentence.to_string())];
        let config = ReflowConfig {
            max_width,
            clause_breaks,
            ..Default::default()
        };
        reflow(&regions, &UnicodeSentenceSplitter::new(), &config)
    }

    fn assert_atomic_token(wrapped: &str, token: &str) {
        assert!(
            wrapped.lines().any(|l| l.contains(token)),
            "{token:?} must stay on a single line:\n{wrapped}"
        );
        assert!(
            !wrapped.contains('\u{00a0}'),
            "wrap must not inject NBSP:\n{wrapped}"
        );
    }

    #[test]
    fn max_width_keeps_markdown_link_atomic() {
        let token = "[the example site](https://ex.com)";
        let sentence = "Please consult [the example site](https://ex.com) today.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 40, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_keeps_markdown_reference_link_atomic() {
        let token = "[the Fourier. transform][wiki]";
        let sentence = "See [the Fourier. transform][wiki] for details.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 28, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_does_not_glue_shortcut_to_full_reference() {
        let token = "[See also][ref]";
        let sentence = "See [important] [See also][ref] for details today.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 24, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_keeps_markdown_image_atomic() {
        let token = "![alt text here](https://img.example.com/a.png)";
        let sentence = "Look at ![alt text here](https://img.example.com/a.png) now please.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 36, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_keeps_inline_code_atomic() {
        let token = "`some long inline code`";
        let sentence = "Use `some long inline code` today.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 20, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_keeps_org_link_atomic() {
        let token = "[[https://example.com][the example site]]";
        let sentence = "See [[https://example.com][the example site]] now.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 30, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_keeps_org_cite_atomic() {
        let token = "[cite/t:see;@foo p. 7;@bar pp. 4;by foo]";
        let sentence = "See [cite/t:see;@foo p. 7;@bar pp. 4;by foo]. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 30, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("p.\n7"),
                "must not wrap on p. inside the citation, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_radio_target_atomic() {
        let token = "<<<the Fourier. transform>>>";
        let sentence = "See <<<the Fourier. transform>>> in the text. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 28, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("Fourier.\ntransform"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_angle_target_atomic() {
        let token = "<<sec. intro>>";
        let sentence = "See <<sec. intro>> in the text. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 20, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("sec.\nintro"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_angle_link_atomic() {
        let token = "<file:fig. 1.png>";
        let sentence = "See <file:fig. 1.png> today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 16, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("fig.\n") && !wrapped.contains("fig. \n"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_macro_atomic() {
        let token = "{{{cite(Smith. 2020)}}}";
        let sentence = "See {{{cite(Smith. 2020)}}} for the source. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 28, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("Smith.\n2020") && !wrapped.contains("cite(Smith.\n"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_inline_footnote_atomic() {
        let token = "[fn:: the Fourier. transform]";
        let sentence = "See [fn:: the Fourier. transform] in the notes. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 28, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("Fourier.\ntransform"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_inline_src_atomic() {
        let token = "src_python{print(1. 2)}";
        let sentence = "Use src_python{print(1. 2)} today. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 20, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("1.\n2"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_inline_src_after_leading_underscore_atomic() {
        let token = "src_python{print(1. 2)}";
        for sentence in [
            "See _src_python{print(1. 2)} today. Next sentence.",
            "See foo-src_python{print(1. 2)} today. Next sentence.",
        ] {
            for clause in [false, true] {
                let wrapped = wrap_sentence(sentence, 20, clause);
                assert_atomic_token(&wrapped, token);
                assert!(
                    !wrapped.contains("1.\n2"),
                    "must not wrap on the interior period after leading _ or hyphen, got:\n{wrapped}"
                );
            }
        }
    }

    #[test]
    fn max_width_may_wrap_org_src_after_word_underscore() {
        // Subscript `_src` leaves `{print(1. 2)}` as prose, so wrap may
        // cut on the interior period. Inverse of the leading-`_` object.
        let token = "src_python{print(1. 2)}";
        let sentence = "See foo_src_python{print(1. 2)} today. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 20, clause);
            assert!(
                !wrapped.lines().any(|l| l.contains(token)),
                "foo_src_ leftover braces must not stay atomic, got:\n{wrapped}"
            );
            assert!(
                wrapped.contains("1.\n2"),
                "interior period may wrap after word-underscore subscript, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_inline_call_atomic() {
        let token = "call_name(1. 2)";
        for sentence in [
            "Use call_name(1. 2) today. Next sentence.",
            "See _call_name(1. 2) today. Next sentence.",
            "See foo-call_name(1. 2) today. Next sentence.",
        ] {
            for clause in [false, true] {
                let wrapped = wrap_sentence(sentence, 16, clause);
                assert_atomic_token(&wrapped, token);
                assert!(
                    !wrapped.contains("1.\n2"),
                    "must not wrap on the interior period, got:\n{wrapped}"
                );
            }
        }
    }

    #[test]
    fn max_width_may_wrap_org_call_after_word_underscore() {
        let token = "call_name(1. 2)";
        let sentence = "See foo_call_name(1. 2) today. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 16, clause);
            assert!(
                !wrapped.lines().any(|l| l.contains(token)),
                "foo_call leftover parens must not stay atomic, got:\n{wrapped}"
            );
            assert!(
                wrapped.contains("1.\n2"),
                "interior period may wrap after word-underscore subscript, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_brace_subscript_atomic() {
        // GitHub #338 / snapper-upgw: org-match-substring-regexp brace
        // form stays one wrap token. Distinct from latex-fragment.
        let token = "H_{2. 0}";
        let sentence = "See H_{2. 0} today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 10, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("2.\n0") && !wrapped.contains("H_{2.\n"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
            assert!(
                wrapped.contains("today.\nNext."),
                "following sentence must still split, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_brace_superscript_atomic() {
        let token = "x^{n. 1}";
        let sentence = "See x^{n. 1} today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 10, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("n.\n1") && !wrapped.contains("x^{n.\n"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
            assert!(
                wrapped.contains("today.\nNext."),
                "following sentence must still split, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_paren_subscript_atomic() {
        let token = "H_(2. 0)";
        let sentence = "See H_(2. 0) today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 10, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("2.\n0") && !wrapped.contains("H_(2.\n"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
            assert!(
                wrapped.contains("today.\nNext."),
                "following sentence must still split, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_no_space_org_brace_subscript_unchanged() {
        let token = "H_{2.0}";
        let sentence = "See H_{2.0} today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 10, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                wrapped.contains("today.\nNext."),
                "following sentence must still split, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_rst_substitution_ref_atomic() {
        let token = "|fig. 1|";
        let sentence = "See |fig. 1| in the caption. Next sentence.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 16, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("fig.\n1") && !wrapped.contains("|fig.\n"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_math_atomic() {
        let token = "$E = m c^{2}$";
        let sentence = "The identity $E = m c^{2}$ holds in this frame.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 24, clause);
            assert_atomic_token(&wrapped, token);
        }
    }

    #[test]
    fn max_width_keeps_org_latex_fragment_interior_backslash_atomic() {
        let token = r"\(\alpha. \beta\)";
        let sentence = r"The root is \(\alpha. \beta\) today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 12, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("\\(\\alpha.\n") && !wrapped.contains("alpha.\n\\beta"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_org_latex_fragment_optional_arg_atomic() {
        let token = r"\sqrt[2]{a. b}";
        let sentence = r"See \sqrt[2]{a. b} today. Next.";
        for clause in [false, true] {
            let wrapped = wrap_sentence(sentence, 12, clause);
            assert_atomic_token(&wrapped, token);
            assert!(
                !wrapped.contains("\\sqrt[2]{a.\n") && !wrapped.contains("a.\nb}"),
                "must not wrap on the interior period, got:\n{wrapped}"
            );
        }
    }

    #[test]
    fn max_width_keeps_autolink_atomic() {
        let token = "<https://example.com/a/long-path>";
        let sentence = "Visit <https://example.com/a/long-path> today.";
        // Format::Markdown: wrap-created `<https://...>` must stay an
        // autolink, not a substring of `\<https://...` (HTML-opener escape).
        for clause in [false, true] {
            let regions = vec![Region::Prose(sentence.to_string())];
            let config = ReflowConfig {
                max_width: 24,
                clause_breaks: clause,
                format: Format::Markdown,
                ..Default::default()
            };
            let wrapped = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
            assert!(
                wrapped.lines().any(|l| l.trim() == token),
                "autolink must appear unchanged, not escaped:\n{wrapped}"
            );
            assert!(
                !wrapped.contains("\\<"),
                "must not inject \\ into the autolink:\n{wrapped}"
            );
            assert!(!wrapped.contains('\u{00a0}'));
        }
        let email = "<user@example.com>";
        let email_sentence = "Write <user@example.com> today please.";
        let regions = vec![Region::Prose(email_sentence.to_string())];
        let config = ReflowConfig {
            max_width: 20,
            format: Format::Markdown,
            ..Default::default()
        };
        let wrapped = reflow(&regions, &UnicodeSentenceSplitter::new(), &config);
        assert!(
            wrapped.lines().any(|l| l.trim() == email),
            "email autolink must appear unchanged:\n{wrapped}"
        );
        assert!(
            !wrapped.contains("\\<"),
            "email autolink escaped:\n{wrapped}"
        );
    }

    #[test]
    fn overlong_atomic_token_sits_alone() {
        let token =
            "[a deliberately long link description that exceeds width](https://example.com)";
        let sentence = format!("See {token} now.");
        for clause in [false, true] {
            let wrapped = wrap_sentence(&sentence, 20, clause);
            assert_atomic_token(&wrapped, token);
            let line = wrapped
                .lines()
                .find(|l| l.contains(token))
                .expect("token line");
            assert_eq!(line.trim(), token, "overlong token sits alone:\n{wrapped}");
        }
    }

    #[test]
    fn textwrap_path_never_splits_numeric_url_or_flag_tokens() {
        let s = "Totals reached 1,000,000 by 10:30 via https://example.com/a,b using --clause-breaks in a sentence long enough to wrap.";
        let wrapped = wrap_sentence(s, 30, false);
        let rejoined: Vec<&str> = wrapped.split_whitespace().collect();
        let original: Vec<&str> = s.split_whitespace().collect();
        assert_eq!(rejoined, original, "wrapping must be lossless: {wrapped:?}");
        for token in [
            "1,000,000",
            "10:30",
            "https://example.com/a,b",
            "--clause-breaks",
        ] {
            assert!(
                wrapped.lines().any(|l| l.contains(token)),
                "{token:?} must stay on a single line: {wrapped:?}"
            );
        }
        assert!(!wrapped.contains('\u{00a0}'));
    }

    #[test]
    fn wrap_created_dash_escaped_in_markdown() {
        // "The options are apples" is 22 chars; width 23 breaks before "-".
        let input = "The options are apples - oranges extra.";
        let config = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 23,
            ..Default::default()
        };
        let result = crate::format_text(input, &config).unwrap();
        assert!(
            !result.lines().any(|l| l.starts_with("- ")),
            "wrap must not invent a list:\n{result}"
        );
        assert!(
            result.lines().any(|l| l.starts_with("\\- ")),
            "wrap-created dash must be markdown-escaped:\n{result}"
        );
        assert!(!result.contains('\u{00a0}'));
    }

    #[test]
    fn wrap_created_hash_star_plus_gt_and_ordered_escaped_in_markdown() {
        let config = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 23,
            ..Default::default()
        };
        let cases = [
            ("The options are apples * oranges extra.", "\\* "),
            ("The options are apples + oranges extra.", "\\+ "),
            ("The options are apples > oranges extra.", "\\> "),
            ("The options are apples # oranges extra.", "\\# "),
            ("The options are apples 1. oranges extra.", "1\\. "),
        ];
        for (input, escaped_prefix) in cases {
            let result = crate::format_text(input, &config).unwrap();
            assert!(
                result.lines().any(|l| l.starts_with(escaped_prefix)),
                "expected a wrap-created line starting {escaped_prefix:?}:\n{result}"
            );
            assert!(
                !result.lines().any(|l| {
                    l.starts_with("* ")
                        || l.starts_with("+ ")
                        || l.starts_with("> ")
                        || l.starts_with("# ")
                        || l.starts_with("1. ")
                }),
                "wrap must not invent a block:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_ten_digit_opener_is_not_escaped() {
        let config = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 23,
            ..Default::default()
        };
        let nine = crate::format_text("The options are apples 123456789. oranges extra.", &config)
            .unwrap();
        assert!(
            nine.lines().any(|l| l.starts_with("123456789\\. ")),
            "9-digit wrap-created opener must escape:\n{nine}"
        );
        let ten = crate::format_text("The options are apples 1234567890. oranges extra.", &config)
            .unwrap();
        assert!(
            !ten.contains('\\'),
            "10-digit wrap-created opener is prose, not a list:\n{ten}"
        );
        assert!(
            ten.lines().any(|l| l.starts_with("1234567890. ")),
            "10-digit number may start a wrap line:\n{ten}"
        );
    }

    #[test]
    fn wrap_created_export_snippet_skips_cut_in_org() {
        // A wrap that parked `@@html5:1. 2@@` at BOL would be Structure
        // (GitHub #354). Skip-cut keeps the snippet on the previous line.
        let input = "See @@html5:1. 2@@ today. Next.";
        let config = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 16,
            ..Default::default()
        };
        let result = crate::format_text(input, &config).unwrap();
        assert!(
            !result.lines().any(|l| l.starts_with("@@")),
            "wrap must not invent a whole-line export snippet:\n{result}"
        );
        assert!(
            result.contains("See @@html5:1. 2@@"),
            "snippet stays on the previous line:\n{result}"
        );
        assert!(
            result.contains("today.\nNext."),
            "following sentence must still split:\n{result}"
        );
    }

    #[test]
    fn wrap_created_dash_skips_cut_in_org() {
        let input = "The options are apples - oranges extra.";
        let config = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 23,
            ..Default::default()
        };
        let result = crate::format_text(input, &config).unwrap();
        assert!(
            !result.lines().any(|l| l.starts_with("- ")),
            "wrap must not invent an Org list:\n{result}"
        );
        assert!(
            !result.contains('\\'),
            "Org skips the cut instead of backslash-escaping:\n{result}"
        );
        assert!(
            result.contains("apples -"),
            "dash stays on the previous line:\n{result}"
        );
    }

    #[test]
    fn list_item_first_line_is_not_escaped() {
        let input = "- item that is long enough to wrap onto a second line of words";
        let config = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 24,
            ..Default::default()
        };
        let result = crate::format_text(input, &config).unwrap();
        assert!(
            result.starts_with("- item"),
            "first line of a list item stays a list:\n{result}"
        );
        assert!(
            !result.starts_with("\\-"),
            "must not escape the real list marker:\n{result}"
        );
    }

    #[test]
    fn wrap_escape_is_idempotent() {
        let input = "The options are apples - oranges extra.";
        let config = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 23,
            ..Default::default()
        };
        let first = crate::format_text(input, &config).unwrap();
        assert!(
            first.lines().any(|l| l.starts_with("\\- ")),
            "first pass must emit the wrap-created escape:\n{first}"
        );
        let second = crate::format_text(&first, &config).unwrap();
        assert_eq!(first, second, "second pass must not change output");
        assert!(
            !first.contains("\\\\"),
            "second pass must not accumulate backslashes:\n{first}"
        );
        let third = crate::format_text(&second, &config).unwrap();
        assert_eq!(second, third);
    }

    fn wrap_fmt(input: &str, width: usize, format: crate::format::Format) -> String {
        // Drive wrap directly so the format parser cannot swallow the
        // interrupt token before `--max-width` sees it.
        let regions = vec![Region::Prose(input.to_string())];
        let config = ReflowConfig {
            max_width: width,
            format,
            ..Default::default()
        };
        reflow(&regions, &UnicodeSentenceSplitter::new(), &config)
    }

    fn assert_no_col0_block(result: &str, starts: &[&str]) {
        for line in result.lines() {
            for prefix in starts {
                assert!(
                    !line.starts_with(prefix),
                    "wrap must not invent a block starting {prefix:?}:\n{result}"
                );
            }
        }
    }

    // Review cases A–H: interrupt predicate is format grammar at column 0.

    #[test]
    fn wrap_created_fence_is_not_a_markdown_block() {
        // A. ``` / ~~~
        let tick = wrap_fmt(
            "The options are apples ``` extra words here.",
            23,
            crate::format::Format::Markdown,
        );
        assert_no_col0_block(&tick, &["```"]);
        let tilde = wrap_fmt(
            "The options are apples ~~~ extra words here.",
            23,
            crate::format::Format::Markdown,
        );
        assert_no_col0_block(&tilde, &["~~~"]);
    }

    #[test]
    fn wrap_created_thematic_break_is_not_a_markdown_block() {
        // B. --- / === / *** / ___ / spaced CM 4.1 (`* * *`, `_ _ _`)
        for token in ["---", "===", "***", "___", "* * *", "_ _ _", "- - -"] {
            let input = format!("The options are apples {token} extra words here.");
            let result = wrap_fmt(&input, 23, crate::format::Format::Markdown);
            assert_no_col0_block(&result, &[token]);
        }
    }

    #[test]
    fn wrap_created_link_ref_is_not_a_markdown_block() {
        // C. [ref]:
        let result = wrap_fmt(
            "The options are apples [ref]: https://ex.com extra.",
            23,
            crate::format::Format::Markdown,
        );
        assert_no_col0_block(&result, &["[ref]:", "[ref]: "]);
    }

    #[test]
    fn wrap_created_md_definition_marker_is_not_a_block() {
        // pulldown leftover `:` / `~` definition. Markdown escapes
        // the wrap-created marker (same as `#` / `>`). `~~` is strike.
        for token in [":", "~"] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Markdown,
            );
            assert_no_col0_block(&result, &[token, &format!("{token} ")]);
            let escaped = format!("\\{token} ");
            assert!(
                result.lines().any(|l| l.starts_with(&escaped)),
                "wrap-created {token} must be markdown-escaped:\n{result}"
            );
        }
        let strike = wrap_fmt(
            "The options are apples ~~ extra words here.",
            23,
            crate::format::Format::Markdown,
        );
        assert!(
            !strike
                .lines()
                .any(|l| l.starts_with("~ ") || l.starts_with(": ")),
            "~~ strike must not become a definition:\n{strike}"
        );
    }

    #[test]
    fn wrap_created_md_table_pipe_is_not_a_block() {
        // TABLE_ROW_RE flanking pipes. Wrap-created leftover `| extra |`
        // must not become a table row. Markdown escapes the opener.
        let result = wrap_fmt(
            "The options are apples | extra |",
            23,
            crate::format::Format::Markdown,
        );
        assert_no_col0_block(&result, &["| extra |", "| "]);
        assert!(
            result.lines().any(|l| l.starts_with("\\|")),
            "wrap-created leftover pipe must be markdown-escaped:\n{result}"
        );
    }

    #[test]
    fn wrap_created_html_tag_is_not_a_markdown_block() {
        // D. HTML tags
        let result = wrap_fmt(
            "The options are apples <div> extra words here.",
            23,
            crate::format::Format::Markdown,
        );
        assert_no_col0_block(&result, &["<div>", "<div "]);
    }

    #[test]
    fn wrap_created_gt_without_space_is_not_a_blockquote() {
        // E. >foo
        let result = wrap_fmt(
            "The options are apples >foo extra words here.",
            23,
            crate::format::Format::Markdown,
        );
        assert_no_col0_block(&result, &[">foo", "> foo", ">"]);
        assert!(
            result.lines().any(|l| l.contains("foo")),
            "content must remain:\n{result}"
        );
    }

    #[test]
    fn wrap_created_latex_comment_and_commands_are_not_blocks() {
        // F. LaTeX % and \begin / \section. Leading `\` is not an MD escape.
        let pct = wrap_fmt(
            "The options are apples % extra words here.",
            23,
            crate::format::Format::Latex,
        );
        assert_no_col0_block(&pct, &["% ", "%"]);
        assert!(
            pct.contains("apples %"),
            "percent stays with previous line:\n{pct}"
        );

        let begin = wrap_fmt(
            "The options are apples \\begin{equation} extra words.",
            23,
            crate::format::Format::Latex,
        );
        assert_no_col0_block(&begin, &["\\begin", "\\begin{equation}"]);
        assert!(
            begin.contains("apples \\begin"),
            "\\begin is not an MD escape; skip-cut must keep it:\n{begin}"
        );

        let section = wrap_fmt(
            "The options are apples \\section{Foo} extra words.",
            23,
            crate::format::Format::Latex,
        );
        assert_no_col0_block(&section, &["\\section", "\\section{Foo}"]);
        assert!(
            section.contains("apples \\section"),
            "\\section is not an MD escape:\n{section}"
        );

        let item = wrap_fmt(
            "The options are apples \\item extra words here.",
            23,
            crate::format::Format::Latex,
        );
        assert_no_col0_block(&item, &["\\item", "\\item "]);
        assert!(
            item.contains("apples \\item"),
            "\\item is not an MD escape; skip-cut must keep it:\n{item}"
        );
    }

    #[test]
    fn latex_verb_with_space_is_not_split_by_wrap() {
        // Sentence splitting keeps `\verb|foo bar|` whole. Width wrap
        // still splits on the space inside the delimiter.
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Latex,
            max_width: 16,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "Use \\verb|foo bar| here. Next sentence.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("\\verb|foo bar|"),
            "verb span must stay one token, got:\n{out}"
        );
        assert!(
            !out.contains("\\verb|foo\n") && !out.contains("\\verb|foo\r"),
            "wrap must not break inside the verb, got:\n{out}"
        );
        assert!(
            out.contains("Next sentence."),
            "following sentence must remain, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_latex_section_optional_and_koma_are_not_blocks() {
        // Optional [short] and KOMA \addsec/\addchap/\addpart are sectioning
        // lines. Width 23 would park the command at column 0.
        for token in [
            "\\section[Short]{Long}",
            "\\addsec{Title}",
            "\\addchap{Title}",
            "\\addpart{Title}",
        ] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words."),
                23,
                crate::format::Format::Latex,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "LaTeX skip-cut keeps {token}:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_latex_section_optional_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Latex,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples \\section[Short]{Long} extra words.\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines().any(|l| l.starts_with("\\section")),
            "wrap must not park a column-0 section command:\n{out}"
        );
        assert!(
            out.contains("apples \\section[Short]{Long}"),
            "skip-cut must keep the section command:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_rst_directive_is_not_a_block() {
        // G. RST ..
        let result = wrap_fmt(
            "The options are apples .. extra words here.",
            23,
            crate::format::Format::Rst,
        );
        assert_no_col0_block(&result, &[".. ", ".."]);
        assert!(
            result.contains("apples .."),
            "RST skip-cut keeps the directive marker:\n{result}"
        );
    }

    #[test]
    fn wrap_created_rst_section_adornment_is_not_a_block() {
        // Docutils Body.line. "The options are apples" is 22 chars; width
        // 23 would park a solid adornment at column 0 without skip-cut.
        for token in ["====", "----", "****", "....", ".....", ":::::"] {
            let result = wrap_fmt(
                &format!("The options are apples {token}"),
                23,
                crate::format::Format::Rst,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "RST skip-cut keeps the {token} adornment:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_rst_section_adornment_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples ====\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines().any(|l| l == "===="),
            "wrap must not park a column-0 section adornment:\n{out}"
        );
        assert!(
            out.contains("apples ===="),
            "skip-cut must keep ==== with the previous line:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_rst_simple_table_border_is_not_a_block() {
        // snapper-2knx: Docutils isolate_simple_table. Interior spaces
        // mean is_underline is false, so skip-cut must name the border.
        let result = wrap_fmt(
            "The options are apples ===== =====",
            23,
            crate::format::Format::Rst,
        );
        assert_no_col0_block(&result, &["===== =====", "====="]);
        assert!(
            result.contains("apples ===== ====="),
            "RST skip-cut keeps the simple-table border:\n{result}"
        );
    }

    #[test]
    fn wrap_created_rst_simple_table_border_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples ===== =====\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines()
                .any(|l| l.trim() == "===== =====" || l.trim() == "====="),
            "wrap must not park a column-0 simple-table border:\n{out}"
        );
        assert!(
            out.contains("apples ===== ====="),
            "skip-cut must keep ===== ===== with the previous line:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_rst_grid_table_top_is_not_a_block() {
        // Docutils Body.grid_table_top. Width 23 would park +---+ at column 0.
        for token in ["+---+", "+---+---+"] {
            let result = wrap_fmt(
                &format!("The options are apples {token}"),
                23,
                crate::format::Format::Rst,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "RST skip-cut keeps the {token} grid top:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_rst_grid_table_top_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples +---+\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines().any(|l| l.trim() == "+---+"),
            "wrap must not park a column-0 grid-table top:\n{out}"
        );
        assert!(
            out.contains("apples +---+"),
            "skip-cut must keep +---+ with the previous line:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_rst_jinja_statement_is_not_a_block() {
        for token in ["{%endfor%}", "{%-endfor-%}", "{%+endfor+%}"] {
            let result = wrap_fmt(
                &format!("The options are apples {token}"),
                23,
                crate::format::Format::Rst,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "RST skip-cut keeps the {token} jinja statement:\n{result}"
            );
        }
        let spaced = wrap_fmt(
            r#"The options are apples {% set x = 1 %}"#,
            23,
            crate::format::Format::Rst,
        );
        assert_no_col0_block(&spaced, &["{% set x = 1 %}", "{%"]);
        assert!(
            spaced.contains("{%"),
            "jinja opener stays with the previous line:\n{spaced}"
        );
    }

    #[test]
    fn wrap_created_rst_anonymous_target_is_not_a_block() {
        let result = wrap_fmt(
            "The options are apples __ https://x.test",
            23,
            crate::format::Format::Rst,
        );
        assert_no_col0_block(&result, &["__ https://x.test", "__"]);
        assert!(
            result.contains("apples __"),
            "anonymous target marker stays with the previous line:\n{result}"
        );
    }

    #[test]
    fn wrap_created_rst_plus_fragment_is_not_a_block() {
        // Leftover `+` that is not `grid_table_top` (`+---+`). Width 23
        // would park `+===+` at column 0 and freeze the rest of the line.
        for token in ["+===+", "+===+===+", "+foo"] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words."),
                23,
                crate::format::Format::Rst,
            );
            assert_no_col0_block(&result, &[token, "+"]);
            assert!(
                result.contains(&format!("apples {token}")),
                "RST skip-cut keeps the {token} plus fragment:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_rst_plus_fragment_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples +===+ extra words.\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines().any(|l| l.starts_with('+')),
            "wrap must not park a column-0 plus fragment:\n{out}"
        );
        assert!(
            out.contains("apples +===+"),
            "skip-cut must keep +===+ with the previous line:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_org_table_pipe_is_not_a_block() {
        // H. Org |
        let result = wrap_fmt(
            "The options are apples | extra words here.",
            23,
            crate::format::Format::Org,
        );
        assert_no_col0_block(&result, &["| ", "|"]);
        assert!(
            result.contains("apples |"),
            "Org skip-cut keeps the pipe:\n{result}"
        );
    }

    #[test]
    fn wrap_created_org_table_rule_is_not_a_block() {
        let result = wrap_fmt(
            "The options are apples +-----+",
            23,
            crate::format::Format::Org,
        );
        assert_no_col0_block(&result, &["+-----+"]);
        assert!(
            result.contains("apples +-----+"),
            "Org skip-cut keeps the table-rule token:\n{result}"
        );
    }

    #[test]
    fn wrap_created_org_planning_or_clock_is_not_a_block() {
        for token in [
            "DEADLINE:",
            "SCHEDULED:",
            "CLOSED:",
            "CLOCK:",
            "deadline:",
            "scheduled:",
            "closed:",
            "clock:",
            "Deadline:",
            "Clock:",
        ] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Org,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "{token} stays with the previous line:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_org_diary_sexp_is_not_a_block() {
        let result = wrap_fmt(
            "The options are apples %%(or extra words here.",
            23,
            crate::format::Format::Org,
        );
        assert_no_col0_block(&result, &["%%(", "%%(or"]);
        assert!(
            result.contains("apples %%("),
            "%%( stays with the previous line:\n{result}"
        );
    }

    #[test]
    fn wrap_created_org_plain_link_prefixes_are_not_blocks() {
        // snapper-hctf: org_opens_block skip-cut only file:/http(s).
        // Remaining org-element plain-link prefixes must stay off column 0.
        for token in [
            "shell:ls",
            "elisp:(+)",
            "mailto:dev@x.com",
            "doi:10.1000/foo",
            "id:abc-123",
            "file+emacs:/tmp/x",
            "attachment:plot.png",
            "man:org",
            "docview:/tmp/a.pdf",
            "shortdoc:org",
            "bibtex:file.bib",
            "eshell:ls",
            "w3m:index.html",
        ] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Org,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "{token} stays with the previous line:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_org_drawer_name_leftover_is_not_a_block() {
        // snapper-8jgg: leftover after :NAME: is not a drawer line, so
        // skip-cut must prefix-match the first token (same as DEADLINE:).
        for token in [":PROPERTIES:", ":LOGBOOK:", ":END:"] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Org,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "{token} stays with the previous line:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_md_short_setext_is_escaped() {
        // CommonMark setext underlines are one or more = or -. A run of
        // length 1 or 2 is not a thematic break, and it still promotes
        // the previous line when it is the whole next line.
        for token in ["=", "==", "--"] {
            let result = wrap_fmt(
                &format!("The options are apples {token}"),
                23,
                crate::format::Format::Markdown,
            );
            assert!(
                !result.lines().any(|l| l.trim() == token),
                "wrap must not leave a column-0 setext underline {token:?}:\n{result}"
            );
            let escaped = format!("\\{token}");
            assert!(
                result.lines().any(|l| l.trim() == escaped),
                "short setext {token:?} must be markdown-escaped:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_md_short_setext_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Markdown,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples ==\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines().any(|l| l.trim() == "=="),
            "wrap must not emit a setext underline:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_md_empty_list_marker_is_not_a_block() {
        for token in ["-", "*", "+"] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Markdown,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}"))
                    || result
                        .lines()
                        .any(|l| l.trim_start().starts_with('\\') && l.contains(token)),
                "{token} must not open a column-0 list/setext:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_org_long_ordered_marker_is_not_a_block() {
        // Org ordered markers have no digit cap. Width 23 would park
        // 1234567890. at column 0 and the next parse reads an item.
        let result = wrap_fmt(
            "The options are apples 1234567890. extra words here.",
            23,
            crate::format::Format::Org,
        );
        assert_no_col0_block(&result, &["1234567890.", "1234567890"]);
        assert!(
            result.contains("apples 1234567890."),
            "Org skip-cut keeps the long marker:\n{result}"
        );
    }

    #[test]
    fn wrap_created_org_long_ordered_marker_is_identity_under_format() {
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Org,
            max_width: 23,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "The options are apples 1234567890. extra words here.\n\nAfter. Next.\n";
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            !out.lines().any(|l| l.starts_with("1234567890.")),
            "wrap must not park a column-0 ordered marker:\n{out}"
        );
        assert!(
            out.contains("apples 1234567890."),
            "skip-cut must keep the marker:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn wrap_created_org_empty_list_marker_is_not_a_block() {
        for token in ["-", "+", "1.", "1)"] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Org,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "{token} stays with the previous line:\n{result}"
            );
        }
    }

    #[test]
    fn wrap_created_rst_empty_bullet_is_not_a_block() {
        for token in ["-", "*", "•", "‣", "⁃"] {
            let result = wrap_fmt(
                &format!("The options are apples {token} extra words here."),
                23,
                crate::format::Format::Rst,
            );
            assert_no_col0_block(&result, &[token]);
            assert!(
                result.contains(&format!("apples {token}")),
                "{token} stays with the previous line:\n{result}"
            );
        }
    }

    #[test]
    fn skip_cut_loops_until_next_line_is_not_a_block() {
        // Org: break_at += 1 only eats `-`, then `* oranges` is a headline.
        let result = wrap_fmt(
            "The options are apples - * oranges extra.",
            23,
            crate::format::Format::Org,
        );
        assert_no_col0_block(&result, &["- ", "* ", "*"]);
        assert!(
            result.contains("apples - *"),
            "both markers stay on the previous line:\n{result}"
        );
    }

    #[test]
    fn wrap_does_not_hyphenate_well_known_or_hyphenated_urls() {
        let known = wrap_sentence(
            "This is a well-known example in a sentence long enough to wrap here.",
            20,
            false,
        );
        assert!(
            known.lines().any(|l| l.contains("well-known")),
            "must not hyphen-split well-known:\n{known}"
        );
        let url = "https://example.com/well-known-path-name";
        let wrapped = wrap_sentence(
            &format!("See {url} extra words to force a wrap here."),
            24,
            false,
        );
        assert_atomic_token(&wrapped, url);
        assert!(!wrapped.contains('\u{00a0}'));
    }

    #[test]
    fn wrap_created_list_lines_hang_and_interrupt_after_indent() {
        // Prefix width on line 0; indent on wrap-created lines; col-0 escape
        // is fallback. A dash inside the item must not become a new list.
        let result = crate::format_text(
            "- The options are apples - oranges extra words.",
            &crate::FormatConfig {
                format: crate::format::Format::Markdown,
                max_width: 25,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            result.starts_with("- The options"),
            "list first line stays a list:\n{result}"
        );
        let mut lines = result.lines();
        let first = lines.next().expect("first line");
        assert!(first.starts_with("- "), "{first:?}");
        for line in result.lines().skip(1) {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let looks_like_list = trimmed.starts_with("- ")
                || trimmed.starts_with("* ")
                || trimmed.starts_with("+ ")
                || (trimmed.len() >= 3
                    && trimmed.as_bytes()[0].is_ascii_digit()
                    && (trimmed.contains(". ") || trimmed.contains(") ")));
            assert!(
                !(indent <= 3 && looks_like_list),
                "wrap-created line must not parse as a list:\n{result}"
            );
            if line.contains("oranges") {
                assert!(
                    line.starts_with(' ') || line.starts_with('\\'),
                    "hang or escape, not column-0 dash:\n{result}"
                );
            }
        }
    }

    /// The block question before the bounded probe: join every word, then
    /// classify that line. An alphabetic enumerator (`a.`, `iv.`) stops
    /// after the next word, and a letter or digit stops at the first word.
    fn legacy_joined_opens_block(words: &[&str], format: Format) -> bool {
        if format == Format::Plaintext || words.is_empty() {
            return false;
        }
        let first = words[0];
        let opened = line_opens_block(format, first);
        if words.len() == 1 {
            return opened;
        }
        if follower_can_arm_enumerator(first) {
            let probe = format!("{first} {}", words[1]);
            return line_opens_block(format, &probe);
        }
        if !later_words_can_change_block(first) {
            return opened;
        }
        let candidate = words.join(" ");
        line_opens_block(format, &candidate)
    }

    fn legacy_skip(words: &[&str], start: usize, mut break_at: usize, format: Format) -> usize {
        while break_at < words.len() && break_at > start {
            if !legacy_joined_opens_block(&words[break_at..], format) {
                break;
            }
            if format == Format::Markdown && !escape_would_corrupt_inline(words[break_at]) {
                break;
            }
            break_at += 1;
        }
        break_at
    }

    fn legacy_emit(
        words: &[&str],
        start: usize,
        break_at: usize,
        indent: &str,
        may_escape: bool,
        format: Format,
    ) -> String {
        let mut line = indent.to_string();
        let rest = words[start..break_at].join(" ");
        for (i, word) in words[start..break_at].iter().enumerate() {
            if i > 0 {
                line.push(' ');
            }
            if i == 0 && may_escape && format == Format::Markdown && line_opens_block(format, &rest)
            {
                line.push_str(&escape_md_first_word(word));
            } else {
                line.push_str(word);
            }
        }
        line
    }

    fn legacy_keep_bracket(words: &[&str], start: usize, break_at: usize, format: Format) -> usize {
        if format != Format::Org || break_at >= words.len() || break_at <= start {
            return break_at;
        }
        let candidate = words[start..break_at].join(" ");
        if !crate::parser::org::org_standalone_bracket_link(&candidate) {
            return break_at;
        }
        legacy_skip(words, start, break_at + 1, format)
    }

    fn legacy_keep_line_break(
        words: &[&str],
        start: usize,
        break_at: usize,
        format: Format,
    ) -> usize {
        if format != Format::Org || break_at >= words.len() || break_at <= start {
            return break_at;
        }
        let candidate = words[start..break_at].join(" ");
        if crate::parser::org::org_line_break_at(&candidate).is_none() {
            return break_at;
        }
        legacy_skip(words, start, break_at + 1, format)
    }

    fn legacy_keep_rule(words: &[&str], start: usize, break_at: usize, format: Format) -> usize {
        if format != Format::Org || break_at >= words.len() || break_at <= start {
            return break_at;
        }
        if break_at + 1 == words.len() && org_horizontal_rule(words[break_at]) {
            return words.len();
        }
        let candidate = words[start..break_at].join(" ");
        if !org_horizontal_rule(&candidate) {
            return break_at;
        }
        legacy_skip(words, start, break_at + 1, format)
    }

    fn legacy_keep_literal(words: &[&str], start: usize, break_at: usize, format: Format) -> usize {
        if format != Format::Rst || break_at >= words.len() || break_at <= start {
            return break_at;
        }
        let candidate = words[start..break_at].join(" ");
        if !candidate.trim_end().ends_with("::") {
            return break_at;
        }
        legacy_skip(words, start, break_at + 1, format)
    }

    fn legacy_cut(
        text: &str,
        words: &[&str],
        start: usize,
        break_at: usize,
        format: Format,
    ) -> usize {
        let end = break_at.min(words.len());
        if start + 1 >= end {
            return break_at;
        }
        // Words come out of the splitter in order. The next copy of a
        // word's text is that word: the gap in front of it is break
        // spaces, which cannot contain the word.
        let mut cursor = 0usize;
        let mut spans = Vec::with_capacity(end);
        for word in words.iter().take(end) {
            let Some(rel) = text[cursor..].find(word) else {
                return break_at;
            };
            let from = cursor + rel;
            spans.push((from, from + word.len()));
            cursor = from + word.len();
        }
        for at in (start + 1)..end {
            let gap = &text[spans[at - 1].1..spans[at].0];
            if !gap.contains('\n') {
                continue;
            }
            let next = words[at];
            let left = words[start..at].join(" ");
            let definition = format == Format::Markdown && next.starts_with(':');
            if definition || crate::line_start::space_join_opens_block(format, &left, next) {
                return at;
            }
        }
        break_at
    }

    fn legacy_break_at_clause(text: &str, format: Format, layout: WrapLayout<'_>) -> Vec<String> {
        let flat = newlines_as_spaces(text, format);
        let text = flat.as_deref().unwrap_or(text);
        let words = split_atomic_words(text, format);
        if words.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let mut start = 0;
        while start < words.len() {
            let first = start == 0;
            let indent = if first {
                layout.first_indent
            } else {
                layout.subsequent_indent
            };
            let may_escape =
                format == Format::Markdown && !(first && layout.first_indent.is_empty());
            let last_breakable = words.len().saturating_sub(1);
            let mut break_at = words[start..last_breakable]
                .iter()
                .position(|w| ends_with_clause_punct(w))
                .map_or(words.len(), |i| start + i + 1);
            break_at = legacy_skip(&words, start, break_at, format);
            break_at =
                skip_md_same_line_ol_opener_cut(&words, start, break_at, format, first, &layout);
            break_at = legacy_keep_bracket(&words, start, break_at, format);
            break_at = legacy_keep_line_break(&words, start, break_at, format);
            break_at = legacy_keep_rule(&words, start, break_at, format);
            break_at = legacy_keep_literal(&words, start, break_at, format);
            break_at = legacy_cut(text, &words, start, break_at, format);
            lines.push(legacy_emit(
                &words, start, break_at, indent, may_escape, format,
            ));
            start = break_at;
        }
        lines
    }

    fn legacy_wrap_atomic(
        text: &str,
        max_width: usize,
        prefer_clause: bool,
        format: Format,
        layout: WrapLayout<'_>,
    ) -> Vec<String> {
        let flat = newlines_as_spaces(text, format);
        let text = flat.as_deref().unwrap_or(text);
        let words = split_atomic_words(text, format);
        if words.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let mut start = 0;
        while start < words.len() {
            let first = start == 0;
            let indent = if first {
                layout.first_indent
            } else {
                layout.subsequent_indent
            };
            let prefix_width = if first {
                layout.initial_column + layout.first_indent.chars().count()
            } else {
                layout.subsequent_indent.chars().count()
            };
            let may_escape =
                format == Format::Markdown && !(first && layout.first_indent.is_empty());
            let mut end = start;
            let mut line_len = prefix_width;
            while end < words.len() {
                let displayed = if may_escape && end == start {
                    let rest = words[end..].join(" ");
                    if line_opens_block(format, &rest) {
                        escape_md_first_word(words[end])
                    } else {
                        words[end].to_string()
                    }
                } else {
                    words[end].to_string()
                };
                let wlen = displayed.chars().count();
                let next_len = if end == start {
                    line_len + wlen
                } else {
                    line_len + 1 + wlen
                };
                if next_len > max_width && end > start {
                    break;
                }
                line_len = next_len;
                end += 1;
                if end == start + 1 && line_len > max_width {
                    break;
                }
            }
            let mut break_at = end;
            if prefer_clause && end < words.len() {
                for j in (start..end).rev() {
                    if ends_with_clause_punct(words[j]) {
                        break_at = j + 1;
                        break;
                    }
                }
            }
            break_at = legacy_skip(&words, start, break_at, format);
            break_at =
                skip_md_same_line_ol_opener_cut(&words, start, break_at, format, first, &layout);
            break_at = legacy_keep_bracket(&words, start, break_at, format);
            break_at = legacy_keep_line_break(&words, start, break_at, format);
            break_at = legacy_keep_rule(&words, start, break_at, format);
            break_at = legacy_keep_literal(&words, start, break_at, format);
            break_at = legacy_cut(text, &words, start, break_at, format);
            lines.push(legacy_emit(
                &words, start, break_at, indent, may_escape, format,
            ));
            start = break_at;
        }
        lines
    }

    fn legacy_wrap_prose(
        sentence: &str,
        max_width: usize,
        clause_breaks: bool,
        format: Format,
        layout: WrapLayout<'_>,
    ) -> String {
        if max_width == 0 {
            if !clause_breaks {
                return sentence.to_string();
            }
            return legacy_break_at_clause(sentence, format, layout).join("\n");
        }
        legacy_wrap_atomic(sentence, max_width, clause_breaks, format, layout).join("\n")
    }

    fn mix(state: &mut u64) -> u64 {
        *state ^= *state << 7;
        *state ^= *state >> 9;
        *state ^= *state << 8;
        *state
    }

    fn vocab() -> &'static [&'static str] {
        &[
            "-",
            "*",
            "+",
            "#",
            "1.",
            "1)",
            "a.",
            "|",
            ">",
            "::",
            ":",
            "=",
            "===",
            "---",
            "<",
            "[x]:",
            "%",
            "café",
            "你好",
            "`code`",
            "[text](http://example.com)",
            "[[link]]",
            "<https://example.com>",
            "Hello",
            "word,",
            "there;",
            "end:",
            "iv.",
            "(a)",
            "__",
            "_",
            "**",
            "___",
            "[",
            "[^n]:",
            "$$",
            "\\item",
            "\\section",
            "\\begin",
            "\\end",
            "{itemize}",
            "{document}",
            "\\begin{itemize}",
            "-----",
            "+---+",
            "====",
            "----",
            "NOTE:",
            "/ Term:",
            "#let",
            "$",
            "{%",
            "%}",
            ":Author:",
            ":name",
            "@@html:hi@@",
            "[[https://example.com][a label]]",
            "1.0",
            "========",
            "wide-word-wide-word-wide-word-wide-word-wide-word-wide-word",
        ]
    }

    fn formats() -> [Format; 7] {
        [
            Format::Plaintext,
            Format::Org,
            Format::Markdown,
            Format::Latex,
            Format::Rst,
            Format::Typst,
            Format::AsciiDoc,
        ]
    }

    fn layout_for(i: usize) -> WrapLayout<'static> {
        match i % 4 {
            1 => WrapLayout {
                initial_column: 2,
                first_indent: "",
                subsequent_indent: "  ",
            },
            2 => WrapLayout {
                initial_column: 0,
                first_indent: "> ",
                subsequent_indent: "> ",
            },
            3 => WrapLayout {
                initial_column: 0,
                first_indent: "",
                subsequent_indent: "    ",
            },
            _ => WrapLayout::default(),
        }
    }

    fn paragraph_from(words: &[&str], gaps: u64) -> String {
        let mut text = String::new();
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                text.push(if (gaps >> (i % 8)) & 1 == 1 {
                    '\n'
                } else {
                    ' '
                });
            }
            text.push_str(word);
        }
        text
    }

    #[test]
    fn bounded_probe_matches_the_joined_line() {
        let vocab = vocab();
        let formats = formats();
        let mut state = 0x51e0_u64;
        let mut checked = 0usize;
        for n in 1..=12 {
            for _ in 0..400 {
                let mut words = Vec::with_capacity(n);
                for _ in 0..n {
                    let pick = mix(&mut state) as usize % vocab.len();
                    words.push(vocab[pick]);
                }
                let format = formats[mix(&mut state) as usize % formats.len()];
                let tail = Tail::new(&words, format);
                for i in 0..words.len() {
                    let suffix = &words[i..];
                    assert_eq!(
                        tail.opens_block(i),
                        legacy_joined_opens_block(suffix, format),
                        "{format:?} {}",
                        suffix.join(" ")
                    );
                    checked += 1;
                }
            }
        }
        for (word, count) in [
            ("_", 40),
            ("__", 30),
            ("**", 30),
            ("=", 30),
            ("-", 40),
            ("[", 20),
        ] {
            let words: Vec<&str> = std::iter::repeat_n(word, count).collect();
            for format in formats {
                let tail = Tail::new(&words, format);
                for i in 0..words.len() {
                    let suffix = &words[i..];
                    assert_eq!(
                        tail.opens_block(i),
                        legacy_joined_opens_block(suffix, format),
                        "{format:?} {word} from {i}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked >= 20_000, "{checked}");
    }

    #[test]
    fn wrap_matches_the_old_word_join_on_generated_paragraphs() {
        let vocab = vocab();
        let formats = formats();
        let mut state = 0xc0ffee_u64;
        for i in 0..100_000 {
            let n = 1 + (i % 24);
            let mut words = Vec::with_capacity(n);
            for _ in 0..n {
                words.push(vocab[mix(&mut state) as usize % vocab.len()]);
            }
            let text = paragraph_from(&words, mix(&mut state));
            let format = formats[i % formats.len()];
            let width = (i % 100) + 1;
            let clause = i % 2 == 0;
            let old = legacy_wrap_prose(&text, width, clause, format, layout_for(i));
            let new = wrap_prose(&text, width, clause, format, layout_for(i));
            assert_eq!(
                new, old,
                "format {format:?} width {width} clause {clause}\n{text:?}"
            );
        }
        let words = vec!["word"; 30];
        let text = words.join(" ");
        for format in formats {
            for clause in [false, true] {
                let old = legacy_wrap_prose(&text, 0, clause, format, WrapLayout::default());
                let new = wrap_prose(&text, 0, clause, format, WrapLayout::default());
                assert_eq!(new, old, "no width {format:?} clause {clause}");
            }
        }
    }

    fn counted_wrap(text: &str, width: usize, clause: bool, format: Format) -> (String, u64) {
        take_block_chars();
        let wrapped = wrap_prose(text, width, clause, format, WrapLayout::default());
        (wrapped, take_block_chars())
    }

    #[test]
    fn block_questions_grow_with_the_paragraph() {
        // 80_000 / 20_000 is 4. A quadratic join is about 16 times the work.
        // The margin under 8 separates the two without reading the clock.
        let cases = [
            ("1. ", Format::Markdown),
            ("- ", Format::Org),
            ("- ", Format::Markdown),
            ("* ", Format::Org),
            ("- ", Format::AsciiDoc),
            ("- ", Format::Rst),
            ("- ", Format::Typst),
        ];
        for (word, format) in cases {
            let small_text = word.repeat(20_000);
            let large_text = word.repeat(80_000);
            let (small_out, small) = counted_wrap(&small_text, 80, true, format);
            let (large_out, large) = counted_wrap(&large_text, 80, true, format);
            assert!(
                small > 0 && large > small && large < small.saturating_mul(8),
                "{word:?} {format:?} looked {small} then {large}"
            );
            assert!(
                small < 20_000 * 32,
                "{word:?} {format:?} small read {small}"
            );
            assert!(!small_out.is_empty() && !large_out.is_empty());
        }
        for format in [Format::Org, Format::Rst] {
            let small_text = "word ".repeat(20_000);
            let large_text = "word ".repeat(80_000);
            let (_, small) = counted_wrap(&small_text, 0, true, format);
            let (_, large) = counted_wrap(&large_text, 0, true, format);
            assert!(
                small <= 64 && large <= 64,
                "a line without a width reread the paragraph ({format:?} {small} {large})"
            );
        }
    }
}
