//! Turn a pandoc document into regions whose text is pandoc's Markdown.
//!
//! A link keeps its target, an image keeps its target, and a footnote keeps
//! its body. Marks stay on the words they belong to. The pieces that must
//! stay one line (a link, an image, a citation, raw markup, inline code,
//! inline math) are structure, so a later reflow of the prose cannot cut them.

use pandoc_ast::{
    Alignment, Attr, Block, Caption, Citation, CitationMode, Inline, ListNumberDelim,
    ListNumberStyle, MathType, MetaValue, Pandoc, QuoteType, TableBody, TableFoot, TableHead,
};

use super::ast::{format_math, is_math_only_para};
use crate::parser::Region;

/// Where the next character sits, for Markdown that only means something
/// at the start of a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    /// First character of a block. `#`, `1.` and `- ` would open a new block.
    BlockStart,
    /// First character after a hard line break. A colon there opens a definition.
    AfterBreak,
    /// Anywhere else on the line.
    Mid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Bullet,
    Ordered,
}

#[cfg(test)]
thread_local! {
    static WALK_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bytes of inline text the walker stepped over since the last take.
///
/// Each inline counts its own text. Test builds only, so walking the tail
/// again for every inline shows up as more than twice the work for twice
/// the input.
fn note_walk_bytes(n: usize) {
    #[cfg(test)]
    WALK_BYTES.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
    #[cfg(not(test))]
    {
        let _ = n;
    }
}

#[cfg(test)]
pub(crate) fn take_walk_bytes() -> u64 {
    WALK_BYTES.with(|cell| cell.replace(0))
}

fn inline_bytes(inline: &Inline) -> usize {
    match inline {
        Inline::Str(text)
        | Inline::Code(_, text)
        | Inline::Math(_, text)
        | Inline::RawInline(_, text) => text.len().max(1),
        _ => 1,
    }
}

pub(super) fn regions(doc: &Pandoc) -> Vec<Region> {
    let mut regions = Vec::new();
    let mut out = Out {
        regions: &mut regions,
        notes: Vec::new(),
    };
    let yaml = out.meta_yaml(&doc.meta);
    if let Some(yaml) = yaml {
        out.push_structure(yaml);
        if !doc.blocks.is_empty() {
            out.push_blank();
        }
    }
    if !doc.blocks.is_empty() {
        out.blocks(&doc.blocks);
    }
    out.write_notes();
    regions
}

struct Out<'a> {
    regions: &'a mut Vec<Region>,
    notes: Vec<Vec<Block>>,
}

impl Out<'_> {
    fn push_structure(&mut self, text: String) {
        if !text.is_empty() {
            self.regions.push(Region::Structure(text));
        }
    }

    fn push_blank(&mut self) {
        if self.regions.is_empty() || matches!(self.regions.last(), Some(Region::BlankLines(_))) {
            return;
        }
        self.ensure_nl();
        self.regions.push(Region::BlankLines("\n".to_string()));
    }

    fn ensure_nl(&mut self) {
        let ended = match self.regions.last() {
            Some(Region::Prose(text) | Region::Structure(text) | Region::BlankLines(text)) => {
                text.ends_with('\n')
            }
            Some(Region::Code { footer, .. }) => footer.ends_with('\n'),
            None => true,
        };
        if !ended {
            self.regions.push(Region::Structure("\n".to_string()));
        }
    }

    fn flush(&mut self, prose: String) {
        if prose.is_empty() || prose.chars().all(char::is_whitespace) {
            return;
        }
        self.regions.push(Region::Prose(prose));
    }

    fn capture(&mut self, render: impl FnOnce(&mut Self)) -> String {
        let mut held = Vec::new();
        std::mem::swap(self.regions, &mut held);
        render(self);
        let mut created = Vec::new();
        std::mem::swap(self.regions, &mut created);
        std::mem::swap(self.regions, &mut held);
        join_regions(&created)
    }

    fn blocks(&mut self, blocks: &[Block]) {
        let mut previous = None;
        for (index, block) in blocks.iter().enumerate() {
            let family = list_family(block);
            if index > 0 {
                // A blank line joins two lists of the same kind into one.
                // Pandoc's own writer puts a raw HTML comment between them.
                if previous.is_some() && previous == family {
                    self.push_blank();
                    self.push_structure("```{=html}\n<!-- -->\n```\n".to_string());
                }
                self.push_blank();
            }
            self.block(block);
            previous = family;
        }
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Plain(inlines) | Block::Para(inlines) => self.inline_para(inlines),
            Block::Header(level, attr, inlines) => self.header(*level, attr, inlines),
            Block::CodeBlock(attr, code) => self.code_block(attr, code),
            Block::RawBlock(fmt, raw) => self.raw_block(&fmt.0, raw),
            Block::BlockQuote(blocks) => self.quote(blocks),
            Block::BulletList(items) => self.bullet_list(items),
            Block::OrderedList(attrs, items) => {
                let (start, style, delim) = attrs;
                self.ordered_list(*start, style, delim, items);
            }
            Block::DefinitionList(defs) => self.definition_list(defs),
            Block::LineBlock(lines) => self.line_block(lines),
            Block::Table(_attr, caption, cols, head, bodies, foot) => {
                self.table(caption, cols, head, bodies, foot);
            }
            Block::Figure(attr, caption, blocks) => self.figure(attr, caption, blocks),
            Block::Div(attr, blocks) => self.div(attr, blocks),
            Block::HorizontalRule => self.push_structure("---\n".to_string()),
            Block::Null => {}
        }
    }

    fn inline_para(&mut self, inlines: &[Inline]) {
        // An empty paragraph has no markdown of its own. A space entity keeps
        // the paragraph in the tree; the reader stores that space.
        if inlines.is_empty() {
            self.push_structure("&#32;\n".to_string());
            return;
        }
        if is_math_only_para(inlines) {
            let text = self.math_only(inlines);
            self.push_structure(text);
            self.ensure_nl();
            return;
        }
        let mut prose = String::new();
        let mut at = At::BlockStart;
        let before = self.regions.len();
        self.walk(inlines, &mut prose, &mut at, false);
        // A space at the end of a line is discarded. `&#32;` comes back as a space.
        if prose.is_empty() {
            if self.regions.len() > before {
                if let Some(region) = self.regions.last_mut() {
                    match region {
                        Region::Prose(text) | Region::Structure(text) if !text.ends_with('\n') => {
                            protect_trailing_spaces(text);
                        }
                        _ => {}
                    }
                }
            }
        } else {
            protect_trailing_spaces(&mut prose);
        }
        self.flush(prose);
        self.ensure_nl();
    }

    fn math_only(&mut self, inlines: &[Inline]) -> String {
        let mut out = String::new();
        for inline in inlines {
            match inline {
                Inline::Math(ty, body) => out.push_str(&math_md(ty, body)),
                // `$a$$b$` is display math. The space keeps each `$...$` on its own.
                Inline::Space | Inline::SoftBreak => {
                    if !out.ends_with('\n') {
                        out.push(' ');
                    }
                }
                Inline::LineBreak => out.push_str("\\\n"),
                _ => {}
            }
        }
        protect_trailing_spaces(&mut out);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    fn header(&mut self, level: i64, attr: &Attr, inlines: &[Inline]) {
        let text = self.flat(inlines).trim().to_string();
        let marks = "#".repeat(level.clamp(1, 64) as usize);
        let attr = fmt_attr(attr);
        let mut line = marks;
        if !text.is_empty() {
            line.push(' ');
            line.push_str(&text);
        }
        if !attr.is_empty() {
            line.push(' ');
            line.push_str(&attr);
        }
        line.push('\n');
        self.push_structure(line);
    }

    fn code_block(&mut self, attr: &Attr, code: &str) {
        let fence = tick_fence(code, 3);
        let header = code_header(&fence, attr);
        let body = fence_body(code);
        let footer = format!("{fence}\n");
        self.regions.push(Region::Code {
            lang: code_lang(attr),
            header,
            body,
            footer,
        });
    }

    fn raw_block(&mut self, format: &str, raw: &str) {
        let fence = tick_fence(raw, 3);
        let body = fence_body(raw);
        self.push_structure(format!("{fence}{{={format}}}\n{body}{fence}\n"));
    }

    fn quote(&mut self, blocks: &[Block]) {
        if blocks.is_empty() {
            self.push_structure(">\n".to_string());
            return;
        }
        for (index, block) in blocks.iter().enumerate() {
            if index > 0 {
                if same_list_family(&blocks[index - 1], block) {
                    self.push_structure(prefix_lines(&list_separator_markdown(), "> "));
                }
                self.push_structure(">\n".to_string());
            }
            match block {
                Block::Plain(inlines) | Block::Para(inlines) if is_math_only_para(inlines) => {
                    let text = self.math_only(inlines);
                    self.push_structure(prefix_lines(&text, "> "));
                }
                Block::Plain(inlines) | Block::Para(inlines) => {
                    self.push_structure("> ".to_string());
                    self.inline_para(inlines);
                }
                other => {
                    let text = self.capture(|out| out.block(other));
                    self.push_structure(prefix_lines(&text, "> "));
                }
            }
        }
    }

    fn bullet_list(&mut self, items: &[Vec<Block>]) {
        let loose = list_is_loose(items);
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                if loose {
                    self.push_blank();
                } else {
                    self.ensure_nl();
                }
            }
            self.item("- ", item);
        }
    }

    fn ordered_list(
        &mut self,
        start: i64,
        style: &ListNumberStyle,
        delim: &ListNumberDelim,
        items: &[Vec<Block>],
    ) {
        let loose = list_is_loose(items);
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                if loose {
                    self.push_blank();
                } else {
                    self.ensure_nl();
                }
            }
            let marker = list_marker(start + index as i64, style, delim);
            self.item(&marker, item);
        }
    }

    fn item(&mut self, marker: &str, blocks: &[Block]) {
        let indent = marker.chars().count().max(1);
        self.push_structure(marker.to_string());
        if blocks.is_empty() {
            self.ensure_nl();
            return;
        }
        match &blocks[0] {
            Block::Plain(inlines) | Block::Para(inlines) => self.inline_para(inlines),
            other => {
                self.ensure_nl();
                let text = self.capture(|out| out.block(other));
                self.push_structure(indent_block(&text, indent));
            }
        }
        for (index, block) in blocks.iter().enumerate().skip(1) {
            self.push_blank();
            if same_list_family(&blocks[index - 1], block) {
                self.push_structure(indent_block(&list_separator_markdown(), indent));
                self.push_blank();
            }
            let text = self.capture(|out| out.block(block));
            self.push_structure(indent_block(&text, indent));
        }
    }

    fn definition_list(&mut self, defs: &[(Vec<Inline>, Vec<Vec<Block>>)]) {
        for (index, (term, bodies)) in defs.iter().enumerate() {
            // Without a blank line the next term is swallowed by the previous
            // definition.
            if index > 0 {
                self.push_blank();
            }
            let text = self.flat(term);
            self.push_structure(format!("{}\n", text.trim_end()));
            for body in bodies {
                self.definition_body(body);
            }
        }
    }

    fn definition_body(&mut self, blocks: &[Block]) {
        if blocks.is_empty() {
            self.push_structure(":   \n".to_string());
            return;
        }
        match &blocks[0] {
            Block::Plain(inlines) | Block::Para(inlines) => {
                self.push_structure(":   ".to_string());
                self.inline_para(inlines);
            }
            other => {
                self.push_structure(":   \n".to_string());
                let text = self.capture(|out| out.block(other));
                self.push_structure(indent_block(&text, 4));
            }
        }
        for (index, block) in blocks.iter().enumerate().skip(1) {
            self.push_blank();
            if same_list_family(&blocks[index - 1], block) {
                self.push_structure(indent_block(&list_separator_markdown(), 4));
                self.push_blank();
            }
            let text = self.capture(|out| out.block(block));
            self.push_structure(indent_block(&text, 4));
        }
    }

    fn line_block(&mut self, lines: &[Vec<Inline>]) {
        let mut out = String::new();
        for line in lines {
            let text = self.flat(line);
            let pads = text.chars().take_while(|c| *c == '\u{a0}').count();
            let rest = text.trim_start_matches('\u{a0}');
            out.push('|');
            if pads > 0 || !rest.is_empty() {
                out.push(' ');
                for _ in 0..pads {
                    out.push(' ');
                }
                out.push_str(rest);
            }
            out.push('\n');
        }
        self.push_structure(out);
    }

    fn table(
        &mut self,
        caption: &Caption,
        cols: &[(Alignment, pandoc_ast::ColWidth)],
        head: &TableHead,
        bodies: &[TableBody],
        foot: &TableFoot,
    ) {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let (_head_attr, head_rows) = head;
        for row in head_rows {
            rows.push(self.row_cells(row));
        }
        let head_count = head_rows.len();
        for body in bodies {
            let (_attr, _row_heads, intermediate, body_rows) = body;
            for row in intermediate.iter().chain(body_rows.iter()) {
                rows.push(self.row_cells(row));
            }
        }
        let (_foot_attr, foot_rows) = foot;
        for row in foot_rows {
            rows.push(self.row_cells(row));
        }
        let ncols = cols.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if ncols == 0 {
            return;
        }
        for row in &mut rows {
            row.resize(ncols, String::new());
        }
        let mut rendered = String::new();
        let alignments: Vec<Alignment> = (0..ncols)
            .map(|index| {
                cols.get(index)
                    .map(|(align, _)| *align)
                    .unwrap_or(Alignment::AlignDefault)
            })
            .collect();
        if head_count == 0 {
            rendered.push_str(&pipe_row(&vec![String::new(); ncols]));
            rendered.push_str(&separator_row(&alignments));
        }
        for (index, row) in rows.iter().enumerate() {
            rendered.push_str(&pipe_row(row));
            if head_count > 0 && index + 1 == head_count {
                rendered.push_str(&separator_row(&alignments));
            }
        }
        if head_count == 0 && rows.is_empty() {
            return;
        }
        let caption_text = self.caption_text(caption);
        if !caption_text.is_empty() {
            if !rendered.ends_with('\n') {
                rendered.push('\n');
            }
            rendered.push('\n');
            rendered.push_str(": ");
            rendered.push_str(&caption_text);
            rendered.push('\n');
        }
        self.push_structure(rendered);
    }

    fn row_cells(&mut self, row: &pandoc_ast::Row) -> Vec<String> {
        let (_attr, cells) = row;
        cells.iter().map(|cell| self.cell_text(cell)).collect()
    }

    fn cell_text(&mut self, cell: &pandoc_ast::Cell) -> String {
        let (_attr, _align, _row_span, _col_span, blocks) = cell;
        let mut parts = Vec::new();
        for block in blocks {
            match block {
                Block::Plain(inlines) | Block::Para(inlines) => parts.push(self.flat(inlines)),
                Block::CodeBlock(_, code) => parts.push((*code).clone()),
                Block::RawBlock(_, raw) => parts.push(raw.replace('\n', " ")),
                other => {
                    let text = self.capture(|out| out.block(other));
                    parts.push(text.replace('\n', " "));
                }
            }
        }
        escape_cell_pipes(parts.join(" ").trim())
    }

    fn caption_text(&mut self, caption: &Caption) -> String {
        let inlines = caption_inlines(caption);
        self.flat(&inlines).trim().to_string()
    }

    fn figure(&mut self, attr: &Attr, caption: &Caption, blocks: &[Block]) {
        if let Some(markdown) = self.figure_image(attr, caption, blocks) {
            self.push_structure(format!("{markdown}\n"));
            return;
        }
        // A figure with no image has no Markdown form. One div keeps the
        // following blocks in place; the caption is the div's first text.
        let mut body = caption_blocks(caption);
        body.extend(blocks.iter().cloned());
        self.div(attr, &body);
    }

    /// A figure that is one image, with the caption pandoc stores on the image.
    fn figure_image(&mut self, attr: &Attr, caption: &Caption, blocks: &[Block]) -> Option<String> {
        let inlines = match blocks {
            [Block::Plain(inlines) | Block::Para(inlines)] => inlines,
            _ => return None,
        };
        let mut image = None;
        for inline in inlines {
            match inline {
                Inline::Space | Inline::SoftBreak | Inline::LineBreak => {}
                Inline::Image(image_attr, alt, target) if image.is_none() => {
                    image = Some((image_attr, alt, target));
                }
                _ => return None,
            }
        }
        let (image_attr, alt, target) = image?;
        // Pandoc markdown keeps one string, which the reader stores as both
        // the caption and the alt. A caption is what a reader sees, so it
        // wins when the two differ. An empty alt is not a figure at all.
        let caption_label = caption_inlines(caption);
        let label: &[Inline] = if caption_label.is_empty() {
            if alt.is_empty() {
                return None;
            }
            alt
        } else {
            &caption_label
        };
        let merged = merge_attr(attr, image_attr);
        Some(self.link_md(true, &merged, label, target))
    }

    fn div(&mut self, attr: &Attr, blocks: &[Block]) {
        let open = div_open(attr);
        self.push_structure(open);
        self.blocks(blocks);
        self.ensure_nl();
        self.push_structure(":::\n".to_string());
    }

    fn walk(&mut self, inlines: &[Inline], prose: &mut String, at: &mut At, flat: bool) {
        let mut index = 0;
        while index < inlines.len() {
            note_walk_bytes(inline_bytes(&inlines[index]));
            if !flat && is_island(&inlines[index]) {
                let markdown = self.atom_md(&inlines[index]);
                // `code``code` is one code span. A comment keeps the two apart.
                if markdown.starts_with('`')
                    && prose.is_empty()
                    && matches!(self.regions.last(), Some(Region::Structure(text)) if text.starts_with('`'))
                {
                    self.emit_island(prose, at, "<!-- -->".to_string());
                }
                self.emit_island(prose, at, markdown);
                index += 1;
                self.glue_following_space(inlines, &mut index);
                continue;
            }
            let followed = matches!(
                inlines.get(index + 1),
                Some(Inline::Space | Inline::SoftBreak)
            );
            self.push_inline(prose, at, &inlines[index], flat, followed);
            index += 1;
        }
    }

    fn emit_island(&mut self, prose: &mut String, at: &mut At, mut markdown: String) {
        if markdown.starts_with('[') && prose.ends_with('!') && !prose.ends_with("\\!") {
            prose.pop();
            prose.push('\\');
            prose.push('!');
        }
        let lead = take_trailing_spaces(prose);
        let kept = std::mem::take(prose);
        self.flush(kept);
        if !lead.is_empty() && !markdown.starts_with('\n') {
            markdown.insert_str(0, &lead);
        }
        let ends_line = markdown.ends_with('\n');
        self.push_structure(markdown);
        *at = if ends_line { At::AfterBreak } else { At::Mid };
    }

    fn glue_following_space(&mut self, inlines: &[Inline], index: &mut usize) {
        let ends_line = matches!(
            self.regions.last(),
            Some(Region::Structure(text)) if text.ends_with('\n')
        );
        if ends_line {
            return;
        }
        while *index < inlines.len() && matches!(inlines[*index], Inline::Space | Inline::SoftBreak)
        {
            if let Some(Region::Structure(text)) = self.regions.last_mut() {
                text.push(' ');
            }
            *index += 1;
        }
    }

    fn push_inline(
        &mut self,
        prose: &mut String,
        at: &mut At,
        inline: &Inline,
        flat: bool,
        followed_by_space: bool,
    ) {
        match inline {
            Inline::Str(text) => {
                let (escaped, end) = escape_text(text, *at, followed_by_space);
                prose.push_str(&escaped);
                *at = end;
            }
            Inline::Space => {
                if *at == At::Mid || flat {
                    prose.push(' ');
                    *at = At::Mid;
                } else {
                    prose.push_str("&#32;");
                }
            }
            Inline::SoftBreak => {
                if *at == At::Mid || flat {
                    prose.push(' ');
                    *at = At::Mid;
                } else {
                    prose.push_str("&#32;");
                    *at = At::Mid;
                }
            }
            Inline::LineBreak => {
                if flat {
                    prose.push(' ');
                    *at = At::Mid;
                } else {
                    prose.push_str("\\\n");
                    *at = At::AfterBreak;
                }
            }
            Inline::Note(blocks) => {
                self.notes.push(blocks.clone());
                let number = self.notes.len();
                prose.push_str(&format!("[^{number}]"));
                *at = At::Mid;
            }
            Inline::Emph(children) => self.wrap(prose, at, "*", "*", children, flat),
            Inline::Strong(children) => self.wrap(prose, at, "**", "**", children, flat),
            Inline::Strikeout(children) => self.wrap(prose, at, "~~", "~~", children, flat),
            Inline::Superscript(children) if !flat && has_real_space(children) => {
                let markdown = format!("^{}^", self.flat_nbsp(children));
                self.emit_island(prose, at, markdown);
            }
            Inline::Subscript(children) if !flat && has_real_space(children) => {
                let markdown = format!("~{}~", self.flat_nbsp(children));
                self.emit_island(prose, at, markdown);
            }
            Inline::Superscript(children) => self.wrap(prose, at, "^", "^", children, flat),
            Inline::Subscript(children) => self.wrap(prose, at, "~", "~", children, flat),
            Inline::Underline(children) => {
                // Pandoc reads this class back as underline, not as a span.
                let text = protect_bracket_edges(&self.flat(children));
                prose.push('[');
                prose.push_str(&text);
                prose.push_str("]{.underline}");
                *at = At::Mid;
            }
            Inline::SmallCaps(children) => {
                let text = protect_bracket_edges(&self.flat(children));
                prose.push('[');
                prose.push_str(&text);
                prose.push_str("]{.smallcaps}");
                *at = At::Mid;
            }
            Inline::Quoted(kind, children) => {
                let (open, close) = match kind {
                    QuoteType::SingleQuote => ("'", "'"),
                    QuoteType::DoubleQuote => ("\"", "\""),
                };
                // `" "` is a curly quote, not a quote of a space. `&#32;` stays a space.
                let only_space = !children.is_empty()
                    && children
                        .iter()
                        .all(|child| matches!(child, Inline::Space | Inline::SoftBreak));
                if only_space {
                    prose.push_str(open);
                    for _ in children {
                        prose.push_str("&#32;");
                    }
                    prose.push_str(close);
                    *at = At::Mid;
                } else {
                    self.wrap(prose, at, open, close, children, flat);
                }
            }
            Inline::Span(attr, children) => {
                let text = protect_bracket_edges(&self.flat(children));
                let attr = fmt_attr(attr);
                let attr = if attr.is_empty() {
                    "{}".to_string()
                } else {
                    attr
                };
                prose.push('[');
                prose.push_str(&text);
                prose.push(']');
                prose.push_str(&attr);
                *at = At::Mid;
            }
            Inline::Code(attr, code) => {
                prose.push_str(&code_span(code, attr));
                *at = At::Mid;
            }
            Inline::Math(ty, body) => {
                prose.push_str(&math_md(ty, body));
                *at = At::Mid;
            }
            Inline::RawInline(fmt, raw) => {
                prose.push_str(&raw_span(&fmt.0, raw));
                *at = At::Mid;
            }
            Inline::Link(attr, label, target) => {
                prose.push_str(&self.link_md(false, attr, label, target));
                *at = At::Mid;
            }
            Inline::Image(attr, alt, target) => {
                prose.push_str(&self.link_md(true, attr, alt, target));
                *at = At::Mid;
            }
            Inline::Cite(cites, _fallback) => {
                prose.push_str(&self.cite_md(cites));
                *at = At::Mid;
            }
        }
    }

    /// Marks around words. An island inside the words flushes the buffer
    /// without dropping a mark that was already written.
    fn wrap(
        &mut self,
        prose: &mut String,
        at: &mut At,
        open: &str,
        close: &str,
        children: &[Inline],
        flat: bool,
    ) {
        prose.push_str(open);
        *at = At::Mid;
        self.walk(children, prose, at, flat);
        prose.push_str(close);
        *at = At::Mid;
    }

    fn atom_md(&mut self, inline: &Inline) -> String {
        match inline {
            Inline::Code(attr, code) => code_span(code, attr),
            Inline::Math(ty, body) => math_md(ty, body),
            Inline::Link(attr, label, target) => self.link_md(false, attr, label, target),
            Inline::Image(attr, alt, target) => self.link_md(true, attr, alt, target),
            Inline::RawInline(fmt, raw) => raw_span(&fmt.0, raw),
            Inline::Cite(cites, _) => self.cite_md(cites),
            Inline::Superscript(children) => format!("^{}^", self.flat_nbsp(children)),
            Inline::Subscript(children) => format!("~{}~", self.flat_nbsp(children)),
            _ => String::new(),
        }
    }

    fn link_md(
        &mut self,
        image: bool,
        attr: &Attr,
        label: &[Inline],
        target: &(String, String),
    ) -> String {
        let text = protect_bracket_edges(&self.flat(label));
        let dest = destination(&target.0, &target.1);
        let attr = fmt_attr(attr);
        let bang = if image { "!" } else { "" };
        format!("{bang}[{text}]({dest}){attr}")
    }

    fn cite_md(&mut self, cites: &[Citation]) -> String {
        if cites.len() == 1 && matches!(cites[0].citationMode, CitationMode::AuthorInText) {
            return self.author_cite(&cites[0]);
        }
        let mut parts = Vec::with_capacity(cites.len());
        for cite in cites {
            parts.push(self.bracket_cite(cite));
        }
        format!("[{}]", parts.join("; "))
    }

    fn author_cite(&mut self, cite: &Citation) -> String {
        let prefix = self.affix(&cite.citationPrefix);
        let suffix = self.affix(&cite.citationSuffix);
        let mut text = String::new();
        if !prefix.is_empty() {
            text.push_str(&prefix);
            text.push(' ');
        }
        text.push('@');
        text.push_str(&cite.citationId);
        if !suffix.is_empty() {
            text.push_str(" [");
            text.push_str(&suffix);
            text.push(']');
        }
        text
    }

    fn bracket_cite(&mut self, cite: &Citation) -> String {
        let prefix = self.affix(&cite.citationPrefix);
        let suffix = self.affix(&cite.citationSuffix);
        let mut text = String::new();
        if !prefix.is_empty() {
            text.push_str(&prefix);
            text.push(' ');
        }
        if matches!(cite.citationMode, CitationMode::SuppressAuthor) {
            text.push_str("-@");
        } else {
            text.push('@');
        }
        text.push_str(&cite.citationId);
        // `[@id5]` would swallow a suffix that does not open with a space.
        if !suffix.is_empty() && !suffix.starts_with([',', ';', ' ']) {
            text.push(' ');
        }
        text.push_str(&suffix);
        text
    }

    /// Prefix and suffix of a citation. After an abbreviation, pandoc stores
    /// a no-break space and rebuilds it from an ordinary space (`p. 3`).
    /// Anywhere else the no-break space has to be written as itself, or
    /// `Sect. 3` comes back as three pieces.
    fn affix(&mut self, inlines: &[Inline]) -> String {
        let text = self.flat(inlines);
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        for (index, ch) in chars.iter().copied().enumerate() {
            if ch == '\u{a0}' && abbreviation_ends(&chars[..index]) {
                out.push(' ');
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn flat(&mut self, inlines: &[Inline]) -> String {
        let mut text = String::new();
        let mut at = At::Mid;
        self.walk(inlines, &mut text, &mut at, true);
        text
    }

    /// A space inside superscript or subscript cannot stay a space: pandoc
    /// would end the mark. A backslash-space comes back as a no-break space.
    fn flat_nbsp(&mut self, inlines: &[Inline]) -> String {
        let mut text = String::new();
        let mut at = At::Mid;
        let mut index = 0;
        while index < inlines.len() {
            match &inlines[index] {
                Inline::Space | Inline::SoftBreak | Inline::LineBreak => {
                    text.push('\\');
                    text.push(' ');
                    at = At::Mid;
                }
                other => {
                    let followed = matches!(
                        inlines.get(index + 1),
                        Some(Inline::Space | Inline::SoftBreak)
                    );
                    self.push_inline(&mut text, &mut at, other, true, followed);
                }
            }
            index += 1;
        }
        text
    }

    fn write_notes(&mut self) {
        let mut index = 0;
        while index < self.notes.len() {
            let body = self.notes[index].clone();
            index += 1;
            self.push_blank();
            self.note_def(index, &body);
        }
    }

    fn note_def(&mut self, number: usize, blocks: &[Block]) {
        if blocks.is_empty() {
            self.push_structure(format!("[^{number}]:\n"));
            return;
        }
        match &blocks[0] {
            Block::Plain(inlines) | Block::Para(inlines) => {
                self.push_structure(format!("[^{number}]: "));
                self.inline_para(inlines);
            }
            other => {
                self.push_structure(format!("[^{number}]:\n"));
                let text = self.capture(|out| out.block(other));
                self.push_structure(indent_block(&text, 4));
            }
        }
        for (index, block) in blocks.iter().enumerate().skip(1) {
            self.push_blank();
            if same_list_family(&blocks[index - 1], block) {
                self.push_structure(indent_block(&list_separator_markdown(), 4));
                self.push_blank();
            }
            let text = self.capture(|out| out.block(block));
            self.push_structure(indent_block(&text, 4));
        }
    }

    fn meta_yaml(&mut self, meta: &pandoc_ast::Map<String, MetaValue>) -> Option<String> {
        if meta.is_empty() {
            return None;
        }
        let mut yaml = String::from("---\n");
        for (key, value) in meta {
            yaml.push_str(&self.yaml_entry(key, value, 0));
        }
        yaml.push_str("---\n");
        Some(yaml)
    }

    fn yaml_entry(&mut self, key: &str, value: &MetaValue, indent: usize) -> String {
        let pad = " ".repeat(indent);
        let key = yaml_key(key);
        match value {
            MetaValue::MetaBool(flag) => {
                format!("{pad}{key}: {}\n", if *flag { "true" } else { "false" })
            }
            MetaValue::MetaString(text) if text.is_empty() => format!("{pad}{key}: null\n"),
            MetaValue::MetaString(text) => format!("{pad}{key}: {}\n", yaml_quote(text)),
            MetaValue::MetaInlines(inlines) => {
                format!("{pad}{key}: {}\n", yaml_quote(&self.flat(inlines)))
            }
            MetaValue::MetaBlocks(blocks) => {
                let body = self.capture(|out| out.blocks(blocks));
                let mut yaml = format!("{pad}{key}: |\n");
                for line in body.split_inclusive('\n') {
                    yaml.push_str(&pad);
                    yaml.push_str("  ");
                    yaml.push_str(line);
                    if !line.ends_with('\n') {
                        yaml.push('\n');
                    }
                }
                yaml
            }
            MetaValue::MetaList(items) if items.is_empty() => format!("{pad}{key}: []\n"),
            MetaValue::MetaList(items) => {
                let mut yaml = format!("{pad}{key}:\n");
                for item in items {
                    yaml.push_str(&self.yaml_item(item, indent));
                }
                yaml
            }
            MetaValue::MetaMap(map) if map.is_empty() => format!("{pad}{key}: {{}}\n"),
            MetaValue::MetaMap(map) => {
                let mut yaml = format!("{pad}{key}:\n");
                for (child, value) in map {
                    yaml.push_str(&self.yaml_entry(child, value, indent + 2));
                }
                yaml
            }
        }
    }

    fn yaml_item(&mut self, value: &MetaValue, indent: usize) -> String {
        let pad = " ".repeat(indent);
        match value {
            MetaValue::MetaBool(flag) => {
                format!("{pad}- {}\n", if *flag { "true" } else { "false" })
            }
            MetaValue::MetaString(text) if text.is_empty() => format!("{pad}- null\n"),
            MetaValue::MetaString(text) => format!("{pad}- {}\n", yaml_quote(text)),
            MetaValue::MetaInlines(inlines) => {
                format!("{pad}- {}\n", yaml_quote(&self.flat(inlines)))
            }
            other => {
                let nested = self.yaml_entry("item", other, indent + 2);
                let mut lines = nested.lines();
                let first = lines.next().unwrap_or("item:");
                let rest = first
                    .split_once(':')
                    .map(|(_, tail)| tail.trim_start())
                    .unwrap_or("");
                let mut yaml = format!("{pad}- {rest}\n");
                for line in lines {
                    yaml.push_str(line);
                    yaml.push('\n');
                }
                yaml
            }
        }
    }
}

fn join_regions(regions: &[Region]) -> String {
    let mut out = String::new();
    for region in regions {
        match region {
            Region::Prose(text) | Region::Structure(text) | Region::BlankLines(text) => {
                out.push_str(text);
            }
            Region::Code {
                header,
                body,
                footer,
                ..
            } => {
                out.push_str(header);
                out.push_str(body);
                out.push_str(footer);
            }
        }
    }
    out
}

fn same_list_family(left: &Block, right: &Block) -> bool {
    matches!(
        (list_family(left), list_family(right)),
        (Some(left), Some(right)) if left == right
    )
}

fn list_separator_markdown() -> String {
    "```{=html}\n<!-- -->\n```\n".to_string()
}

fn list_family(block: &Block) -> Option<Family> {
    match block {
        Block::BulletList(_) => Some(Family::Bullet),
        Block::OrderedList(_, _) => Some(Family::Ordered),
        _ => None,
    }
}

fn list_is_loose(items: &[Vec<Block>]) -> bool {
    items
        .iter()
        .any(|item| !matches!(item.as_slice(), [] | [Block::Plain(_)]))
}

fn list_marker(number: i64, style: &ListNumberStyle, delim: &ListNumberDelim) -> String {
    if matches!(style, ListNumberStyle::Example) {
        return "(@) ".to_string();
    }
    let label = match style {
        ListNumberStyle::UpperAlpha => alpha_label(number, true),
        ListNumberStyle::LowerAlpha => alpha_label(number, false),
        ListNumberStyle::UpperRoman => roman_label(number).to_uppercase(),
        ListNumberStyle::LowerRoman => roman_label(number),
        ListNumberStyle::Example | ListNumberStyle::Decimal | ListNumberStyle::DefaultStyle => {
            number.to_string()
        }
    };
    // `A.` and `I.` need two spaces. One space is read as a sentence.
    let gap = match style {
        ListNumberStyle::UpperAlpha | ListNumberStyle::UpperRoman => "  ",
        _ => " ",
    };
    match delim {
        ListNumberDelim::TwoParens => format!("({label}){gap}"),
        ListNumberDelim::OneParen => format!("{label}){gap}"),
        ListNumberDelim::Period | ListNumberDelim::DefaultDelim => format!("{label}.{gap}"),
    }
}

fn alpha_label(number: i64, upper: bool) -> String {
    if number <= 0 {
        return number.to_string();
    }
    let mut number = number;
    let mut label = String::new();
    while number > 0 {
        number -= 1;
        let ch = b'a' + (number % 26) as u8;
        label.insert(0, ch as char);
        number /= 26;
    }
    if upper { label.to_uppercase() } else { label }
}

fn roman_label(mut number: i64) -> String {
    if number <= 0 {
        return number.to_string();
    }
    const PAIRS: [(i64, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut label = String::new();
    for (value, name) in PAIRS {
        while number >= value {
            label.push_str(name);
            number -= value;
        }
    }
    label
}

fn is_island(inline: &Inline) -> bool {
    match inline {
        Inline::Math(_, _)
        | Inline::Code(_, _)
        | Inline::Link(_, _, _)
        | Inline::Image(_, _, _)
        | Inline::RawInline(_, _)
        | Inline::Cite(_, _) => true,
        Inline::Superscript(children) | Inline::Subscript(children) => has_real_space(children),
        _ => false,
    }
}

fn has_real_space(inlines: &[Inline]) -> bool {
    inlines.iter().any(|inline| match inline {
        Inline::Space | Inline::SoftBreak | Inline::LineBreak => true,
        Inline::Emph(children)
        | Inline::Strong(children)
        | Inline::Underline(children)
        | Inline::Strikeout(children)
        | Inline::Superscript(children)
        | Inline::Subscript(children)
        | Inline::SmallCaps(children)
        | Inline::Quoted(_, children)
        | Inline::Span(_, children)
        | Inline::Link(_, children, _)
        | Inline::Image(_, children, _) => has_real_space(children),
        _ => false,
    })
}

fn code_lang(attr: &Attr) -> Option<String> {
    let (_id, classes, pairs) = attr;
    if let Some(class) = classes.first().filter(|class| !class.is_empty()) {
        return Some((*class).clone());
    }
    for (key, value) in pairs {
        if key.eq_ignore_ascii_case("language") && !value.is_empty() {
            return Some(value.clone());
        }
    }
    None
}

fn code_header(fence: &str, attr: &Attr) -> String {
    let (id, classes, pairs) = attr;
    if id.is_empty() && pairs.is_empty() {
        match classes.as_slice() {
            [] => return format!("{fence}\n"),
            // A bare fence lowercases the class. `{.LaTeX}` keeps the case.
            [lang] if !lang.is_empty() && !lang.chars().any(char::is_uppercase) => {
                return format!("{fence}{lang}\n");
            }
            _ => {}
        }
    }
    let attr = fmt_attr(attr);
    if attr.is_empty() {
        format!("{fence}\n")
    } else {
        format!("{fence}{attr}\n")
    }
}

fn code_span(code: &str, attr: &Attr) -> String {
    let fence = tick_fence(code, 1);
    let pad = code.starts_with('`') || code.ends_with('`') || code.is_empty();
    let body = if pad {
        format!(" {code} ")
    } else {
        code.to_string()
    };
    format!("{fence}{body}{fence}{}", fmt_attr(attr))
}

fn raw_span(format: &str, raw: &str) -> String {
    let fence = tick_fence(raw, 1);
    let pad = raw.starts_with('`') || raw.ends_with('`');
    let body = if pad {
        format!(" {raw} ")
    } else {
        raw.to_string()
    };
    format!("{fence}{body}{fence}{{={format}}}")
}

fn tick_fence(text: &str, minimum: usize) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).max(minimum))
}

/// Pandoc's fenced reader drops one trailing newline. The extra newline
/// leaves the original text in place, including a newline it already had.
fn fence_body(text: &str) -> String {
    format!("{text}\n")
}

fn math_md(ty: &MathType, body: &str) -> String {
    match ty {
        // A newline ends inline math. A space keeps it math; the newline is
        // a space when the markdown is read back.
        MathType::InlineMath => format_math(ty, &body.replace('\n', " ")),
        MathType::DisplayMath if body.trim().is_empty() => format_math(ty, body),
        MathType::DisplayMath => {
            let mut text = format!("$${body}$$");
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text
        }
    }
}

fn fmt_attr(attr: &Attr) -> String {
    let (id, classes, pairs) = attr;
    // A key named `id` is the identifier. A second one replaces the first
    // when the markdown is read, so it is not written.
    let mut identifier = id.clone();
    let mut kept = Vec::new();
    for (key, value) in pairs {
        if key == "id" {
            if identifier.is_empty() && !value.is_empty() {
                identifier = value.clone();
            }
            continue;
        }
        kept.push((key, value));
    }
    if identifier.is_empty() && classes.is_empty() && kept.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    if !identifier.is_empty() {
        if id_token(&identifier) {
            parts.push(format!("#{identifier}"));
        } else {
            let identifier = identifier.replace('\\', "\\\\").replace('"', "\\\"");
            parts.push(format!("id=\"{identifier}\""));
        }
    }
    for class in classes {
        if class.is_empty() {
            continue;
        }
        // `{.anfxnote*}` ends the class name at `*`. `class="anfxnote*"` keeps it.
        if class_token(class) {
            parts.push(format!(".{class}"));
        } else {
            let class = class.replace('\\', "\\\\").replace('"', "\\\"");
            parts.push(format!("class=\"{class}\""));
        }
    }
    for (key, value) in kept {
        // A bare key is not an empty value: pandoc reads `no-index` as a
        // class-like token and drops the div. `no-index=""` is the empty value.
        if value.is_empty() {
            parts.push(format!("{key}=\"\""));
        } else if value.chars().all(attr_bare) {
            parts.push(format!("{key}={value}"));
        } else {
            let value = value.replace('\\', "\\\\").replace('"', "\\\"");
            parts.push(format!("{key}=\"{value}\""));
        }
    }
    format!("{{{}}}", parts.join(" "))
}

fn div_open(attr: &Attr) -> String {
    let (id, classes, pairs) = attr;
    // `{.anfxnote*}` is not a class, because `*` ends the name. A lone
    // unusual class can sit after the fence with no braces.
    if id.is_empty() && pairs.is_empty() && classes.len() == 1 {
        let class = &classes[0];
        if !class.is_empty() && !class_token(class) {
            return format!("::: {class}\n");
        }
    }
    let attr = fmt_attr(attr);
    if attr.is_empty() {
        "::: {}\n".to_string()
    } else {
        format!("::: {attr}\n")
    }
}

fn class_token(class: &str) -> bool {
    !class.is_empty()
        && class
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':'))
}

fn id_token(id: &str) -> bool {
    !id.is_empty()
        && !id
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '{' | '}' | '"' | '\\'))
}

fn attr_bare(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '%')
}

fn merge_attr(figure: &Attr, image: &Attr) -> Attr {
    let id = if figure.0.is_empty() {
        image.0.clone()
    } else {
        figure.0.clone()
    };
    let mut classes = image.1.clone();
    for class in &figure.1 {
        if !classes.contains(class) {
            classes.push(class.clone());
        }
    }
    let mut pairs = image.2.clone();
    for pair in &figure.2 {
        if !pairs.iter().any(|(key, _)| key == &pair.0) {
            pairs.push(pair.clone());
        }
    }
    (id, classes, pairs)
}

fn destination(url: &str, title: &str) -> String {
    let url = if url.chars().any(char::is_whitespace) {
        format!("<{}>", url.replace('>', "%3E"))
    } else {
        escape_url(url)
    };
    if title.is_empty() {
        url
    } else {
        let title = title.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{url} \"{title}\"")
    }
}

fn escape_url(url: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for ch in url.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => {
                depth += 1;
                out.push(ch);
            }
            ')' if depth == 0 => {
                out.push('\\');
                out.push(')');
            }
            ')' => {
                depth -= 1;
                out.push(')');
            }
            _ => out.push(ch),
        }
    }
    out
}

fn caption_blocks(caption: &Caption) -> Vec<Block> {
    let (short, blocks) = caption;
    if blocks
        .iter()
        .any(|block| matches!(block, Block::Plain(_) | Block::Para(_)))
    {
        return blocks.clone();
    }
    if let Some(short) = short {
        return vec![Block::Plain(short.clone())];
    }
    Vec::new()
}

fn caption_inlines(caption: &Caption) -> Vec<Inline> {
    let (short, blocks) = caption;
    let mut out = Vec::new();
    for block in blocks {
        match block {
            Block::Plain(inlines) | Block::Para(inlines) => {
                if !out.is_empty() {
                    out.push(Inline::Space);
                }
                out.extend(inlines.iter().cloned());
            }
            _ => {}
        }
    }
    if out.is_empty() {
        if let Some(short) = short {
            return short.clone();
        }
    }
    out
}

fn pipe_row(cells: &[String]) -> String {
    let mut row = String::from("| ");
    row.push_str(&cells.join(" | "));
    row.push_str(" |\n");
    row
}

fn separator_row(alignments: &[Alignment]) -> String {
    let mut row = String::from("|");
    for align in alignments {
        let cell = match align {
            Alignment::AlignLeft => " :--- ",
            Alignment::AlignRight => " ---: ",
            Alignment::AlignCenter => " :---: ",
            Alignment::AlignDefault => " --- ",
        };
        row.push_str(cell);
        row.push('|');
    }
    row.push('\n');
    row
}

fn escape_cell_pipes(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            out.push(ch);
            if let Some(next) = chars.next() {
                out.push(next);
            }
            continue;
        }
        if ch == '|' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// A space just inside `[]` is trimmed. `&#32;` is a space when read back.
fn protect_bracket_edges(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut start = 0;
    while start < chars.len() && chars[start] == ' ' {
        start += 1;
    }
    let mut end = chars.len();
    while end > start && chars[end - 1] == ' ' {
        end -= 1;
    }
    let mut out = String::new();
    for _ in 0..start {
        out.push_str("&#32;");
    }
    out.extend(chars[start..end].iter());
    for _ in end..chars.len() {
        out.push_str("&#32;");
    }
    out
}

/// A space before a newline is discarded. `&#32;` comes back as that space.
fn protect_trailing_spaces(text: &mut String) {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        end -= 1;
    }
    if end == bytes.len() {
        return;
    }
    let count = bytes.len() - end;
    text.truncate(end);
    for _ in 0..count {
        text.push_str("&#32;");
    }
}

fn take_trailing_spaces(text: &mut String) -> String {
    let bytes = text.as_bytes();
    let mut count = 0;
    while count < bytes.len() && bytes[bytes.len() - 1 - count] == b' ' {
        count += 1;
    }
    text.split_off(text.len() - count)
}

fn indent_block(text: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    let mut out = String::new();
    if text.is_empty() {
        return out;
    }
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            out.push_str(line);
        } else {
            out.push_str(&pad);
            out.push_str(line);
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn prefix_lines(text: &str, prefix: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let newline = line.ends_with('\n');
        let body = if newline {
            &line[..line.len() - 1]
        } else {
            line
        };
        if body.is_empty() {
            out.push('>');
        } else {
            out.push_str(prefix);
            out.push_str(body);
        }
        if newline {
            out.push('\n');
        }
    }
    out
}

fn yaml_key(key: &str) -> String {
    if key.is_empty()
        || key
            .chars()
            .any(|ch| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-')
    {
        yaml_quote(key)
    } else {
        key.to_string()
    }
}

fn yaml_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' | '"' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Pandoc's Markdown reader glues these to the next word with a no-break space.
const ABBREVIATIONS: &[&str] = &[
    "aet.", "aetat.", "al.", "apr.", "aug.", "bk.", "bros.", "c.", "capt.", "cf.", "ch.", "chap.",
    "chs.", "co.", "col.", "corp.", "cp.", "d.", "dec.", "dr.", "e.g.", "ed.", "eds.", "esp.",
    "f.", "fasc.", "feb.", "ff.", "fig.", "fl.", "fol.", "fols.", "fr.", "gen.", "gov.", "hon.",
    "i.e.", "ill.", "inc.", "incl.", "jan.", "jr.", "jul.", "jun.", "ltd.", "m.a.", "m.d.", "mar.",
    "mr.", "mrs.", "ms.", "n.", "n.b.", "nn.", "no.", "nov.", "oct.", "p.", "ph.d.", "pp.",
    "pres.", "prof.", "pt.", "q.v.", "rep.", "rev.", "s.v.", "s.vv.", "saec.", "sec.", "sen.",
    "sep.", "sept.", "sgt.", "sr.", "st.", "univ.", "viz.", "vol.", "vs.",
];

fn abbreviation_ends(chars: &[char]) -> bool {
    if chars.last() != Some(&'.') {
        return false;
    }
    let text: String = chars.iter().flat_map(|ch| ch.to_lowercase()).collect();
    ABBREVIATIONS.iter().any(|abbr| {
        let Some(prefix) = text.strip_suffix(abbr) else {
            return false;
        };
        prefix
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphabetic())
    })
}

fn escape_text(text: &str, mut at: At, followed_by_space: bool) -> (String, At) {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if at != At::Mid {
            while index < chars.len() && chars[index] == ' ' {
                out.push_str("&#32;");
                index += 1;
            }
            if at == At::BlockStart {
                if let Some((taken, replacement)) = block_marker(&chars[index..]) {
                    out.push_str(&replacement);
                    index += taken;
                }
            } else if at == At::AfterBreak
                && chars.get(index) == Some(&':')
                && matches!(chars.get(index + 1), Some(' ' | '\t'))
            {
                out.push('\\');
                out.push(':');
                index += 1;
            }
            at = At::Mid;
            if index >= chars.len() {
                break;
            }
        }
        let ch = chars[index];
        if ch == '\n' {
            out.push('\n');
            index += 1;
            at = At::BlockStart;
            continue;
        }
        if ch == '.' {
            let mut run = 1;
            while index + run < chars.len() && chars[index + run] == '.' {
                run += 1;
            }
            if run >= 3 {
                for _ in 0..run {
                    out.push('\\');
                    out.push('.');
                }
                index += run;
                continue;
            }
            // `e.g. Github` would come back as one word with a no-break space.
            // The backslash leaves the period and the following space alone.
            // A no-break space is already the glued form. Only an ordinary
            // space would be glued again, so only that space gets a backslash.
            let next_is_space = chars.get(index + 1) == Some(&' ')
                || (index + 1 == chars.len() && followed_by_space);
            if run == 1 && next_is_space && abbreviation_ends(&chars[..=index]) {
                out.push('\\');
                out.push('.');
                index += 1;
                continue;
            }
        }
        if ch == '-'
            && (index + 1 < chars.len() && chars[index + 1] == '-'
                || index > 0 && chars[index - 1] == '-')
        {
            out.push('\\');
            out.push('-');
            index += 1;
            continue;
        }
        if ch == '&'
            && matches!(chars.get(index + 1), Some(next) if next.is_ascii_alphabetic() || *next == '#')
        {
            out.push('\\');
        }
        if ch == '@' {
            let open = index == 0 || !chars[index - 1].is_ascii_alphanumeric();
            let key = matches!(chars.get(index + 1), Some(next) if next.is_ascii_alphanumeric());
            if open && key {
                out.push('\\');
            }
        }
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '['
                | ']'
                | '<'
                | '$'
                | '~'
                | '^'
                | '"'
                | '\''
                | '\u{2018}'
                | '\u{2019}'
                | '\u{201c}'
                | '\u{201d}'
        ) {
            out.push('\\');
        }
        out.push(ch);
        index += 1;
    }
    (out, at)
}

/// A block marker at the start of a line, written so pandoc reads it as text.
fn block_marker(chars: &[char]) -> Option<(usize, String)> {
    if chars.is_empty() {
        return None;
    }
    let first = chars[0];
    if matches!(first, '-' | '*' | '_') {
        let mut run = 0;
        while run < chars.len() && chars[run] == first {
            run += 1;
        }
        if run >= 3 && chars[run..].iter().all(|ch| *ch == ' ' || *ch == '\t') {
            let mut escaped = String::new();
            for _ in 0..run {
                escaped.push('\\');
                escaped.push(first);
            }
            escaped.extend(chars[run..].iter());
            return Some((chars.len(), escaped));
        }
    }
    if first == '#' {
        return Some((1, "\\#".to_string()));
    }
    if first == '|' {
        return Some((1, "\\|".to_string()));
    }
    if first == '>' {
        return Some((1, "\\>".to_string()));
    }
    if matches!(first, '+' | '-' | '*') {
        let next = chars.get(1).copied();
        if next.is_none() || next == Some(' ') || next == Some('\t') {
            return Some((1, format!("\\{first}")));
        }
    }
    if chars.len() >= 3 && chars[0] == '(' && chars[1] == '@' && chars[2] == ')' {
        let after = chars.get(3).copied();
        if after.is_none() || after == Some(' ') || after == Some('\t') {
            return Some((3, "\\(@)".to_string()));
        }
    }
    if chars[0] == '(' {
        if let Some(end) = paren_marker(chars) {
            let body: String = chars[1..end].iter().collect();
            return Some((end + 1, format!("\\({body})")));
        }
    }
    if let Some(end) = dot_marker(chars) {
        let body: String = chars[..end].iter().collect();
        let delim = chars[end];
        return Some((end + 1, format!("{body}\\{delim}")));
    }
    None
}

fn paren_marker(chars: &[char]) -> Option<usize> {
    let kind = chars.get(1).copied()?;
    let digit = kind.is_ascii_digit();
    let letter = kind.is_ascii_alphabetic();
    if !digit && !letter {
        return None;
    }
    let mut index = 1;
    while index < chars.len()
        && ((digit && chars[index].is_ascii_digit())
            || (letter && chars[index].is_ascii_alphabetic()))
    {
        index += 1;
    }
    if chars.get(index) == Some(&')') && ends_marker(chars.get(index + 1).copied()) {
        Some(index)
    } else {
        None
    }
}

fn dot_marker(chars: &[char]) -> Option<usize> {
    let kind = chars.first().copied()?;
    let digit = kind.is_ascii_digit();
    let letter = kind.is_ascii_alphabetic();
    if !digit && !letter {
        return None;
    }
    let mut index = 0;
    while index < chars.len()
        && ((digit && chars[index].is_ascii_digit())
            || (letter && chars[index].is_ascii_alphabetic()))
    {
        index += 1;
    }
    if matches!(chars.get(index), Some('.' | ')')) && ends_marker(chars.get(index + 1).copied()) {
        Some(index)
    } else {
        None
    }
}

fn ends_marker(next: Option<char>) -> bool {
    next.is_none() || next == Some(' ') || next == Some('\t')
}
