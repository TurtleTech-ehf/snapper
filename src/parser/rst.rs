use crate::parser::plaintext::{has_edge_blank, sentence_ends_in_wide_blank};
use crate::parser::{
    ByteSpan, FormatParser, Line, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    join_prose_gap, span::trim_line_text,
};

/// Language of `.. code-block:: LANG`, `.. sourcecode:: LANG`, or
/// `.. code:: LANG`. `None` when the line is something else, `Some(None)`
/// when it names no language.
fn code_directive_lang(text: &str) -> Option<Option<&str>> {
    let name = rst_directive_name(text)?;
    if !matches!(name.as_str(), "code-block" | "sourcecode" | "code") {
        return None;
    }
    let lang = text.split_once("::")?.1.trim();
    let word = lang
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'.' | b'-'));
    word.then_some(Some(lang).filter(|lang| !lang.is_empty()))
}

/// Length of a Docutils simple name: letters and digits, with single
/// `-._+:` between them.
fn simple_name_len(text: &str) -> usize {
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            end = i + c.len_utf8();
        } else if i != end || i == 0 || !matches!(c, '-' | '.' | '_' | '+' | ':') {
            break;
        }
    }
    end
}

/// Length of one option of an option list: `-a`, `+v FILE`, `--long=<arg>`,
/// or `/V`.
fn option_len(text: &str) -> Option<usize> {
    let word = |s: &str| {
        s.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
            .unwrap_or(s.len())
    };
    let (prefix, long) = if text.starts_with("--") {
        (2, true)
    } else if text.starts_with('/') {
        (1, true)
    } else if text.starts_with(['-', '+']) {
        (1, false)
    } else {
        return None;
    };
    let name = &text[prefix..];
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let end = prefix + if long { word(name) } else { 1 };
    let rest = &text[end..];
    let gap = usize::from(rest.starts_with(' ') || (long && rest.starts_with('=')));
    if long && gap == 0 {
        return Some(end);
    }
    let arg = &rest[gap..];
    let len = if let Some(inner) = arg.strip_prefix('<') {
        inner
            .find(['<', '>'])
            .filter(|&at| at > 0 && inner[at..].starts_with('>'))
            .map(|at| at + 2)
    } else {
        arg.starts_with(|c: char| c.is_ascii_alphabetic())
            .then(|| word(arg))
    };
    Some(end + len.map_or(0, |len| gap + len))
}

pub struct RstParser;

impl FormatParser for RstParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let lines = iter_lines(input);
        let mut parser = BlockParser::new(input, &lines);
        while let Some(body) = parser.bodies.pop() {
            if body.at < body.end {
                parser.element(body);
            }
        }
        parser.out.flush();
        parser.out.regions
    }
}

/// Lines that Docutils parses on their own: the document, a list item, a
/// block quote, the content of a directive.
#[derive(Clone, Copy)]
struct Body {
    at: usize,
    end: usize,
    /// Column of the text. Deeper lines are a block quote in it.
    col: usize,
    /// Bytes in front of the text on line `at`, when the marker of the item
    /// or the directive is on that line.
    first: Option<usize>,
    kind: Kind,
    /// Line `at` follows a paragraph without a blank line. Docutils reads it
    /// as more text of that paragraph.
    after_text: bool,
    /// Markers in front of the text on line `at`.
    markers: usize,
    /// First block of a definition. Its text stays as it is up to the first
    /// blank line.
    definition: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    /// Field lines up to the first blank line are options of a directive.
    Options,
    /// The values of fields are text (`.. meta::`).
    Meta,
}

/// Each marker on a line opens a body in the one before it. Past this many
/// the lines stay as they are.
const MAX_MARKERS_ON_LINE: usize = 16;

/// Indent of a line.
#[derive(Clone, Copy)]
struct Indent {
    /// Column of the first character. Tab stops are eight columns apart.
    col: usize,
    /// Bytes in front of the first character.
    bytes: usize,
}

fn measure_indent(text: &str) -> Indent {
    let bytes = text.len() - text.trim_start_matches([' ', '\t']).len();
    let col =
        text.as_bytes()[..bytes].iter().fold(
            0,
            |col, &b| if b == b'\t' { col / 8 * 8 + 8 } else { col + 1 },
        );
    Indent { col, bytes }
}

/// Text of a line from a column on, with its tabs expanded.
struct View {
    text: String,
    /// Byte offset in the line for each byte offset in `text`. Empty when the
    /// line has no tab and the two differ by a constant.
    offsets: Vec<usize>,
    base: usize,
}

impl View {
    fn new(line: &str, base: usize, col: usize) -> Self {
        let rest = &line[base..];
        if !rest.contains('\t') {
            return Self {
                text: rest.trim_end().to_string(),
                offsets: Vec::new(),
                base,
            };
        }
        let mut text = String::with_capacity(rest.len() + 8);
        let mut offsets = Vec::with_capacity(rest.len() + 8);
        let mut at = col;
        for (i, c) in rest.trim_end().char_indices() {
            let width = if c == '\t' { 8 - at % 8 } else { 1 };
            for _ in 0..width {
                let c = if c == '\t' { ' ' } else { c };
                offsets.resize(offsets.len() + c.len_utf8(), base + i);
                text.push(c);
            }
            at += width;
        }
        offsets.push(base + rest.trim_end().len());
        Self {
            text,
            offsets,
            base,
        }
    }

    /// Byte offset in the line of byte `at` of the expanded text.
    fn offset(&self, at: usize) -> usize {
        self.offsets.get(at).copied().unwrap_or(self.base + at)
    }
}

struct Builder<'a> {
    input: &'a str,
    regions: Vec<SpannedRegion>,
    prose: ProseBuf,
    span: Option<ByteSpan>,
}

impl Builder<'_> {
    fn flush(&mut self) {
        flush_prose_spanned(&mut self.prose, &mut self.span, &mut self.regions);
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
        // The reflow stage puts text that starts with one of these on the
        // line above it, unless the line end is a region of its own.
        let pulled_up = line
            .text
            .trim_start()
            .starts_with(['$', '`', ')', ']', '}']);
        let mut end_of_line = None;
        if pulled_up && let Some(span) = &mut self.span {
            let text = self.input[span.start..span.end].trim_end_matches(['\n', '\r']);
            end_of_line = Some((span.start + text.len(), span.end));
            span.end = span.start + text.len();
        }
        self.flush();
        if let Some((start, end)) = end_of_line {
            self.slice(start, end);
        }
        self.slice(line.start, line.end);
    }

    /// Emit a marker without text. Its line end is a region of its own.
    fn keep_marker(&mut self, line: &Line<'_>) {
        self.flush();
        self.slice(line.start, line.start + line.text.len());
        self.slice(line.start + line.text.len(), line.end);
    }

    /// Hold `line.text[from..]` as prose, joined to what is held already.
    fn push(&mut self, line: &Line<'_>, from: usize) {
        if !self.prose.is_empty() {
            join_prose_gap(&mut self.prose);
        }
        // A no-break space or a wide space at either end is part of the text.
        self.prose.push_str(trim_line_text(&line.text[from..]));
        match &mut self.span {
            Some(span) => span.end = line.end,
            None => self.span = Some(ByteSpan::new(line.start + from, line.end)),
        }
    }
}

/// The block grammar of Docutils (`parsers/rst/states.py`).
///
/// A body holds elements, and an element can hold bodies. The bodies that
/// wait for their turn are on a stack, the innermost one last.
struct BlockParser<'a> {
    lines: &'a [Line<'a>],
    indent: Vec<Indent>,
    /// First line at or behind `i` that is not blank.
    solid: Vec<usize>,
    out: Builder<'a>,
    bodies: Vec<Body>,
    pragma_off: bool,
    allow_rfc2822: bool,
    /// End of a paragraph in which a line looks like another element. For
    /// Docutils the lines up to here are text, whatever they look like.
    text_until: usize,
    /// Line and column at which such a paragraph ends in `::`, so that a
    /// literal block follows.
    literal_at: Option<(usize, usize)>,
    /// End of the list with mixed numbers that is being read.
    mixed_until: usize,
}

impl<'a> BlockParser<'a> {
    fn new(input: &'a str, lines: &'a [Line<'a>]) -> Self {
        let mut solid = vec![lines.len(); lines.len() + 1];
        for (i, line) in lines.iter().enumerate().rev() {
            solid[i] = if line.text.trim().is_empty() {
                solid[i + 1]
            } else {
                i
            };
        }
        Self {
            lines,
            indent: lines.iter().map(|line| measure_indent(line.text)).collect(),
            solid,
            out: Builder {
                input,
                regions: Vec::new(),
                prose: ProseBuf::default(),
                span: None,
            },
            bodies: vec![Body {
                at: 0,
                end: lines.len(),
                col: 0,
                first: None,
                kind: Kind::Plain,
                after_text: false,
                markers: 0,
                definition: false,
            }],
            pragma_off: false,
            allow_rfc2822: true,
            text_until: 0,
            literal_at: None,
            mixed_until: 0,
        }
    }

    fn is_blank(&self, i: usize) -> bool {
        self.solid[i] != i
    }

    /// End of the lines behind `i` that are blank or start at `col` or
    /// deeper. Blank lines at the end stay with the parent.
    fn extent(&self, i: usize, end: usize, col: usize) -> usize {
        let mut last = i + 1;
        while last < end {
            let next = self.solid[last];
            if next >= end || self.indent[next].col < col {
                break;
            }
            last = next + 1;
        }
        last
    }

    /// The same up to the first blank line.
    fn block_extent(&self, i: usize, end: usize, col: usize) -> usize {
        let mut last = i + 1;
        while last < end && !self.is_blank(last) && self.indent[last].col >= col {
            last += 1;
        }
        last
    }

    /// Smallest indent of the lines `from..to`.
    fn least_indent(&self, from: usize, to: usize) -> Option<usize> {
        let mut least: Option<usize> = None;
        let mut at = from;
        while at < to && self.solid[at] < to {
            let col = self.indent[self.solid[at]].col;
            least = Some(least.map_or(col, |l| l.min(col)));
            at = self.solid[at] + 1;
        }
        least
    }

    fn keep_lines(&mut self, from: usize, to: usize) {
        for line in &self.lines[from..to] {
            self.out.keep(line);
        }
    }

    /// Go on with `body` at line `at`, behind the bodies that are put on the
    /// stack after this one.
    fn resume(&mut self, body: Body, at: usize) {
        self.bodies.push(Body {
            at,
            first: None,
            after_text: false,
            markers: 0,
            ..body
        });
    }

    /// Emit the element that starts at `body.at`.
    fn element(&mut self, body: Body) {
        let i = body.at;
        let body = Body {
            after_text: i < self.text_until,
            ..body
        };
        let line = &self.lines[i];
        if self.literal_at == Some((i, body.col)) {
            self.literal_at = None;
            let end = self.literal_end(body, i);
            if end > i {
                self.resume(body, end);
                return;
            }
        }
        if self.is_blank(i) {
            self.out.flush();
            self.out
                .regions
                .push(SpannedRegion::blank(self.out.input, line.span()));
            let kind = match body.kind {
                Kind::Options => Kind::Plain,
                kind => kind,
            };
            self.resume(
                Body {
                    kind,
                    definition: false,
                    ..body
                },
                i + 1,
            );
            return;
        }
        let pragma = super::check_pragma(line.text);
        if let Some(on) = pragma {
            self.pragma_off = !on;
        }
        if pragma.is_some() || self.pragma_off {
            self.out.keep(line);
            self.resume(body, i + 1);
            return;
        }
        if body.first.is_none() && self.indent[i].col > body.col {
            // A block quote, or text that is indented by mistake.
            let end = self.extent(i, body.end, body.col + 1);
            let col = self.least_indent(i, end).unwrap_or(body.col + 1);
            self.resume(body, end);
            self.bodies.push(Body {
                end,
                col,
                after_text: false,
                ..body
            });
            return;
        }
        if body.markers > MAX_MARKERS_ON_LINE {
            self.keep_lines(i, body.end);
            return;
        }

        let base = body.first.unwrap_or(self.indent[i].bytes);
        let view = View::new(line.text, base, self.column(i, base));
        let text = view.text.as_str();

        if text.starts_with(|c: char| c.is_whitespace()) {
            // A wide space is text, whatever comes behind it.
            self.text(body, text);
            return;
        }

        // Docutils RFC2822Body: `Name: value`, only as the first construct.
        if std::mem::take(&mut self.allow_rfc2822)
            && body.first.is_none()
            && let Some(marker) = rst_rfc2822_marker_len(text)
            && marker < text.len()
            && self.extent(i, body.end, body.col + 1) == i + 1
        {
            // Docutils reads a paragraph, so the text does not hang.
            self.allow_rfc2822 = true;
            let from = view.offset(marker);
            self.out.flush();
            self.out.slice(line.start, line.start + from);
            self.out.push(line, from);
            self.out.flush();
            self.resume(body, i + 1);
            return;
        }
        let marker = rst_field_marker_len(text);
        let subtitle = marker.is_some_and(|len| rst_bibliographic_body_field(text[..len].trim()));
        if body.kind == Kind::Options && marker.is_some() && !subtitle {
            let end = self.block_extent(i, body.end, 0);
            self.keep_lines(i, end);
            self.resume(body, end);
            return;
        }
        if let Some(marker) = self.list_marker(body, text)
            && (!body.after_text || rst_docutils_bullet_interrupts_paragraph(text))
        {
            let body = Body {
                after_text: false,
                ..body
            };
            let known = body_col_behind(text, marker);
            let col = known.map(|chars| self.column(i, base) + chars);
            self.item(body, &view, marker, col, Kind::Plain);
            return;
        }
        if let Some(marker) = marker {
            self.field(body, &view, marker);
            return;
        }
        if let Some(marker) = rst_option_column_len(text)
            && (marker < text.len() || self.extent(i, body.end, body.col + 1) > i + 1)
        {
            self.item(body, &view, marker, None, Kind::Plain);
            return;
        }
        if is_rst_doctest_opener(text) {
            let alone = is_rst_empty_doctest_opener(text);
            let end = if alone {
                i + 1
            } else {
                self.block_extent(i, body.end, 0)
            };
            self.out.flush();
            self.out.slice(line.start, self.lines[end - 1].end);
            self.resume(body, end);
            return;
        }
        if let Some(marker) = rst_line_block_marker_len(text) {
            self.line_block(body, &view, marker);
            return;
        }
        if let Some(end) = self.table(body, text) {
            for row in i..end {
                if self.is_blank(row) {
                    self.out.flush();
                    let blank = SpannedRegion::blank(self.out.input, self.lines[row].span());
                    self.out.regions.push(blank);
                } else {
                    self.out.keep(&self.lines[row]);
                }
            }
            self.resume(body, end);
            return;
        }
        if is_explicit_markup(text) {
            // The `::` at the end of such a paragraph opens a literal block,
            // so what follows is not the content of a directive.
            match self.literal_at {
                Some((literal, col)) if col == body.col && i < literal => {
                    self.keep_lines(i, literal);
                    self.resume(body, literal);
                }
                _ => self.explicit(body, &view),
            }
            return;
        }
        if is_rst_anonymous_target(text) {
            let end = self.block_extent(i, body.end, body.col + 1);
            self.keep_lines(i, end);
            self.resume(body, end);
            return;
        }
        if is_rst_jinja_statement(text) {
            self.out.keep(line);
            self.resume(body, i + 1);
            self.text_goes_on(i + 1, body.end, body.col);
            return;
        }
        if text != "::" && (is_underline(text) || text.starts_with('+')) {
            // A transition, or the line above a title. A title may be
            // indented there.
            let titled = i + 2 < body.end
                && is_underline(text)
                && self.lines[i + 2].text.trim_end() == line.text.trim_end();
            let end = if titled { i + 3 } else { i + 1 };
            self.keep_lines(i, end);
            self.resume(body, end);
            // Three characters are too few for a rule, and `+--+` is none.
            if !titled && (text.len() < 4 || text.starts_with('+')) {
                self.text_goes_on(end, body.end, body.col);
            }
            return;
        }
        self.text(body, text);
    }

    /// Column of byte `at` of line `i`.
    fn column(&self, i: usize, at: usize) -> usize {
        self.lines[i].text[..at].chars().fold(
            0,
            |col, c| {
                if c == '\t' { col / 8 * 8 + 8 } else { col + 1 }
            },
        )
    }

    /// Length of a bullet or an enumerator at the start of `text`.
    fn list_marker(&mut self, body: Body, text: &str) -> Option<usize> {
        let bare = rst_one_list_marker_len(text)?;
        let blanks = text[bare..].len() - text[bare..].trim_start_matches(' ').len();
        let marker = bare + blanks;
        if rst_enumerator_marker_len(text).is_some() && !self.enumerates(body, text) {
            return None;
        }
        Some(marker)
    }

    /// Docutils `is_enumerated_list_item`: `3. text` is an item when the line
    /// below it is blank, indented, or the next item. Otherwise it is text.
    fn enumerates(&mut self, body: Body, text: &str) -> bool {
        let next = body.at + 1;
        if next >= body.end || self.is_blank(next) || self.indent[next].col > body.col {
            return true;
        }
        if self.indent[next].col < body.col {
            return true;
        }
        let below = &self.lines[next].text[self.indent[next].bytes..];
        next_enumerator(text).is_some_and(|marker| below.starts_with(&marker))
            || below.starts_with("#. ")
            || self.is_mixed_list(body)
    }

    /// Lines that each start with a number of another kind than the line above
    /// (`a.`, `(1)`, `i.`). Docutils reads them as text, but nobody means that.
    fn is_mixed_list(&mut self, body: Body) -> bool {
        let i = body.at;
        if i < self.mixed_until {
            return true;
        }
        let mut last = None;
        let mut end = i;
        while end < body.end && !self.is_blank(end) {
            let from = match body.first {
                Some(first) if end == i => first,
                _ if self.indent[end].col == body.col => self.indent[end].bytes,
                _ => return false,
            };
            let text = &self.lines[end].text[from..];
            let style = enumerator_style(text);
            if rst_enumerator_marker_len(text).is_none() || last == Some(style) {
                return false;
            }
            last = Some(style);
            end += 1;
        }
        self.mixed_until = end;
        true
    }

    /// An element whose first text may stand behind its marker. `col` is the
    /// column of its text when the marker sets it. Otherwise the lines below
    /// the first one do.
    fn item(&mut self, body: Body, view: &View, marker: usize, col: Option<usize>, kind: Kind) {
        let i = body.at;
        let end = self.extent(i, body.end, col.unwrap_or(body.col + 1));
        let below = self.least_indent(i + 1, end);
        let has_text = marker < view.text.len();
        self.resume(body, end);
        if !has_text || body.after_text {
            self.out.keep_marker(&self.lines[i]);
            // The lines right below go on with the text of the first line.
            if let Some(col) = below.filter(|_| has_text && !self.is_blank(i + 1)) {
                self.text_goes_on(i + 1, end, col);
            }
            self.bodies.push(Body {
                at: i + 1,
                end,
                col: below.unwrap_or(0),
                first: None,
                kind,
                after_text: false,
                markers: 0,
                definition: body.definition,
            });
            return;
        }
        let first = view.offset(marker);
        self.bodies.push(Body {
            at: i,
            end,
            col: col.or(below).unwrap_or_else(|| self.column(i, first)),
            first: Some(first),
            kind,
            after_text: false,
            markers: body.markers + 1,
            definition: body.definition,
        });
    }

    /// `:name: value`. Most values stay on the line of the name.
    fn field(&mut self, body: Body, view: &View, marker: usize) {
        let name = view.text[..marker].trim();
        let interior_colon = name
            .strip_prefix(':')
            .and_then(|s| s.strip_suffix(':'))
            .is_some_and(|inner| inner.contains(':'));
        let hangs = interior_colon || body.kind == Kind::Meta || rst_bibliographic_body_field(name);
        let body = Body {
            after_text: !hangs,
            ..body
        };
        self.item(body, view, marker, None, Kind::Plain);
    }

    /// `| text`, with the lines the text goes on over.
    fn line_block(&mut self, body: Body, view: &View, marker: usize) {
        let i = body.at;
        let end = self.block_extent(i, body.end, body.col + 1);
        self.resume(body, end);
        if marker >= view.text.len() || body.after_text {
            self.keep_lines(i, end);
            return;
        }
        let text = Body {
            end,
            first: Some(view.offset(marker)),
            ..body
        };
        self.paragraph(text, end, false);
    }

    /// End of the table that starts at `body.at`, if one does.
    fn table(&self, body: Body, text: &str) -> Option<usize> {
        let lines = &self.lines[..body.end];
        if is_rst_grid_table_top(text) {
            return Some(rst_grid_table_end(lines, body.at) + 1);
        }
        if is_simple_table_border(text) {
            return Some(simple_table_end(lines, body.at).unwrap_or(body.at) + 1);
        }
        None
    }

    /// `.. ` in front of a footnote, a target, a directive, or a comment.
    fn explicit(&mut self, body: Body, view: &View) {
        let i = body.at;
        let text = view.text.as_str();
        if let Some(marker) = rst_footnote_citation_marker_len(text) {
            self.item(body, view, marker, None, Kind::Plain);
            return;
        }
        if let Some(marker) = rst_substitution_replace_marker_len(text) {
            self.item(body, view, marker, None, Kind::Plain);
            return;
        }
        let end = self.extent(i, body.end, body.col + 1);
        if let Some(name) = rst_directive_name(text) {
            self.directive(body, view, &name, end);
            return;
        }
        let end = if is_substitution_definition(text) {
            end
        } else {
            // A target or a comment.
            self.block_extent(i, body.end, body.col + 1)
        };
        self.keep_lines(i, end);
        self.resume(body, end);
    }

    fn directive(&mut self, body: Body, view: &View, name: &str, end: usize) {
        let i = body.at;
        let text = view.text.as_str();
        let line = &self.lines[i];
        if let Some(lang) = code_directive_lang(text) {
            let lang = lang.map(str::to_string);
            let behind = self.solid[end].min(body.end);
            self.out.flush();
            self.out.regions.push(SpannedRegion::code(
                self.out.input,
                lang,
                line.span(),
                ByteSpan::new(line.end, self.lines[end - 1].end),
                ByteSpan::new(self.lines[end - 1].end, self.lines[behind - 1].end),
            ));
            self.resume(body, behind);
            return;
        }
        // Every line end shows in these. Only a text on one line is split,
        // and what such a split leaves behind reads the same.
        if matches!(name, "parsed-literal" | "line-block") {
            let same_line = rst_note_marker_len(text).filter(|&len| len < text.len());
            let split = same_line.map(|len| self.column(i, view.offset(len)));
            let mut solid = (i + 1..end).filter(|&at| !self.is_blank(at));
            let one_line = match split {
                Some(col) => solid.all(|at| self.indent[at].col == col),
                None => solid.nth(1).is_none(),
            };
            if !one_line {
                self.keep_lines(i, end);
                self.resume(body, end);
                return;
            }
        }
        if let Some(marker) = rst_note_marker_len(text) {
            self.item(body, view, marker, None, Kind::Options);
            return;
        }
        self.resume(body, end);
        let content = |at: usize, kind: Kind, col: Option<usize>| Body {
            at,
            end,
            col: col.unwrap_or(0),
            first: None,
            kind,
            after_text: false,
            markers: 0,
            definition: body.definition,
        };
        if is_rst_meta_directive(name) || is_rst_container_directive(name) {
            self.out.keep(line);
            let kind = if is_rst_meta_directive(name) {
                Kind::Meta
            } else {
                Kind::Options
            };
            let col = self.least_indent(i + 1, end);
            self.bodies.push(content(i + 1, kind, col));
            return;
        }
        // The title of a table and the text behind a file name are prose.
        let marker = rst_table_marker_len(text).or_else(|| rst_include_marker_len(text));
        let titled = marker.is_some_and(|marker| marker < text.len());
        let mut head = i + 1;
        if let Some(marker) = marker.filter(|_| titled && !body.after_text) {
            // Lines right below the title are more of it.
            let first = view.offset(marker);
            let col = self.column(i, first);
            while head < end && !self.is_blank(head) && self.indent[head].col == col {
                head += 1;
            }
            let title = Body {
                col,
                first: Some(first),
                ..body
            };
            self.paragraph(title, head, false);
        } else {
            self.out.keep(line);
        }
        if name != "table" && name != "csv-table" {
            self.keep_lines(head, end);
            return;
        }
        // Up to a blank line the title goes on, or options follow.
        let from = head;
        head = self.block_extent(from - 1, end, 0);
        self.keep_lines(from, head);
        let bare = !titled && head == i + 1;
        if name == "table" || bare {
            let col = self.least_indent(head, end);
            let kind = Kind::Plain;
            let mut table = content(head, kind, col);
            if name == "csv-table" {
                // One paragraph in front of the data is a title.
                let first = self.solid[head].min(end);
                table.end = self.block_extent(first, end, 0).min(end);
                let rest = table.end;
                self.bodies.push(content(rest, Kind::Options, col));
            }
            self.bodies.push(table);
        } else {
            self.keep_lines(head, end);
        }
    }

    /// A paragraph, a section title, or a definition.
    fn text(&mut self, body: Body, text: &str) {
        let i = body.at;
        let goes_on =
            |at: usize| at < body.end && !self.is_blank(at) && self.indent[at].col == body.col;
        if goes_on(i + 1) && body.first.is_none() && !self.starts_element(i + 1) {
            // `::` below a longer line is the mark of a literal block.
            let rule = self.lines[i + 1].text.trim();
            let width = text.chars().count();
            let single = width == 1
                && rule.len() == 1
                && rule.starts_with(|c: char| c.is_ascii_punctuation());
            if single || is_underline(rule) && (rule != "::" || width <= 2) {
                self.keep_lines(i, i + 2);
                self.resume(body, i + 2);
                if rule.len() < 4 && width > rule.len() {
                    self.text_goes_on(i + 2, body.end, body.col);
                }
                return;
            }
        }
        let mut end = i + 1;
        let mut stopped = false;
        while goes_on(end) {
            if self.starts_element(end) {
                stopped = true;
                break;
            }
            // Joined into one line, the text above a rule would be a title.
            let line = self.lines[end].text.trim();
            if end > i + 1 && line != "::" && is_underline(line) {
                self.keep_lines(i, end + 1);
                self.resume(body, end + 1);
                self.text_goes_on(end + 1, body.end, body.col);
                return;
            }
            end += 1;
        }
        let below = end < body.end && !self.is_blank(end) && self.indent[end].col > body.col;

        // `3. text` above more text is not an item, but it would be one as
        // soon as it stands alone. The same goes for an option.
        let marker = !text.starts_with(char::is_whitespace)
            && (rst_enumerator_marker_len(text).is_some()
            || rst_option_column_len(text).is_some()
            // The line that names the author of a quotation.
            || (body.col > 0 && (text.starts_with("--") || text.starts_with('\u{2014}'))));
        if text_ends_in_literal(self.lines[end - 1].text) && !stopped {
            if marker {
                self.keep_lines(i, end);
            } else {
                self.paragraph(body, end, true);
            }
            let literal = self.literal_end(body, end);
            self.resume(body, literal);
            return;
        }
        if below && end == i + 1 {
            // A term, with its definition on the lines below.
            self.out.keep(&self.lines[i]);
            let last = self.extent(i, body.end, body.col + 1);
            let col = self.least_indent(i + 1, last).unwrap_or(body.col + 1);
            self.resume(body, last);
            self.bodies.push(Body {
                at: i + 1,
                end: last,
                col,
                first: None,
                kind: Kind::Plain,
                after_text: false,
                markers: 0,
                definition: true,
            });
            return;
        }
        // Text above an indented line would be a term if it were one line.
        if marker || below {
            self.keep_lines(i, end);
        } else {
            self.paragraph(body, end, false);
        }
        self.resume(body, end);
        if stopped {
            self.text_goes_on(end, body.end, body.col);
        }
    }

    /// Line `at` and those right below it are text, whatever they look like.
    fn text_goes_on(&mut self, at: usize, end: usize, col: usize) {
        if at >= self.text_until {
            // It ends at a blank line, or at one with another indent.
            let ends = |&at: &usize| self.is_blank(at) || self.indent[at].col != col;
            self.text_until = (at..end).find(ends).unwrap_or(end);
            let last = self.text_until - 1;
            if last >= at
                && (self.text_until == end || self.is_blank(self.text_until))
                && text_ends_in_literal(self.lines[last].text)
            {
                self.literal_at = Some((self.text_until, col));
            }
        }
    }

    /// Line `i` of a paragraph starts an element as soon as the author puts a
    /// blank line above it. It stays on its own line.
    fn starts_element(&self, i: usize) -> bool {
        let text = &self.lines[i].text[self.indent[i].bytes..];
        super::check_pragma(text).is_some()
            || is_explicit_markup(text)
            || is_rst_doctest_opener(text)
            || is_rst_anonymous_target(text)
            || rst_line_block_marker_len(text).is_some()
            || is_rst_grid_table_top(text.trim_end())
            || is_simple_table_border(&text.replace('\t', " "))
            || is_rst_field_list_line(text.trim_end())
            || text.starts_with(['\u{2022}', '\u{2023}', '\u{2043}'])
    }

    /// Emit the lines `body.at..end` of a paragraph. `literal` says that the
    /// last line ends in the `::` of a literal block.
    fn paragraph(&mut self, body: Body, end: usize, literal: bool) {
        let i = body.at;
        let mut open = false;
        self.out.flush();
        // A line below the first one that stays at its own column would be
        // text of another block when the first one hangs at its marker.
        let tab = (i + 1..end).any(|at| {
            let line = self.lines[at].text;
            line[..self.indent[at].bytes].contains('\t')
        });
        let overlong = longest_sentence(&self.lines[i..end]) > MAX_LINE;
        for at in i..end {
            let line = &self.lines[at];
            let from = match body.first {
                Some(first) if at == i => first,
                _ => self.indent[at].bytes,
            };
            let text = &line.text[from..];
            let hangs = match body.first {
                // The lines below go under the text of the first line. Text
                // that comes later in the body sets another column.
                Some(first) if at == i => {
                    let marker = &line.text[..first];
                    !marker.contains('\t')
                        && crate::reflow::is_hanging_marker(marker)
                        && (self.column(i, first) == body.col
                            || (self.solid[end] >= body.end && !tab))
                }
                _ => !line.text[..from].contains('\t'),
            };
            let kept = body.definition
                || overlong
                || !hangs
                || (literal && at + 1 == end)
                || has_edge_blank(text)
                // How wide a tab is depends on where it stands, and the
                // backslash takes one blank of it.
                || text.contains("\\\t")
                || sentence_ends_in_wide_blank(text)
                || (at > i && stays_on_its_line(text));
            if kept {
                if at > i && rst_docutils_bullet_interrupts_paragraph(text) {
                    self.out.keep_marker(line);
                } else {
                    self.out.keep(line);
                }
                open = false;
                continue;
            }
            if !open {
                self.out.flush();
                self.out.slice(line.start, line.start + from);
                open = true;
            }
            self.out.push(line, from);
        }
    }

    /// Emit the literal block behind the paragraph that ends at `at`.
    fn literal_end(&mut self, body: Body, at: usize) -> usize {
        let first = self.solid[at];
        if first >= body.end {
            return at;
        }
        if self.indent[first].col > body.col {
            let end = self.extent(first, body.end, body.col + 1);
            self.keep_lines(at, end);
            return end;
        }
        let quoted = &self.lines[first].text[self.indent[first].bytes..];
        let Some(quote) = rst_quoted_literal_quote(quoted) else {
            return at;
        };
        if self.indent[first].col < body.col {
            return at;
        }
        for i in at..first {
            self.out.flush();
            let blank = SpannedRegion::blank(self.out.input, self.lines[i].span());
            self.out.regions.push(blank);
        }
        let mut end = first;
        while end < body.end
            && self.indent[end].col == body.col
            && self.lines[end].text.as_bytes().get(self.indent[end].bytes) == Some(&quote)
        {
            end += 1;
        }
        self.keep_lines(first, end);
        end
    }
}

/// Docutils does not read a file with a line of more than 10,000 characters.
const MAX_LINE: usize = 9_000;

/// Characters in the longest stretch without the end of a sentence, which is
/// how long a line can get when `lines` are joined.
fn longest_sentence(lines: &[Line<'_>]) -> usize {
    if lines.iter().map(|line| line.text.len()).sum::<usize>() <= MAX_LINE {
        return 0;
    }
    let (mut longest, mut run, mut ended, mut letters) = (0, 0, false, 0);
    for c in lines.iter().flat_map(|line| line.text.chars().chain([' '])) {
        if c == ' ' && ended {
            run = 0;
        }
        // `J. Doe` goes on behind its full stop.
        ended = matches!(c, '!' | '?') || (c == '.' && letters > 2);
        letters = if c.is_alphanumeric() { letters + 1 } else { 0 };
        run += 1;
        longest = longest.max(run);
    }
    longest
}

/// Characters of `text` up to the text behind a marker of `marker` bytes.
/// `None` when nothing stands behind it.
fn body_col_behind(text: &str, marker: usize) -> Option<usize> {
    (marker < text.len()).then(|| text[..marker].chars().count())
}

fn is_explicit_markup(text: &str) -> bool {
    text.trim_end() == ".." || text.starts_with(".. ") || text.starts_with("..\t")
}

/// `.. |name| directive::`
fn is_substitution_definition(text: &str) -> bool {
    text.strip_prefix("..")
        .map(|rest| rest.trim_start())
        .is_some_and(|rest| rest.starts_with('|') && rest.contains("::"))
}

/// The paragraph ends in `::`, which opens a literal block.
fn text_ends_in_literal(line: &str) -> bool {
    line.trim_end().ends_with("::")
}

/// A line inside a paragraph that is not joined with its neighbours: a rule,
/// a template statement, or a bullet that Docutils readers know on sight.
fn stays_on_its_line(text: &str) -> bool {
    is_underline(text)
        || is_rst_jinja_statement(text)
        || text.starts_with('+')
        || rst_docutils_bullet_interrupts_paragraph(text)
}

/// What tells two numberings apart: the brackets and the kind of number.
fn enumerator_style(text: &str) -> (bool, Option<char>, u8) {
    let open = text.starts_with('(');
    let rest = text.trim_start_matches('(');
    let kind = match rest.chars().next() {
        Some('i' | 'I') => b'i',
        Some(c) if c.is_ascii_digit() => b'1',
        Some(c) if c.is_ascii_lowercase() => b'a',
        Some(c) if c.is_ascii_uppercase() => b'A',
        _ => b'#',
    };
    (open, rest.chars().find(|c| matches!(c, '.' | ')')), kind)
}

/// Marker of the item that follows the enumerator at the start of `text`.
fn next_enumerator(text: &str) -> Option<String> {
    let open = if text.starts_with('(') { "(" } else { "" };
    let rest = &text[open.len()..];
    let len = rest.find(['.', ')'])?;
    let (word, close) = (&rest[..len], &rest[len..len + 1]);
    let next = if let Ok(number) = word.parse::<u64>() {
        number.checked_add(1)?.to_string()
    } else if word == "#" {
        "#".to_string()
    } else if word.len() == 1 && !word.eq_ignore_ascii_case("i") {
        let letter = word.bytes().next()?;
        if letter.eq_ignore_ascii_case(&b'z') {
            return None;
        }
        char::from(letter + 1).to_string()
    } else {
        let roman = to_roman(from_roman(word)? + 1);
        if word.starts_with(|c: char| c.is_ascii_lowercase()) {
            roman.to_ascii_lowercase()
        } else {
            roman
        }
    };
    Some(format!("{open}{next}{close} "))
}

const ROMAN: [(&str, u32); 13] = [
    ("M", 1000),
    ("CM", 900),
    ("D", 500),
    ("CD", 400),
    ("C", 100),
    ("XC", 90),
    ("L", 50),
    ("XL", 40),
    ("X", 10),
    ("IX", 9),
    ("V", 5),
    ("IV", 4),
    ("I", 1),
];

fn from_roman(word: &str) -> Option<u32> {
    let word = word.to_ascii_uppercase();
    let mut rest = word.as_str();
    let mut value = 0;
    for (digits, worth) in ROMAN {
        while let Some(behind) = rest.strip_prefix(digits) {
            rest = behind;
            value += worth;
        }
    }
    (rest.is_empty() && value > 0).then_some(value)
}

fn to_roman(mut value: u32) -> String {
    let mut out = String::new();
    for (digits, worth) in ROMAN {
        while value >= worth {
            out.push_str(digits);
            value -= worth;
        }
    }
    out
}

/// Docutils `Body.patterns['doctest']`: `>>>( +|$)`.
/// Prompt-only `>>>` and `>>> ` plus command both open a block; `>>>print` does not.
pub(crate) fn is_rst_doctest_opener(trimmed: &str) -> bool {
    trimmed == ">>>" || trimmed.starts_with(">>> ")
}

/// Lone `>>>` / `>>> ` (spaces only) at EOL. No command, so the next
/// line is not doctest output (GitHub #331).
fn is_rst_empty_doctest_opener(trimmed: &str) -> bool {
    trimmed
        .strip_prefix(">>>")
        .is_some_and(|rest| rest.trim().is_empty())
}

/// Docutils `Body.patterns['anonymous']`: `__( +|$)`.
/// Sibling of `..` explicit markup. `__https` (no space) is not a target.
pub(crate) fn is_rst_anonymous_target(trimmed: &str) -> bool {
    trimmed == "__" || trimmed.starts_with("__ ")
}

/// Whole-line Jinja statement: `{%` … `%}` with optional whitespace-control
/// `-`/`+` on either brace (`{%-`, `{%+`, `-%}`, `+%}`).
///
/// Kanged from Jinja2 / sphinx-jinja block delimiters (`block_start_string`
/// / `block_end_string`), not a pandoc RST parse (GitHub #196).
pub(crate) fn is_rst_jinja_statement(trimmed: &str) -> bool {
    let s = trimmed.trim_end();
    // `{%-` / `{%+` / `-%}` / `+%}` still start with `{%` and end with `%}`.
    s.starts_with("{%") && s.ends_with("%}")
}

/// Byte length of a Docutils footnote or citation opener on `line`,
/// including leading indent and the space after `]`.
/// `None` when the line is a comment or other explicit markup.
pub(crate) fn rst_footnote_citation_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let rest = line[indent..].strip_prefix("..")?;
    let label = rest.trim_start_matches(' ').strip_prefix('[')?;
    if !rest.starts_with(' ') {
        return None;
    }
    let len = match label.chars().next()? {
        '*' => 1,
        '#' => 1 + simple_name_len(&label[1..]),
        _ => simple_name_len(label),
    };
    let behind = label[len..].strip_prefix(']').filter(|_| len > 0)?;
    let text = behind.trim_start_matches(' ');
    (text.is_empty() || text.len() < behind.len()).then_some(line.len() - text.len())
}

/// Docutils directive name on a `.. name::` line, ASCII-lowercased.
/// `None` when the line is not an explicit-markup directive.
fn rst_directive_name(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("..")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let rest = rest.trim_start();
    let name_end = rest.find("::")?;
    // `name::` in front of a blank or the end, with `c:function` for a name.
    let behind = &rest[name_end + 2..];
    if !behind.is_empty() && !behind.starts_with([' ', '\t']) {
        return None;
    }
    let name = rest[..name_end].trim_end_matches(' ');
    let valid = name.starts_with(char::is_alphanumeric)
        && name.ends_with(char::is_alphanumeric)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | ':'));
    valid.then(|| name.to_lowercase())
}

/// Docutils specific admonitions plus leftover body.py names with no
/// arguments (epigraph / highlights / pull-quote / compound / header /
/// footer / parsed-literal / line-block): same-line text after `::` is
/// the first nested-parsed body paragraph (GitHub #349 / #351 / #422 /
/// #426 / #430). `title` is the same no-argument class here.
/// `admonition` / `rubric` / `topic` / `sidebar` / `list-table` /
/// `contents` take a title argument and are not in this set.
fn is_rst_specific_admonition(name: &str) -> bool {
    matches!(
        name,
        "note"
            | "warning"
            | "caution"
            | "danger"
            | "tip"
            | "important"
            | "hint"
            | "error"
            | "attention"
            | "epigraph"
            | "highlights"
            | "pull-quote"
            | "compound"
            | "header"
            | "footer"
            | "parsed-literal"
            | "line-block"
            | "title"
    )
}

/// Directives whose same-line text is a title argument, not a body
/// paragraph. The title stays on the directive line.
fn is_rst_title_argument_directive(name: &str) -> bool {
    matches!(
        name,
        "admonition" | "rubric" | "topic" | "sidebar" | "list-table" | "contents"
    )
}

/// Docutils admonitions plus figure/topic/sidebar/container: bodies
/// nested-parse, so hang + reflow. Leftover body.py names in
/// `is_rst_specific_admonition` (including parsed-literal / line-block)
/// are the same class. Option fields stay Structure via the field-list
/// arm. Other directive names stay opaque. GitHub #386 / #426 / #430.
/// `meta` is a sibling leftover: its body is a field list, not a
/// nested-parsed paragraph (GitHub #434).
fn is_rst_container_directive(name: &str) -> bool {
    is_rst_specific_admonition(name)
        || is_rst_title_argument_directive(name)
        || matches!(name, "figure" | "container" | "class")
}

/// Docutils `meta` directive. Takes no argument; the body is a field
/// list whose values are paragraphs (GitHub #434).
/// Docutils bibliographic fields whose same-line value is leftover
/// nested-parsed body (`Abstract` / `Dedication` / compound `Authors`
/// / `Address`). Singular `:Author:` stays whole-line Structure
/// (GitHub #330).
fn rst_bibliographic_body_field(name: &str) -> bool {
    let inner = name
        .strip_prefix(':')
        .and_then(|s| s.strip_suffix(':'))
        .unwrap_or(name);
    matches!(
        inner.to_ascii_lowercase().as_str(),
        "abstract"
            | "dedication"
            | "authors"
            | "address"
            | "subtitle"
            | "copyright"
            | "organization"
            | "contact"
            | "version"
            | "revision"
            | "status"
            | "date"
    )
}

fn is_rst_meta_directive(name: &str) -> bool {
    name == "meta"
}

/// Byte length of a specific-admonition opener (`.. note::` plus
/// following whitespace, including leading indent). `None` when the
/// line is not a no-argument admonition. Body text after the marker
/// is not included, so `Some(s.len())` is the Structure prefix used
/// for hang (GitHub #349).
/// Docutils `table` / `csv-table` title leftover: `.. table::` plus
/// pad. Same-line title is hung Prose. An indented continuation stays
/// Structure until a blank or a table border; the body stays opaque.
fn rst_table_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let trimmed = &line[indent..];
    let rest = trimmed.strip_prefix("..")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let name_off = rest.len() - rest.trim_start().len();
    let after_ws = &rest[name_off..];
    let name_end = after_ws.find("::")?;
    let name = after_ws[..name_end].trim().to_ascii_lowercase();
    if name != "table" && name != "csv-table" {
        return None;
    }
    let colons_at = indent + 2 + name_off + name_end;
    let after_colons = &line[colons_at + 2..];
    let pad = after_colons.len() - after_colons.trim_start().len();
    Some(colons_at + 2 + pad)
}

/// Docutils `include` / `raw` and Sphinx `literalinclude` leftover:
/// `.. include:: filename`, `.. raw:: format`, or
/// `.. literalinclude:: filename` plus pad. Same-line leftover after
/// the first argument is hung Prose.
fn rst_include_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let trimmed = &line[indent..];
    let rest = trimmed.strip_prefix("..")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let name_off = rest.len() - rest.trim_start().len();
    let after_ws = &rest[name_off..];
    let name_end = after_ws.find("::")?;
    let name = after_ws[..name_end].trim().to_ascii_lowercase();
    if name != "include" && name != "raw" && name != "literalinclude" {
        return None;
    }
    let colons_at = indent + 2 + name_off + name_end;
    let after_colons = &line[colons_at + 2..];
    let pad = after_colons.len() - after_colons.trim_start().len();
    let after_pad = &after_colons[pad..];
    if after_pad.is_empty() {
        return None;
    }
    let fname_end = after_pad
        .find(|c: char| c.is_whitespace())
        .unwrap_or(after_pad.len());
    if fname_end == 0 {
        return None;
    }
    let after_fname = &after_pad[fname_end..];
    if after_fname.trim().is_empty() {
        return None;
    }
    let fname_pad = after_fname.len() - after_fname.trim_start().len();
    Some(colons_at + 2 + pad + fname_end + fname_pad)
}

/// Opener of a directive whose text behind the `::` goes on below that text.
/// The reflow stage asks this for the hang, so it also knows the title of a
/// table and what stands behind the file name of an include.
pub(crate) fn rst_admonition_marker_len(line: &str) -> Option<usize> {
    rst_note_marker_len(line)
        .or_else(|| rst_table_marker_len(line))
        .or_else(|| {
            let argument = line.trim_end();
            let len = rst_include_marker_len(&format!("{argument} x"))?;
            (line.len() == len && argument.len() < line.len()).then_some(len)
        })
}

/// `.. note:: ` and the other directives without an argument.
fn rst_note_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let trimmed = &line[indent..];
    let rest = trimmed.strip_prefix("..")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let name_off = rest.len() - rest.trim_start().len();
    let after_ws = &rest[name_off..];
    let name_end = after_ws.find("::")?;
    let name = after_ws[..name_end].trim();
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    if !is_rst_specific_admonition(&name.to_ascii_lowercase()) {
        return None;
    }
    let colons_at = indent + 2 + name_off + name_end;
    let after_colons = &line[colons_at + 2..];
    let pad = after_colons.len() - after_colons.trim_start().len();
    Some(colons_at + 2 + pad)
}

/// Byte length of a Docutils SubstitutionDef `.. |name| replace::`
/// opener (plus following whitespace, including leading indent).
/// `None` when the line is not a replace substitution. Body text after
/// the marker is not included, so `Some(s.len())` is the Structure
/// prefix used for hang (GitHub #417).
pub(crate) fn rst_substitution_replace_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let trimmed = &line[indent..];
    let rest = trimmed.strip_prefix("..")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let ws_after_dots = rest.len() - rest.trim_start().len();
    let after_ws = &rest[ws_after_dots..];
    let after_open = after_ws.strip_prefix('|')?;
    let name_end = after_open.find('|')?;
    if name_end == 0 {
        return None;
    }
    let after_close = &after_open[name_end + 1..];
    let mid_ws = after_close.len() - after_close.trim_start().len();
    if mid_ws == 0 {
        return None;
    }
    let after_mid = &after_close[mid_ws..];
    // `get` not `[..len]`: a mid-character slice panics (GitHub #459).
    let kind_len = if after_mid
        .get(..9)
        .is_some_and(|h| h.eq_ignore_ascii_case("replace::") || h.eq_ignore_ascii_case("unicode::"))
    {
        9
    } else if after_mid
        .get(..6)
        .is_some_and(|h| h.eq_ignore_ascii_case("date::"))
    {
        6
    } else {
        return None;
    };
    let after_colons = &after_mid[kind_len..];
    let pad = after_colons.len() - after_colons.trim_start().len();
    Some(indent + 2 + ws_after_dots + 1 + name_end + 1 + mid_ws + kind_len + pad)
}

/// True when `trimmed` is an RST comment opener, not a `.. name::`
/// directive and not a footnote/citation (`.. [1]`, `.. [CIT2002]`).
/// Bare `..` (no trailing space) is a valid opener; so is `.. text`.
pub(crate) fn is_rst_comment_opener(trimmed: &str) -> bool {
    if trimmed.contains("::") {
        return false;
    }
    if rst_footnote_citation_marker_len(trimmed).is_some() {
        return false;
    }
    trimmed == ".." || trimmed.starts_with(".. ") || trimmed.starts_with("..\t")
}

/// Comment openers pandoc's RST reader drops (zero blocks). Hyperlink
/// targets (`.. _name:`) and footnotes (`.. [1]`) start with `..` but
/// survive the reader, so they are not a drop.
#[cfg_attr(not(feature = "pandoc"), allow(dead_code))]
pub(crate) fn is_rst_dropped_comment_opener(trimmed: &str) -> bool {
    if !is_rst_comment_opener(trimmed) {
        return false;
    }
    let after = trimmed.strip_prefix("..").unwrap_or("").trim_start();
    if after.is_empty() {
        return true;
    }
    !after.starts_with('_') && !after.starts_with('[')
}

/// Source has an RST `..` comment that `pandoc -f rst` would delete.
#[cfg_attr(not(feature = "pandoc"), allow(dead_code))]
pub(crate) fn source_has_dropped_rst_comments(input: &str) -> bool {
    input
        .lines()
        .any(|line| is_rst_dropped_comment_opener(line.trim_start()))
}

/// True when `trimmed` is an RST field-list item (`:name: value`,
/// interior-colon `:py:mod: value`, or empty `:name:` at EOL).
/// Docutils `field_marker` is
/// `:(?![: ])([^:\\]|\\.|:(?!([ `]|$)))*(?<! ):( +|$)`.
/// `:role:`text`` is interpreted text, not a field
/// (GitHub #126 / #330 / #341).
pub(crate) fn is_rst_field_list_line(trimmed: &str) -> bool {
    rst_field_marker_end(trimmed).is_some()
}

/// Byte length of a Docutils field marker on `line`, including leading
/// indent and the spaces after the closing colon.
/// Docutils RFC2822Body `Name:( +|$)`. Printable 7-bit except space
/// and `:`. Not `..` / `:field:`.
fn rst_rfc2822_marker_len(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("..") || trimmed.starts_with(':') {
        return None;
    }
    let colon = trimmed.find(':')?;
    let name = &trimmed[..colon];
    if name.is_empty() {
        return None;
    }
    if !name
        .bytes()
        .all(|b| (b'!'..=b'9').contains(&b) || (b';'..=b'~').contains(&b))
    {
        return None;
    }
    let after = &trimmed[colon + 1..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return None;
    }
    // Only leftover bibliographic names hang. A lone `A: ` is prose
    // (oracle / SemBr), not an RFC2822 field.
    if !rst_bibliographic_body_field(name) && !name.eq_ignore_ascii_case("author") {
        return None;
    }
    let lead = line.len() - trimmed.len();
    let spaces = after
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    Some(lead + colon + 1 + spaces)
}

pub(crate) fn rst_field_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    rst_field_marker_end(&line[indent..]).map(|n| indent + n)
}

/// Byte length of the field marker at the start of `trimmed` (no
/// leading indent). Walks the Docutils `field_marker` so an interior
/// colon in the name (`:py:mod:`) is not taken as the closer.
fn rst_field_marker_end(trimmed: &str) -> Option<usize> {
    let bytes = trimmed.as_bytes();
    if bytes.len() < 3 || bytes[0] != b':' {
        return None;
    }
    // `(?![: ])`: first name byte is not `:` or space.
    if bytes[1] == b':' || bytes[1] == b' ' {
        return None;
    }
    // Name body: `([^:\\]|\\.|:(?!([ `]|$)))*`
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return None;
                }
                i += 2;
            }
            b':' => {
                let next = bytes.get(i + 1).copied();
                // Interior colon is `:(?!([ `]|$)`.
                if !matches!(next, None | Some(b' ') | Some(b'`')) {
                    i += 1;
                    continue;
                }
                // Closing colon. `(?<! )`: previous byte is not space.
                if bytes[i - 1] == b' ' {
                    return None;
                }
                let after = i + 1;
                if after == bytes.len() {
                    return Some(after);
                }
                // `( +|$)`, plus the pre-#341 tab-as-separator form.
                if !bytes[after].is_ascii_whitespace() {
                    return None;
                }
                let mut end = after;
                while end < bytes.len() && bytes[end] == b' ' {
                    end += 1;
                }
                return Some(end);
            }
            _ => i += 1,
        }
    }
    None
}

/// Byte length of a Docutils line-block opener on `line`, including
/// leading indent and the spaces after `|`. Pattern: `\|( +|$)`.
/// `| ` / `|` at EOL open a line block; `|cell` does not (GitHub #174).
pub(crate) fn rst_line_block_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let t = &line[indent..];
    if t == "|" {
        return Some(indent + 1);
    }
    let after = t.strip_prefix('|')?;
    let spaces = after.bytes().take_while(|&b| b == b' ').count();
    (spaces > 0).then_some(indent + 1 + spaces)
}

/// Docutils `Body.grid_table_top_pat`: `\+-[-+]+-\+ *$`.
pub(crate) fn is_rst_grid_table_top(trimmed: &str) -> bool {
    let line = trimmed.trim_end_matches(' ');
    line.len() > 4
        && line.starts_with("+-")
        && line.ends_with("-+")
        && line.bytes().all(|b| matches!(b, b'+' | b'-'))
}

/// Byte length of the RST option column on `line`, including leading
/// indent and the two-or-more spaces (or EOL) after the last option.
/// Docutils `Body.option_marker`: `-a`, `--long`, `--input=file`, `/V`.
pub(crate) fn rst_option_column_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let t = &line[indent..];
    let mut end = option_len(t)?;
    while let Some(next) = t[end..].strip_prefix(", ").and_then(option_len) {
        end += 2 + next;
    }
    let blanks = t[end..].len() - t[end..].trim_start_matches(' ').len();
    (blanks > 1 || end + blanks == t.len()).then_some(indent + end + blanks)
}

/// Byte length of one compact RST list opener at the start of `t`
/// (no leading indent). Docutils `Body.patterns` bullet is
/// `[-+*\u2022\u2023\u2043]( +|$)`. ASCII `*` / `-` match a trailing
/// space or EOL. Unicode `•` / `‣` / `⁃` match the same. Lone `+` is a
/// grid-table leftover fragment, not a list opener (GitHub #324).
fn rst_one_list_marker_len(t: &str) -> Option<usize> {
    if t.starts_with("* ") || t.starts_with("- ") {
        return Some(2);
    }
    if t == "*" || t == "-" {
        return Some(1);
    }
    if let Some(after) = t.strip_prefix("+ ") {
        if after.starts_with('-') || after.starts_with('+') {
            return None;
        }
        return Some(2);
    }
    for bullet in ["•", "‣", "⁃"] {
        if t == bullet {
            return Some(bullet.len());
        }
        if t.starts_with(bullet) && t[bullet.len()..].starts_with(' ') {
            return Some(bullet.len() + 1);
        }
    }
    rst_enumerator_marker_len(t)
}

/// Empty ASCII `-`/`*` at EOL and unicode Docutils bullets interrupt an
/// open paragraph. Trailing-space ASCII `* ` / `- ` / `+ ` still follow
/// GitHub #134 (GitHub #324).
fn rst_docutils_bullet_interrupts_paragraph(line: &str) -> bool {
    let t = line.trim_start();
    t == "-" || t == "*" || t.starts_with('•') || t.starts_with('‣') || t.starts_with('⁃')
}

/// Byte length of a compact RST list opener on `line`, including the
/// trailing space: `* `, `- `, `+ ` (not a `+--+` table rule), empty
/// `-`/`*` at EOL, unicode `•`/`‣`/`⁃` plus space or EOL, or a
/// Docutils enumerator (`1.`, `a.`, `i.`, `#.`, `1)`, `(1)`) plus the
/// following space (GitHub #91, #324).
///
/// Same-line nested markers (`- - item`, `- 1. item`) are consumed so
/// the hang is the inner item width. A two-space continuation after
/// `- - ` is a sibling; four spaces stay inside the inner item
/// (GitHub #125).
///
/// Extra spaces after that compact opener (`*  Candidate:`) stay in the
/// hang. Shrinking only the marker to `* Candidate:` leaves a
/// three-space body and child, which Docutils treats as a block quote
/// (GitHub #133).
pub(crate) fn rst_list_marker_len(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start().len();
    let mut pos = indent;
    let mut found = false;
    while let Some(n) = rst_one_list_marker_len(&line[pos..]) {
        pos += n;
        found = true;
    }
    if found {
        while pos < line.len() && line.as_bytes()[pos] == b' ' {
            pos += 1;
        }
    }
    found.then_some(pos)
}

/// Length of a Docutils enumerator plus trailing space, or the marker
/// alone at EOL. Sequences: arabic, single-letter alpha, roman, `#`.
/// Suffixes: `.`, `)`, `(n)`.
fn rst_enumerator_marker_len(t: &str) -> Option<usize> {
    let bytes = t.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let paren = bytes[0] == b'(';
    let mut i = usize::from(paren);
    let enum_start = i;
    // Alpha/roman at EOL (`  A.`) must not steal a hung one-letter sentence.
    // Digits and `#` keep the pre-#91 EOL form (`1.`, `#.`).
    let mut need_space = false;
    if i < bytes.len() && bytes[i] == b'#' {
        i += 1;
    } else if i < bytes.len() && bytes[i].is_ascii_digit() {
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    } else if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        let upper = bytes[i].is_ascii_uppercase();
        let letter_start = i;
        while i < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i].is_ascii_uppercase() == upper
        {
            i += 1;
        }
        let seq = &t[letter_start..i];
        if seq.len() > 1 && !is_rst_roman(seq) {
            return None;
        }
        need_space = true;
    } else {
        return None;
    }
    if i == enum_start {
        return None;
    }
    if paren {
        if bytes.get(i) != Some(&b')') {
            return None;
        }
        i += 1;
    } else if matches!(bytes.get(i), Some(b'.') | Some(b')')) {
        i += 1;
    } else {
        return None;
    }
    if matches!(bytes.get(i), Some(b' ')) {
        Some(i + 1)
    } else if i == t.len() && !need_space {
        Some(i)
    } else {
        None
    }
}

/// Docutils roman enumerator: one case, subtractive 1..=3999 (`i`, `iv`, `xii`).
fn is_rst_roman(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let bytes = s.as_bytes();
    let upper = bytes[0].is_ascii_uppercase();
    if !bytes.iter().all(|&b| {
        b.is_ascii_alphabetic()
            && b.is_ascii_uppercase() == upper
            && matches!(
                b.to_ascii_uppercase(),
                b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M'
            )
    }) {
        return false;
    }
    rst_roman_ok(&s.to_ascii_uppercase())
}

fn rst_roman_ok(u: &str) -> bool {
    let b = u.as_bytes();
    let mut i = 0;
    i = take_roman_repeat(b, i, b'M', 3);
    i = take_roman_place(b, i, b'C', b'D', b'M');
    i = take_roman_place(b, i, b'X', b'L', b'C');
    i = take_roman_place(b, i, b'I', b'V', b'X');
    i == b.len()
}

fn take_roman_repeat(b: &[u8], i: usize, ch: u8, max: usize) -> usize {
    let mut n = 0;
    let mut j = i;
    while j < b.len() && b[j] == ch && n < max {
        j += 1;
        n += 1;
    }
    j
}

fn take_roman_place(b: &[u8], i: usize, one: u8, five: u8, ten: u8) -> usize {
    if i + 1 < b.len() && b[i] == one && (b[i + 1] == ten || b[i + 1] == five) {
        return i + 2;
    }
    let mut j = i;
    if j < b.len() && b[j] == five {
        j += 1;
    }
    take_roman_repeat(b, j, one, 3)
}

/// Docutils quoted-literal quoting characters: printable 7-bit ASCII
/// except alphanumerics (same set as section adornments).
fn is_rst_quote_char(b: u8) -> bool {
    b.is_ascii_graphic() && !b.is_ascii_alphanumeric()
}

/// Quote byte when `line` is a flush quoted-literal line, else `None`.
fn rst_quoted_literal_quote(line: &str) -> Option<u8> {
    let indent = line.len() - line.trim_start().len();
    if indent > 0 {
        return None;
    }
    let b = *line.as_bytes().first()?;
    is_rst_quote_char(b).then_some(b)
}

/// Check if a line is a section underline (2+ repeated punctuation chars).
/// Docutils `Body.patterns['line']` / `pats.nonalphanum7bit`: any printable
/// 7-bit ASCII except alphanumerics (same set as quoted-literal quotes).
/// Body.doctest wins over Body.line: prompt-only `>>>` / `>>> ` are not
/// `>` adornments. `>>>>>` (and `>>` / `>>>>`) stay underlines.
/// Body.explicit wins over Body.line: lone `..` is an empty comment
/// (GitHub #343), not a `.` section underline. `...` / `....` stay underlines.
pub(crate) fn is_underline(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 2 {
        return false;
    }
    if is_rst_doctest_opener(trimmed) {
        return false;
    }
    if is_rst_comment_opener(trimmed) {
        return false;
    }
    let first = trimmed.as_bytes()[0];
    is_rst_quote_char(first) && trimmed.bytes().all(|b| b == first)
}

/// RST simple-table border: `=` column groups separated by spaces
/// (`=====  =====`). A solid `=====` is a section underline, not a table.
/// Wrap skip-cut uses this so leftover `===== =====` cannot park at column 0.
pub(crate) fn is_simple_table_border(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let mut groups = 0u32;
    let mut in_eq = false;
    let mut saw_space_between = false;
    for b in t.bytes() {
        match b {
            b'=' => {
                if !in_eq {
                    groups += 1;
                    in_eq = true;
                }
            }
            b' ' => {
                if in_eq {
                    saw_space_between = true;
                }
                in_eq = false;
            }
            _ => return false,
        }
    }
    saw_space_between && groups >= 2
}

/// Last line of a simple table starting at `start`.
///
/// Docutils `isolate_simple_table` scans for `=` borders as long as the top
/// one and does not stop at blank lines. The table ends at the second such
/// border, or at the first one with a blank line or the end below it. A
/// border of another length ends the scan. Without a closer it is `None`, and
/// the caller keeps the top line as it is.
fn simple_table_end(lines: &[Line<'_>], start: usize) -> Option<usize> {
    let column = measure_indent(lines[start].text).col;
    let border = |line: &Line<'_>| {
        let trimmed = line.text.trim();
        if !trimmed.starts_with('=') || trimmed.contains(|c| !matches!(c, '=' | ' ' | '\t')) {
            return None;
        }
        let indent = measure_indent(line.text);
        // A deeper one belongs to a table inside a cell.
        if indent.col != column {
            return None;
        }
        Some(View::new(line.text, indent.bytes, indent.col).text.len())
    };
    let top = border(&lines[start])?;
    let mut end = None;
    for (at, line) in lines.iter().enumerate().skip(start + 1) {
        let Some(len) = border(line) else {
            continue;
        };
        if len != top {
            break;
        }
        let second = end.is_some();
        end = Some(at);
        if second
            || lines
                .get(at + 1)
                .is_none_or(|next| next.text.trim().is_empty())
        {
            break;
        }
    }
    end
}

/// Last line of a grid table starting at a `+---+` top.
///
/// Docutils `isolate_grid_table` keeps left-edge `+`/`|` lines and
/// closes on a later `grid_table_top`. If no closer exists, keep the
/// collected block so a truncated `+---+---+` / `| a |` pair stays
/// Structure.
fn rst_grid_table_end(lines: &[Line<'_>], start: usize) -> usize {
    let mut last = start;
    let mut last_top = start;
    for (j, line) in lines.iter().enumerate().skip(start + 1) {
        let t = line.text.trim();
        if t.is_empty() {
            break;
        }
        if !(t.starts_with('+') || t.starts_with('|')) {
            break;
        }
        last = j;
        if is_rst_grid_table_top(t) {
            last_top = j;
        }
    }
    if last_top > start { last_top } else { last }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Region;

    #[test]
    fn simple_prose() {
        let input = "Hello world. This is a test.\nAnother line here.";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("Hello world.")))
        );
    }

    #[test]
    fn directive_preserved() {
        let input = "Some prose.\n\n.. code-block:: python\n\n   print('hello')\n\nMore prose.";
        let regions = RstParser.parse(input);
        let prose_count = regions
            .iter()
            .filter(|r| matches!(r, Region::Prose(_)))
            .count();
        assert_eq!(prose_count, 2);
        // The code block surfaces as Region::Code with lang=python.
        let code = regions.iter().find_map(|r| match r {
            Region::Code { lang, body, .. } => Some((lang.clone(), body.clone())),
            _ => None,
        });
        let (lang, body) = code.expect("expected one Region::Code");
        assert_eq!(lang.as_deref(), Some("python"));
        assert!(body.contains("print('hello')"));
    }

    #[test]
    fn section_title_preserved() {
        let input = "My Title\n========\n\nSome text here.";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("My Title")))
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("====")))
        );
    }

    #[test]
    fn apostrophe_section_adornment_is_structure() {
        let input = "Input\n'''''\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Input"))),
            "title must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("'''''"))),
            "apostrophe underline must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(
                |r| matches!(r, Region::Prose(s) if s.contains("Input") || s.contains("'''''"))
            ),
            "apostrophe section must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_section_adornments_are_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        for (adornment, n) in [
            ('\'', 5),
            ('\'', 2),
            ('.', 5),
            ('_', 5),
            ('<', 5),
            ('>', 5),
            (':', 5),
            ('%', 5),
            ('@', 5),
        ] {
            let rule = adornment.to_string().repeat(n);
            let input = format!("Input\n{rule}\n");
            let out = format_text(&input, &cfg).unwrap();
            assert_eq!(
                out, input,
                "section adornment {adornment:?} x{n} must stay two lines, got:\n{out}"
            );
            assert!(
                !out.contains(&format!("Input {rule}")),
                "must not glue {adornment:?} adornment onto title, got:\n{out}"
            );
        }
    }

    /// GitHub #100 / snapper-j0ig: `:` is Docutils nonalphanum7bit.
    #[test]
    fn colon_section_adornment_is_structure() {
        let input = "Title\n:::::\n\nNext paragraph. Second sentence.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Title"))),
            "title must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(":::::"))),
            "colon underline must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(
                |r| matches!(r, Region::Prose(s) if s.contains("Title") || s.contains(":::::"))
            ),
            "colon section must not be Prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("Next paragraph.") && s.contains("Second sentence.")
            )),
            "following paragraph must stay Prose, got {regions:?}"
        );
    }

    #[test]
    fn colon_section_fixture_is_identity_and_prose_still_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "Title\n:::::\n\nNext paragraph. Second sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, "Title\n:::::\n\nNext paragraph.\nSecond sentence.\n",
            "colon adornment stays; following prose still splits, got:\n{out}"
        );
        assert!(
            !out.contains("Title :::::"),
            "must not glue ::::: onto the title, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "colon section fixture must be identity, got:\n{out}"
        );

        let titled = "Title one. Title two.\n:::::\n\nNext paragraph. Second sentence.\n";
        let titled_out = format_text(titled, &cfg).unwrap();
        assert_eq!(
            titled_out, "Title one. Title two.\n:::::\n\nNext paragraph.\nSecond sentence.\n",
            "multi-sentence title above ::::: must stay one line, got:\n{titled_out}"
        );
    }

    #[test]
    fn is_underline_accepts_docutils_nonalphanum7bit() {
        assert!(is_underline(":::::"));
        assert!(is_underline("::::: "));
        assert!(is_underline("%%%%%"));
        assert!(is_underline("@@@@@"));
        assert!(is_underline("$$$$$"));
        assert!(is_underline("!!!!!"));
        assert!(is_underline("?????"));
        assert!(is_underline(";;;;;"));
        assert!(is_underline("/////"));
        assert!(is_underline(&"\\".repeat(5)));
        assert!(is_underline("{{{{{"));
        assert!(is_underline("}}}}}"));
        assert!(is_underline("[[[[["));
        assert!(is_underline("]]]]]"));
        assert!(is_underline("|||||"));
        assert!(is_underline("&&&&&"));
        assert!(is_underline("((((("));
        assert!(is_underline(")))))"));
        assert!(is_underline(",,,,,"));
        assert!(is_underline("`````"));
        assert!(!is_underline("aaaaa"));
        assert!(!is_underline("11111"));
        assert!(!is_underline(":"));
        assert!(!is_underline(":::-"));
    }

    #[test]
    fn literal_block_preserved() {
        let input = "Example::\n\n   some code\n   more code\n\nBack to prose.";
        let regions = RstParser.parse(input);
        let structure_count = regions
            .iter()
            .filter(|r| matches!(r, Region::Structure(_)))
            .count();
        assert!(structure_count >= 3);
    }

    #[test]
    fn bare_colon_paragraph_opens_a_literal_block() {
        // Docutils: a paragraph whose text is only `::` is an empty
        // paragraph plus a literal block. It is not a section underline.
        let input = "::\n\n    kept verbatim. Not wrapped.\n\nAfter. Next.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "::")),
            "bare :: stays the literal marker, got {regions:?}"
        );
        assert!(
            regions.iter().any(
                |r| matches!(r, Region::Structure(s) if s.contains("kept verbatim. Not wrapped."))
            ),
            "indented body stays literal structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("kept verbatim"))),
            "literal body must not be a block quote, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("kept verbatim. Not wrapped.\n"),
            "literal body must not sentence-split, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after the literal must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn two_char_colon_underline_stays_a_section() {
        let input = "Hi\n::\n\nAfter. Next.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "Hi")),
            "two-character title stays structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "::")),
            "colon underline stays structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("kept") || p.trim() == "Hi")),
            "title must not become prose, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Hi\n::\n"),
            "section adornment must stay, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after the section must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn quoted_literal_block_lines_are_structure() {
        let input = concat!(
            "Take it literally::\n",
            "\n",
            "> if literal_block:\n",
            ">     text = 'is left as-is'\n",
            ">     markup_processing = None\n",
        );
        let regions = RstParser.parse(input);
        for needle in [
            "> if literal_block:",
            ">     text = 'is left as-is'",
            ">     markup_processing = None",
        ] {
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s.contains(needle))),
                "quoted literal line {needle:?} must be Structure, got {regions:?}"
            );
            assert!(
                !regions
                    .iter()
                    .any(|r| matches!(r, Region::Prose(s) if s.contains(needle))),
                "quoted literal line {needle:?} must not be Prose, got {regions:?}"
            );
        }
    }

    #[test]
    fn reporter_quoted_literal_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "Take it literally::\n",
            "\n",
            "> if literal_block:\n",
            ">     text = 'is left as-is'\n",
            ">     markup_processing = None\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "quoted literal after :: must stay unjoined, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "hung quoted literal must be identity, got:\n{out}"
        );
    }

    #[test]
    fn field_list_preserved() {
        let input = ":Author: Someone\n:Date: 2026\n\nParagraph text.";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Author")))
        );
    }

    #[test]
    fn field_list_line_rejects_interpreted_text_role() {
        assert!(is_rst_field_list_line(":Author: Someone"));
        assert!(is_rst_field_list_line(":class: test"));
        assert!(is_rst_field_list_line(":name:"));
        assert!(is_rst_field_list_line(":name: "));
        assert!(is_rst_field_list_line(
            ":py:mod: some.module.Name is here. Second sentence."
        ));
        assert!(is_rst_field_list_line(r":foo\:bar: value"));
        assert!(!is_rst_field_list_line(
            ":class:`CloudDatabase` exceeds a rate"
        ));
        assert!(!is_rst_field_list_line(":py:class:`CloudDatabase`"));
        assert!(!is_rst_field_list_line(":role:`text`"));
        assert!(!is_rst_field_list_line("::"));
        assert!(!is_rst_field_list_line(": name:"));
        assert!(!is_rst_field_list_line("Hello"));
        assert_eq!(
            rst_field_marker_len(":py:mod: some.module.Name is here."),
            Some(9)
        );
    }

    #[test]
    fn role_continuation_joins_list_item_prose() {
        let input = concat!(
            "* TooManyRequests is returned when a\n",
            "  :class:`CloudDatabase` exceeds a configured request rate\n",
            "  limit. Set requests_per_second_limit to 0 for every request.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "* ")),
            "marker must be Structure, got {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            [
                "TooManyRequests is returned when a :class:`CloudDatabase` exceeds a configured request rate limit. Set requests_per_second_limit to 0 for every request."
            ],
            "role continuation must join the item, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(":class:`CloudDatabase`")
            )),
            "role must not be a field-list Structure, got {regions:?}"
        );
    }

    #[test]
    fn reporter_role_continuation_second_sentence_hangs() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "* TooManyRequests is returned when a\n",
            "  :class:`CloudDatabase` exceeds a configured request rate\n",
            "  limit. Set requests_per_second_limit to 0 for every request.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                "* TooManyRequests is returned when a :class:`CloudDatabase` exceeds a configured request rate limit.\n",
                "  Set requests_per_second_limit to 0 for every request.\n",
            ),
            "second sentence must hang at `* ` width, got:\n{out}"
        );
        assert!(
            out.contains("\n  Set requests_per_second_limit"),
            "second sentence must keep two-space hang, got:\n{out}"
        );
        assert!(
            !out.contains("\nSet requests_per_second_limit"),
            "second sentence must not outdent to column 0, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung role continuation must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn adjacent_bullet_items_stay_separate_regions() {
        let input = "Features:\n\n* First item\n* Second item\n* Third item\n";
        let regions = RstParser.parse(input);
        let bullets: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) if s.contains("item") => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            bullets.len(),
            3,
            "each bullet must be its own Prose region, got {regions:?}"
        );
    }

    #[test]
    fn simple_table_rows_are_structure() {
        let input = "=====  =====\nName   Value\n=====  =====\nA      B\n=====  =====\n";
        let regions = RstParser.parse(input);
        let structure: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Structure(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            structure.iter().any(|s| s.contains("Name")),
            "header row must be Structure, got {regions:?}"
        );
        assert!(
            structure.iter().any(|s| s.contains("A")),
            "body row must be Structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("Name") || s.contains("A"))),
            "table rows must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_simple_table_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "=====  =====\nName   Value\n=====  =====\nA      B\n=====  =====\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, input, "simple table must stay identity, got:\n{out}");
    }

    /// GitHub #99 / snapper-8n65: interior blank must not end the table.
    fn interior_blank_simple_table() -> &'static str {
        concat!(
            "=====  =====\n",
            "Name   Value\n",
            "=====  =====\n",
            "A      first\n",
            "\n",
            "       more\n",
            "=====  =====\n",
        )
    }

    #[test]
    fn simple_table_interior_blank_rows_are_structure() {
        let input = interior_blank_simple_table();
        let regions = RstParser.parse(input);
        for needle in [
            "Name   Value",
            "A      first",
            "       more",
            "=====  =====",
        ] {
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s.contains(needle))),
                "table line {needle:?} must be Structure, got {regions:?}"
            );
        }
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("Name")
                        || s.contains("first")
                        || s.contains("more")
                        || s.contains("=====")
            )),
            "table lines must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn simple_table_interior_blank_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = interior_blank_simple_table();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "interior-blank simple table must stay identity, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "interior-blank simple table must be identity, got:\n{out}"
        );
    }

    /// GitHub #174 / snapper-4a31: `| ` is a line block, not a grid row.
    fn line_block_fixture() -> &'static str {
        concat!(
            "| This is a line. Another sentence.\n",
            "| Next line. More text.\n",
        )
    }

    #[test]
    fn line_block_marker_len_matches_docutils() {
        assert_eq!(rst_line_block_marker_len("| "), Some(2));
        assert_eq!(rst_line_block_marker_len("| This is a line."), Some(2));
        assert_eq!(rst_line_block_marker_len("|   Nested."), Some(4));
        assert_eq!(rst_line_block_marker_len("  | hung."), Some(4));
        assert_eq!(rst_line_block_marker_len("|"), Some(1));
        assert_eq!(rst_line_block_marker_len("|cell"), None);
        assert_eq!(
            rst_line_block_marker_len("|version| is the current release."),
            None
        );
        assert_eq!(rst_line_block_marker_len("|version|."), None);
        assert_eq!(rst_line_block_marker_len("+---+---+"), None);
    }

    #[test]
    fn line_block_marker_is_structure_body_is_prose() {
        let regions = RstParser.parse(line_block_fixture());
        let structure: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Structure(s) if s.contains('|') => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            structure.iter().any(|s| s == &"| " || s.starts_with("| ")),
            "| plus spaces must be Structure, got {regions:?}"
        );
        assert!(
            !structure.iter().any(|s| s.contains("This is a line")),
            "line-block body must not be in the | Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("This is a line"))),
            "line-block body must be Prose, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("Another sentence"))),
            "second sentence must stay Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("This is a line") || s.contains("Another sentence")
            )),
            "line-block sentences must not be full-line Structure, got {regions:?}"
        );
    }

    /// GitHub #409 / snapper-zy5o: a line-block ends at the first flush
    /// line that is not `| ` and not a hang. After. is a new paragraph.
    fn line_block_flush_prose_fixture() -> &'static str {
        concat!("| First line. Second line.\n", "After. Next.\n",)
    }

    #[test]
    fn line_block_does_not_swallow_following_flush_prose() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = line_block_flush_prose_fixture();
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "| ")),
            "| plus space must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("First line.") && s.contains("Second line.")
            )),
            "line-block body must stay Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("First line.") && s.contains("After.")
            )),
            "After. must not join the line-block body, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("After.") && s.contains("Next.")
            )),
            "After. / Next. must stay Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("After.") || s.contains("Next.")
            )),
            "After. / Next. must not be Structure, got {regions:?}"
        );

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!("| First line.\n", "  Second line.\n", "After.\n", "Next.\n",),
            "line-block splits; After. stays flush and splits, got:\n{out}"
        );
        assert!(
            !out.contains("\n  After."),
            "After. must not inherit the line-block hang, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn grid_table_rows_stay_full_line_structure() {
        let input = "+---+---+\n| a | b |\n+---+---+\n";
        let regions = RstParser.parse(input);
        for needle in ["+---+---+", "| a | b |"] {
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s.contains(needle))),
                "grid line {needle:?} must be Structure, got {regions:?}"
            );
        }
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("a") || s.contains("---+---+")
            )),
            "grid table must not be Prose, got {regions:?}"
        );
    }

    /// snapper-t0th: Inliner substitution_ref is inline prose, not a table.
    fn substitution_ref_fixture() -> &'static str {
        concat!(
            "|version| is the current release. Second sentence.\n",
            "\n",
            "The current release is\n",
            "|version|. Next sentence.\n",
        )
    }

    #[test]
    fn substitution_ref_is_prose_not_structure() {
        let regions = RstParser.parse(substitution_ref_fixture());
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("|version|")
            )),
            "|version| must not be leftover Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("|version| is the current release.")
                        && s.contains("Second sentence.")
            )),
            "lead |version| sentence must stay Prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("The current release is")
                        && s.contains("|version|.")
                        && s.contains("Next sentence.")
            )),
            "mid-paragraph |version| must stay Prose, got {regions:?}"
        );
    }

    #[test]
    fn substitution_ref_interior_punct_stays_prose() {
        // snapper-15i9 / GitHub #233: Inliner leftover. `|fig. 1|` is
        // still Prose (t0th); the period is not a region bound.
        let input = "See |fig. 1| in the caption. Next sentence.\n";
        let regions = RstParser.parse(input);
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("|fig. 1|")
            )),
            "|fig. 1| must stay Prose not Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("|fig. 1|") && s.contains("Next sentence.")
            )),
            "|fig. 1| and the next sentence must stay Prose, got {regions:?}"
        );
    }

    /// Ticket fixture (Format::Rst / GitHub #417): SubstitutionDef
    /// `.. |name| replace::` same-line body is leftover Prose.
    fn substitution_replace_fixture() -> &'static str {
        concat!(
            "See |v|. Next.\n",
            "\n",
            ".. |v| replace:: fig. 1 is here. After.\n",
        )
    }

    #[test]
    fn substitution_replace_marker_is_structure_body_is_hung_prose() {
        let regions = RstParser.parse(substitution_replace_fixture());
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == ".. |v| replace:: ")),
            "opener .. |v| replace:: must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("fig. 1 is here.") && s.contains("After.")
            )),
            "same-line replace body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("fig. 1 is here")
            )),
            "same-line replace body must not stay whole-line Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("See |v|.") && s.contains("Next.")
            )),
            "See |v|. / Next. must stay Prose, got {regions:?}"
        );
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| replace:: "),
            Some(".. |v| replace:: ".len())
        );
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| replace:: fig. 1 is here. After."),
            Some(".. |v| replace:: ".len())
        );
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| image:: fig.png"),
            None
        );
        assert_eq!(rst_substitution_replace_marker_len(".. note:: "), None);
        assert_eq!(
            rst_substitution_replace_marker_len(".. || replace:: x"),
            None
        );
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v|replace:: x"),
            None
        );
        // after_mid byte 9 inside U+2014 / U+2192 is not replace::.
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| 1234567—x"),
            None
        );
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| 12345678→x"),
            None
        );
        assert_eq!(rst_substitution_replace_marker_len(".. |v| xxxxxxx—"), None);
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| xxxxxxxx→"),
            None
        );
        assert_eq!(
            rst_substitution_replace_marker_len(".. |v| replace:: α β"),
            Some(".. |v| replace:: ".len())
        );
    }

    /// Ticket fixture (Format::Rst / GitHub #422): leftover body.py
    /// `header` / `footer` same-line body is leftover Prose.
    fn leftover_header_fixture() -> &'static str {
        concat!(".. header:: fig. 1 is here. After.\n", "After. Next.\n",)
    }

    fn leftover_footer_fixture() -> &'static str {
        concat!(".. footer:: fig. 1 is here. After.\n", "After. Next.\n",)
    }

    #[test]
    fn leftover_header_footer_marker_is_structure_body_is_hung_prose() {
        for (input, opener) in [
            (leftover_header_fixture(), ".. header:: "),
            (leftover_footer_fixture(), ".. footer:: "),
        ] {
            let regions = RstParser.parse(input);
            assert!(
                regions
                    .iter()
                    .any(|r| matches!(r, Region::Structure(s) if s == opener)),
                "opener {opener} must stay Structure, got {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("fig. 1 is here.") && s.contains("After.")
                )),
                "same-line {opener} body must be Prose, got {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains("fig. 1 is here")
                )),
                "same-line {opener} body must not stay whole-line Structure, got {regions:?}"
            );
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("After.")
                            && s.contains("Next.")
                            && !s.contains("fig. 1")
                )),
                "flush After. / Next. must stay a separate Prose after {opener}, got {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("fig. 1 is here.") && s.contains("Next.")
                )),
                "flush After. / Next. must not join the {opener} body, got {regions:?}"
            );
        }
        assert_eq!(
            rst_admonition_marker_len(".. header:: "),
            Some(".. header:: ".len())
        );
        assert_eq!(
            rst_admonition_marker_len(".. header:: fig. 1 is here. After."),
            Some(".. header:: ".len())
        );
        assert_eq!(
            rst_admonition_marker_len(".. footer:: "),
            Some(".. footer:: ".len())
        );
        assert_eq!(
            rst_admonition_marker_len(".. footer:: fig. 1 is here. After."),
            Some(".. footer:: ".len())
        );
        assert_eq!(rst_admonition_marker_len(".. figure:: image.png"), None);
        assert_eq!(
            rst_substitution_replace_marker_len(".. header:: fig. 1 is here. After."),
            None
        );
    }

    #[test]
    fn leftover_header_footer_fixture_hangs_and_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        for (input, opener) in [
            (leftover_header_fixture(), ".. header:: "),
            (leftover_footer_fixture(), ".. footer:: "),
        ] {
            let hang = " ".repeat(opener.len());
            let out = format_text(input, &cfg).unwrap();
            assert_eq!(
                out,
                format!("{opener}fig. 1 is here.\n{hang}After.\nAfter.\nNext.\n"),
                "{opener}same-line body must hang and split; flush After. / Next. stay flush, got:\n{out}"
            );
            assert!(
                !out.contains(&format!("{opener}fig. 1 is here. After.")),
                "same-line {opener} body must not stay one line, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }

    /// Ticket fixture (Format::Rst / GitHub #434): leftover `meta`
    /// field same-line body is leftover Prose.
    fn leftover_meta_fixture() -> &'static str {
        concat!(
            ".. meta::\n",
            "   :description: fig. 1 is here. After.\n",
            "After. Next.\n",
        )
    }

    #[test]
    fn leftover_meta_field_marker_is_structure_body_is_hung_prose() {
        let input = leftover_meta_fixture();
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(".. meta::"))),
            "opener .. meta:: must stay Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(":description:"))),
            "field marker :description: must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("fig. 1 is here.") && s.contains("After.")
            )),
            "same-line meta field body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("fig. 1 is here")
            )),
            "same-line meta field body must not stay whole-line Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("After.") && s.contains("Next.") && !s.contains("fig. 1")
            )),
            "flush After. / Next. must stay a separate Prose after meta, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("fig. 1 is here.") && s.contains("Next.")
            )),
            "flush After. / Next. must not join the meta field body, got {regions:?}"
        );
        assert!(is_rst_meta_directive("meta"));
        assert!(!is_rst_meta_directive("note"));
        assert!(!is_rst_container_directive("meta"));
    }

    #[test]
    fn leftover_meta_fixture_hangs_and_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = leftover_meta_fixture();
        let marker = "   :description: ";
        let hang = " ".repeat(marker.len());
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            format!(".. meta::\n{marker}fig. 1 is here.\n{hang}After.\nAfter.\nNext.\n"),
            "meta field same-line body must hang and split; flush After. / Next. stay flush, got:\n{out}"
        );
        assert!(
            !out.contains(":description: fig. 1 is here. After."),
            "same-line meta field body must not stay one line, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn leftover_plus_fragment_stays_structure() {
        let input = "+===+===+\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("+===+===+"))),
            "leftover + fragment must stay Structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains('+'))),
            "leftover + fragment must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn definition_list_term_and_body_are_structure() {
        let input = "Term\n   Definition sentence.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Term"))),
            "term must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Definition"))),
            "definition must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| {
                matches!(r, Region::Prose(s) if s.contains("Term") || s.contains("Definition"))
            }),
            "definition list must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_definition_list_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "Term\n   Definition sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "definition list must stay identity, got:\n{out}"
        );
        assert!(
            out.starts_with("Term\n"),
            "term must stay at column 0, got:\n{out}"
        );
        assert!(
            out.contains("\n   Definition sentence."),
            "definition must keep indent, got:\n{out}"
        );
    }

    #[test]
    fn nested_list_item_overindent_is_definition_structure() {
        let input = concat!(
            "* Parent\n",
            "\n",
            "  * Check all paths.\n",
            "     If a node is visited again, push it.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| { matches!(r, Region::Structure(s) if s.contains("Check all paths.")) }),
            "over-indented term must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| {
                matches!(
                    r,
                    Region::Structure(s) if s.contains("If a node is visited again, push it.")
                )
            }),
            "five-space definition must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| {
                matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("Check all paths.")
                            || s.contains("If a node is visited again")
                )
            }),
            "definition inside a list item must not join as Prose, got {regions:?}"
        );
    }

    /// GitHub #134 / snapper-7rgg: `* ` after a paragraph with no blank
    /// is still that paragraph, not a list.
    fn compact_listlike_paragraph() -> &'static str {
        concat!(
            "Topics include:\n",
            "* Product requirements - what pages exist? What functionality lives on them?\n",
            "* Technical requirements\n",
        )
    }

    #[test]
    fn compact_listlike_prose_joins_into_one_paragraph() {
        let input = compact_listlike_paragraph();
        let regions = RstParser.parse(input);
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            [concat!(
                "Topics include: * Product requirements - what pages exist? What functionality lives on them?\n",
                "* Technical requirements",
            )],
            "compact list-like lines must stay one Prose paragraph, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains('*'))),
            "must not invent a list marker Structure, got {regions:?}"
        );
    }

    #[test]
    fn compact_listlike_prose_does_not_invent_a_list() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = compact_listlike_paragraph();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                "Topics include: * Product requirements - what pages exist?\n",
                "What functionality lives on them?\n",
                "* Technical requirements\n",
            ),
            "must stay one paragraph and not hang a list, got:\n{out}"
        );
        assert!(
            !out.contains("\n  What functionality"),
            "must not invent list hang, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "compact list-like paragraph must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn hang_after_nested_pull_quote_is_structure() {
        let input = concat!(
            "Loading-state race:\n",
            "\n",
            "   Ask this question:\n",
            "\n",
            "   .. pull-quote::\n",
            "\n",
            "      What happens?\n",
            "\n",
            "   First sentence.\n",
            "   Second sentence.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(".. pull-quote::"))),
            "nested directive must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "   ")),
            "definition hang after the directive must be Structure, got {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            prose
                .iter()
                .any(|s| s.contains("First sentence.") && s.contains("Second sentence.")),
            "definition sentences after the directive must be one Prose, got {regions:?}"
        );
        assert!(
            prose.iter().any(|s| s.contains("What happens?")),
            "pull-quote body must hang as Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("What happens?")
            )),
            "pull-quote body must not freeze as Structure, got {regions:?}"
        );
    }

    #[test]
    fn adjacent_rst_lists_are_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        for input in [
            "Features:\n\n* First item\n* Second item\n* Third item\n",
            "Features:\n\n- First item\n- Second item\n",
            "Features:\n\n+ First item\n+ Second item\n",
            "Features:\n\n1. First item\n2. Second item\n",
            "Features:\n\n#. First item\n#. Second item\n",
        ] {
            let out = format_text(input, &cfg).unwrap();
            assert_eq!(out, input, "list must stay compact, got:\n{out}");
        }
    }

    #[test]
    fn list_continuation_paragraph_keeps_hang_structure() {
        let input = "- First sentence.\n\n  Second sentence.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "- ")),
            "marker must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| { matches!(r, Region::Prose(s) if s.contains("First sentence.")) }),
            "item text must be Prose, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "continuation hang must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| { matches!(r, Region::Prose(s) if s.contains("Second sentence.")) }),
            "continuation text must be Prose, got {regions:?}"
        );
    }

    #[test]
    fn compact_list_hang_joins_into_one_prose_region() {
        let input = "* One.\n  Two.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "* ")),
            "marker must be Structure, got {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            ["One.\nTwo."],
            "compact hang must join into one Prose, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "compact hang must not be Structure, got {regions:?}"
        );
    }

    #[test]
    fn compact_abbrev_list_hang_joins_into_one_prose_region() {
        let input = "* **Answer**: No.\n  A second sentence.\n";
        let regions = RstParser.parse(input);
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            ["**Answer**: No.\nA second sentence."],
            "compact abbrev hang must join into one Prose, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "compact abbrev hang must not be Structure, got {regions:?}"
        );
    }

    #[test]
    fn compact_quoted_list_hang_joins_into_one_prose_region() {
        let input = "* \"First sentence.\n  Second sentence.\"\n";
        let regions = RstParser.parse(input);
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            ["\"First sentence.\nSecond sentence.\""],
            "compact open-quote hang must join into one Prose, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "compact open-quote hang must not be Structure, got {regions:?}"
        );
    }

    #[test]
    fn compact_open_literal_list_hang_joins_into_one_prose_region() {
        let input = concat!(
            "- The error is ``not valid.\n",
            "  Choose from: one, two`` and continue.\n",
            "  A separate sentence.\n",
        );
        let regions = RstParser.parse(input);
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            [
                "The error is ``not valid.\nChoose from: one, two`` and continue.\nA separate sentence."
            ],
            "compact open-literal hang must join into one Prose, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "compact open-literal hang must not be Structure, got {regions:?}"
        );
    }

    #[test]
    fn compact_open_paren_list_hang_joins_into_one_prose_region() {
        let input = concat!(
            "- Ordering (smaller indices mean higher priority.\n",
            "  Recurse to the left side of the array)\n",
        );
        let regions = RstParser.parse(input);
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            [
                "Ordering (smaller indices mean higher priority.\nRecurse to the left side of the array)"
            ],
            "compact open-paren hang must join into one Prose, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "compact open-paren hang must not be Structure, got {regions:?}"
        );
    }

    #[test]
    fn reporter_open_quote_list_continuation_keeps_two_space_hang() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "* \"First sentence.\n  Second sentence.\"\n* Next item.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "open-quote list continuation must keep two-space hang, got:\n{out}"
        );
        assert!(
            out.contains("\n  Second sentence.\""),
            "continuation must stay hung, got:\n{out}"
        );
        assert!(
            !out.contains("\nSecond sentence."),
            "must not outdent inside the open quote, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung open-quote list must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn reporter_open_literal_list_continuation_keeps_two_space_hang() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = concat!(
            "- The error is ``not valid.\n",
            "  Choose from: one, two`` and continue.\n",
            "  A separate sentence.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "open-literal list continuation must keep two-space hang, got:\n{out}"
        );
        assert!(
            out.contains("\n  Choose from: one, two`` and continue."),
            "continuation inside the open literal must stay hung, got:\n{out}"
        );
        assert!(
            out.contains("\n  A separate sentence."),
            "following sentence in the same item must stay hung, got:\n{out}"
        );
        assert!(
            !out.contains("\nChoose from: one, two"),
            "must not outdent inside the open inline literal, got:\n{out}"
        );
        assert!(
            !out.contains("\nA separate sentence."),
            "must not outdent the following sentence, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung open-literal list must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn reporter_open_paren_list_continuation_keeps_two_space_hang() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = concat!(
            "- Ordering (smaller indices mean higher priority.\n",
            "  Recurse to the left side of the array)\n",
            "- Next item.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "open-paren list continuation must keep two-space hang, got:\n{out}"
        );
        assert!(
            out.contains("\n  Recurse to the left side of the array)"),
            "continuation must stay hung, got:\n{out}"
        );
        assert!(
            !out.contains("\nRecurse to the left side of the array)"),
            "must not outdent inside the open parenthesis, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung open-paren list must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn reporter_abbrev_list_continuation_keeps_two_space_hang() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "* **Answer**: No.\n",
            "  A second sentence.\n",
            "* Uses queues, caches, etc.\n",
            "  Another sentence.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "list continuation after No./etc. must keep two-space hang, got:\n{out}"
        );
        assert!(
            out.contains("\n  A second sentence."),
            "No. continuation must hang, got:\n{out}"
        );
        assert!(
            out.contains("\n  Another sentence."),
            "etc. continuation must hang, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung abbrev list must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn starred_quote_list_item_is_idempotent_and_oracle() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "* a*'*'. A.";
        let out = format_text(input, &cfg).expect("format_text");
        let twice = format_text(&out, &cfg).expect("second pass");
        assert_eq!(
            out, twice,
            "not idempotent:\n first={out:?}\n second={twice:?}"
        );
        assert_eq!(
            out, "* a*'*'.\n  A.",
            "list wrap must hang at marker width, got:\n{out}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn reporter_list_continuation_paragraph_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "- First sentence.\n\n  Second sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "list continuation paragraph must stay identity, got:\n{out}"
        );
        assert!(
            out.contains("\n  Second sentence."),
            "continuation must keep two-space hang, got:\n{out}"
        );
    }

    #[test]
    fn reporter_enumerated_item_second_sentence_hangs_at_marker_width() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "#. First sentence. Second sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, "#. First sentence.\n   Second sentence.\n",
            "second sentence must hang at `#. ` width, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung enumerated item must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );

        // Bullet hang from #51 stays.
        let bullet = "* First sentence. Second sentence.\n";
        let bullet_out = format_text(bullet, &cfg).unwrap();
        assert_eq!(
            bullet_out, "* First sentence.\n  Second sentence.\n",
            "bullet hang must stay, got:\n{bullet_out}"
        );
        let bullet_twice = format_text(&bullet_out, &cfg).unwrap();
        assert_eq!(
            bullet_out, bullet_twice,
            "hung bullet must be identity, got:\n{bullet_twice}"
        );
        let blank_hang = "- First sentence.\n\n  Second sentence.\n";
        let blank_out = format_text(blank_hang, &cfg).unwrap();
        assert_eq!(
            blank_out, blank_hang,
            "list continuation hang from #51 must stay, got:\n{blank_out}"
        );
    }

    #[test]
    fn nested_same_line_list_marker_is_inner_hang_structure() {
        let input =
            "- - Document typed fixture exports.\n    The package already includes ``py.typed``.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "- - ")),
            "inner hang must be one Structure of width 4, got {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prose,
            ["Document typed fixture exports.\nThe package already includes ``py.typed``."],
            "four-space continuation must join the inner item, got {regions:?}"
        );
    }

    #[test]
    fn two_space_bullet_marker_is_width_three_structure() {
        let input = concat!(
            "*  Candidate:\n",
            "\n",
            "   Search API.\n",
            "\n",
            "   * Child item.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "*  ")),
            "two-space bullet must be Structure of width 3, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "* ")),
            "must not shrink the marker to one space, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("Candidate:"))),
            "item text must be Prose, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "   * ")),
            "child bullet must keep three-space indent, got {regions:?}"
        );
    }

    #[test]
    fn comment_opener_and_body_are_structure() {
        let input = "..\n   First sentence.\n   Second sentence.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "..")),
            "bare .. must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("First sentence."))),
            "comment body must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Second sentence."))),
            "comment body must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| {
                matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("First sentence.") || s.contains("Second sentence.")
                )
            }),
            "comment body must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_comment_body_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "..\n   First sentence.\n   Second sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "reporter comment body must stay identity under format, got:\n{out}"
        );
        assert!(
            out.contains("\n   First sentence."),
            "first comment line must keep indent, got:\n{out}"
        );
        assert!(
            out.contains("\n   Second sentence."),
            "second comment line must keep indent, got:\n{out}"
        );
    }

    #[test]
    fn bare_dotdot_is_comment_opener() {
        assert!(is_rst_comment_opener(".."));
        assert!(is_rst_comment_opener(".. This is a comment."));
        assert!(is_rst_comment_opener("..\tThis is a comment."));
        assert!(!is_rst_comment_opener(".. note::"));
        assert!(!is_rst_comment_opener("..."));
        assert!(!is_rst_comment_opener("Hello"));
        assert!(!is_rst_comment_opener(".. [1]"));
        assert!(!is_rst_comment_opener(".. [#]"));
        assert!(!is_rst_comment_opener(".. [*]"));
        assert!(!is_rst_comment_opener(".. [CIT2002]"));
        assert!(is_rst_comment_opener(".. [not closed"));
        assert!(is_rst_comment_opener(".. [1]no-space"));
        assert!(is_rst_comment_opener(".. [not a footnote]"));
    }

    #[test]
    fn footnote_citation_marker_follows_docutils() {
        assert_eq!(rst_footnote_citation_marker_len(".. [1] "), Some(7));
        assert_eq!(rst_footnote_citation_marker_len(".. [#] "), Some(7));
        assert_eq!(rst_footnote_citation_marker_len(".. [*] "), Some(7));
        assert_eq!(rst_footnote_citation_marker_len(".. [CIT2002] "), Some(13));
        assert_eq!(rst_footnote_citation_marker_len(".. [1]"), Some(6));
        assert_eq!(rst_footnote_citation_marker_len("  .. [1] text"), Some(9));
        assert_eq!(rst_footnote_citation_marker_len(".. [#note] x"), Some(11));
        assert_eq!(rst_footnote_citation_marker_len("..[1] text"), None);
        assert_eq!(rst_footnote_citation_marker_len(".. [1]no-space"), None);
        assert_eq!(rst_footnote_citation_marker_len(".. [not closed"), None);
        assert_eq!(
            rst_footnote_citation_marker_len(".. This is a comment."),
            None
        );
        assert_eq!(
            rst_footnote_citation_marker_len(".. [not a footnote]"),
            None
        );
    }

    #[test]
    fn dropped_comment_excludes_targets_and_footnotes() {
        assert!(is_rst_dropped_comment_opener(".."));
        assert!(is_rst_dropped_comment_opener(".. This is a comment."));
        assert!(source_has_dropped_rst_comments(
            "..\n   First sentence.\n   Second sentence.\n"
        ));
        assert!(!is_rst_dropped_comment_opener(".. _label:"));
        assert!(!is_rst_dropped_comment_opener(".. [1]"));
        assert!(!is_rst_dropped_comment_opener(".. note::"));
        assert!(!source_has_dropped_rst_comments(
            "Hello world. Second sentence.\n\n.. _label:\n\n.. note::\n   Body.\n"
        ));
    }

    #[test]
    fn recognized_comment_line_keeps_indented_body() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = ".. This is a comment.\n   First sentence.\n   Second sentence.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "recognized comment line must keep indented body identity, got:\n{out}"
        );
        assert!(
            out.contains("\n   First sentence."),
            "first comment body line must keep indent, got:\n{out}"
        );
        assert!(
            out.contains("\n   Second sentence."),
            "second comment body line must keep indent, got:\n{out}"
        );
    }

    /// GitHub #176 / snapper-k7bb ticket fixture.
    fn comment_blank_then_quote_fixture() -> &'static str {
        concat!(
            ".. Comment sentence. Still comment.\n",
            "\n",
            "    This is a block quote. Another sentence.\n",
        )
    }

    #[test]
    fn comment_blank_closes_later_indent_is_hung_quote() {
        let regions = RstParser.parse(comment_blank_then_quote_fixture());
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(".. Comment sentence. Still comment.")
            )),
            "comment opener must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(r, Region::BlankLines(_))),
            "blank must close the comment, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a block quote")
            )),
            "post-blank indent must not stay comment Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a block quote.") && s.contains("Another sentence.")
            )),
            "post-blank indent must be hung Prose, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "    ")),
            "quote hang spaces must be Structure, got {regions:?}"
        );
    }

    #[test]
    fn comment_blank_then_quote_splits_and_hangs() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(comment_blank_then_quote_fixture(), &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                ".. Comment sentence. Still comment.\n",
                "\n",
                "    This is a block quote.\n",
                "    Another sentence.\n",
            ),
            "blank must close the comment; quote must hang and split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// Ticket fixture (Format::Rst): container body hangs.
    fn note_container_fixture() -> &'static str {
        concat!(
            ".. note::\n",
            "\n",
            "   This is a long note sentence that must reflow. Second sentence.\n",
            "\n",
            "After the note. Next.\n",
        )
    }

    #[test]
    fn container_directive_option_is_structure_body_is_prose() {
        let input = concat!(
            ".. note::\n",
            "  :class: test\n",
            "\n",
            "  This is a long note sentence that must reflow. Second sentence.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(".. note::"))),
            "directive opener must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(":class: test"))),
            "two-space option must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a long note sentence that must reflow.")
                        && s.contains("Second sentence.")
            )),
            "container body must be hung Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a long note sentence")
            )),
            "container body must not freeze as Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "  ")),
            "container body hang must be Structure, got {regions:?}"
        );
    }

    #[test]
    fn opaque_directive_body_stays_structure() {
        for input in [
            ".. raw:: html\n\n  <p>This is a long note sentence that must reflow. Second sentence.</p>\n",
            ".. include:: foo.rst\n  :start-after: Body.\n",
            ".. csv-table:: Title\n  :header: \"a\", \"b\"\n\n  \"1\", \"2\"\n",
        ] {
            let regions = RstParser.parse(input);
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("This is a long")
                            || s.contains("start-after")
                            || s.contains("\"1\", \"2\"")
                )),
                "opaque body must not be Prose, got {regions:?} for {input:?}"
            );
        }
    }

    #[test]
    fn reporter_two_space_container_option_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = ".. note::\n  :class: test\n\n  Body.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "single-sentence container body must stay identity under format, got:\n{out}"
        );
        assert!(
            out.contains("\n  :class: test"),
            "option must keep two-space indent, got:\n{out}"
        );
        assert!(
            out.contains("\n  Body."),
            "body must keep two-space indent, got:\n{out}"
        );
    }

    #[test]
    fn note_container_fixture_body_hangs_and_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = note_container_fixture();
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(".. note::"))),
            "note opener must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a long note sentence that must reflow.")
                        && s.contains("Second sentence.")
            )),
            "note body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a long note sentence")
            )),
            "note body must not freeze as Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("After the note.") && s.contains("Next.")
            )),
            "prose after the note must remain Prose, got {regions:?}"
        );

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                ".. note::\n",
                "\n",
                "   This is a long note sentence that must reflow.\n",
                "   Second sentence.\n",
                "\n",
                "After the note.\n",
                "Next.\n",
            ),
            "note body must hang and split; following prose must reflow, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// Ticket fixture (Format::Rst / GitHub #344): compact note + flush
    /// paragraph. After markup must not join the hung body.
    fn compact_note_flush_fixture() -> &'static str {
        concat!(
            "Intro sentence here. Another intro sentence.\n",
            ".. note::\n",
            "   Body here. Second body.\n",
            "After markup. Next sentence.\n",
        )
    }

    #[test]
    fn compact_note_flush_paragraph_stays_unindented() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = compact_note_flush_fixture();
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains(".. note::"))),
            "note opener must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("Body here.") && s.contains("Second body.")
            )),
            "note body must hang as Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("Body here.") && s.contains("After markup.")
            )),
            "After markup must not join the note body, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("After markup.") && s.contains("Next sentence.")
            )),
            "After markup must stay unindented Prose, got {regions:?}"
        );

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                "Intro sentence here.\n",
                "Another intro sentence.\n",
                ".. note::\n",
                "   Body here.\n",
                "   Second body.\n",
                "After markup.\n",
                "Next sentence.\n",
            ),
            "note body hangs; After markup stays flush and splits, got:\n{out}"
        );
        assert!(
            !out.contains("\n   After markup."),
            "After markup must not inherit the note hang, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// Ticket fixture (Format::Rst / GitHub #349): same-line note body.
    fn same_line_note_fixture() -> &'static str {
        ".. note:: This is a long note sentence that must reflow. Second sentence.\n"
    }

    #[test]
    fn same_line_note_opener_is_structure_body_is_hung_prose() {
        let regions = RstParser.parse(same_line_note_fixture());
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == ".. note:: ")),
            "opener .. note:: must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a long note sentence that must reflow.")
                        && s.contains("Second sentence.")
            )),
            "same-line note body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a long note sentence")
            )),
            "same-line note body must not stay whole-line Structure, got {regions:?}"
        );
        assert_eq!(
            rst_admonition_marker_len(".. note:: "),
            Some(".. note:: ".len())
        );
        assert_eq!(rst_admonition_marker_len(".. figure:: image.png"), None);
    }

    #[test]
    fn leftover_container_names_reflow_like_note() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        for name in [
            "warning",
            "caution",
            "danger",
            "tip",
            "important",
            "hint",
            "error",
            "attention",
            "admonition",
            "figure",
            "topic",
            "sidebar",
            "container",
            "parsed-literal",
            "epigraph",
            "highlights",
            "pull-quote",
            "compound",
            "header",
            "footer",
        ] {
            let arg = if matches!(name, "figure" | "admonition" | "sidebar" | "topic") {
                " Title"
            } else {
                ""
            };
            let input = format!(
                ".. {name}::{arg}\n\n   This is a long note sentence that must reflow. Second sentence.\n\nAfter the note. Next.\n"
            );
            let regions = RstParser.parse(&input);
            assert!(
                regions.iter().any(|r| matches!(
                    r,
                    Region::Prose(s)
                        if s.contains("This is a long note sentence that must reflow.")
                            && s.contains("Second sentence.")
                )),
                "{name} body must be Prose, got {regions:?}"
            );
            assert!(
                !regions.iter().any(|r| matches!(
                    r,
                    Region::Structure(s) if s.contains("This is a long note sentence")
                )),
                "{name} body must not freeze as Structure, got {regions:?}"
            );
            let out = format_text(&input, &cfg).unwrap();
            assert!(
                out.contains(
                    "   This is a long note sentence that must reflow.\n   Second sentence.\n"
                ),
                "{name} body must hang and split, got:\n{out}"
            );
            assert!(
                out.contains("After the note.\nNext."),
                "prose after {name} must still reflow, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }

    /// Ticket fixture (Format::Rst / GitHub #386): leftover body.py
    /// parsed-literal hangs and splits; flush After. / Next. stay unindented.
    fn leftover_parsed_literal_fixture() -> &'static str {
        concat!(
            ".. parsed-literal::\n",
            "\n",
            "   This is a long note sentence that must reflow. Second sentence.\n",
            "After. Next.\n",
        )
    }

    #[test]
    fn leftover_parsed_literal_fixture_hangs_and_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = leftover_parsed_literal_fixture();
        let regions = RstParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(".. parsed-literal::")
            )),
            "parsed-literal opener must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("This is a long note sentence that must reflow.")
                        && s.contains("Second sentence.")
            )),
            "parsed-literal body must be hung Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("This is a long note sentence")
            )),
            "parsed-literal body must not freeze as Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "   ")),
            "parsed-literal hang spaces must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("After.") && s.contains("Next.")
            )),
            "After. / Next. must stay unindented Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("Second sentence.") && s.contains("After.")
            )),
            "After. must not join the parsed-literal body, got {regions:?}"
        );
        assert_eq!(
            rst_admonition_marker_len(".. parsed-literal:: Title"),
            Some(".. parsed-literal:: ".len()),
            "parsed-literal same-line body is leftover Prose after the marker"
        );

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                ".. parsed-literal::\n",
                "\n",
                "   This is a long note sentence that must reflow.\n",
                "   Second sentence.\n",
                "After.\n",
                "Next.\n",
            ),
            "parsed-literal body must hang and split; After. / Next. stay flush, got:\n{out}"
        );
        assert!(
            !out.contains("\n   After."),
            "After. must not inherit the parsed-literal hang, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    /// Ticket fixture (Format::Rst / GitHub #426): leftover body.py
    /// `parsed-literal` same-line body is leftover Prose.
    fn leftover_parsed_literal_same_line_fixture() -> &'static str {
        concat!(
            ".. parsed-literal:: fig. 1 is here. After.\n",
            "After. Next.\n",
        )
    }

    #[test]
    fn leftover_parsed_literal_same_line_marker_is_structure_body_is_hung_prose() {
        let input = leftover_parsed_literal_same_line_fixture();
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == ".. parsed-literal:: ")),
            "opener .. parsed-literal:: must stay Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("fig. 1 is here.") && s.contains("After.")
            )),
            "same-line parsed-literal body must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("fig. 1 is here")
            )),
            "same-line parsed-literal body must not stay whole-line Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("After.") && s.contains("Next.") && !s.contains("fig. 1")
            )),
            "flush After. / Next. must stay a separate Prose after parsed-literal, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("fig. 1 is here.") && s.contains("Next.")
            )),
            "flush After. / Next. must not join the parsed-literal body, got {regions:?}"
        );
        assert_eq!(
            rst_admonition_marker_len(".. parsed-literal:: "),
            Some(".. parsed-literal:: ".len())
        );
        assert_eq!(
            rst_admonition_marker_len(".. parsed-literal:: fig. 1 is here. After."),
            Some(".. parsed-literal:: ".len())
        );
        assert_eq!(rst_admonition_marker_len(".. figure:: image.png"), None);
        assert_eq!(
            rst_substitution_replace_marker_len(".. parsed-literal:: fig. 1 is here. After."),
            None
        );
    }

    #[test]
    fn leftover_parsed_literal_same_line_fixture_hangs_and_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = leftover_parsed_literal_same_line_fixture();
        let opener = ".. parsed-literal:: ";
        let hang = " ".repeat(opener.len());
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            format!("{opener}fig. 1 is here.\n{hang}After.\nAfter.\nNext.\n"),
            "parsed-literal same-line body must hang and split; flush After. / Next. stay flush, got:\n{out}"
        );
        assert!(
            !out.contains(".. parsed-literal:: fig. 1 is here. After."),
            "same-line parsed-literal body must not stay one line, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn leftover_header_footer_replace_epigraph_stay_unchanged() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        for (input, opener) in [
            (leftover_header_fixture(), ".. header:: "),
            (leftover_footer_fixture(), ".. footer:: "),
        ] {
            let hang = " ".repeat(opener.len());
            let out = format_text(input, &cfg).unwrap();
            assert_eq!(
                out,
                format!("{opener}fig. 1 is here.\n{hang}After.\nAfter.\nNext.\n"),
                "{opener}same-line leftover must stay, got:\n{out}"
            );
        }
        let epigraph = concat!(
            ".. epigraph::\n",
            "\n",
            "   This is a long note sentence that must reflow. Second sentence.\n",
            "After. Next.\n",
        );
        let epigraph_out = format_text(epigraph, &cfg).unwrap();
        assert_eq!(
            epigraph_out,
            concat!(
                ".. epigraph::\n",
                "\n",
                "   This is a long note sentence that must reflow.\n",
                "   Second sentence.\n",
                "After.\n",
                "Next.\n",
            ),
            "epigraph leftover walker must stay, got:\n{epigraph_out}"
        );
        let replace = concat!(
            "See |v|. Next.\n",
            "\n",
            ".. |v| replace:: fig. 1 is here. After.\n",
        );
        let replace_out = format_text(replace, &cfg).unwrap();
        assert_eq!(
            replace_out,
            concat!(
                "See |v|.\n",
                "Next.\n",
                "\n",
                ".. |v| replace:: fig. 1 is here.\n",
                "                 After.\n",
            ),
            "replace:: leftover walker must stay, got:\n{replace_out}"
        );
    }

    #[test]
    fn two_space_code_block_body_is_code() {
        let input = ".. code-block:: python\n\n  print(\"hello\")\n";
        let regions = RstParser.parse(input);
        let code = regions.iter().find_map(|r| match r {
            Region::Code { lang, body, .. } => Some((lang.clone(), body.clone())),
            _ => None,
        });
        let (lang, body) = code.expect("expected one Region::Code");
        assert_eq!(lang.as_deref(), Some("python"));
        assert!(
            body.contains("print(\"hello\")"),
            "two-space body must stay in the code region, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("print"))),
            "two-space code-block body must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_two_space_code_block_body_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = ".. code-block:: python\n\n  print(\"hello\")\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "reporter two-space code-block body must stay identity under format, got:\n{out}"
        );
        assert!(
            out.contains("\n  print(\"hello\")"),
            "body must keep two-space indent, got:\n{out}"
        );
    }

    #[test]
    fn block_quote_hang_is_structure() {
        let input = "Before.\n\n   First sentence.\n   Second sentence.\n\nAfter.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "   ")),
            "quote hang must be Structure, got {regions:?}"
        );
        let prose: Vec<_> = regions
            .iter()
            .filter_map(|r| match r {
                Region::Prose(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            prose.iter().any(|s| s.contains("Before.")),
            "surrounding paragraph must stay Prose, got {regions:?}"
        );
        assert!(
            prose.iter().any(|s| s.contains("After.")),
            "trailing paragraph must stay Prose, got {regions:?}"
        );
        assert!(
            prose
                .iter()
                .any(|s| s.contains("First sentence.") && s.contains("Second sentence.")),
            "compact quote lines must join into one Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_block_quote_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "Before.\n\n   First sentence.\n   Second sentence.\n\nAfter.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "reporter block quote must stay identity under format, got:\n{out}"
        );
        assert!(
            out.contains("\n   First sentence."),
            "first quote line must keep three-space indent, got:\n{out}"
        );
        assert!(
            out.contains("\n   Second sentence."),
            "second quote line must keep three-space indent, got:\n{out}"
        );
    }

    #[test]
    fn surrounding_unquoted_paragraphs_still_reflow() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "Before. More before.\n\n",
            "   First sentence.\n   Second sentence.\n\n",
            "After. More after.\n"
        );
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Before.\nMore before."),
            "leading unquoted paragraph must still reflow, got:\n{out}"
        );
        assert!(
            out.contains("\n   First sentence.\n   Second sentence.\n"),
            "quoted sentences must keep indent, got:\n{out}"
        );
        assert!(
            out.contains("After.\nMore after."),
            "trailing unquoted paragraph must still reflow, got:\n{out}"
        );
    }

    #[test]
    fn compact_block_quote_reflows_with_hang() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "Before.\n\n   First sentence. Second sentence.\n\nAfter.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, "Before.\n\n   First sentence.\n   Second sentence.\n\nAfter.\n",
            "quoted sentences must reflow with hang, got:\n{out}"
        );
    }

    #[test]
    fn doctest_opener_matches_docutils_pattern() {
        assert!(is_rst_doctest_opener(">>>"));
        assert!(is_rst_doctest_opener(">>> "));
        assert!(is_rst_doctest_opener(">>> print(1)"));
        assert!(!is_rst_doctest_opener(">>>print(1)"));
        assert!(!is_rst_doctest_opener(">> > print(1)"));
        assert!(!is_rst_doctest_opener("print(1)"));
        assert!(!is_rst_doctest_opener(".. >>>"));
        assert!(!is_rst_doctest_opener(">>>>"));
        assert!(!is_rst_doctest_opener(">>>>>"));
        assert!(is_rst_empty_doctest_opener(">>>"));
        assert!(is_rst_empty_doctest_opener(">>> "));
        assert!(is_rst_empty_doctest_opener(">>>  "));
        assert!(!is_rst_empty_doctest_opener(">>> print(1)"));
        assert!(!is_rst_empty_doctest_opener(">>> print(1.2)"));
        assert!(!is_rst_empty_doctest_opener(">>>>"));
    }

    #[test]
    fn doctest_opener_is_not_a_section_underline() {
        assert!(!is_underline(">>>"));
        assert!(!is_underline(">>> "));
        assert!(!is_underline("  >>>"));
        assert!(is_underline(">>"));
        assert!(is_underline(">>>>"));
        assert!(is_underline(">>>>>"));
        assert!(is_underline("===== "));
        assert!(is_underline(":::::"));
    }

    #[test]
    fn empty_explicit_comment_is_not_a_section_underline() {
        assert!(!is_underline(".."));
        assert!(!is_underline(".. "));
        assert!(!is_underline("  .."));
        assert!(!is_underline(".. a comment."));
        assert!(is_underline("..."));
        assert!(is_underline("...."));
        assert!(is_underline("....."));
    }

    #[test]
    fn doctest_block_is_structure_not_prose() {
        let input = concat!(
            ">>> print('Python-specific usage examples; begun with \">>> \"')\n",
            "Python-specific usage examples; begun with \">>> \"\n",
            ">>> print('(cut and pasted from interactive Python sessions)')\n",
            "(cut and pasted from interactive Python sessions)\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains(">>> print('Python-specific usage examples")
                        && s.contains("Python-specific usage examples; begun with")
                        && s.contains(">>> print('(cut and pasted")
                        && s.contains("(cut and pasted from interactive Python sessions)")
            )),
            "doctest block must be one Structure region, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains(">>>") || s.contains("Python-specific")
            )),
            "doctest block must not be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(r, Region::Code { .. })),
            "doctest block is Structure, not Code, got {regions:?}"
        );
    }

    #[test]
    fn reporter_doctest_block_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            ">>> print('Python-specific usage examples; begun with \">>> \"')\n",
            "Python-specific usage examples; begun with \">>> \"\n",
            ">>> print('(cut and pasted from interactive Python sessions)')\n",
            "(cut and pasted from interactive Python sessions)\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "doctest block must stay identity under format, got:\n{out}"
        );
        assert!(
            !out.contains(
                ">>> print('Python-specific usage examples; begun with \">>> \"') Python-specific"
            ),
            "SemBr must not join prompt and output, got:\n{out}"
        );
        assert!(
            !out.contains("\">>> \" >>> print"),
            "SemBr must not join output and the next >>>, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "doctest identity must survive a second pass"
        );
    }

    #[test]
    fn surrounding_prose_still_reflows_around_doctest() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "Before. More before.\n\n",
            ">>> print(1)\n",
            "1\n\n",
            "After. More after.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Before.\nMore before."),
            "leading paragraph must still reflow, got:\n{out}"
        );
        assert!(
            out.contains(">>> print(1)\n1\n"),
            "doctest lines must stay unjoined, got:\n{out}"
        );
        assert!(
            out.contains("After.\nMore after."),
            "trailing paragraph must still reflow, got:\n{out}"
        );
    }

    #[test]
    fn prompt_only_doctest_is_structure_not_underline() {
        let input = concat!(
            ">>>\n",
            "Python-specific usage examples; begun with \">>> \"\n",
            ">>> print('(cut and pasted from interactive Python sessions)')\n",
            "(cut and pasted from interactive Python sessions)\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == ">>>")),
            "prompt-only >>> at EOL must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("Python-specific usage examples; begun with")
            )),
            "text after empty >>> must stay Prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains(">>> print('(cut and pasted")
                        && s.contains("(cut and pasted from interactive Python sessions)")
            )),
            "same-line >>> print must still open a Structure block, got {regions:?}"
        );
        assert!(!is_underline(">>>"), ">>> must not be a > adornment");
    }

    #[test]
    fn prompt_only_doctest_is_identity_under_format() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            ">>>\n",
            "Python-specific usage examples; begun with \">>> \"\n",
            ">>> print('(cut and pasted from interactive Python sessions)')\n",
            "(cut and pasted from interactive Python sessions)\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            "prompt-only >>> must stay identity under format, got:\n{out}"
        );
        assert!(
            !out.contains(">>> Python-specific"),
            "must not join prompt-only >>> onto the output line, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "prompt-only doctest identity must survive a second pass"
        );
    }

    #[test]
    fn prompt_only_doctest_does_not_steal_preceding_prose_as_title() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!("Before. More before.\n", ">>>\n", "1\n",);
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.contains("Before.\nMore before."),
            "preceding prose must still reflow, not become a section title, got:\n{out}"
        );
        assert!(
            out.contains(">>>\n1\n"),
            "prompt-only >>> plus output must stay unjoined, got:\n{out}"
        );
        assert!(
            !out.contains("Before. More before.\n>>>"),
            "title-lookahead must not freeze preceding prose as a section, got:\n{out}"
        );
    }

    #[test]
    fn empty_doctest_opener_does_not_swallow_following_prose() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = concat!(
            "Intro sentence here. Another intro sentence.\n",
            ">>>\n",
            "After empty. Next sentence.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == ">>>")),
            ">>> at EOL must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("After empty.")
            )),
            "empty >>> must not swallow following prose as Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("After empty.") && s.contains("Next sentence.")
            )),
            "After empty. / Next sentence. must stay Prose, got {regions:?}"
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                "Intro sentence here.\n",
                "Another intro sentence.\n",
                ">>>\n",
                "After empty.\n",
                "Next sentence.\n",
            ),
            "following prose must still split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn same_line_doctest_command_still_takes_the_block() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = concat!(">>> print(1.2)\n", "1.2\n",);
        let regions = RstParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(">>> print(1.2)") && s.contains("1.2")
            )),
            ">>> print(1.2) must stay one Structure block, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("1.2"))),
            "same-line doctest output must not be Prose, got {regions:?}"
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out, input,
            ">>> print(1.2) must stay unchanged, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn five_gt_adornment_stays_a_section_underline() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "Input\n>>>>>\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, input, ">>>>> must stay a > adornment, got:\n{out}");
        assert!(
            !out.contains("Input >>>>>"),
            "must not glue >>>>> onto the title, got:\n{out}"
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains("Input"))),
            "title above >>>>> must stay Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == ">>>>>")),
            ">>>>> must stay Structure adornment, got {regions:?}"
        );
    }

    #[test]
    fn rst_role_closer_keeps_two_sentence_lines() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = "The task is in :file:`README.md`.\nUse this section for questions.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, input, "role closer must stay two lines, got:\n{out}");
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let literal = "The task is in ``README.md``.\nUse this section for questions.\n";
        let out = format_text(literal, &cfg).unwrap();
        assert_eq!(
            out, literal,
            "double-backtick literal must stay split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let suffix = "The task is in `README.md`:file:.\nUse this section for questions.\n";
        let out = format_text(suffix, &cfg).unwrap();
        assert_eq!(
            out, suffix,
            "suffix role closer must stay two lines, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let same_line = "The task is in `README.md`:file:. Use this section for questions.\n";
        let out = format_text(same_line, &cfg).unwrap();
        assert_eq!(
            out, suffix,
            "same-line suffix role closer must split, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn list_marker_len_matches_docutils_enumerators() {
        assert_eq!(
            rst_list_marker_len("a. Alpha item. Second sentence."),
            Some(3)
        );
        assert_eq!(
            rst_list_marker_len("(1) Paren arabic. Second sentence."),
            Some(4)
        );
        assert_eq!(
            rst_list_marker_len("i. Roman item. Second sentence."),
            Some(3)
        );
        assert_eq!(rst_list_marker_len("iv. Fourth item."), Some(4));
        assert_eq!(rst_list_marker_len("A) Upper alpha."), Some(3));
        assert_eq!(rst_list_marker_len("(a) Paren alpha."), Some(4));
        assert_eq!(rst_list_marker_len("#) Auto paren."), Some(3));
        assert_eq!(rst_list_marker_len("(#) Surrounded auto."), Some(4));
        assert_eq!(rst_list_marker_len("#. Auto period."), Some(3));
        assert_eq!(rst_list_marker_len("12. Digits."), Some(4));
        assert_eq!(rst_list_marker_len("  a. Nested."), Some(5));
        assert_eq!(rst_list_marker_len("Hello. World."), None);
        assert_eq!(rst_list_marker_len("mid. Not roman."), None);
        assert_eq!(rst_list_marker_len("(see below)"), None);
        assert_eq!(rst_list_marker_len("1.2.3 version"), None);
        assert_eq!(rst_list_marker_len("A."), None);
        assert_eq!(rst_list_marker_len("  A."), None);
        assert_eq!(rst_list_marker_len("1."), Some(2));
        assert_eq!(rst_list_marker_len("#."), Some(2));
        assert_eq!(rst_list_marker_len("ii. Roman"), Some(4));
        assert_eq!(rst_list_marker_len("IV. Upper roman"), Some(4));
        assert_eq!(rst_list_marker_len("(i) Paren roman"), Some(4));
        assert_eq!(rst_list_marker_len("See. Prose"), None);
        assert_eq!(rst_list_marker_len("dim. Not roman"), None);
        assert_eq!(
            rst_list_marker_len("- - Document typed fixture exports."),
            Some(4)
        );
        assert_eq!(rst_list_marker_len("- - "), Some(4));
        assert_eq!(rst_list_marker_len("  - - nested."), Some(6));
        assert_eq!(rst_list_marker_len("- 1. inner."), Some(5));
        assert_eq!(rst_list_marker_len("- --not-nested"), Some(2));
        assert_eq!(rst_list_marker_len("*  Candidate:"), Some(3));
        assert_eq!(rst_list_marker_len("*  "), Some(3));
        assert_eq!(rst_list_marker_len("-  Term"), Some(3));
        assert_eq!(rst_list_marker_len("  *  Nested"), Some(5));
        assert_eq!(rst_list_marker_len("-"), Some(1));
        assert_eq!(rst_list_marker_len("*"), Some(1));
        assert_eq!(rst_list_marker_len("  -"), Some(3));
        assert_eq!(rst_list_marker_len("+"), None);
        assert_eq!(rst_list_marker_len("•"), Some("•".len()));
        assert_eq!(rst_list_marker_len("‣"), Some("‣".len()));
        assert_eq!(rst_list_marker_len("⁃"), Some("⁃".len()));
        assert_eq!(rst_list_marker_len("• After empty item."), Some("• ".len()));
        assert_eq!(rst_list_marker_len("‣ payload"), Some("‣ ".len()));
        assert_eq!(rst_list_marker_len("⁃ payload"), Some("⁃ ".len()));
        assert_eq!(rst_list_marker_len("•After"), None);
        assert_eq!(rst_list_marker_len("-item"), None);
    }

    #[test]
    fn alpha_roman_paren_enumerators_are_structure_plus_prose() {
        let input = concat!(
            "a. Alpha item. Second sentence.\n",
            "(1) Paren arabic. Second sentence.\n",
            "i. Roman item. Second sentence.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "a. ")),
            "alpha marker must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "(1) ")),
            "paren arabic marker must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "i. ")),
            "roman marker must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| {
                matches!(r, Region::Prose(s) if s.contains("Alpha item.") && s.contains("Second sentence."))
            }),
            "alpha item text must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| {
                matches!(
                    r,
                    Region::Prose(s) if s.contains("a. ") || s.contains("(1) ") || s.contains("i. ")
                )
            }),
            "enumerator must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_alpha_roman_paren_enumerators_hang_at_marker_width() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "a. Alpha item. Second sentence.\n",
            "(1) Paren arabic. Second sentence.\n",
            "i. Roman item. Second sentence.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                "a. Alpha item.\n",
                "   Second sentence.\n",
                "(1) Paren arabic.\n",
                "    Second sentence.\n",
                "i. Roman item.\n",
                "   Second sentence.\n",
            ),
            "alpha/roman/paren enumerators must hang like 1. items, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung enumerators must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );
    }

    #[test]
    fn option_column_len_matches_docutils_forms() {
        assert_eq!(
            rst_option_column_len("-a            Output all. Keep this aligned."),
            Some(14)
        );
        assert_eq!(
            rst_option_column_len("--long        Long option. Another sentence."),
            Some(14)
        );
        assert_eq!(rst_option_column_len("--input=file  Input file."), Some(14));
        assert_eq!(rst_option_column_len("/V            VMS option."), Some(14));
        assert_eq!(rst_option_column_len("-a, --all     Output all."), Some(14));
        assert_eq!(rst_option_column_len("- First item"), None);
        assert_eq!(rst_option_column_len("Hello world."), None);
    }

    #[test]
    fn option_list_column_is_structure_description_is_prose() {
        let input = concat!(
            "-a            Output all. Keep this aligned.\n",
            "--long        Long option. Another sentence.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "-a            ")),
            "short option column must be Structure, got {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s == "--long        ")),
            "long option column must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| {
                matches!(r, Region::Prose(s) if s.contains("Output all.") && s.contains("Keep this aligned."))
            }),
            "short-option description must be Prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| {
                matches!(r, Region::Prose(s) if s.contains("Long option.") && s.contains("Another sentence."))
            }),
            "long-option description must be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| {
                matches!(
                    r,
                    Region::Prose(s) if s.contains("-a") || s.contains("--long")
                )
            }),
            "option column must not be Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_option_list_keeps_alignment_and_hangs_description() {
        use crate::format::Format;
        use crate::oracle;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        };
        let input = concat!(
            "-a            Output all. Keep this aligned.\n",
            "--long        Long option. Another sentence.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(
            out,
            concat!(
                "-a            Output all.\n",
                "              Keep this aligned.\n",
                "--long        Long option.\n",
                "              Another sentence.\n",
            ),
            "option descriptions must hang at the option column, got:\n{out}"
        );
        assert!(
            out.contains("-a            Output all."),
            "short option must keep two-or-more spaces, got:\n{out}"
        );
        assert!(
            out.contains("--long        Long option."),
            "long option must keep two-or-more spaces, got:\n{out}"
        );
        let twice = format_text(&out, &cfg).unwrap();
        assert_eq!(
            out, twice,
            "hung option list must be identity, got:\n{twice}"
        );
        assert!(
            oracle::matches(Format::Rst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}"
        );

        let extra = concat!(
            "--input=file  Input file. Another sentence.\n",
            "/V            VMS option. Another sentence.\n"
        );
        let extra_out = format_text(extra, &cfg).unwrap();
        assert_eq!(
            extra_out,
            concat!(
                "--input=file  Input file.\n",
                "              Another sentence.\n",
                "/V            VMS option.\n",
                "              Another sentence.\n",
            ),
            "--input=file and /V must hang at the option column, got:\n{extra_out}"
        );

        // max_width wrap used to collapse the 2+ spaces into one.
        let wrap_cfg = FormatConfig {
            format: Format::Rst,
            max_width: 22,
            ..Default::default()
        };
        let wrap_in = "-a            Output all extra words here.\n";
        let wrap_out = format_text(wrap_in, &wrap_cfg).unwrap();
        assert!(
            wrap_out.contains("-a            "),
            "wrap must not eat option-column spaces, got:\n{wrap_out}"
        );
    }

    #[test]
    fn jinja_statement_matcher_follows_jinja2_block_delimiters() {
        assert!(is_rst_jinja_statement(r#"{% set foo = "foo" %}"#));
        assert!(is_rst_jinja_statement(r#"{% set bar = "bar" %}"#));
        assert!(is_rst_jinja_statement("{%- set foo = \"foo\" %}"));
        assert!(is_rst_jinja_statement("{% set foo = \"foo\" -%}"));
        assert!(is_rst_jinja_statement("{%+ set foo = \"foo\" +%}"));
        assert!(is_rst_jinja_statement("{% set foo = \"foo\" %}  "));
        assert!(is_rst_jinja_statement("{% for k, v in topics.items() %}"));
        assert!(is_rst_jinja_statement("{% endfor %}"));
        assert!(!is_rst_jinja_statement("{{ foo }}"));
        assert!(!is_rst_jinja_statement("{# comment #}"));
        assert!(!is_rst_jinja_statement(r#"The tag {% set x = 1 %}"#));
        assert!(!is_rst_jinja_statement("{% set foo = \"foo\""));
        assert!(!is_rst_jinja_statement("set foo = \"foo\" %}"));
        assert!(!is_rst_jinja_statement("Hello world."));
        assert!(!is_rst_jinja_statement(".. code-block:: python"));
    }

    /// GitHub #196 / snapper-79b2: consecutive `{% ... %}` lines stay Structure.
    #[test]
    fn consecutive_jinja_statements_are_structure_not_prose() {
        let input = concat!(
            "         {% set foo = \"foo\" %}\n",
            "         {% set bar = \"bar\" %}\n",
            "\n",
            "         .. code-block:: python\n",
            "\n",
            "            pass\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(r#"{% set foo = "foo" %}"#)
            )),
            "first Jinja statement must be Structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains(r#"{% set bar = "bar" %}"#)
            )),
            "second Jinja statement must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("{% set foo") || s.contains("{% set bar")
            )),
            "Jinja statements must not be Prose, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("set foo") && s.contains("set bar")
            )),
            "Jinja statements must not join into one Prose region, got {regions:?}"
        );
        let code = regions.iter().find_map(|r| match r {
            Region::Code {
                lang, header, body, ..
            } => Some((lang.clone(), header.clone(), body.clone())),
            _ => None,
        });
        let (lang, header, body) = code.expect("expected .. code-block:: as Region::Code");
        assert_eq!(lang.as_deref(), Some("python"));
        assert!(
            header.contains(".. code-block:: python"),
            "code-block header must stay structure/code, got {header:?}"
        );
        assert!(
            body.contains("pass"),
            "code-block body must stay, got {body:?}"
        );
    }

    #[test]
    fn anonymous_target_matcher_follows_docutils() {
        assert!(is_rst_anonymous_target("__"));
        assert!(is_rst_anonymous_target(
            "__ https://www.python.org/some/very/long/path"
        ));
        assert!(is_rst_anonymous_target("__  https://example.com"));
        assert!(!is_rst_anonymous_target("__https://example.com"));
        assert!(!is_rst_anonymous_target("___"));
        assert!(!is_rst_anonymous_target("Hello __ there"));
        assert!(!is_rst_anonymous_target(".. _name: https://example.com"));
    }

    /// GitHub #93 / snapper-lhat: `__ url` is Body.anonymous, not Prose.
    #[test]
    fn anonymous_hyperlink_target_is_structure_not_prose() {
        let input = concat!(
            "__ https://www.python.org/some/very/long/path\n",
            "\n",
            "See the target. Next sentence.\n",
        );
        let regions = RstParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s)
                    if s.contains("__ https://www.python.org/some/very/long/path")
            )),
            "anonymous target line must be Structure, got {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| matches!(
                r,
                Region::Prose(s) if s.contains("__") || s.contains("python.org")
            )),
            "anonymous target must not be Prose, got {regions:?}"
        );
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Prose(s)
                    if s.contains("See the target.") && s.contains("Next sentence.")
            )),
            "following paragraph must stay Prose, got {regions:?}"
        );
    }

    #[test]
    fn reporter_anonymous_target_is_identity_and_prose_still_splits() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = concat!(
            "__ https://www.python.org/some/very/long/path\n",
            "\n",
            "See the target. Next sentence.\n",
        );
        let out = format_text(input, &cfg).unwrap();
        assert!(
            out.lines()
                .any(|l| l == "__ https://www.python.org/some/very/long/path"),
            "URI line must stay one Structure line, got:\n{out}"
        );
        assert_eq!(
            out,
            concat!(
                "__ https://www.python.org/some/very/long/path\n",
                "\n",
                "See the target.\n",
                "Next sentence.\n",
            ),
            "target stays; following prose still splits, got:\n{out}"
        );
        assert_eq!(
            format_text(&out, &cfg).unwrap(),
            out,
            "anonymous target fixture must be identity, got:\n{out}"
        );

        let wrap_cfg = FormatConfig {
            format: Format::Rst,
            max_width: 20,
            ..Default::default()
        }
        .without_safety_backstops();
        let wrap_out = format_text(input, &wrap_cfg).unwrap();
        assert!(
            wrap_out
                .lines()
                .any(|l| l == "__ https://www.python.org/some/very/long/path"),
            "narrow wrap must not break the URI, got:\n{wrap_out}"
        );
    }

    #[test]
    fn anonymous_target_keeps_its_indented_link_block() {
        // Docutils anonymous_target: get_first_known_indented until a blank.
        let input = "__\n    See the target. Next sentence.\n\nAfter. Next.\n";
        let regions = RstParser.parse(input);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.trim() == "__")),
            "anonymous opener stays structure, got {regions:?}"
        );
        assert!(
            regions.iter().any(
                |r| matches!(r, Region::Structure(s) if s.contains("See the target. Next sentence."))
            ),
            "indented link block stays structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("See the target"))),
            "link block must not be a block quote, got {regions:?}"
        );
        let cfg = crate::FormatConfig {
            format: crate::format::Format::Rst,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = crate::format_text(input, &cfg).unwrap();
        assert!(
            out.contains("See the target. Next sentence.\n"),
            "link block must not sentence-split, got:\n{out}"
        );
        assert!(
            out.contains("After.\nNext."),
            "prose after the target must still split, got:\n{out}"
        );
        assert_eq!(crate::format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn indented_anonymous_target_is_structure() {
        let input = "   __ https://example.com/a/very/long/path\n";
        let regions = RstParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.contains("__ https://example.com/a/very/long/path")
            )),
            "indented anonymous target must be Structure, got {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("example.com"))),
            "indented anonymous target must not be Prose, got {regions:?}"
        );
    }

    /// The matchers are written out by hand. These are the patterns of
    /// Docutils they stand for.
    #[test]
    fn markers_match_the_docutils_patterns() {
        use regex::Regex;
        let arg = r"([a-zA-Z][a-zA-Z0-9_-]*|<[^<>]+>)";
        let option =
            format!(r"((-|\+)[a-zA-Z0-9]( ?{arg})?|(--|/)[a-zA-Z0-9][a-zA-Z0-9_-]*([ =]{arg})?)");
        let options = Regex::new(&format!(r"^{option}(, {option})*(  +| ?$)")).unwrap();
        let name = "[A-Za-z0-9]+(?:[-._+:][A-Za-z0-9]+)*";
        let note = format!(r"^\.\. +\[(?:[0-9]+|#(?:{name})?|\*|{name})\](?: +|$)");
        let note = Regex::new(&note).unwrap();
        let grid = Regex::new(r"^\+-[-+]+-\+ *$").unwrap();
        let parts = [
            "-", "--", "+", "/", "a", "foo", "=", " ", "  ", ", ", "<", ">", "1", "_", "..", ".. ",
            "[", "]", "#", "*", ".", ":",
        ];
        for a in parts {
            for b in parts {
                for c in parts {
                    for d in parts {
                        for tail in ["", "a", "]", "-+", "  x"] {
                            let text = format!("{a}{b}{c}{d}{tail}");
                            // The parser looks at text without an indent.
                            let text = text.trim_start();
                            let len = options.find(text).map(|m| m.end());
                            assert_eq!(rst_option_column_len(text), len, "{text:?}");
                            let len = note.find(text).map(|m| m.end());
                            assert_eq!(rst_footnote_citation_marker_len(text), len, "{text:?}");
                            assert_eq!(is_rst_grid_table_top(text), grid.is_match(text));
                        }
                    }
                }
            }
        }
    }
}
