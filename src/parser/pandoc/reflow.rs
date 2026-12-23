//! Reflow Para/Plain in a pandoc AST. Other node kinds stay structure.
//!
//! Sentence (and optional wrap) breaks become `SoftBreak` inlines. The
//! writer (`--wrap=preserve`) turns those into source line breaks. Math,
//! inline Code, raw markup, Link, and Image are masked so their periods
//! cannot end a sentence.

use pandoc_ast::{Block, Inline, Pandoc};

use super::ast::{format_math, is_math_only_para};
use crate::reflow::{ReflowConfig, wrap_sentence_plain};
use crate::sentence::SentenceSplitter;

/// Insert sentence/wrap SoftBreaks into every prose Para/Plain.
///
/// `Header`, `CodeBlock`, `Table`, and `LineBlock` are left untouched.
/// Lists, quotes, definition bodies, Div, and Figure keep their node
/// kind; nested Para/Plain still get sentence breaks.
pub fn reflow_pandoc(doc: &mut Pandoc, splitter: &dyn SentenceSplitter, config: &ReflowConfig) {
    reflow_blocks(&mut doc.blocks, splitter, config, false);
}

fn reflow_blocks(
    blocks: &mut [Block],
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
    in_table: bool,
) {
    for block in blocks {
        match block {
            Block::Para(inlines) | Block::Plain(inlines) => {
                if in_table || is_math_only_para(inlines) {
                    continue;
                }
                *inlines = reflow_inlines(std::mem::take(inlines), splitter, config);
            }
            Block::Header(..) | Block::CodeBlock(..) | Block::RawBlock(..) | Block::Null => {}
            Block::LineBlock(_) | Block::HorizontalRule => {}
            Block::BlockQuote(inner) | Block::Div(_, inner) | Block::Figure(_, _, inner) => {
                reflow_blocks(inner, splitter, config, in_table);
            }
            Block::BulletList(items) | Block::OrderedList(_, items) => {
                for item in items {
                    reflow_blocks(item, splitter, config, in_table);
                }
            }
            Block::DefinitionList(defs) => {
                for (_term, definitions) in defs {
                    for def in definitions {
                        reflow_blocks(def, splitter, config, in_table);
                    }
                }
            }
            Block::Table(_attr, _caption, _cols, head, bodies, foot) => {
                let (_hattr, head_rows) = head;
                for row in head_rows {
                    reflow_table_row(row, splitter, config);
                }
                for body in bodies {
                    let (_battr, _rhc, intermediate, body_rows) = body;
                    for row in intermediate {
                        reflow_table_row(row, splitter, config);
                    }
                    for row in body_rows {
                        reflow_table_row(row, splitter, config);
                    }
                }
                let (_fattr, foot_rows) = foot;
                for row in foot_rows {
                    reflow_table_row(row, splitter, config);
                }
            }
        }
    }
}

fn reflow_table_row(
    _row: &mut pandoc_ast::Row,
    _splitter: &dyn SentenceSplitter,
    _config: &ReflowConfig,
) {
    // Table stays structure: cell Paras are not sentence-split.
}

fn reflow_inlines(
    inlines: Vec<Inline>,
    splitter: &dyn SentenceSplitter,
    config: &ReflowConfig,
) -> Vec<Inline> {
    if inlines.is_empty() {
        return inlines;
    }
    let masked = mask_protected(&inlines);
    if masked.chars().all(|c| c.is_whitespace()) {
        return inlines;
    }
    let breaks = break_offsets(&masked, splitter, config);
    if breaks.is_empty() {
        return inlines;
    }
    let mut out = Vec::with_capacity(inlines.len() + breaks.len());
    let mut pos = 0usize;
    let mut bi = 0usize;
    insert_breaks(inlines, &mut pos, &breaks, &mut bi, &mut out);
    while bi < breaks.len() && breaks[bi] == pos {
        push_soft_break(&mut out);
        bi += 1;
    }
    out
}

/// Flatten like [`inlines_to_string`], but Math, Code and raw markup become
/// `X` of the same width so periods inside them cannot end a sentence.
fn mask_protected(inlines: &[Inline]) -> String {
    let mut out = String::new();
    mask_into(inlines, &mut out);
    out
}

fn mask_into(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Str(s) => out.push_str(s),
            Inline::Space | Inline::SoftBreak => out.push(' '),
            Inline::LineBreak => out.push('\n'),
            Inline::Code(_, code) => {
                let n = 2 + code.len();
                out.extend(std::iter::repeat_n('X', n));
            }
            Inline::Math(ty, body) => {
                let n = format_math(ty, body).len();
                out.extend(std::iter::repeat_n('X', n));
            }
            Inline::Emph(c)
            | Inline::Strong(c)
            | Inline::Underline(c)
            | Inline::Strikeout(c)
            | Inline::Superscript(c)
            | Inline::Subscript(c)
            | Inline::SmallCaps(c)
            | Inline::Quoted(_, c)
            | Inline::Span(_, c)
            | Inline::Cite(_, c) => mask_into(c, out),
            Inline::Link(_, c, _) | Inline::Image(_, c, _) => {
                let n = inlines_width(c);
                out.extend(std::iter::repeat_n('X', n));
            }
            Inline::RawInline(_, raw) => {
                out.extend(std::iter::repeat_n('X', raw.len()));
            }
            Inline::Note(_) => {}
        }
    }
}

/// Width of inlines in the masked string. Link and Image contribute the
/// width of their children and nothing for the URL, matching [`mask_into`].
fn inlines_width(inlines: &[Inline]) -> usize {
    inlines.iter().map(inline_width).sum()
}

fn inline_width(inline: &Inline) -> usize {
    match inline {
        Inline::Str(s) => s.len(),
        Inline::Space | Inline::SoftBreak | Inline::LineBreak => 1,
        Inline::Code(_, code) => 2 + code.len(),
        Inline::Math(ty, body) => format_math(ty, body).len(),
        Inline::Emph(c)
        | Inline::Strong(c)
        | Inline::Underline(c)
        | Inline::Strikeout(c)
        | Inline::Superscript(c)
        | Inline::Subscript(c)
        | Inline::SmallCaps(c)
        | Inline::Quoted(_, c)
        | Inline::Span(_, c)
        | Inline::Cite(_, c)
        | Inline::Link(_, c, _)
        | Inline::Image(_, c, _) => inlines_width(c),
        Inline::RawInline(_, raw) => raw.len(),
        Inline::Note(_) => 0,
    }
}

fn break_offsets(text: &str, splitter: &dyn SentenceSplitter, config: &ReflowConfig) -> Vec<usize> {
    let sentences = splitter.split(text);
    if sentences.len() < 2 && config.max_width == 0 && !config.clause_breaks {
        return Vec::new();
    }
    let mut breaks = Vec::new();
    let mut cur = 0usize;
    let nsent = sentences.len();
    for (i, sent) in sentences.iter().enumerate() {
        let needle = sent.trim();
        if needle.is_empty() {
            continue;
        }
        let Some(rel) = text.get(cur..).and_then(|rest| rest.find(needle)) else {
            continue;
        };
        let start = cur + rel;
        let end = start + needle.len();
        if config.max_width > 0 || config.clause_breaks {
            let wrapped = wrap_sentence_plain(
                needle,
                config.max_width,
                config.clause_breaks,
                config.format,
            );
            let mut off = start;
            for part in wrapped.split('\n') {
                // The wrap can add an escape that the source does not have.
                // The rest of the sentence cannot be placed then.
                let Some(len) = words_end(&text[off..end], part) else {
                    break;
                };
                off += len;
                if off > start && off < end {
                    breaks.push(off);
                }
            }
        }
        if i + 1 < nsent {
            breaks.push(end);
        }
        cur = end;
    }
    breaks.sort_unstable();
    breaks.dedup();
    breaks
}

/// End of the words of `part` at the start of `text`. The blanks between them
/// may differ. `None` when `text` starts with other words.
fn words_end(text: &str, part: &str) -> Option<usize> {
    let mut at = 0;
    for word in part.split_whitespace() {
        let rest = text[at..].trim_start();
        at = text.len() - rest.strip_prefix(word)?.len();
    }
    Some(at)
}

fn insert_breaks(
    inlines: Vec<Inline>,
    pos: &mut usize,
    breaks: &[usize],
    bi: &mut usize,
    out: &mut Vec<Inline>,
) {
    for inline in inlines {
        flush_breaks_at(*pos, breaks, bi, out);
        match inline {
            Inline::Str(s) => emit_str(s, pos, breaks, bi, out),
            Inline::Space | Inline::SoftBreak => {
                *pos += 1;
                if *bi < breaks.len() && breaks[*bi] == *pos {
                    push_soft_break(out);
                    *bi += 1;
                } else if !matches!(out.last(), Some(Inline::SoftBreak)) {
                    out.push(Inline::Space);
                }
            }
            Inline::LineBreak => {
                *pos += 1;
                out.push(Inline::LineBreak);
            }
            Inline::Code(attr, code) => {
                let n = 2 + code.len();
                emit_protected(Inline::Code(attr, code), n, pos, breaks, bi, out);
            }
            Inline::Math(ty, body) => {
                let n = format_math(&ty, &body).len();
                emit_protected(Inline::Math(ty, body), n, pos, breaks, bi, out);
            }
            Inline::Emph(c) => emit_container(c, pos, breaks, bi, out, Inline::Emph),
            Inline::Strong(c) => emit_container(c, pos, breaks, bi, out, Inline::Strong),
            Inline::Underline(c) => emit_container(c, pos, breaks, bi, out, Inline::Underline),
            Inline::Strikeout(c) => emit_container(c, pos, breaks, bi, out, Inline::Strikeout),
            Inline::Superscript(c) => emit_container(c, pos, breaks, bi, out, Inline::Superscript),
            Inline::Subscript(c) => emit_container(c, pos, breaks, bi, out, Inline::Subscript),
            Inline::SmallCaps(c) => emit_container(c, pos, breaks, bi, out, Inline::SmallCaps),
            Inline::Quoted(q, c) => {
                let mut inner = Vec::new();
                insert_breaks(c, pos, breaks, bi, &mut inner);
                out.push(Inline::Quoted(q, inner));
            }
            Inline::Span(attr, c) => {
                let mut inner = Vec::new();
                insert_breaks(c, pos, breaks, bi, &mut inner);
                out.push(Inline::Span(attr, inner));
            }
            Inline::Cite(cite, c) => {
                let mut inner = Vec::new();
                insert_breaks(c, pos, breaks, bi, &mut inner);
                out.push(Inline::Cite(cite, inner));
            }
            Inline::Link(attr, c, target) => {
                let n = inlines_width(&c);
                emit_protected(Inline::Link(attr, c, target), n, pos, breaks, bi, out);
            }
            Inline::Image(attr, c, target) => {
                let n = inlines_width(&c);
                emit_protected(Inline::Image(attr, c, target), n, pos, breaks, bi, out);
            }
            Inline::RawInline(fmt, raw) => {
                let n = raw.len();
                emit_protected(Inline::RawInline(fmt, raw), n, pos, breaks, bi, out);
            }
            Inline::Note(note) => out.push(Inline::Note(note)),
        }
    }
}

fn emit_container<F>(
    children: Vec<Inline>,
    pos: &mut usize,
    breaks: &[usize],
    bi: &mut usize,
    out: &mut Vec<Inline>,
    wrap: F,
) where
    F: FnOnce(Vec<Inline>) -> Inline,
{
    let mut inner = Vec::new();
    insert_breaks(children, pos, breaks, bi, &mut inner);
    out.push(wrap(inner));
}

fn emit_protected(
    inline: Inline,
    width: usize,
    pos: &mut usize,
    breaks: &[usize],
    bi: &mut usize,
    out: &mut Vec<Inline>,
) {
    let start = *pos;
    let end = start + width;
    while *bi < breaks.len() && breaks[*bi] > start && breaks[*bi] < end {
        *bi += 1;
    }
    flush_breaks_at(start, breaks, bi, out);
    out.push(inline);
    *pos = end;
    flush_breaks_at(end, breaks, bi, out);
}

fn emit_str(s: String, pos: &mut usize, breaks: &[usize], bi: &mut usize, out: &mut Vec<Inline>) {
    let start = *pos;
    let end = start + s.len();
    let mut last = 0usize;
    while *bi < breaks.len() && breaks[*bi] < end {
        let at = breaks[*bi];
        *bi += 1;
        let Some((chunk, rest)) = at
            .checked_sub(start + last)
            .and_then(|len| s[last..].split_at_checked(len))
        else {
            continue;
        };
        if !chunk.is_empty() {
            out.push(Inline::Str(chunk.to_string()));
        }
        push_soft_break(out);
        last = s.len() - rest.trim_ascii_start().len();
    }
    if last < s.len() {
        out.push(Inline::Str(s[last..].to_string()));
    }
    *pos = end;
}

fn flush_breaks_at(at: usize, breaks: &[usize], bi: &mut usize, out: &mut Vec<Inline>) {
    while *bi < breaks.len() && breaks[*bi] == at {
        push_soft_break(out);
        *bi += 1;
    }
}

fn push_soft_break(out: &mut Vec<Inline>) {
    if matches!(out.last(), Some(Inline::Space | Inline::SoftBreak)) {
        out.pop();
    }
    if !matches!(out.last(), Some(Inline::SoftBreak)) {
        out.push(Inline::SoftBreak);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Format;
    use crate::sentence::unicode::UnicodeSentenceSplitter;
    use pandoc_ast::Block;

    fn flat(inlines: &[Inline]) -> String {
        format!("{inlines:?}")
    }

    fn cfg() -> ReflowConfig<'static> {
        ReflowConfig {
            format: Format::Markdown,
            ..ReflowConfig::default()
        }
    }

    fn para_from(text: &str) -> Pandoc {
        let json = regions_json_para(text);
        serde_json::from_str(&json).expect("tiny pandoc")
    }

    fn regions_json_para(text: &str) -> String {
        // Minimal pandoc JSON: one Para of a single Str.
        format!(
            r#"{{"pandoc-api-version":[1,23,1],"meta":{{}},"blocks":[{{"t":"Para","c":[{{"t":"Str","c":{}}}]}}]}}"#,
            serde_json::to_string(text).unwrap()
        )
    }

    #[test]
    fn reflow_inserts_softbreak_between_sentences() {
        let mut doc = para_from("Hello world. Second sentence.");
        let splitter = UnicodeSentenceSplitter::new();
        reflow_pandoc(&mut doc, &splitter, &cfg());
        match &doc.blocks[0] {
            Block::Para(inlines) => {
                assert!(
                    inlines.iter().any(|i| matches!(i, Inline::SoftBreak)),
                    "expected SoftBreak in {inlines:?}"
                );
                let flat = flat(inlines);
                assert!(flat.contains("Hello world."));
                assert!(flat.contains("Second sentence."));
            }
            other => panic!("expected Para, got {other:?}"),
        }
    }

    fn atomic_inline(image: bool) -> Inline {
        let children = vec![
            Inline::Str("the".into()),
            Inline::Space,
            Inline::Str("docs.".into()),
            Inline::Space,
            Inline::Str("Really".into()),
        ];
        let target = ("https://x.y/a.b".into(), String::new());
        let attr = (String::new(), Vec::new(), Vec::new());
        if image {
            Inline::Image(attr, children, target)
        } else {
            Inline::Link(attr, children, target)
        }
    }

    fn para(inlines: Vec<Inline>) -> Pandoc {
        Pandoc {
            meta: pandoc_ast::Map::new(),
            pandoc_api_version: vec![1, 23, 1],
            blocks: vec![Block::Para(inlines)],
        }
    }

    #[test]
    fn link_and_image_stay_atomic_across_an_interior_period() {
        for image in [false, true] {
            let mut doc = para(vec![
                Inline::Str("See".into()),
                Inline::Space,
                atomic_inline(image),
                Inline::Space,
                Inline::Str("for".into()),
                Inline::Space,
                Inline::Str("more.".into()),
            ]);
            reflow_pandoc(&mut doc, &UnicodeSentenceSplitter::new(), &cfg());
            let Block::Para(inlines) = &doc.blocks[0] else {
                panic!("expected Para");
            };
            assert!(
                !inlines.iter().any(|i| matches!(i, Inline::SoftBreak)),
                "period inside the target must not split the sentence: {inlines:?}"
            );
            let inner = inlines.iter().find_map(|i| match i {
                Inline::Link(_, c, _) | Inline::Image(_, c, _) => Some(c),
                _ => None,
            });
            let inner = inner.expect("atomic inline survives");
            assert!(
                !inner.iter().any(|i| matches!(i, Inline::SoftBreak)),
                "{inner:?}"
            );
        }
    }

    /// The wrap may leave out a wide space between blanks, or add an escape. An
    /// offset counted in its text is then no offset in the source.
    #[test]
    fn a_wrap_keeps_text_with_wide_spaces() {
        let words = |inlines: &[Inline]| -> Vec<String> {
            let text: String = inlines
                .iter()
                .map(|inline| match inline {
                    Inline::Str(s) => s.as_str(),
                    _ => " ",
                })
                .collect();
            text.split(' ')
                .filter(|word| !word.is_empty())
                .map(str::to_string)
                .collect()
        };
        for text in [
            "é—é \u{85} ~ *",
            "é—é \u{2003} ~ é",
            "Öl \u{2003} größe, é—é \u{2028} ~ é \u{a0} é. Zwei è é.",
        ] {
            for (max_width, clause_breaks) in (0..40).flat_map(|w| [(w, false), (w, true)]) {
                let mut inlines = Vec::new();
                for word in text.split(' ') {
                    inlines.extend([Inline::Str(word.into()), Inline::Space]);
                }
                inlines.pop();
                let expected = words(&inlines);
                let mut doc = para(inlines);
                let config = ReflowConfig {
                    max_width,
                    clause_breaks,
                    ..cfg()
                };
                reflow_pandoc(&mut doc, &UnicodeSentenceSplitter::new(), &config);
                let Block::Para(inlines) = &doc.blocks[0] else {
                    panic!("expected Para");
                };
                assert_eq!(words(inlines), expected, "width {max_width}");
            }
        }
    }

    #[test]
    fn a_wrap_still_breaks_beside_a_no_break_space() {
        let text = "Größe\u{a0}übt é\u{202f}éé ééé, é\u{a0}éé ééé ende.";
        let mut doc = para(vec![Inline::Str(text.into())]);
        let config = ReflowConfig {
            max_width: 12,
            ..cfg()
        };
        reflow_pandoc(&mut doc, &UnicodeSentenceSplitter::new(), &config);
        let Block::Para(inlines) = &doc.blocks[0] else {
            panic!("expected Para");
        };
        let lines: Vec<&str> = inlines
            .iter()
            .filter_map(|inline| match inline {
                Inline::Str(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines,
            [
                "Größe\u{a0}übt",
                "é\u{202f}éé ééé,",
                "é\u{a0}éé ééé",
                "ende."
            ]
        );
    }

    #[test]
    fn raw_markup_stays_in_one_piece() {
        let raw = "<abbr title=\"First. Second, third.\">";
        for (max_width, clause_breaks) in [(0, false), (0, true), (12, false)] {
            let mut doc = para(vec![
                Inline::Str("See".into()),
                Inline::Space,
                Inline::RawInline(pandoc_ast::Format("html".into()), raw.into()),
                Inline::Str("FS".into()),
                Inline::RawInline(pandoc_ast::Format("html".into()), "</abbr>".into()),
                Inline::Space,
                Inline::Str("now.".into()),
            ]);
            let config = ReflowConfig {
                max_width,
                clause_breaks,
                ..cfg()
            };
            reflow_pandoc(&mut doc, &UnicodeSentenceSplitter::new(), &config);
            let Block::Para(inlines) = &doc.blocks[0] else {
                panic!("expected Para");
            };
            assert!(
                inlines
                    .iter()
                    .any(|inline| matches!(inline, Inline::RawInline(_, text) if text == raw)),
                "{inlines:?}"
            );
        }
    }

    #[test]
    fn reflow_leaves_header_and_codeblock() {
        let json = include_str!("../../../tests/fixtures/pandoc_ast/mixed_minimal.json");
        let mut doc: Pandoc = serde_json::from_str(json).expect("fixture");
        let before: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Header(l, _, ins) => Some(format!("H{l}:{}", flat(ins))),
                Block::CodeBlock(_, c) => Some(format!("C:{c}")),
                _ => None,
            })
            .collect();
        let splitter = UnicodeSentenceSplitter::new();
        reflow_pandoc(&mut doc, &splitter, &cfg());
        let after: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Header(l, _, ins) => Some(format!("H{l}:{}", flat(ins))),
                Block::CodeBlock(_, c) => Some(format!("C:{c}")),
                _ => None,
            })
            .collect();
        assert_eq!(before, after);
        assert!(
            doc.blocks.iter().any(|b| matches!(b, Block::Table(..))),
            "table node must remain"
        );
    }
}
