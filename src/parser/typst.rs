//! Native Typst markup parser.
//!
//! Markup paragraphs and list bodies are prose. Headings, statement-level
//! code (`#set`, `#let`, `#show`, …), unclosed code calls, raw fences,
//! comments, and math are structure or code. A closed content call that
//! shares a line with surrounding prose stays prose; the inline call is
//! kept atomic by the sentence splitter.
//!
//! Typst has three modes (markup, code, math) that nest in each other, so a
//! line on its own does not say what it is. [`Scan`] walks the whole document
//! once with the token rules of the Typst lexer and records in which mode
//! each line ends. The line walk then only looks at lines that start in
//! markup, and it joins two lines only where Typst reads their newline as a
//! space.

use crate::parser::plaintext::space_only;
use crate::parser::{
    ByteSpan, FormatParser, Line, ProseBuf, SpannedRegion, flush_prose_spanned, iter_lines,
    join_prose_gap, span::trim_line_text,
};
#[cfg(test)]
use crate::parser::{Region, RegionOrigin};

pub struct TypstParser;

/// What the scanner is inside of. Frames nest without a limit, so they live
/// on a heap stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Frame {
    /// The document or a content block `[...]`. `nest` counts plain brackets.
    /// `marks` holds a bit for each of `*` and `_` that waits for its closer.
    Markup { id: usize, nest: usize, marks: u8 },
    /// `$ ... $`.
    Math,
    /// `( ... )` in code.
    Paren,
    /// `{ ... }` in code.
    Brace,
    /// `#let ...` and the other statements: runs to the newline or `;`.
    Statement,
    /// `#if` / `#for` / `#while`: a head, then a block, then maybe `else`.
    Control { is_if: bool, block: bool },
    /// `#expr`: goes on while `(`, `[` or `.field` follows directly.
    Atom,
}

/// Mode in which a newline sits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Markup of the content block with this id. The newline is a space.
    Markup(usize),
    /// Math that opened in the markup with this id.
    Math(usize),
    Code,
    /// Raw text, a string, or a block comment. The newline is content.
    Verbatim,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    Newline(Mode),
    /// `]` that closes the content block with this id.
    Close(usize),
    /// `#` in front of an expression in the markup with this id.
    Hash(usize),
    /// `#` in an equation.
    MathHash,
    /// The next newline is inside `*...*` or `_..._`.
    Emphasis,
    LineComment,
    /// `\\` in front of whitespace.
    HardBreak,
}

/// Walks Typst source with the token rules of the Typst 0.15 lexer.
struct Scan<'a> {
    text: &'a str,
    pos: usize,
    frames: Vec<Frame>,
    next_id: usize,
    events: Vec<(usize, Event)>,
}

impl<'a> Scan<'a> {
    fn new(text: &'a str, pos: usize) -> Self {
        Self {
            text,
            pos,
            frames: vec![Frame::Markup {
                id: 0,
                nest: 0,
                marks: 0,
            }],
            next_id: 1,
            events: Vec::new(),
        }
    }

    fn rest(&self) -> &'a str {
        self.text.get(self.pos..).unwrap_or("")
    }

    fn byte(&self, ahead: usize) -> Option<u8> {
        self.text.as_bytes().get(self.pos + ahead).copied()
    }

    fn done(&self) -> bool {
        self.pos >= self.text.len()
    }

    fn event(&mut self, event: Event) {
        self.events.push((self.pos, event));
    }

    fn bump(&mut self) {
        self.pos += self.rest().chars().next().map_or(1, char::len_utf8);
    }

    fn push_markup(&mut self) {
        let id = self.next_id;
        self.next_id += 1;
        self.frames.push(Frame::Markup {
            id,
            nest: 0,
            marks: 0,
        });
    }

    /// Mode of the innermost frame, for the newline event.
    fn mode(&self) -> Mode {
        match self.frames.last() {
            Some(Frame::Markup { id, .. }) => Mode::Markup(*id),
            Some(Frame::Math) => match self.frames.iter().rev().nth(1) {
                Some(Frame::Markup { id, .. }) => Mode::Math(*id),
                _ => Mode::Code,
            },
            _ => Mode::Code,
        }
    }

    /// Jump over a token whose newlines belong to the token.
    fn verbatim(&mut self, end: usize) {
        while self.pos < end {
            if newline_len(self.rest()) > 0 {
                self.event(Event::Newline(Mode::Verbatim));
            }
            self.bump();
        }
        self.pos = end;
    }

    /// Raw text, a comment, or a newline. All three read the same in markup
    /// and in code. Math has no raw text.
    fn common(&mut self, raw: bool) -> bool {
        let rest = self.rest();
        if rest.starts_with("//") {
            self.event(Event::LineComment);
            let len = rest.find(is_newline).unwrap_or(rest.len());
            self.pos += len;
            return true;
        }
        if rest.starts_with("/*") {
            let end = typst_block_comment_end(self.text, self.pos).unwrap_or(self.text.len());
            self.verbatim(end);
            return true;
        }
        if raw && rest.starts_with('`') {
            let end = raw_end(self.text, self.pos).unwrap_or(self.text.len());
            self.verbatim(end);
            return true;
        }
        // A stray `*/` is one token. Its slash does not open a comment.
        if rest.starts_with("*/") {
            self.pos += 2;
            return true;
        }
        let newline = newline_len(rest);
        if newline > 0 {
            let mode = self.mode();
            if let Some(Frame::Markup { marks, .. }) = self.frames.last_mut() {
                // A blank line ends an open `*` or `_`.
                let blank = newline_len(rest[newline..].trim_start_matches([' ', '\t'])) > 0;
                if blank {
                    *marks = 0;
                } else if *marks != 0 {
                    self.event(Event::Emphasis);
                }
            }
            self.event(Event::Newline(mode));
            self.pos += newline;
            return true;
        }
        false
    }

    /// Consume one token.
    fn step(&mut self) {
        match self.frames.last().copied() {
            Some(Frame::Markup { id, nest, .. }) => self.markup(id, nest),
            Some(Frame::Math) => self.math(),
            Some(Frame::Atom) => self.postfix(),
            Some(frame) => self.code(frame),
            None => self.pos = self.text.len(),
        }
    }

    fn markup(&mut self, id: usize, nest: usize) {
        if self.common(true) {
            return;
        }
        match self.byte(0) {
            Some(b'\\') => {
                let next = self.text[self.pos + 1..].chars().next();
                if next.is_none_or(char::is_whitespace) {
                    self.event(Event::HardBreak);
                    self.pos += 1;
                } else {
                    self.pos = skip_escaped_char(self.text, self.pos);
                }
            }
            Some(b'h') => match link_len(self.rest()) {
                Some(len) => self.pos += len,
                None => self.pos += 1,
            },
            Some(b'@') => {
                self.pos += ref_len(self.rest()).unwrap_or(1);
                if self.byte(0) == Some(b'[') && self.text.as_bytes()[self.pos - 1] != b'@' {
                    self.pos += 1;
                    self.push_markup();
                }
            }
            Some(b'$') => {
                self.pos += 1;
                self.frames.push(Frame::Math);
            }
            Some(b'#') => {
                if hash_can_start(self.rest()) {
                    self.event(Event::Hash(id));
                }
                self.pos += 1;
                self.primary();
            }
            Some(mark @ (b'*' | b'_')) => {
                if !self.in_word()
                    && let Some(Frame::Markup { marks, .. }) = self.frames.last_mut()
                {
                    *marks ^= if mark == b'*' { 1 } else { 2 };
                }
                self.pos += 1;
            }
            Some(b'[') => {
                self.set_nest(nest + 1);
                self.pos += 1;
            }
            Some(b']') => {
                if nest > 0 {
                    self.set_nest(nest - 1);
                } else if self.frames.len() > 1 {
                    self.event(Event::Close(id));
                    self.pop();
                }
                self.pos += 1;
            }
            _ => self.bump(),
        }
    }

    /// `*` and `_` between two letters of a word are text.
    fn in_word(&self) -> bool {
        let wordy = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() && !is_cjk(c));
        wordy(self.text[..self.pos].chars().next_back())
            && wordy(self.text[self.pos + 1..].chars().next())
    }

    fn set_nest(&mut self, to: usize) {
        if let Some(Frame::Markup { nest, .. }) = self.frames.last_mut() {
            *nest = to;
        }
    }

    /// Leave a group. A control head whose block just closed looks for `else`.
    fn pop(&mut self) {
        self.frames.pop();
    }

    fn math(&mut self) {
        if self.common(false) {
            return;
        }
        match self.byte(0) {
            // `\` in front of a newline is a line break. The newline is not
            // part of it.
            Some(b'\\') if self.rest()[1..].starts_with(char::is_whitespace) => self.pos += 1,
            Some(b'\\') => self.pos = skip_escaped_char(self.text, self.pos),
            Some(b'"') => {
                let end = string_end(self.text, self.pos);
                self.verbatim(end);
            }
            Some(b'$') => {
                self.pos += 1;
                self.pop();
            }
            Some(b'#') => {
                self.event(Event::MathHash);
                self.pos += 1;
                self.primary();
            }
            _ => self.bump(),
        }
    }

    /// The expression right behind a `#`. Pushes the frame that ends it.
    fn primary(&mut self) {
        loop {
            let rest = self.rest();
            let Some(first) = rest.chars().next() else {
                return;
            };
            if is_ident_start(first) {
                let word = ident(rest);
                self.pos += word.len();
                match word {
                    "let" | "set" | "show" | "import" | "include" | "return" => {
                        self.frames.push(Frame::Statement);
                    }
                    "if" | "for" | "while" => self.frames.push(Frame::Control {
                        is_if: word == "if",
                        block: false,
                    }),
                    "context" => {
                        self.pos += leading_blanks(self.rest());
                        continue;
                    }
                    _ => self.frames.push(Frame::Atom),
                }
                return;
            }
            if first.is_ascii_digit() {
                let len = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '%'))
                    .unwrap_or(rest.len());
                self.pos += rest[..len].trim_end_matches('.').len();
                self.frames.push(Frame::Atom);
                return;
            }
            if matches!(first, '(' | '{' | '[' | '$' | '"' | '`') {
                self.frames.push(Frame::Atom);
                self.open(first);
            }
            return;
        }
    }

    /// Enter the group, string, raw text, or equation that starts here.
    fn open(&mut self, first: char) {
        match first {
            '"' => {
                let end = string_end(self.text, self.pos);
                self.verbatim(end);
                return;
            }
            '`' => {
                let end = raw_end(self.text, self.pos).unwrap_or(self.text.len());
                self.verbatim(end);
                return;
            }
            '(' => self.frames.push(Frame::Paren),
            '{' => self.frames.push(Frame::Brace),
            '$' => self.frames.push(Frame::Math),
            _ => self.push_markup(),
        }
        self.pos += 1;
    }

    /// Behind a finished primary: a call or a field goes on, else it ends.
    fn postfix(&mut self) {
        match self.byte(0) {
            Some(b'(') => self.open('('),
            Some(b'[') => self.open('['),
            Some(b'.')
                if self.text[self.pos + 1..]
                    .chars()
                    .next()
                    .is_some_and(is_ident_start) =>
            {
                self.pos += 1;
                self.pos += ident(self.rest()).len();
            }
            other => {
                self.pop();
                if other == Some(b';') {
                    self.pos += 1;
                }
            }
        }
    }

    fn code(&mut self, frame: Frame) {
        let ends_at_newline = matches!(frame, Frame::Statement | Frame::Control { .. });
        if ends_at_newline && newline_len(self.rest()) > 0 {
            self.pop();
            return;
        }
        if let Frame::Control { is_if, block: true } = frame {
            self.after_control_block(is_if);
            return;
        }
        if self.common(true) {
            return;
        }
        let Some(first) = self.rest().chars().next() else {
            return;
        };
        match first {
            '"' | '(' | '$' => self.open(first),
            '{' | '[' => {
                if let Frame::Control { .. } = frame {
                    let is_block = opens_control_block(&self.text[..self.pos], first);
                    if let Some(Frame::Control { block, .. }) = self.frames.last_mut() {
                        *block = is_block;
                    }
                }
                self.open(first);
            }
            ')' | '}' => {
                let closes = matches!((frame, first), (Frame::Paren, ')') | (Frame::Brace, '}'));
                if closes {
                    self.pop();
                }
                self.pos += 1;
            }
            // The statement ends with the content block around it.
            ']' if ends_at_newline => self.pop(),
            ';' if ends_at_newline => {
                self.pop();
                self.pos += 1;
            }
            _ => self.bump(),
        }
    }

    /// `else` keeps an `#if` open. Anything else ends the expression.
    fn after_control_block(&mut self, is_if: bool) {
        let rest = self.rest();
        let word = rest.trim_start_matches([' ', '\t']);
        if is_if && ident(word) == "else" {
            self.pos += rest.len() - word.len() + "else".len();
            if let Some(Frame::Control { block, .. }) = self.frames.last_mut() {
                *block = false;
            }
            return;
        }
        self.pop();
        self.frames.push(Frame::Atom);
    }

    fn run(&mut self) {
        while !self.done() {
            self.step();
        }
    }
}

/// The bracket behind `head` is the body of an `#if`, `#for`, or `#while`.
///
/// `[` right behind a word is a call, and any bracket behind an operator is
/// an operand (`#if body != [] { ... }`).
fn opens_control_block(head: &str, bracket: char) -> bool {
    let trimmed = head.trim_end();
    if trimmed.ends_with(['=', '<', '>', '+', '-', '*', ',', ':']) {
        return false;
    }
    let word_at = trimmed
        .rfind(|c: char| !c.is_alphanumeric())
        .map_or(0, |i| {
            i + trimmed[i..].chars().next().map_or(1, char::len_utf8)
        });
    if matches!(
        &trimmed[word_at..],
        "in" | "not" | "and" | "or" | "if" | "while"
    ) {
        return false;
    }
    bracket == '{' || trimmed.len() < head.len() || trimmed.ends_with("*/")
}

/// Newline characters of the Typst lexer.
fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Byte length of the newline at the start of `text`, or 0.
fn newline_len(text: &str) -> usize {
    match text.chars().next() {
        Some('\r') if text[1..].starts_with('\n') => 2,
        Some(c) if is_newline(c) => c.len_utf8(),
        _ => 0,
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

/// Identifier at the start of `text`, empty when there is none.
fn ident(text: &str) -> &str {
    if !text.starts_with(is_ident_start) {
        return "";
    }
    let len = text
        .find(|c: char| !(c == '_' || c == '-' || c.is_alphanumeric()))
        .unwrap_or(text.len());
    &text[..len]
}

/// Characters of a label or a reference.
fn is_label_char(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | ':') || c.is_alphanumeric()
}

/// Length of `@name`, without a trailing `.` or `:` that belongs to the text.
fn ref_len(text: &str) -> Option<usize> {
    let name = text.strip_prefix('@')?;
    let len = name.find(|c: char| !is_label_char(c)).unwrap_or(name.len());
    let len = name[..len].trim_end_matches(['.', ':']).len();
    (len > 0).then_some(1 + len)
}

/// Length of an automatic link. `//` in it is not a comment.
fn link_len(text: &str) -> Option<usize> {
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|scheme| text.starts_with(scheme))?;
    let mut brackets: Vec<char> = Vec::new();
    let mut end = scheme.len();
    for (i, c) in text[scheme.len()..].char_indices() {
        let stays = match c {
            '0'..='9' | 'a'..='z' | 'A'..='Z' => true,
            '!' | '#' | '$' | '%' | '&' | '*' | '+' | ',' | '-' | '.' | '/' | ':' | ';' | '='
            | '?' | '@' | '_' | '~' | '\'' => true,
            '[' | '(' => {
                brackets.push(c);
                true
            }
            ']' => brackets.pop() == Some('['),
            ')' => brackets.pop() == Some('('),
            _ => false,
        };
        if !stays {
            break;
        }
        end = scheme.len() + i + c.len_utf8();
    }
    let trimmed = text[..end].trim_end_matches(['!', ',', '.', ':', ';', '?', '\'']);
    Some(trimmed.len().max(scheme.len()))
}

/// End of a string that starts at `start`, or the end of `text`.
fn string_end(text: &str, start: usize) -> usize {
    let mut chars = text[start + 1..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return start + 1 + i + 1,
            '\\' => {
                chars.next();
            }
            _ => {}
        }
    }
    text.len()
}

fn backtick_run(bytes: &[u8], start: usize) -> usize {
    bytes[start..].iter().take_while(|&&b| b == b'`').count()
}

/// End of the raw text at `start`, `None` when it has no closer.
///
/// Typst reads the whole backtick run first. Exactly two backticks are an
/// empty raw text. Any other run ends at the same number of backticks in a
/// row, on this line or a later one.
fn raw_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let ticks = backtick_run(bytes, start);
    if ticks == 2 {
        return Some(start + 2);
    }
    let mut found = 0;
    for (i, &b) in bytes.iter().enumerate().skip(start + ticks) {
        found = if b == b'`' { found + 1 } else { 0 };
        if found == ticks {
            return Some(i + 1);
        }
    }
    None
}

/// End of a Typst raw span at `start`, or `None` when `start` is not a backtick.
/// Raw text without a closer runs to the end.
pub(crate) fn typst_raw_span_end(text: &str, start: usize) -> Option<usize> {
    if text.as_bytes().get(start) != Some(&b'`') {
        return None;
    }
    Some(raw_end(text, start).unwrap_or(text.len()))
}

#[cfg(test)]
thread_local! {
    static TYPST_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bytes a forward raw scan looked at since the last take.
///
/// Each step counts the bytes it reads. Test builds only, so a scan from
/// the start of the sentence for every newline shows up as more than twice
/// the work for twice the input.
fn note_typst_bytes(n: usize) {
    #[cfg(test)]
    TYPST_BYTES.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
    #[cfg(not(test))]
    {
        let _ = n;
    }
}

#[cfg(test)]
fn take_typst_bytes() -> u64 {
    TYPST_BYTES.with(|cell| cell.replace(0))
}

/// True when byte `at` sits inside a raw span.
pub(crate) fn typst_byte_in_raw(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < at {
        let Some(next) = bytes[i..at].iter().position(|b| matches!(b, b'`' | b'\\')) else {
            return false;
        };
        i += next;
        if bytes[i] == b'\\' {
            i = skip_escaped_char(text, i);
            continue;
        }
        let end = raw_end(text, i).unwrap_or(text.len());
        if at < end {
            return true;
        }
        i = end;
    }
    false
}

/// A forward reading of [`typst_byte_in_raw`].
///
/// Hanging a list asks about each newline, in order. Scanning from the
/// start for every one of them reads the paragraph once per line. This
/// keeps the place of the last question and reads on from there.
pub(crate) struct RawCursor<'a> {
    text: &'a str,
    /// First byte that has not been classified yet.
    i: usize,
    /// End of the raw span that contains `i`, when `i` is still inside it.
    raw_to: usize,
}

impl<'a> RawCursor<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            text,
            i: 0,
            raw_to: 0,
        }
    }

    /// True when byte `at` sits inside a raw span. `at` does not go backwards.
    pub(crate) fn covers(&mut self, at: usize) -> bool {
        if at < self.raw_to {
            return true;
        }
        let bytes = self.text.as_bytes();
        let end = at.min(bytes.len());
        while self.i < end {
            if self.i < self.raw_to {
                self.i = self.raw_to.min(end);
                continue;
            }
            let Some(next) = bytes[self.i..end]
                .iter()
                .position(|b| matches!(b, b'`' | b'\\'))
            else {
                note_typst_bytes(end - self.i);
                self.i = end;
                return false;
            };
            note_typst_bytes(next + 1);
            self.i += next;
            if bytes[self.i] == b'\\' {
                let after = skip_escaped_char(self.text, self.i);
                note_typst_bytes(after.saturating_sub(self.i + 1));
                self.i = after;
                continue;
            }
            let span_end = raw_end(self.text, self.i).unwrap_or(self.text.len());
            note_typst_bytes(span_end.saturating_sub(self.i + 1));
            self.raw_to = span_end;
            if at < span_end {
                return true;
            }
            self.i = span_end;
        }
        false
    }
}

/// Index just after a backslash and what it escapes: one character, or a
/// whole `\u{...}`.
fn skip_escaped_char(text: &str, slash: usize) -> usize {
    let after = &text[slash + 1..];
    if let Some(hex) = after.strip_prefix("u{") {
        let digits = hex
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(hex.len());
        if hex[digits..].starts_with('}') {
            return slash + 1 + 2 + digits + 1;
        }
    }
    slash + 1 + after.chars().next().map_or(0, char::len_utf8)
}

/// End of a block comment. Comments nest. Without a closer it runs to the end.
fn typst_block_comment_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if !text.get(start..)?.starts_with("/*") {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes.get(i..i + 2) {
            Some(b"/*") => {
                depth += 1;
                i += 2;
            }
            Some(b"*/") => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    Some(text.len())
}

/// `line` holds a hash expression or ends with a line comment.
///
/// Joining the next line onto it would swallow text into a `//` comment or
/// continue a code statement. A later sentence of the same paragraph has to
/// stay on this line: a break there would not join back.
pub(crate) fn typst_line_owns_its_newline(line: &str) -> bool {
    if !line.contains(['#', '/']) {
        return false;
    }
    let mut scan = Scan::new(line, 0);
    scan.run();
    scan.events
        .iter()
        .any(|(_, e)| matches!(e, Event::Hash(_) | Event::LineComment))
}

fn leading_blanks(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// `//` and `/* */` pragmas belong to Typst. Other formats keep the
/// markers they had: `# `, `% `, and `<!-- -->`.
fn typst_comment_payload(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("//") {
        return Some(rest.trim());
    }
    trimmed
        .strip_prefix("/*")
        .and_then(|s| s.trim_end().strip_suffix("*/"))
        .map(str::trim)
}

fn typst_pragma(line: &str) -> Option<bool> {
    if let Some(flag) = super::check_pragma(line) {
        return Some(flag);
    }
    match typst_comment_payload(line)? {
        "snapper:off" => Some(false),
        "snapper:on" => Some(true),
        _ => None,
    }
}

/// A marker counts only in front of whitespace, a comment, or the end.
fn space_or_end(rest: &str) -> bool {
    rest.is_empty()
        || rest.starts_with(char::is_whitespace)
        || rest.starts_with("//")
        || rest.starts_with("/*")
}

/// `= Title`. The heading marker also counts behind an indent.
fn is_heading_line(line: &str) -> bool {
    let line = line.trim_start_matches([' ', '\t']);
    let rest = line.trim_start_matches('=');
    rest.len() < line.len() && space_or_end(rest)
}

/// A line that starts with a whole block equation (`$ x $`). The blanks inside
/// the dollar signs make it a block of its own.
fn is_display_math_line(line: &str) -> bool {
    let line = line.trim();
    if !line
        .strip_prefix('$')
        .is_some_and(|inner| inner.starts_with(char::is_whitespace))
    {
        return false;
    }
    let end = math_end(line, 0);
    line[1..end]
        .strip_suffix('$')
        .is_some_and(|inner| inner.ends_with(char::is_whitespace) && !inner.trim().is_empty())
}

/// End of the equation that starts at `start`, or the end of `text`.
fn math_end(text: &str, start: usize) -> usize {
    let mut scan = Scan::new(text, start + 1);
    scan.frames.push(Frame::Math);
    while !scan.done() && scan.frames.len() > 1 {
        scan.step();
    }
    scan.pos
}

/// `#` in front of something Typst reads as an expression.
fn hash_can_start(text: &str) -> bool {
    text.strip_prefix('#')
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| {
            is_ident_start(c)
                || c.is_ascii_digit()
                || matches!(c, '[' | '(' | '{' | '"' | '$' | '`')
        })
}

fn statement_keyword(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix('#') else {
        return false;
    };
    matches!(
        ident(rest),
        "let" | "set" | "show" | "import" | "include" | "context" | "export" | "return"
    )
}

/// A `#` line that is a statement, or that opens a group it does not close.
fn is_opening_code_line(line: &str) -> bool {
    let line = line.trim_start();
    if !hash_can_start(line) {
        return false;
    }
    if statement_keyword(line) {
        return true;
    }
    // Ask in which mode a newline behind the line would be.
    let probe = format!("{line}\n");
    let mut scan = Scan::new(&probe, 0);
    scan.run();
    scan.events
        .last()
        .is_some_and(|(_, e)| *e != Event::Newline(Mode::Markup(0)))
}

/// Byte length of a Typst bullet, enum, or term marker, including the indent
/// and the blanks behind it. `None` when `line` does not open an item.
fn list_marker_bytes(line: &str) -> Option<usize> {
    let indent = leading_blanks(line);
    let rest = &line[indent..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let marker = if digits > 0 {
        rest[..digits].parse::<u64>().ok()?;
        if !rest[digits..].starts_with('.') {
            return None;
        }
        digits + 1
    } else if rest.starts_with(['-', '+']) {
        1
    } else {
        let term = rest.strip_prefix('/')?;
        if !space_or_end(term) || term.starts_with(['/', '*']) {
            return None;
        }
        term_colon(rest)? + 1
    };
    if !rest.starts_with('/') && !space_or_end(&rest[marker..]) {
        return None;
    }
    Some(indent + marker + leading_blanks(&rest[marker..]))
}

/// Byte offset of the `:` that ends the term in `/ Term: ...`.
///
/// A `:` in raw text, a link, a call, or strong text is part of the term.
fn term_colon(item: &str) -> Option<usize> {
    let mut scan = Scan::new(item, 1);
    let (mut strong, mut emph) = (false, false);
    while !scan.done() {
        if matches!(scan.frames[..], [Frame::Markup { .. }]) {
            match scan.byte(0) {
                Some(b':') if !strong && !emph => return Some(scan.pos),
                Some(b'*') => strong = !strong,
                Some(b'_') => emph = !emph,
                _ => {}
            }
        }
        scan.step();
    }
    None
}

/// True when `s` is only a term-list marker (`/ Term: `), including indent.
pub(crate) fn typst_term_marker_len(s: &str) -> Option<usize> {
    if s.contains('\n') || !s.trim_start().starts_with("/ ") {
        return None;
    }
    list_marker_bytes(s).filter(|&len| len == s.len())
}

/// Tag for a Typst line that would open a block at column 0.
///
/// `None` when the line stays prose. Headings are `=`, lists are `-`, `+`,
/// `1.`, and `/ Term:`, and a `#` call is included when it stays open.
pub(crate) fn typst_line_start_tag(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("```") {
        return Some("fence");
    }
    if trimmed.starts_with("//") || trimmed.starts_with("/*") {
        return Some("comment");
    }
    if is_heading_line(trimmed) {
        return Some("heading");
    }
    if list_marker_bytes(trimmed).is_some() {
        return Some("list");
    }
    if trimmed == "$" || is_display_math_line(trimmed) {
        return Some("math");
    }
    // Closed content calls (`#emph[Hi.]`) stay prose. A statement or a
    // call that is still open would be reread as code, and a line that is
    // only a call (`#pagebreak()`) is not joined with the text around it.
    if is_opening_code_line(trimmed) || is_lone_expression(trimmed) {
        return Some("hash");
    }
    None
}

/// True when putting `line` at column 0 would start a Typst block.
pub(crate) fn typst_line_opens_block(line: &str) -> bool {
    typst_line_start_tag(line).is_some()
}

/// End of a Typst token at `start` that a sentence break must not cut: raw
/// text, a `#` call, an equation, a comment, a link, or a reference with a
/// supplement.
pub(crate) fn typst_protected_span_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let first = *bytes.get(start)?;
    let stop = |c| "!?.\u{3002}\u{ff01}\u{ff0e}\u{ff1f}\u{ff61}".contains(c);
    if text.get(start..)?.starts_with(stop) {
        return cjk_boundary_end(text, start);
    }
    if !matches!(first, b'`' | b'#' | b'$' | b'/' | b'h' | b'@' | b'\\') {
        return None;
    }
    let slashes = bytes[..start].iter().rev().take_while(|&&b| b == b'\\');
    if slashes.count() % 2 == 1 {
        return None;
    }
    let rest = text.get(start..)?;
    match first {
        // `\ ` is a hard break. The words around it stay on one line.
        b'\\' => {
            let blanks = leading_blanks(&rest[1..]);
            (blanks > 0).then_some(start + 1 + blanks)
        }
        b'`' => typst_raw_span_end(text, start),
        b'#' => typst_hash_expr_end(text, start),
        b'$' => Some(math_end(text, start)),
        b'h' => link_len(rest).map(|len| start + len),
        b'@' => {
            let end = start + ref_len(rest)?;
            text[end..].starts_with('[').then(|| {
                let mut scan = Scan::new(text, start);
                scan.step();
                scan.finish_expression()
            })
        }
        _ if rest.starts_with("//") => Some(start + rest.find('\n').unwrap_or(rest.len())),
        _ => typst_block_comment_end(text, start),
    }
}

/// End of a sentence end at `start` where no line break may go.
///
/// A newline shows as a space, so it cannot go where the source has no blank
/// (`One.` right in front of CJK text). Newer Typst versions drop a newline
/// next to CJK text but keep a space there, so it cannot replace that either.
fn cjk_boundary_end(text: &str, start: usize) -> Option<usize> {
    let rest = text.get(start..)?;
    let stop = rest.chars().next()?;
    let behind = rest[stop.len_utf8()..].trim_start_matches(|c: char| {
        "\"')]*_\u{2019}\u{201d}\u{300d}\u{300f}\u{ff09}".contains(c)
    });
    let behind_at = start + rest.len() - behind.len();
    if behind.starts_with("/*") {
        return typst_block_comment_end(text, behind_at);
    }
    // `prof.~dr` and `!=` hold no blank either.
    if behind.starts_with(['~', '=']) {
        return Some(start + stop.len_utf8());
    }
    let after = behind.trim_start_matches(' ');
    let last = rest[..rest.len() - behind.len()].chars().next_back()?;
    let near = is_cjk(last) || after.starts_with(is_cjk);
    (near && !after.is_empty()).then(|| start + rest.len() - after.len())
}

impl Scan<'_> {
    /// Go on until only the outer markup is open, and return that position.
    /// A newline ends the walk: prose never holds an expression across lines.
    fn finish_expression(&mut self) -> usize {
        while !self.done() && self.frames.len() > 1 {
            if self.frames.last() != Some(&Frame::Atom) && self.byte(0) == Some(b'\n') {
                break;
            }
            self.step();
        }
        self.pos
    }
}

/// End of the expression behind the `#` at `start`.
pub(crate) fn typst_hash_expr_end(text: &str, start: usize) -> Option<usize> {
    if !hash_can_start(text.get(start..)?) {
        return None;
    }
    let mut scan = Scan::new(text, start);
    scan.step();
    Some(scan.finish_expression())
}

/// How a prose line meets the next one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tail {
    /// The newline is a space. The next line may be joined.
    Open,
    /// The newline ends a comment, an expression, or a hard break.
    Hard,
    /// `]` at this offset of the line closes the content block.
    Close(usize),
    /// An equation runs on to this line.
    Math(usize),
    /// The newline is content, or a blank in front of `]` would get lost.
    Freeze,
}

/// Scanner events sorted by line.
struct LineMap {
    events: Vec<(usize, Event)>,
    /// Events of line `i` are `events[from[i]..from[i + 1]]`.
    from: Vec<usize>,
}

impl LineMap {
    fn new(input: &str, lines: &[Line<'_>]) -> Self {
        let mut scan = Scan::new(input, 0);
        scan.run();
        let events = scan.events;
        let mut from = Vec::with_capacity(lines.len() + 1);
        let mut at = 0;
        for line in lines {
            while events.get(at).is_some_and(|(pos, _)| *pos < line.start) {
                at += 1;
            }
            from.push(at);
        }
        from.push(events.len());
        Self { events, from }
    }

    fn of(&self, i: usize) -> &[(usize, Event)] {
        &self.events[self.from[i]..self.from[i + 1]]
    }

    /// Mode of the newline that ends line `i`. The last line may have none.
    fn end_mode(&self, i: usize) -> Option<Mode> {
        match self.of(i).last() {
            Some((_, Event::Newline(mode))) => Some(*mode),
            _ => None,
        }
    }

    /// Mode in which line `i` starts.
    fn start_mode(&self, i: usize) -> Mode {
        i.checked_sub(1)
            .and_then(|before| self.end_mode(before))
            .unwrap_or(Mode::Markup(0))
    }

    /// `base` is the content block the prose sits in.
    /// `from` is where the prose starts in the line, behind any marker.
    fn tail(&self, lines: &[Line<'_>], i: usize, base: usize, from: usize) -> Tail {
        let line = lines[i];
        let events = self.of(i);
        let close = events.iter().find(|(_, e)| *e == Event::Close(base));
        if let Some((at, _)) = close {
            let at = at - line.start;
            return if line.text[..at].ends_with(char::is_whitespace) {
                Tail::Freeze
            } else {
                Tail::Close(at)
            };
        }
        match self.end_mode(i) {
            Some(Mode::Markup(id)) if id == base => markup_tail(line, from, events),
            None => markup_tail(line, from, events),
            // The column of an item says which lines below belong to it.
            Some(Mode::Markup(_)) if block_opens_with_item(line.text) => Tail::Freeze,
            // The call goes on, on lines of its own. This newline stays.
            Some(Mode::Code | Mode::Markup(_)) => Tail::Hard,
            Some(Mode::Math(id)) if id == base => {
                self.math_tail(lines, i, base).unwrap_or(Tail::Freeze)
            }
            Some(_) => Tail::Freeze,
        }
    }

    /// Last line of an equation that starts on line `i` inside a sentence.
    /// A comment or an expression in it owns its newline, so such an equation
    /// is left alone.
    fn math_tail(&self, lines: &[Line<'_>], i: usize, base: usize) -> Option<Tail> {
        for (at, line) in lines.iter().enumerate().skip(i) {
            let owns = |(_, e): &(usize, Event)| matches!(e, Event::LineComment | Event::MathHash);
            if at > i && space_only(line.text) {
                return None;
            }
            if self.end_mode(at) != Some(Mode::Math(base)) {
                return (at > i).then_some(Tail::Math(at));
            }
            if self.of(at).iter().any(owns) {
                return None;
            }
        }
        None
    }
}

/// A `[` in `line` has a list marker right behind it, as in `#box[- a`.
fn block_opens_with_item(line: &str) -> bool {
    line.split('[').skip(1).any(|body| {
        let body = body.trim_start_matches([' ', '\t']);
        let digits = body.trim_start_matches(|c: char| c.is_ascii_digit());
        match digits.chars().next() {
            Some('.') => digits.len() < body.len() && space_or_end(&digits[1..]),
            Some('-' | '+' | '/') => space_or_end(&digits[1..]),
            _ => false,
        }
    })
}

fn markup_tail(line: Line<'_>, from: usize, events: &[(usize, Event)]) -> Tail {
    let text_end = line.start + line.text.trim_end().len();
    let hard = events
        .iter()
        .filter(|(at, _)| *at >= line.start + from)
        .any(|(at, e)| match e {
            Event::Hash(_) | Event::LineComment => true,
            Event::HardBreak => at + 1 == text_end,
            _ => false,
        });
    if hard { Tail::Hard } else { Tail::Open }
}

/// Indented text whose later lines go below its first one.
#[derive(Clone, Copy)]
struct Hang {
    /// Column of the item marker. Text to the right of it is in the item.
    /// For indented text without a marker, one less than the indent.
    column: usize,
}

/// Collects regions. Prose is held until its last line is known.
struct Builder<'a> {
    input: &'a str,
    regions: Vec<SpannedRegion>,
    prose: ProseBuf,
    span: Option<ByteSpan>,
    /// Terminator of the last held line. It is a region of its own, so that
    /// a following `]` or `$` line cannot move up onto the prose.
    term: Option<ByteSpan>,
    hang: Option<Hang>,
    /// The next line may be joined onto the held prose.
    open: bool,
    /// Lines of the source in the held prose.
    lines: usize,
}

/// A list item is not joined over more lines than this. The reflow stage
/// walks a hung paragraph once for each of its lines.
const MAX_HUNG_LINES: usize = 1000;

impl<'a> Builder<'a> {
    fn flush(&mut self) {
        flush_prose_spanned(&mut self.prose, &mut self.span, &mut self.regions);
        if let Some(term) = self.term.take() {
            self.slice(term);
        }
        self.open = false;
        self.lines = 0;
    }

    fn slice(&mut self, span: ByteSpan) {
        if !span.is_empty() {
            self.regions
                .push(SpannedRegion::structure(self.input, span));
        }
    }

    /// Emit the held lines as they stand.
    fn keep_held(&mut self) {
        if let Some(span) = self.span.take() {
            self.prose.clear();
            self.slice(span);
        }
        self.flush();
    }

    /// Emit a whole line as it stands.
    fn keep(&mut self, line: &Line<'_>) {
        self.flush();
        self.hang = None;
        self.slice(line.span());
    }

    fn blank(&mut self, line: &Line<'_>) {
        self.flush();
        self.hang = None;
        self.regions
            .push(SpannedRegion::blank(self.input, line.span()));
    }

    /// Hold `line.text[from..to]` as prose.
    fn push(&mut self, line: &Line<'_>, from: usize, to: usize) {
        if !self.prose.is_empty() {
            join_prose_gap(&mut self.prose);
        }
        self.lines += 1;
        // A no-break space or a wide space at either end is part of the text.
        self.prose.push_str(trim_line_text(&line.text[from..to]));
        let end = line.start + to;
        match &mut self.span {
            Some(span) => span.end = end,
            None => self.span = Some(ByteSpan::new(line.start + from, end)),
        }
        self.term = (to == line.text.len()).then(|| line.terminator_span());
    }
}

impl FormatParser for TypstParser {
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion> {
        let lines = iter_lines(input);
        let map = LineMap::new(input, &lines);
        let mut out = Builder {
            input,
            regions: Vec::new(),
            prose: ProseBuf::default(),
            span: None,
            term: None,
            hang: None,
            open: false,
            lines: 0,
        };
        let mut pragma_off = false;
        let mut i = 0;
        while i < lines.len() {
            let line = &lines[i];
            let base = match map.start_mode(i) {
                Mode::Markup(id) => id,
                Mode::Verbatim => {
                    out.keep(line);
                    i += 1;
                    continue;
                }
                Mode::Math(_) | Mode::Code => {
                    if line.text.trim().is_empty() {
                        out.blank(line);
                    } else {
                        out.keep(line);
                    }
                    i += 1;
                    continue;
                }
            };
            if line.text.trim().is_empty() {
                out.blank(line);
                i += 1;
                continue;
            }
            if let Some(on) = typst_pragma(line.text) {
                pragma_off = !on;
                out.keep(line);
                i += 1;
                continue;
            }
            if pragma_off {
                out.keep(line);
                i += 1;
                continue;
            }
            if let Some(next) = take_fence(&lines, i, &mut out) {
                i = next;
                continue;
            }
            i = take_markup_line(&lines, &map, i, base, &mut out);
        }
        out.flush();
        out.regions
    }
}

/// Classify a line that starts in markup. Returns the next line to look at.
fn take_markup_line(
    lines: &[Line<'_>],
    map: &LineMap,
    i: usize,
    base: usize,
    out: &mut Builder<'_>,
) -> usize {
    let line = &lines[i];
    let indent = leading_blanks(line.text);
    let body = &line.text[indent..];
    let marker = list_marker_bytes(line.text);
    let tail = map.tail(lines, i, base, marker.unwrap_or(0));
    // `- _a` goes on in the item as long as the `_` is open, also below a line
    // at column 0. A line break behind the closer would leave the item.
    let leaves_item = out.hang.is_some_and(|hang| indent <= hang.column);
    if leaves_item && i > 0 && map.of(i - 1).iter().any(|(_, e)| *e == Event::Emphasis) {
        out.keep(line);
        return i + 1;
    }
    if keeps_whole_line(line.text, body, indent, tail, out) {
        out.keep(line);
        return i + 1;
    }
    let mut from = indent;
    if let Some(marker) = marker {
        let marker_text = &line.text[..marker];
        let item = &line.text[marker..];
        // An item can open with a block of its own (`- = Title`, `- - a`).
        if item.is_empty()
            || space_only(item)
            || typst_line_opens_block(item)
            || !crate::reflow::is_hanging_marker(marker_text)
            || tail == Tail::Close(marker)
        {
            out.keep(line);
            return i + 1;
        }
        out.flush();
        out.slice(ByteSpan::new(line.start, line.start + marker));
        out.hang = Some(Hang { column: indent });
        from = marker;
    } else {
        let in_hang = out.hang.is_some_and(|hang| indent > hang.column);
        let same_block = in_hang || (out.hang.is_none() && indent == 0);
        let joins = !out.prose.ends_with(is_cjk) && !body.starts_with(is_cjk);
        if out.open && same_block && joins && !is_lone_expression(body) {
            if out.hang.is_some() && out.lines >= MAX_HUNG_LINES {
                out.keep_held();
                out.keep(line);
                return i + 1;
            }
            from = 0;
        } else {
            out.flush();
            if !in_hang {
                out.hang = (indent > 0).then(|| Hang { column: indent - 1 });
            }
            out.slice(ByteSpan::new(line.start, line.start + indent));
        }
    }
    push_with_tail(lines, map, i, base, from, tail, out)
}

/// Lines that hold no prose, or whose blanks a rewrite would change.
fn keeps_whole_line(text: &str, body: &str, indent: usize, tail: Tail, out: &Builder<'_>) -> bool {
    tail == Tail::Freeze
        || tail == Tail::Close(indent)
        // The hang below a tab would be made of spaces.
        || text[..indent].contains('\t')
        || space_only(body)
        || text.contains(is_newline)
        || body.starts_with("//")
        || body.starts_with("/*")
        || body.starts_with("#!")
        || is_heading_line(body)
        || is_opening_code_line(body)
        || is_display_math_line(body)
        || (body.starts_with('$')
            && (body.len() == 1 || body[1..].starts_with(char::is_whitespace))
            && matches!(tail, Tail::Math(_)))
        || (out.prose.is_empty() && is_label(body.trim_end()))
}

/// Han, Hiragana, Katakana, and their punctuation. Newer Typst versions drop
/// a newline next to these but keep a space, so the two are not the same.
fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{2e80}'..='\u{30ff}' | '\u{31c0}'..='\u{31ff}' | '\u{3400}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ffef}'
        | '\u{20000}'..='\u{3ffff}')
}

fn is_label(text: &str) -> bool {
    text.strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|name| !name.is_empty() && name.chars().all(is_label_char))
}

/// A line that is one `#` expression, such as `#pagebreak()`.
fn is_lone_expression(body: &str) -> bool {
    typst_hash_expr_end(body, 0).is_some_and(|end| body[end..].trim().is_empty())
}

/// Hold the prose of line `i`, and what its tail says about the newline.
fn push_with_tail(
    lines: &[Line<'_>],
    map: &LineMap,
    mut i: usize,
    base: usize,
    mut from: usize,
    mut tail: Tail,
    out: &mut Builder<'_>,
) -> usize {
    // The lines of an equation belong to one sentence.
    while let Tail::Math(last) = tail {
        for line in &lines[i..last] {
            out.push(line, from, line.text.len());
            from = 0;
        }
        i = last;
        tail = map.tail(lines, i, base, 0);
    }
    let line = &lines[i];
    match tail {
        Tail::Open | Tail::Hard | Tail::Math(_) => {
            out.push(line, from, line.text.len());
            out.open = tail == Tail::Open;
        }
        Tail::Close(at) => {
            out.push(line, from, at);
            out.flush();
            out.hang = None;
            out.slice(ByteSpan::new(line.start + at, line.end));
        }
        // An equation ended on this line and something else goes on.
        Tail::Freeze => out.keep(line),
    }
    i + 1
}

/// Raw text of three or more backticks that starts a line and ends on a
/// later one. Returns the line behind it.
fn take_fence(lines: &[Line<'_>], i: usize, out: &mut Builder<'_>) -> Option<usize> {
    let line = &lines[i];
    let indent = leading_blanks(line.text);
    let ticks = backtick_run(line.text.as_bytes(), indent);
    if ticks < 3 {
        return None;
    }
    let start = line.start + indent;
    let end = raw_end(out.input, start);
    if end.is_some_and(|end| end <= line.start + line.text.len()) {
        return None;
    }
    let info = &line.text[indent + ticks..];
    let lang_len = info
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')))
        .unwrap_or(info.len());
    let lang = (lang_len > 0).then(|| info[..lang_len].to_string());
    out.flush();
    out.hang = None;
    let Some(end) = end else {
        let eof = out.input.len();
        out.regions.push(SpannedRegion::code(
            out.input,
            lang,
            line.span(),
            ByteSpan::new(line.end, eof),
            ByteSpan::new(eof, eof),
        ));
        return Some(lines.len());
    };
    let last = i + lines[i..].partition_point(|line| line.end < end);
    let closer = &lines[last];
    if out.input[closer.start..end - ticks].trim().is_empty() {
        out.regions.push(SpannedRegion::code(
            out.input,
            lang,
            line.span(),
            ByteSpan::new(line.end, closer.start),
            closer.span(),
        ));
    } else {
        for line in &lines[i..=last] {
            out.slice(line.span());
        }
    }
    Some(last + 1)
}

#[cfg(test)]
fn assert_covered(input: &str, regions: &[SpannedRegion]) {
    let mut cursor = 0usize;
    for (idx, region) in regions.iter().enumerate() {
        let origin = region
            .origin
            .unwrap_or_else(|| panic!("region {idx} has no origin"));
        let (start, end) = match origin {
            RegionOrigin::Whole(span) => (span.start, span.end),
            RegionOrigin::Code { header, footer, .. } => (header.start, footer.end),
        };
        assert_eq!(
            start, cursor,
            "region {idx} starts at {start}, expected {cursor}, input {input:?}"
        );
        assert!(end >= start, "region {idx} has a backwards span");
        assert!(
            input.get(start..end).is_some(),
            "region {idx} is not on a char boundary"
        );
        cursor = end;
    }
    assert_eq!(cursor, input.len(), "regions do not cover {input:?}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Format;
    use crate::oracle;
    use crate::{FormatConfig, format_text};

    fn parse(input: &str) -> Vec<Region> {
        let regions = TypstParser.parse_full(input);
        assert_covered(input, &regions);
        regions.into_iter().map(|r| r.region).collect()
    }

    fn format_typst(input: &str) -> String {
        let cfg = FormatConfig {
            format: Format::Typst,
            ..Default::default()
        };
        let out = format_text(input, &cfg).unwrap_or_else(|e| panic!("format: {e}"));
        let again = format_text(&out, &cfg).unwrap_or_else(|e| panic!("second: {e}"));
        assert_eq!(out, again, "not idempotent:\n{out}");
        assert!(
            oracle::matches(Format::Typst, input, &out),
            "oracle mismatch\n in={input:?}\n out={out:?}\n in regions={:?}\n out regions={:?}",
            TypstParser.parse(input),
            TypstParser.parse(&out)
        );
        out
    }

    #[test]
    fn paragraph_splits_sentences() {
        let out = format_typst("The method is stable. It converges in three steps.\n");
        assert_eq!(out, "The method is stable.\nIt converges in three steps.\n");
    }

    #[test]
    fn abbreviations_stay_in_the_sentence() {
        let out = format_typst("Dr. Alvarez confirmed Fig. 3. The trial ended.\n");
        assert_eq!(out, "Dr. Alvarez confirmed Fig. 3.\nThe trial ended.\n");
    }

    #[test]
    fn heading_stays_and_body_splits() {
        let input = "= Introduction <intro>\n\nSemantic breaks keep diffs small. Each sentence stays put.\n";
        let out = format_typst(input);
        assert!(out.starts_with("= Introduction <intro>\n\n"));
        assert!(out.contains("Semantic breaks keep diffs small.\nEach sentence stays put.\n"));
    }

    #[test]
    fn bullet_and_enum_hang() {
        let out = format_typst(
            "- The method is stable. It converges.\n+ The baseline is slower. It uses more memory.\n",
        );
        assert_eq!(
            out,
            concat!(
                "- The method is stable.\n",
                "  It converges.\n",
                "+ The baseline is slower.\n",
                "  It uses more memory.\n",
            )
        );
    }

    #[test]
    fn term_list_hangs_at_the_marker() {
        let out = format_typst("/ Typst: A markup typesetter. It compiles to PDF.\n");
        assert_eq!(
            out,
            "/ Typst: A markup typesetter.\n         It compiles to PDF.\n"
        );
    }

    #[test]
    fn raw_fence_and_math_stay_whole() {
        let input = concat!(
            "See the listing. Then read on.\n\n",
            "```rust\n",
            "fn f() {\n",
            "    // One sentence. Two sentences.\n",
            "    let x = 1;\n",
            "}\n",
            "```\n\n",
            "$\n",
            "  E = m c^2\n",
            "$\n\n",
            "The inline $E = m c^2$ stays put. The next claim follows.\n",
        );
        let out = format_typst(input);
        assert!(out.contains("See the listing.\nThen read on.\n"));
        assert!(out.contains("```rust\nfn f() {\n    // One sentence. Two sentences.\n"));
        assert!(out.contains("$\n  E = m c^2\n$\n"));
        assert!(out.contains("The inline $E = m c^2$ stays put.\nThe next claim follows.\n"));
    }

    #[test]
    fn display_math_line_is_structure() {
        let regions = parse("$ E = m c^2 $\n");
        assert!(matches!(&regions[0], Region::Structure(s) if s.contains("$ E")));
    }

    #[test]
    fn set_and_let_lines_stay() {
        let input = "#set text(lang: \"en\")\n#let name = \"Dr. Smith. Really.\"\n\nHello there. Next sentence.\n";
        let out = format_typst(input);
        assert!(out.starts_with("#set text(lang: \"en\")\n#let name = \"Dr. Smith. Really.\"\n"));
        assert!(out.contains("Hello there.\nNext sentence.\n"));
    }

    #[test]
    fn multiline_content_block_reflows() {
        let input = concat!(
            "#figure(\n",
            "  caption: [\n",
            "    The measured curve. Error bars show one deviation.\n",
            "  ],\n",
            ")\n",
        );
        let out = format_typst(input);
        assert_eq!(
            out,
            concat!(
                "#figure(\n",
                "  caption: [\n",
                "    The measured curve.\n",
                "    Error bars show one deviation.\n",
                "  ],\n",
                ")\n",
            )
        );
    }

    #[test]
    fn inline_call_stays_on_its_sentence() {
        let out = format_typst("Done. #emph[Dr. Smith agreed.] Next sentence.\n");
        assert_eq!(out, "Done.\n#emph[Dr. Smith agreed.] Next sentence.\n");
    }

    #[test]
    fn strong_emphasis_and_label_stay_atomic() {
        let out =
            format_typst("See *Fig. 1 is bold.* _Eq. 2 holds._ Use @fig.1 and <intro>. Next.\n");
        assert!(out.contains("*Fig. 1 is bold.*"));
        assert!(out.contains("_Eq. 2 holds._"));
        assert!(out.contains("@fig.1"));
        assert!(out.contains("<intro>"));
        assert!(out.ends_with("Next.\n") || out.contains("\nNext.\n"));
    }

    #[test]
    fn line_comment_and_pragma() {
        let input = concat!(
            "// snapper:off\n",
            "Keep this. And this.\n",
            "// snapper:on\n",
            "Split this. And this.\n",
            "// A note stays. It is not prose.\n",
        );
        let out = format_typst(input);
        assert!(out.contains("Keep this. And this.\n"));
        assert!(out.contains("Split this.\nAnd this.\n"));
        assert!(out.contains("// A note stays. It is not prose.\n"));
    }

    #[test]
    fn block_pragma_freezes_typst_only() {
        let input = concat!(
            "/* snapper:off */\n",
            "Keep this. And this.\n",
            "/* snapper:on */\n",
            "Split this. And this.\n",
        );
        let out = format_typst(input);
        assert!(out.contains("Keep this. And this.\n"), "{out}");
        assert!(out.contains("Split this.\nAnd this.\n"), "{out}");
    }

    #[test]
    fn block_comment_is_structure() {
        let input = "/*\nKeep both. Sentences here.\n*/\nAfter the note. Next one.\n";
        let out = format_typst(input);
        assert!(out.starts_with("/*\nKeep both. Sentences here.\n*/\n"));
        assert!(out.contains("After the note.\nNext one.\n"));
    }

    #[test]
    fn hash_expr_stops_before_trailing_prose() {
        let expr = "#emph[Dr. Smith.] Next";
        let end = typst_hash_expr_end(expr, 0).unwrap();
        assert_eq!(&expr[..end], "#emph[Dr. Smith.]");
    }

    #[test]
    fn nested_list_is_a_new_item() {
        let out =
            format_typst("- Outer sentence. It continues.\n  - Inner sentence. It continues.\n");
        assert_eq!(
            out,
            concat!(
                "- Outer sentence.\n",
                "  It continues.\n",
                "  - Inner sentence.\n",
                "    It continues.\n",
            )
        );
    }

    #[test]
    fn unclosed_string_stays_structure() {
        let input =
            "#let x = \"Dr. Smith. Really.\nstill in the string. Not prose.\n\"\nHello. There.\n";
        let out = format_typst(input);
        assert!(
            out.starts_with("#let x = \"Dr. Smith. Really.\nstill in the string. Not prose.\n\"\n")
        );
        assert!(out.contains("Hello.\nThere.\n"));
    }

    #[test]
    fn max_width_does_not_invent_a_heading() {
        let cfg = FormatConfig {
            format: Format::Typst,
            max_width: 24,
            ..Default::default()
        };
        let input = "Words before the mark = Title must not become a heading on its own line.\n";
        let out = format_text(input, &cfg).unwrap();
        let again = format_text(&out, &cfg).unwrap();
        assert_eq!(out, again);
        assert!(oracle::matches(Format::Typst, input, &out), "oracle\n{out}");
        assert!(
            !out.lines()
                .any(|line| is_heading_line(line) || line.starts_with("#set")),
            "wrap invented a block:\n{out}"
        );
        assert!(out.contains('='), "lost the marker:\n{out}");
        assert!(out.contains("Title"), "lost the heading word:\n{out}");
    }

    #[test]
    fn configured_fence_comment_reflows() {
        use std::collections::HashMap;

        use crate::config::CodeLang;
        let mut code = HashMap::new();
        code.insert(
            "rust".to_string(),
            CodeLang {
                line_comment: Some("//".to_string()),
                ..Default::default()
            },
        );
        let cfg = FormatConfig {
            format: Format::Typst,
            code,
            ..Default::default()
        };
        let input = "```rust\n// One sentence. Two sentences.\nlet x = 1;\n```\n";
        let out = format_text(input, &cfg).unwrap();
        let again = format_text(&out, &cfg).unwrap();
        assert_eq!(out, again);
        assert!(out.contains("// One sentence.\n// Two sentences.\n"));
        assert!(out.contains("let x = 1;\n"));
        assert!(oracle::matches_ex(
            Format::Typst,
            input,
            &out,
            false,
            Some(&cfg)
        ));
    }

    #[test]
    fn letter_is_not_a_let_statement() {
        let regions = parse("#letter[Hello. There.]\n");
        assert!(
            matches!(&regions[0], Region::Prose(_)),
            "closed content call stays prose, got {regions:?}"
        );
    }

    #[test]
    fn statement_hash_runs_to_the_newline_or_semicolon() {
        let expr = "#set text(size: 12pt)";
        let end = typst_hash_expr_end(expr, 0).unwrap();
        assert_eq!(&expr[..end], "#set text(size: 12pt)");
        let stopped = "#let x = 1; Next";
        let end = typst_hash_expr_end(stopped, 0).unwrap();
        assert_eq!(&stopped[..end], "#let x = 1;");
    }

    #[test]
    fn raw_span_includes_the_newline() {
        let text = "See `Dr. Smith.\nReally` now.";
        let end = typst_raw_span_end(text, text.find('`').unwrap()).unwrap();
        assert_eq!(&text[text.find('`').unwrap()..end], "`Dr. Smith.\nReally`");
        assert!(typst_byte_in_raw(text, text.find("Smith").unwrap()));
    }

    #[test]
    fn forward_raw_cursor_matches_a_fresh_scan() {
        for text in [
            "See `Dr. Smith.\nReally` now.",
            "a etc.\n  etc.\n  etc.\n",
            "plain\nlines\n",
            "`unclosed\nraw",
            "`` empty and `one` and ```two\nlines``` end",
            "esc \\` not raw.\nnext",
            "esc `\\` inside`.\nnext",
            "",
            "`",
            "\\",
        ] {
            let mut cursor = RawCursor::new(text);
            for at in 0..=text.len() {
                assert_eq!(
                    cursor.covers(at),
                    typst_byte_in_raw(text, at),
                    "byte {at} of {text:?}"
                );
            }
        }
    }

    #[test]
    fn line_comment_does_not_swallow_the_next_line() {
        let input = "Hello. World. // note\nNext line. More.\n";
        let out = format_typst(input);
        assert_eq!(
            out,
            concat!("Hello.\n", "World. // note\n", "Next line.\n", "More.\n",)
        );
        assert_typst_same(input, &out);
    }

    #[test]
    fn line_comment_does_not_swallow_a_list_continuation() {
        let input = "- Keep this. // note\n  And this stays. It continues.\n";
        let out = format_typst(input);
        assert_eq!(
            out,
            concat!(
                "- Keep this. // note\n",
                "  And this stays.\n",
                "  It continues.\n",
            )
        );
        assert_typst_same(input, &out);
    }

    #[test]
    fn raw_span_stays_atomic_before_the_next_statement() {
        let input = "Use `Dr. Smith.\nReally` now.\n#repr(raw)\nAfter the call. Next.\n";
        let out = format_typst(input);
        assert!(
            out.contains("`Dr. Smith.\nReally`"),
            "raw was split:\n{out}"
        );
        assert!(
            !out.contains("` #repr") && !out.contains("\n` #repr") && !out.contains("`#repr"),
            "closer glued onto the next call:\n{out}"
        );
        assert!(out.contains("#repr(raw)\n"));
        assert!(out.contains("After the call.\nNext.\n"));
        assert_typst_same(input, &out);
    }

    #[test]
    fn inline_raw_with_a_period_stays_atomic() {
        let input = "Use `Dr. Smith. Really` now. Next.\n";
        let out = format_typst(input);
        assert!(out.contains("`Dr. Smith. Really`"), "{out}");
        assert!(out.contains("Next.\n") || out.ends_with("Next.\n"));
        assert_typst_same(input, &out);
    }

    #[test]
    fn mid_line_set_keeps_its_terminating_newline() {
        let input = "Done. #set text(size: 12pt)\nThe next claim follows. Again.\n";
        let out = format_typst(input);
        assert_eq!(
            out,
            concat!(
                "Done. #set text(size: 12pt)\n",
                "The next claim follows.\n",
                "Again.\n",
            )
        );
        assert_typst_same(input, &out);
    }

    #[test]
    fn mid_line_let_keeps_its_terminating_newline() {
        let input = "Done. #let name = \"Dr. Smith.\"\nThe next claim follows.\n";
        let out = format_typst(input);
        assert_eq!(
            out,
            "Done. #let name = \"Dr. Smith.\"\nThe next claim follows.\n"
        );
        assert_typst_same(input, &out);
    }

    #[test]
    fn hash_line_is_not_joined_under_max_width() {
        let cfg = FormatConfig {
            format: Format::Typst,
            max_width: 40,
            ..Default::default()
        };
        let input = "Done. #set text(size: 12pt)\nThe next claim follows after the statement.\n";
        let out = format_text(input, &cfg).unwrap();
        let again = format_text(&out, &cfg).unwrap();
        assert_eq!(out, again, "{out}");
        assert!(oracle::matches(Format::Typst, input, &out), "{out}");
        assert!(
            out.contains("#set text(size: 12pt)\n"),
            "statement lost its newline:\n{out}"
        );
        assert!(!out.contains("12pt) The"), "{out}");
        assert_typst_same(input, &out);
    }

    #[test]
    fn hash_in_a_sentence_keeps_the_following_sentence() {
        let cfg = FormatConfig {
            format: Format::Typst,
            ..Default::default()
        }
        .without_safety_backstops();
        let input = "See #emph[Note]. Next claim. Another.\n";
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, input);
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
        assert_typst_same(input, &out);
        let odd = "#a*\"*. aA\".";
        let odd_out = format_text(odd, &cfg).unwrap();
        assert_eq!(odd_out, odd);
        assert!(oracle::matches(Format::Typst, odd, &odd_out), "{odd_out}");
    }

    fn assert_raw_on_code_line(input: &str, expected: &str, raw: &str) {
        let cfg = FormatConfig {
            format: Format::Typst,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert_eq!(out, expected, "{out}");
        assert!(out.contains(raw), "raw bytes changed:\n{out}");
        assert_eq!(format_text(&out, &cfg).unwrap(), out, "not idempotent");
        assert!(oracle::matches(Format::Typst, input, &out), "{out}");
        assert_typst_same(input, &out);
    }

    #[test]
    fn let_single_backtick_raw_stays_byte_identical() {
        let raw = "`Dr. Smith arrived.\nHe left early. He came back later.`";
        let input = concat!(
            "#let s = `Dr. Smith arrived.\n",
            "He left early. He came back later.`\n",
            "#s\n",
            "\n",
            "After the raw. Another sentence.\n",
        );
        let expected = concat!(
            "#let s = `Dr. Smith arrived.\n",
            "He left early. He came back later.`\n",
            "#s\n",
            "\n",
            "After the raw.\n",
            "Another sentence.\n",
        );
        assert_raw_on_code_line(input, expected, raw);
    }

    #[test]
    fn let_block_raw_stays_byte_identical() {
        let raw = "```\nDr. Smith arrived.\nHe left early. He came back later.\n```";
        let input = concat!(
            "#let s = ```\n",
            "Dr. Smith arrived.\n",
            "He left early. He came back later.\n",
            "```\n",
            "#s\n",
            "\n",
            "After the raw. Another sentence.\n",
        );
        let expected = concat!(
            "#let s = ```\n",
            "Dr. Smith arrived.\n",
            "He left early. He came back later.\n",
            "```\n",
            "#s\n",
            "\n",
            "After the raw.\n",
            "Another sentence.\n",
        );
        assert_raw_on_code_line(input, expected, raw);
    }

    #[test]
    fn emph_raw_stays_byte_identical() {
        let raw = "`Dr. Smith arrived.\nHe left early. He came back later.`";
        let input = concat!(
            "#emph[`Dr. Smith arrived.\n",
            "He left early. He came back later.`]\n",
            "\n",
            "After the call. Another sentence.\n",
        );
        let expected = concat!(
            "#emph[`Dr. Smith arrived.\n",
            "He left early. He came back later.`]\n",
            "\n",
            "After the call.\n",
            "Another sentence.\n",
        );
        assert_raw_on_code_line(input, expected, raw);
    }

    #[test]
    fn figure_caption_raw_stays_byte_identical() {
        let raw = "`Dr. Smith arrived.\n  He left early. He came back later.`";
        let input = concat!(
            "#figure(\n",
            "  rect[Diagram],\n",
            "  caption: [`Dr. Smith arrived.\n",
            "  He left early. He came back later.`],\n",
            ")\n",
            "\n",
            "After the figure. Another sentence.\n",
        );
        let expected = concat!(
            "#figure(\n",
            "  rect[Diagram],\n",
            "  caption: [`Dr. Smith arrived.\n",
            "  He left early. He came back later.`],\n",
            ")\n",
            "\n",
            "After the figure.\n",
            "Another sentence.\n",
        );
        assert_raw_on_code_line(input, expected, raw);
    }

    #[test]
    fn mid_line_let_raw_keeps_the_statement_newline() {
        let raw = "`Dr. Smith arrived.\nHe left early.`";
        let input = concat!(
            "Done. #let s = `Dr. Smith arrived.\n",
            "He left early.`\n",
            "The next claim follows. Again.\n",
        );
        let expected = concat!(
            "Done. #let s = `Dr. Smith arrived.\n",
            "He left early.`\n",
            "The next claim follows.\n",
            "Again.\n",
        );
        assert_raw_on_code_line(input, expected, raw);
    }

    #[test]
    fn mid_line_let_raw_with_tail_keeps_the_statement_newline() {
        let raw = "`Dr. Smith arrived.\nHe left early.`";
        let input = concat!(
            "Done. #let s = `Dr. Smith arrived.\n",
            "He left early.` + \" tail\"\n",
            "The next claim follows. Again.\n",
        );
        let expected = concat!(
            "Done. #let s = `Dr. Smith arrived.\n",
            "He left early.` + \" tail\"\n",
            "The next claim follows.\n",
            "Again.\n",
        );
        assert_raw_on_code_line(input, expected, raw);
    }

    /// Compile `input` and `output` with Typst 0.15.1 when that binary is on
    /// `PATH`. A missing compiler leaves the exact-output assertion in charge.
    fn assert_typst_same(input: &str, output: &str) {
        let Some(bin) = typst_0151() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let in_svg = compile_typst_svg(&bin, dir.path(), "in", input);
        let out_svg = compile_typst_svg(&bin, dir.path(), "out", output);
        assert_eq!(
            in_svg, out_svg,
            "Typst 0.15.1 SVG diverged\n--- input ---\n{input}\n--- output ---\n{output}"
        );
    }

    fn typst_0151() -> Option<std::path::PathBuf> {
        let path = std::env::var_os("TYPST_BIN")
            .map(std::path::PathBuf::from)
            .or_else(which_typst)?;
        let version = std::process::Command::new(&path)
            .arg("--version")
            .output()
            .ok()?;
        if !version.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&version.stdout);
        if text.starts_with("typst 0.15.1") {
            Some(path)
        } else {
            None
        }
    }

    fn which_typst() -> Option<std::path::PathBuf> {
        let path = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("typst");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn compile_typst_svg(
        bin: &std::path::Path,
        dir: &std::path::Path,
        name: &str,
        source: &str,
    ) -> Vec<u8> {
        let typ = dir.join(format!("{name}.typ"));
        let svg = dir.join(format!("{name}.svg"));
        std::fs::write(&typ, source).expect("write typst");
        let run = std::process::Command::new(bin)
            .arg("compile")
            .arg("--format")
            .arg("svg")
            .arg(&typ)
            .arg(&svg)
            .output()
            .expect("run typst");
        assert!(
            run.status.success(),
            "typst failed on {name}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        std::fs::read(&svg).expect("read svg")
    }

    /// A hung list used to scan from the start of the sentence at every
    /// newline, and 60_000 lines had to finish within a minute. Twice the
    /// lines may cost up to 2.7 times the bytes: that scan is four times
    /// the work. The short pair is first, so it fails before the long item.
    #[test]
    fn a_list_item_of_very_many_lines_ends_in_time() {
        let bytes = |lines: usize| {
            let input = format!("- a\n{}", "  etc.\n".repeat(lines));
            take_typst_bytes();
            let _out = format_typst(&input);
            take_typst_bytes()
        };
        let small = bytes(400);
        let large = bytes(800);
        assert!(small > 0, "the hung paragraph looked at nothing");
        assert!(
            large.saturating_mul(10) < small.saturating_mul(27),
            "small {small} large {large}"
        );

        let input = format!("- a\n{}", "  etc.\n".repeat(60_000));
        let mut long_bytes = 0u64;
        for backstops in [false, true] {
            let cfg = FormatConfig {
                format: Format::Typst,
                quiet: true,
                ..Default::default()
            };
            let cfg = if backstops {
                cfg
            } else {
                cfg.without_safety_backstops()
            };
            take_typst_bytes();
            let out = format_text(&input, &cfg).expect("format hung list");
            let used = take_typst_bytes();
            if long_bytes == 0 {
                long_bytes = used;
            }
            assert_eq!(out, input, "backstops {backstops}");
            let again = format_text(&out, &cfg).expect("format hung list again");
            assert_eq!(again, out, "second run, backstops {backstops}");
        }
        // 60_000 lines is 75 times the 800-line item. Three times that
        // growth still rejects a scan from the first line.
        assert!(
            long_bytes > 0 && long_bytes < large.saturating_mul(75 * 3),
            "800 lines {large} 60000 lines {long_bytes}"
        );
    }
}
