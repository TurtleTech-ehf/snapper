use regex::Regex;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

/// Matches segments ending with sentence punctuation followed by closing quotes/parens,
/// where the punctuation is not a true sentence boundary (e.g., `"wow!" and`, `(emphasis!) loudly`).
static QUOTED_PUNCT_END_RE: LazyLock<Regex> =
    LazyLock::new(|| literal(r##"[.!?]["')\]}”’»›]+\s*$"##));

use crate::abbreviations;
use crate::format::Format;
use crate::parser::span::strip_closer_escape;
use crate::pattern::literal;
use crate::sentence::{SentenceSplitter, keep_wide_spaces};

const ORG_ITALIC_PATTERN: &str = r"/[^/\s\n](?:[^/\n]*[^/\s\n])?/";
const ORG_UNDERLINE_PATTERN: &str = r"_[^_\s\n](?:[^_\n]*[^_\s\n])?_";
const ORG_STRIKE_PATTERN: &str = r"\+[^\+\s\n](?:[^\+\n]*[^\+\s\n])?\+";
// Unicode word boundaries exclude intraword underscores without consuming
// surrounding punctuation or whitespace. Keep whole delimiter runs so
// Markdown strong emphasis is protected along with single-underscore emphasis.
const MARKDOWN_UNDERSCORE_PATTERN: &str = r"\b_+[^_\s\n](?:[^_\n]*[^_\s\n])?_+\b";

/// Patterns for inline tokens that should not be split across sentences.
/// These get replaced with safe placeholders before sentence detection.
static INLINE_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| build_inline_token_regex(None));
static NON_ORG_INLINE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| build_inline_token_regex(Some(Format::Plaintext)));
static MARKDOWN_INLINE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| build_inline_token_regex(Some(Format::Markdown)));
static ASCIIDOC_INLINE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| build_inline_token_regex(Some(Format::AsciiDoc)));
static TYPST_INLINE_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    literal(
        [
            // Typst math, including display `$ x $` (spaces inside the dollars).
            r"\$[^$\n]+\$",
            // Strong and emphasis. A non-space must sit against each marker.
            r"\*[^*\s\n](?:[^*\n]*[^*\s\n])?\*",
            r"_[^_\s\n](?:[^_\n]*[^_\s\n])?_",
            // Labels `<intro>` and references `@fig.1`.
            r"<[A-Za-z_][-A-Za-z0-9_.:]*>",
            r"@[A-Za-z_][-A-Za-z0-9_.:]*",
            r#"https?://\S+[^.\s!?,;:)\]'""]"#,
        ]
        .join("|")
        .as_str(),
    )
});

fn build_inline_token_regex(format: Option<Format>) -> Regex {
    let mut patterns: Vec<&str> = vec![
        r"\[\[[^\]]*\]\]",           // Org links: [[url]] or [[url][desc]]
        r"\[\[[^\]]*\]\[[^\]]*\]\]", // Org links with desc
        // org-element 5.5 citation: [cite/style:prefix;@key p. 7;suffix]
        // Must be atomic so a page locator is not a sentence boundary.
        r"\[cite(?:/[-a-zA-Z0-9_/]*)?:[^\]]*\]",
        // org-element-footnote-reference-parser / org-footnote-re
        // inline arm: [fn::def] / [fn:LABEL:def]. First ] closes.
        // Standard [fn:LABEL] is not a token (GitHub #231).
        r"\[fn:(?:[-_\w]+)?:[^\]]*\]",
        // org-element-radio-target-parser / org-radio-target-regexp:
        // <<<contents>>> with no <, >, or newline. Must precede <<...>>
        // so the triple-angle form stays one token (GitHub #211).
        r"<<<[^<>\n]+>>>",
        // org-element-target-parser / org-target-regexp: <<contents>>
        r"<<[^<>\n]+>>",
        // org-element-macro-parser / org-macro.el:
        // {{{name}}} or {{{name(args)}}}. Name is
        // [a-zA-Z][-a-zA-Z0-9_]*; args are non-greedy and may
        // span lines. Two-brace {{...}} is not a macro (GitHub #212).
        r"\{\{\{[a-zA-Z][-a-zA-Z0-9_]*(?:\((?:.|\n)*?\))?\}\}\}",
        // org-element-timestamp-parser (org-ts-regexp / org-tsr-regexp).
        // Diary <%%(...)> first (unique prefix). Ranges before singles
        // so <ts>--<ts> stays one token. YYYY-MM-DD after [ or < so
        // radio/macro/fn/cite/autolink are not stolen (GitHub #248).
        r"<%%\([^>\n]+\)[^\n>]*>",
        r"[<\[][0-9]{4}-[0-9]{2}-[0-9]{2} ?[^\]>\r\n]*?[>\]]--[<\[][0-9]{4}-[0-9]{2}-[0-9]{2} ?[^\]>\r\n]*?[>\]]",
        r"<[0-9]{4}-[0-9]{2}-[0-9]{2} ?[^>\r\n]*?>",
        r"\[[0-9]{4}-[0-9]{2}-[0-9]{2} ?[^\]\r\n]*?\]",
        r"\[[^\]]+\]\([^)]+\)",  // Markdown links: [text](url)
        r"!\[[^\]]*\]\([^)]+\)", // Markdown images: ![alt](url)
        // CommonMark 0.31.2 §6.3 full / collapsed reference links.
        // The label must follow the text immediately. A bare `[text]`
        // with no interior sentence punctuation is not a token: that
        // would swallow `[fn:1]` and every other bracket group.
        // A shortcut whose label contains `.` `!` or `?` is one span.
        r"!\[[^\]]*\]\[[^\]]*\]", // Markdown reference images: ![alt][ref]
        r"\[[^\]]+\]\[[^\]]*\]",  // Markdown reference links: [text][ref]
        // Pandoc citation: `[@doe2020]` / `[see @doe2020, pp. 33]`.
        // `@` is the key, not an email glued to the previous word.
        // Org `[cite:…]` is already a token above.
        r"\[(?:[^\[\]\n]*[;\s])?-?@[A-Za-z][^\[\]\n]*\]",
        // Shortcut reference whose label holds a sentence boundary.
        // No look-around: the regex crate rejects it. `[fn:1]` has no
        // `.` `!` or `?`, and `[cite:…]` / `[fn::…]` match earlier.
        r"\[[^\[\]\n]*[.!?][^\[\]\n]*\]",
        r"\$\$[^$\n]+\$\$", // Display math: $$...$$
        // org-element-latex-fragment-parser: after `$` the next char
        // is not space/tab/newline/`,`/`.`/`;`; the char before the
        // closer is not space/tab/newline/`,`. A `.` may sit against
        // the closer (`$See this. Then that.$`, pandoc tex_math_dollars).
        // `$ x. Next $` is leftover prose. `$a. b$` and `$x = 3.14$`
        // stay fragments.
        r"\$[^\s,.;$\n](?:[^$\n]*[^\s,$\n])?\$",
        // org-element-latex-fragment-parser: \(...\) / \[...\] search
        // to the closer. `[^\\\n]` dropped interior `\alpha` / `\beta`.
        r"\\\([^\n]+?\\\)", // LaTeX inline math: \(...\)
        r"\\\[[^\n]+?\\\]", // Org / LaTeX display math fragment: \[...\]
        // org-element-latex-fragment-parser macro:
        // \\[a-zA-Z]+\*? then ([arg]|{arg})* (zero braces is a fragment).
        r"\\[a-zA-Z]+\*?(?:\[[^\]\[\n{}]*\]|\{[^{}\n]*\})+",
        // Org emphasis must be protected before sentence splits so a line
        // cannot begin with `*rest` (false headline) or leave markers open.
        // Org requires a non-space immediately after the opener and before
        // the closer; content may include spaces and sentence punctuation.
        // (Rust `regex` has no lookbehind; encode the border as char classes.)
        r"\*[^*\s\n](?:[^*\n]*[^*\s\n])?\*", // Org bold: *text*
        ORG_ITALIC_PATTERN,                  // Org italic: /text/
        ORG_UNDERLINE_PATTERN,               // Org underline: _text_
        ORG_STRIKE_PATTERN,                  // Org strike-through: +text+
        // Org `=verbatim=` / `~code~` and Markdown backtick spans are
        // paired below: a regex that forbids the delimiter inside the
        // span closes on the first inner copy and leaves the real closer
        // (and any period before it) unprotected.
        // Org angular links (ol.el org-link-angle-re / GitHub #335):
        // `<%s:\([^>\n]*\(?:\n[ \t]*[^> \t\n][^>\n]*\)*\)>` where %s
        // is org-link-types. Path may contain spaces; folded
        // continuation is the Emacs `\n[ \t]*[^> \t\n][^>\n]*` arm.
        // Type is lowercase so `Vec<T: Bound>` is not stolen.
        // Must precede the bare `file:` token. CommonMark autolinks
        // stay the no-space alternative below.
        r"<[a-z][a-z0-9+.\-]*:[^<>\n]*(?:\n[ \t]*[^<> \t\n][^<>\n]*)*>",
        r"<[A-Za-z][A-Za-z0-9+.\-]*:[^\s<>]*>", // Autolink: <http://...>
        r"<[^\s<>@]+@[^\s<>]+>",                // Autolink: <user@host>
        r#"https?://\S+[^.\s!?,;:)\]'""]"#,     // URLs (don't swallow trailing punctuation)
        r#"file:\S+[^.\s!?,;:)\]'""]"#, // Org file: links (don't swallow trailing punctuation)
        // org-element-export-snippet-parser. Backend is [-A-Za-z0-9]+
        // so html5 and hyphen names stay one token (GitHub #354).
        r"@@[-A-Za-z0-9]+:.*?@@",
    ];
    if format == Some(Format::AsciiDoc) {
        // Before the bare URL token, which would stop inside `[a. b]`.
        patterns.insert(
            0,
            r"(?:link|xref|mailto|image|video|audio|icon):[^\s\[\n]+\[[^\]\n]*\]",
        );
        patterns.insert(1, r"https?://[^\s\[\n]+\[[^\]\n]*\]");
    }
    literal(
        &patterns
            .into_iter()
            .filter_map(|pattern| match pattern {
                ORG_ITALIC_PATTERN | ORG_STRIKE_PATTERN
                    if format.is_some_and(|format| format != Format::Org) =>
                {
                    None
                }
                ORG_UNDERLINE_PATTERN if format == Some(Format::Markdown) => {
                    Some(MARKDOWN_UNDERSCORE_PATTERN)
                }
                _ => Some(pattern),
            })
            .collect::<Vec<_>>()
            .join("|"),
    )
}

fn inline_token_regex(format: Option<Format>) -> &'static Regex {
    match format {
        None | Some(Format::Org) => &INLINE_TOKEN_RE,
        Some(Format::Markdown) => &MARKDOWN_INLINE_TOKEN_RE,
        Some(Format::Typst) => &TYPST_INLINE_TOKEN_RE,
        Some(Format::AsciiDoc) => &ASCIIDOC_INLINE_TOKEN_RE,
        Some(_) => &NON_ORG_INLINE_TOKEN_RE,
    }
}

// Static patterns removed -- now compiled per-instance in UnicodeSentenceSplitter::for_lang().

/// Sentence splitter using Unicode UAX #29 with abbreviation-aware merging.
pub struct UnicodeSentenceSplitter {
    /// None preserves mixed-syntax behavior for existing direct splitter users.
    format: Option<Format>,
    /// Abbreviations from the user's settings.
    extra_abbreviations: Vec<String>,
    /// Compiled abbreviation pattern for the selected language.
    lang_abbrev_pattern: Regex,
    /// Compiled multi-abbreviation pattern for the selected language.
    lang_multi_pattern: Regex,
    /// Extra LaTeX command names tokenized like `\verb` before split.
    extra_verbatim_commands: Vec<String>,
    /// Whether a lowercase word after a terminator and a space opens a
    /// sentence. UAX #29 SB8 says no; a reader counting claims says yes.
    lowercase_starts: bool,
}

impl UnicodeSentenceSplitter {
    /// Create a splitter with only built-in English abbreviations.
    pub fn new() -> Self {
        Self::for_lang("en", &[])
    }

    /// Create a splitter with additional user-provided abbreviations.
    pub fn with_extra_abbreviations(extras: &[String]) -> Self {
        Self::for_lang("en", extras)
    }

    /// Create a splitter for a specific language, optionally with extra abbreviations.
    pub fn for_lang(lang: &str, extras: &[String]) -> Self {
        let abbrevs = abbreviations::abbreviations_for_lang(lang);
        let multi = abbreviations::multi_abbrevs_for_lang(lang);

        let mut alts: Vec<&str> = abbrevs.to_vec();
        alts.extend(
            abbreviations::JOURNAL_ABBREVIATIONS
                .iter()
                .filter(|j| !abbrevs.contains(j)),
        );
        let pattern = format!(r#"(?:^|[\s"'`(\[])(?:{})$"#, alts.join("|"));
        let lang_abbrev_pattern = literal(&pattern);

        let multi_alts: Vec<String> = multi.iter().map(|a| regex::escape(a)).collect();
        let multi_pattern = format!(r"(?:^|\s)(?:{})$", multi_alts.join("|"));
        let lang_multi_pattern = literal(&multi_pattern);

        Self {
            format: None,
            extra_abbreviations: extras.to_vec(),
            lang_abbrev_pattern,
            lang_multi_pattern,
            extra_verbatim_commands: Vec::new(),
            lowercase_starts: false,
        }
    }

    /// Open a sentence at a lowercase word after a terminator and a space
    /// (`It stopped. packsetd restarts.`), which UAX #29 SB8 keeps joined.
    /// A known abbreviation before the terminator (`e.g. the`) still joins.
    /// Off by default: a formatter reflowing prose keeps SB8.
    pub fn with_lowercase_starts(mut self, on: bool) -> Self {
        self.lowercase_starts = on;
        self
    }

    /// Extra LaTeX command names tokenized like `\verb` before split.
    pub fn with_verbatim_commands(mut self, cmds: Vec<String>) -> Self {
        self.extra_verbatim_commands = cmds;
        self
    }

    /// Select the document format for format-specific inline token protection.
    pub fn with_format(mut self, format: Format) -> Self {
        self.format = Some(format);
        self
    }

    pub(crate) fn protect_inline_tokens(&self, text: &str) -> (String, Vec<String>) {
        protect_inline_tokens_in_format(text, &self.extra_verbatim_commands, self.format)
    }

    /// Split after a markup closer when the next sentence is a capital, a
    /// code span, or (when lowercase starts are on) a lowercase word.
    pub(crate) fn split_markup_sentences(&self, segments: Vec<String>) -> Vec<String> {
        split_after_markup_sentence_end(
            segments,
            self.lowercase_starts,
            &self.lang_abbrev_pattern,
            &self.lang_multi_pattern,
            &self.extra_abbreviations,
            self.format,
        )
    }
}

impl Default for UnicodeSentenceSplitter {
    fn default() -> Self {
        Self::new()
    }
}

/// Protect links, emphasis, math, and other inline tokens so a base segmenter
/// (UAX or neural) cannot cut inside them. Shared by rules and neural paths.
pub fn protect_inline_tokens(text: &str) -> (String, Vec<String>) {
    protect_inline_tokens_with(text, &[])
}

/// Like [`protect_inline_tokens`], with extra LaTeX command names treated
/// like `\verb` (delimiter is the next character).
pub fn protect_inline_tokens_with(
    text: &str,
    extra_verbatim_commands: &[String],
) -> (String, Vec<String>) {
    protect_inline_tokens_in_format(text, extra_verbatim_commands, None)
}

fn protect_inline_tokens_in_format(
    text: &str,
    extra_verbatim_commands: &[String],
    format: Option<Format>,
) -> (String, Vec<String>) {
    let mut placeholders: Vec<String> = Vec::new();
    // A literal `\x00PHn\x00` in the source is that text. Seeding it keeps
    // a later token from taking the same index and writing over it.
    seed_literal_placeholders(text, &mut placeholders);
    let after_verb = protect_latex_verbatim(text, &mut placeholders, extra_verbatim_commands);
    // After `\verb|` / `\Verb|` so a configured delimiter is gone.
    // A leftover letter prefix is not a substitution_ref start-string
    // (Docutils; GitHub #233).
    let after_rst = protect_rst_substitution_refs(&after_verb, &mut placeholders);
    // org-element inline src / babel-call before paired `=`/`~` so a body
    // like `src_python{~x~}` stays one object, not an Org code span.
    // Footnote references run in the same walk so a nested `[[link]]`
    // closer does not end `[fn:: …]` early (GitHub #231).
    let after_org = protect_org_inline_src_and_call(&after_rst, &mut placeholders);
    let after_typst = if format == Some(Format::Typst) {
        protect_typst_inline(&after_org, &mut placeholders)
    } else {
        after_org
    };
    let after_spans = protect_paired_spans(&after_typst, &mut placeholders);
    let token_regex = inline_token_regex(format);
    let protected = mask_inline_tokens(&after_spans, token_regex, &mut placeholders);
    // CommonMark `\.` is not a sentence end. Mask it after the other
    // tokens so a URL or verb span that already swallowed the escape
    // stays one placeholder.
    let protected = protect_escaped_terminators(&protected, &mut placeholders);
    (protected, placeholders)
}

/// Replace inline-token matches with placeholders.
///
/// A `+...+` match whose closer has no Org post-border is left as
/// prose. The search then starts again at that closer, so a real
/// strike later on the line is still masked. The border is not part
/// of the match: consuming it would glue the next word on.
fn mask_inline_tokens<'a>(
    text: &'a str,
    token_regex: &Regex,
    placeholders: &mut Vec<String>,
) -> Cow<'a, str> {
    let mut out: Option<String> = None;
    let mut from = 0;
    while from < text.len() {
        let Some(m) = token_regex.find_at(text, from) else {
            note_split_bytes(text.len().saturating_sub(from));
            break;
        };
        note_split_bytes(m.end().saturating_sub(from));
        let (start, end) = (m.start(), m.end());
        if start < from {
            break;
        }
        if !inline_match_is_kept(text, start, end) {
            let closer = end - 1;
            let next = if closer > from { closer } else { end };
            if let Some(buf) = out.as_mut() {
                buf.push_str(&text[from..next]);
            }
            from = next;
            continue;
        }
        let token = m.as_str();
        // org-element leftover: `$…$` closer must be followed by
        // whitespace / punctuation / open-close paren / `"` `'` / EOL.
        // A letter is leftover prose.
        if token.starts_with('$')
            && !token.starts_with("$$")
            && !dollar_closer_post_context(text[end..].chars().next())
        {
            if let Some(buf) = out.as_mut() {
                buf.push_str(&text[from..end]);
            }
            from = end;
            continue;
        }
        let fresh = out.is_none();
        let buf = out.get_or_insert_with(|| {
            let mut owned = String::with_capacity(text.len());
            owned.push_str(&text[..start]);
            owned
        });
        if !fresh {
            buf.push_str(&text[from..start]);
        }
        let idx = placeholders.len();
        placeholders.push(token.to_string());
        buf.push_str(&format!("\x00PH{idx}\x00"));
        from = end;
    }
    match out {
        Some(mut owned) => {
            owned.push_str(&text[from..]);
            Cow::Owned(owned)
        }
        None => Cow::Borrowed(text),
    }
}

/// Org strike-through (`+text+`) needs a border after the closer.
///
/// The post component is whitespace or `-.,:!?;'")}\[`, or the end
/// of the text. `+it's "+` fails it: the second plus is followed by
/// a letter. A width wrap was joining a newline away and then
/// keeping that run as one word.
fn org_strike_closer_has_border(text: &str, end: usize) -> bool {
    match text[end..].chars().next() {
        None => true,
        Some(c) if c.is_whitespace() => true,
        Some('-' | '.' | ',' | ':' | '!' | '?' | ';' | '\'' | '"' | ')' | '}' | '\\' | '[') => true,
        Some(_) => false,
    }
}

/// A strike match is kept only when its closer has a post-border.
/// Every other inline match is kept.
fn inline_match_is_kept(text: &str, start: usize, end: usize) -> bool {
    let Some(token) = text.get(start..end) else {
        return false;
    };
    let bytes = token.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'+' && bytes[bytes.len() - 1] == b'+' {
        return org_strike_closer_has_border(text, end);
    }
    true
}

/// Hide a backslash-escaped `.` `!` or `?` from UAX and the later scans.
/// An odd run of backslashes escapes the punctuation (`1\.`, `\\\.`).
/// An even run leaves a real terminator (`\\.` is a backslash plus a period).
fn protect_escaped_terminators(text: &str, placeholders: &mut Vec<String>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let mut n = 0;
            while i + n < bytes.len() && bytes[i + n] == b'\\' {
                n += 1;
            }
            if n % 2 == 1
                && let Some(&punct) = bytes.get(i + n)
                && matches!(punct, b'.' | b'!' | b'?')
            {
                let pairs = n - 1;
                out.push_str(&text[i..i + pairs]);
                let start = i + pairs;
                let end = i + n + 1;
                push_placeholder(&mut out, placeholders, &text[start..end]);
                i = end;
                continue;
            }
            out.push_str(&text[i..i + n]);
            i += n;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn dollar_closer_post_context(next: Option<char>) -> bool {
    match next {
        None => true,
        Some(c) if c.is_whitespace() => true,
        // org-element `looking-at-p` of `\s.` / `\s(` / `\s)` / `\s"` / `'`.
        Some(
            '.' | '-' | ',' | ';' | ':' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '"'
            | '\'',
        ) => true,
        _ => false,
    }
}

/// `\verb|...|` / `\lstinline[...]!...!` / `\spverb|...|` /
/// `\mintinline{lang}|...|` / `\mint{lang}{...}` /
/// `\inputminted{lang}{file}` / `\Verb|...|` /
/// `\SaveVerb{name}|...|` / `\piton|...|` /
/// `\lstinputlisting[...]{file}` /
/// `\verbatiminput{file}` / `\VerbatimInput[...]{file}` /
/// `\PitonInputFile<...>[...]{file}` /
/// `\PitonInputFileT` / `\PitonInputFileF` / `\PitonInputFileTF` /
/// `\tcbinputlisting{keyvals}` /
/// `\inputpy[...]{file}` / `\inputpycon[...]{file}` /
/// `\inputpylab[...]{file}` / `\inputpylabcon[...]{file}` /
/// `\inputsympy[...]{file}` / `\inputsympycon[...]{file}` /
/// `\py[...]{body}` / `\pyc` / `\pys` / `\pyb` / `\pyv` /
/// `\pycon` and twins / `\sympy` / `\pylab` and twins /
/// `\inputpygments[...]{lang}{file}` / `\pygment{lang}{code}` /
/// `\inputpython{file}{first}{last}` /
/// `\inputpythonfile{file}[first][last]` /
/// `\CatchFileBetweenTags{macro}{file}{tag}` /
/// `\CatchFileBetweenDelims{macro}{file}{start}{end}` /
/// `\ExecuteMetaData[...]{tag}` /
/// `\CatchFileDef{macro}{file}{setup}` /
/// `\CatchFileEdef{macro}{file}{setup}` /
/// `\listinginput[interval]{start}{file}` /
/// `\verbatimtabinput[...]{file}` / `\verbatimtabinput*{file}` /
/// `\verbatimwrite{file}` / `\verbatimwrite*{file}` /
/// `\listingcont` /
/// `\sageinput[...]{file}` /
/// `\inputsc[...]{name}` / `\Scontents[...]{body}` /
/// `\Scontents*[...]{body}` / `\typestored[...]{seq}` /
/// `\getstored[...]{seq}` / `\mergesc[...]{seq}` /
/// `\meaningsc[...]{seq}` / `\foreachsc[...]{seq}` /
/// `\pythontexcustomc[...]{type}{code}` /
/// `\pyth{code}` / `\pyth|code|` /
/// `\UseVerb[...]{name}` / `\UseVerbatim{name}` /
/// `\LUseVerbatim{name}` / `\BUseVerbatim{name}` /
/// `\DefineShortVerb[...]{char}` / `\UndefineShortVerb{char}` /
/// `\EscVerb|code|` / `\EscVerb{code}` /
/// `\VerbatimInsertBuffer[...]` / `\VerbatimClearBuffer` /
/// `\InsertBuffer[...]` / `\IterateBuffer[...]{cmd}` so inner `.!?%` cannot
/// split or comment. `\piton{...}` stays on the generic `\cmd{arg}`
/// path (piton.sty brace syntax is not verbatim; GitHub #305).
fn protect_latex_verbatim(
    text: &str,
    placeholders: &mut Vec<String>,
    extra_verbatim_commands: &[String],
) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        if bytes[i] == b'\\'
            && let Some(end) = latex_verb_span_end_with(text, i, extra_verbatim_commands)
        {
            push_placeholder(&mut out, placeholders, &text[i..end]);
            i = end;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Byte end of a `\verb` / `\lstinline` / `\spverb` / `\mintinline` /
/// `\mint` / `\inputminted` / `\Verb` / `\SaveVerb` / `\piton` /
/// `\lstinputlisting` / `\verbatiminput` / `\VerbatimInput` /
/// `\BVerbatimInput` / `\LVerbatimInput` / `\PitonInputFile` /
/// `\PitonInputFileT` / `\PitonInputFileF` / `\PitonInputFileTF` /
/// `\tcbinputlisting` / `\inputpy` / `\inputpycon` /
/// `\inputpylab` / `\inputpylabcon` / `\inputsympy` /
/// `\inputsympycon` / `\py` / `\pyc` / `\pys` / `\pyb` / `\pyv` /
/// `\pycon` and twins / `\sympy` / `\pylab` and twins /
/// `\inputpygments` / `\pygment` / `\inputpython` /
/// `\inputpythonfile` / `\CatchFileBetweenTags` /
/// `\CatchFileBetweenDelims` / `\ExecuteMetaData` / `\CatchFileDef` /
/// `\CatchFileEdef` / `\listinginput` / `\verbatimtabinput` /
/// `\verbatimwrite` / `\listingcont` /
/// `\sageinput` / `\inputsc` / `\Scontents` / `\typestored` /
/// `\getstored` / `\mergesc` / `\meaningsc` / `\foreachsc` /
/// `\pythontexcustomc` / `\pyth` / `\UseVerb` / `\UseVerbatim` /
/// `\LUseVerbatim` / `\BUseVerbatim` / `\DefineShortVerb` /
/// `\UndefineShortVerb` / `\EscVerb` /
/// `\VerbatimInsertBuffer` / `\VerbatimClearBuffer` /
/// `\InsertBuffer` / `\IterateBuffer` / extra-name span
/// starting at `at`.
///
/// `\verb` / `\verb*` / `\spverb` / `\spverb*` / `\Verb` / `\Verb*`: the
/// delimiter is the next character after spaces TeX drops following the
/// control word (and after `*` for the star form). A letter there is
/// the delimiter (`\verb x...x`), not the space. Content runs to the
/// same character. url.sty `\url` / `\path` and hyperref `\nolinkurl`
/// use that non-brace delimiter; a `{` stays on the generic `\cmd{arg}`
/// path. Leftover walker
/// (GitHub #452) classifies `\verb` / `\verb*` / `\lstinline` /
/// `\mintinline` / `\mint` / `\SaveVerb` / `\spverb` / `\piton` as
/// Structure so following flush prose does not join. `\lstinline` /
/// `\lstinline*` may take optional `[...]` before a delimiter or a
/// `{...}` brace body. `\mintinline` / `\mint` (and stars) take optional
/// `[...]`, a required `{lang}`, then a delimiter or `{...}` body
/// (minted.sty / FVExtraReadVArg; GitHub #245). `\inputminted` /
/// `\inputminted*` (minted.sty leftover; GitHub #394) use the same
/// `{lang}` then brace-body walk as `\mintinline`. `\SaveVerb` /
/// `\SaveVerb*` take optional `[...]`, a required `{name}`, then the
/// same delimiter body as `\Verb` (fancyvrb FVExtraReadVArg; GitHub
/// #275). `\piton` (piton.sty; GitHub #305) is verb-like for a
/// non-brace delimiter (`\piton|...|`); a following `{` is not a
/// delimiter so `\piton{...}` stays on the generic `\cmd{arg}` path.
/// `\lstinputlisting` / `\lstinputlisting*` (listings.sty leftover;
/// GitHub #391) take optional `[...]` then a required `{filename}`;
/// no brace is not a span. `\verbatiminput` / `\verbatiminput*`
/// (tools/verbatim.sty leftover; GitHub #398) take a required
/// `{filename}`; no brace is not a span. fancyvrb `\VerbatimInput` /
/// `\BVerbatimInput` / `\LVerbatimInput` (and stars; `FV@Command`;
/// GitHub #399) use the same optional `[...]` then `{filename}` walk.
/// Matched before `\Verb` so `\VerbatimInput` is not rejected as
/// `\Verb` + leftover. `\tcbinputlisting` (tcolorbox leftover;
/// GitHub #400) takes one required `{keyval}` group; no optional
/// `[...]` and no brace is not a span. `\PitonInputFile` (piton.sty
/// leftover; `d < > O { } m`; GitHub #406) takes optional `<...>`,
/// optional `[...]`, then a required `{filename}`; no brace is not a
/// span. `\PitonInputFileT` / `\PitonInputFileF` (`d < > O { } m m`)
/// and `\PitonInputFileTF` (`d < > O { } m m m`; GitHub #439) take the
/// same optional args then extra required braces. `\inputpy` /
/// `\inputpycon` / `\inputpylab` / `\inputpylabcon` / `\inputsympy` /
/// `\inputsympycon` (pythontex.sty leftover; GitHub #419 / #433) take
/// optional `[...]` then a required `{filename}`; no brace is not a
/// span. Longer names first so `\inputpylab` is not `\inputpy` +
/// leftover. `\py` / `\pyc` / `\pys` / `\pyb` / `\pyv` / `\pycon`
/// and twins / `\sympy` / `\pylab` and twins (pythontex.sty leftover
/// inline; GitHub #441) plus `usefamily` leftovers `\ruby` / `\rb` /
/// `\julia` / `\jl` / `\matlab` / `\octave` / `\bash` / `\sage` /
/// `\rust` / `\rs` / `\R` / `\perl` / `\pl` / `\perlsix` / `\psix` /
/// `\javascript` / `\js` and twins (GitHub #445) take optional
/// `[...]` then a delimiter or `{body}` like `\lstinline`. Longer
/// names first so `\pycon` / `\pylab` / `\pyc` / `\rubyc` are not a
/// shorter name + leftover. An ASCII-letter next
/// token is not a delimiter, so `\py After.` is not a span.
/// `\inputpy` / `\inputpygments` / `\pygment` stay their own spans.
/// `\inputpygments` (pythontex.sty leftover; GitHub #439)
/// is its own span (same `{lang}` then `{file}` walk as
/// `\inputminted`), not `inputpy` + leftover. `\pygment` takes
/// `{lang}` then a delimiter or `{code}` body. `\inputpython` /
/// `\inputpythonfile` (pythonhighlight.sty leftover file-input;
/// GitHub #443) take three required braces or xparse `moo`
/// (`{file}` then optional `[first][last]`). No brace is not a
/// span. There is no `*` form. `\lstinputlisting` / `\inputpy`
/// stay their own leftovers. `\CatchFileBetweenTags`
/// takes three required braces; `\CatchFileBetweenDelims` takes four
/// then optional `[setup]`; `\ExecuteMetaData` takes optional `[file]`
/// then `{tag}`. `\CatchFileDef` / `\CatchFileEdef` (catchfile.sty
/// leftover; GitHub #462) take three required braces
/// `{macro}{file}{setup}`. Longer names first so this is not
/// CatchFile + leftover. No `*` form. `\CatchFileBetweenTags` /
/// `\CatchFileBetweenDelims` / `\ExecuteMetaData` stay their own
/// leftovers. `\listinginput` (moreverb
/// leftover; GitHub #424) takes optional `[interval]` then required
/// `{start-line}` and `{filename}`; no second brace is not a span.
/// There is no `*` form. `\verbatimtabinput` / `\verbatimtabinput*`
/// (moreverb leftover; GitHub #465) take optional `[tabwidth]` then a
/// required `{filename}`; no brace is not a span. Matched before
/// `\verbatiminput` so this is not rejected as leftover. `\verbatimwrite` /
/// `\verbatimwrite*` (moreverb leftover; GitHub #471) take a required
/// `{filename}`; no brace is not a span. Starred twin is the same walk.
/// `\verbatimtabinput` / `\listinginput` / `\verbatiminput` stay their
/// own leftovers. `\listingcont` (moreverb leftover; GitHub #476)
/// takes no args; the span is the name only so following flush prose
/// is not a delimiter. No `*` form. `\listinginput` stays its own
/// leftover. `\sageinput` (sagetex leftover; GitHub #428)
/// takes optional `[...]` then a required `{filename}`; no brace is
/// not a span. Alphabetic leftover rejects a longer name. `\sage` is
/// a different, shorter name and is not this span. `\sageplot` /
/// `\sagestr` (sagetex leftover inline; GitHub #446) take optional
/// `[ltx opts][fmt]` then required `{graphics}`, or required `{code}`.
/// Longer names first so they are not `\sage` + leftover. No brace is
/// not a span. There is no `*` form. `\sage` stays the pythontex
/// usefamily leftover (GitHub #445). `\pythontexcustomc`
/// (pythontex.sty leftover; GitHub #449) takes optional `[begin|end]`,
/// required `{type}`, then a delimiter or `{code}` body (`omv` /
/// `\pytx@Inline[none]`). Longer name first so it is not `\py` +
/// leftover. No brace is not a span. There is no `*` form
/// (`newrobustcmd`). `\py` / `\inputpy` stay their own leftovers.
/// `\setpythontexcustomcode` is preamble-only. `\pyth`
/// (pythonhighlight.sty leftover; GitHub #450) takes a delimiter or
/// `{code}` body like `\lstinline`. Longer name first so it is not
/// `\py` + leftover. An ASCII-letter next token is not a delimiter,
/// so `\pyth After.` is not a span. There is no `*` form
/// (`\newcommand*`). `\inputpython` / `\inputpythonfile` / `\py` stay
/// their own leftovers. `\inputsc`
/// (scontents leftover sequence replay; GitHub #437) takes optional
/// `[...]` then a required `{name}`; no brace is not a span. There
/// is no `*` form. `\input` / `\inputpy` are not this name.
/// `\Scontents` / `\Scontents*` (scontents leftover; GitHub #451)
/// take optional `[...]` then a standard or verbatim arg (`!s !O{}`).
/// `\typestored` / `\getstored` / `\mergesc` / `\meaningsc` /
/// `\foreachsc` take optional `[...]` then a required `{seq}` (`o m`
/// / `O{-1} m`). Longer names first. No brace is not a span. Only
/// `\Scontents` has a `*` form. `\inputsc` stays its own leftover.
/// `\newenvsc` is a constructor, not this leftover. fancyvrb leftover
/// replay / leftover `\Verb` / fvextra leftover `\EscVerb` (GitHub
/// #457): `\UseVerb` / `\UseVerb*` take optional `[...]` then required
/// `{name}`; `\UseVerbatim` / `\LUseVerbatim` / `\BUseVerbatim` take
/// optional `[...]` then `{name}`; leftover `\Verb` is the same
/// delimiter class as kernel `\verb`; `\EscVerb` takes a delimiter or
/// `{code}`. Longer names first so `\UseVerbatim` is not `\UseVerb` +
/// leftover. No brace is not a span for the UseVerb family. An
/// ASCII-letter next token is not an `\EscVerb` delimiter, so
/// `\EscVerb After.` is not a span. fancyvrb leftover
/// `\DefineShortVerb` / `\UndefineShortVerb` (GitHub #473):
/// `\DefineShortVerb` takes optional `[...]` then required `{char}`;
/// `\UndefineShortVerb` takes required `{char}`. No brace is not a
/// span. No `*` form (`\FV@Command`). `\UseVerb` / `\Verb` stay their
/// own leftovers. fvextra leftover buffer cmds
/// (GitHub #468): `\VerbatimInsertBuffer` / `\InsertBuffer` take
/// optional `[...]`; `\VerbatimClearBuffer` takes no args;
/// `\IterateBuffer` takes optional `[...]` then required `{cmd}`.
/// No brace is not a span for `\IterateBuffer`. No `*` form.
/// Extra names are tokenized like
/// `\verb`. With no closer, the span runs
/// to end of line so an inner `%` is not a comment.
pub(crate) fn latex_verb_span_end_with(
    text: &str,
    at: usize,
    extra_verbatim_commands: &[String],
) -> Option<usize> {
    let rest = text.get(at..)?;
    if !rest.starts_with('\\') {
        return None;
    }
    let after_bs = at + 1;
    let tail = text.get(after_bs..)?;
    // `mintinline` / `inputminted` before `mint` so those names are not
    // `\mint` + leftover. `inputminted` is the same `{lang}` + body
    // walk as mintinline (minted.sty leftover; GitHub #394).
    let (mut i, kind) = if let Some(stripped) = tail.strip_prefix("mintinline") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "mintinline".len(), VerbKind::Mint)
    } else if let Some(stripped) = tail.strip_prefix("inputminted") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "inputminted".len(), VerbKind::Mint)
    } else if let Some(stripped) = tail.strip_prefix("inputpygments") {
        // pythontex.sty leftover (GitHub #439). Same `{lang}` + file
        // walk as inputminted. Matched before inputpy so this name
        // is not rejected as inputpy + leftover.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "inputpygments".len(), VerbKind::Mint)
    } else if let Some(stripped) = tail.strip_prefix("pygment") {
        // pythontex.sty leftover (GitHub #439). `{lang}` then body
        // like mint. Alphabetic leftover rejects pygments.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "pygment".len(), VerbKind::Mint)
    } else if let Some(stripped) = tail.strip_prefix("inputpythonfile") {
        // pythonhighlight.sty leftover (GitHub #443). xparse `moo`:
        // required `{file}`, optional `[first][last]`. Longer name
        // before `inputpython`. No `*` form.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (
            after_bs + "inputpythonfile".len(),
            VerbKind::Inputpythonfile,
        )
    } else if let Some(stripped) = tail.strip_prefix("inputpython") {
        // pythonhighlight.sty leftover (GitHub #443). Three required
        // braces `{file}{first}{last}`. No `*` form. Matched before
        // inputpy so this name is not leftover.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "inputpython".len(), VerbKind::Inputpython)
    } else if let Some(name) = inputpy_cs_name(tail) {
        // pythontex.sty leftover file-input (GitHub #419 / #433).
        // Longer names first. Same optional `[...]` then `{file}`
        // walk as `\lstinputlisting`.
        (after_bs + name.len(), VerbKind::Lstinputlisting)
    } else if let Some(name) = sagetex_inline_cs_name(tail) {
        // sagetex leftover inline (GitHub #446). Longer names first so
        // `\sageplot` / `\sagestr` are not `\sage` + leftover. Optional
        // `[ltx opts][fmt]` then required `{graphics}` / `{code}`.
        (after_bs + name.len(), VerbKind::SagetexInline)
    } else if let Some(name) = pythontexcustomc_cs_name(tail) {
        // pythontex.sty leftover (GitHub #449). Longer name first so
        // `\pythontexcustomc` is not `\py` + leftover. Optional
        // `[begin|end]`, required `{type}`, then delimiter or `{code}`.
        (after_bs + name.len(), VerbKind::Pythontexcustomc)
    } else if let Some(name) = pyth_cs_name(tail) {
        // pythonhighlight.sty leftover (GitHub #450). Longer name first
        // so `\pyth` is not `\py` + leftover. Delimiter or `{code}`
        // body like `\lstinline`. No `*` form.
        (after_bs + name.len(), VerbKind::Pyth)
    } else if let Some(name) = pytx_inline_cs_name(tail) {
        // pythontex.sty leftover default-family and usefamily inline
        // (GitHub #441 / #445). Longer names first so `\pycon` /
        // `\pylab` / `\pyc` / `\rubyc` are not a shorter name + leftover.
        // Optional `[...]` then delimiter or `{body}`.
        (after_bs + name.len(), VerbKind::PytxInline)
    } else if let Some(stripped) = tail.strip_prefix("listinginput") {
        // moreverb leftover file-input (GitHub #424). No `*` form;
        // alphabetic tail rejects a longer name.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "listinginput".len(), VerbKind::Listinginput)
    } else if let Some(stripped) = tail.strip_prefix("listingcont") {
        // moreverb leftover (GitHub #476). No args. No `*` form;
        // alphabetic tail rejects a longer name. `\listinginput`
        // stays its own leftover.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "listingcont".len(), VerbKind::Listingcont)
    } else if let Some(stripped) = tail.strip_prefix("sageinput") {
        // sagetex leftover file-input (GitHub #428). No `*` form;
        // alphabetic tail rejects `\sageinputfoo`. `\sage` /
        // `\sageplot` / `\sagestr` do not match this name.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "sageinput".len(), VerbKind::Tcbinputlisting)
    } else if let Some(stripped) = tail.strip_prefix("inputsc") {
        // scontents leftover sequence replay (GitHub #437). No `*`
        // form; alphabetic tail rejects a longer name. `\input` /
        // `\inputpy` do not match this name.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "inputsc".len(), VerbKind::Lstinputlisting)
    } else if let Some(name) = scontents_leftover_cs_name(tail) {
        // scontents leftover cmds (GitHub #451). Longer names first.
        // `\Scontents` / `\Scontents*` take optional `[...]` then a
        // standard or verbatim arg. `\typestored` / `\getstored` /
        // `\mergesc` / `\meaningsc` / `\foreachsc` take optional
        // `[...]` then required `{seq}`. `\inputsc` stays its own
        // leftover. `\newenvsc` is a constructor, not this leftover.
        let kind = if name == "Scontents" {
            VerbKind::Scontents
        } else {
            VerbKind::Lstinputlisting
        };
        (after_bs + name.len(), kind)
    } else if let Some(stripped) = tail.strip_prefix("CatchFileBetweenDelims") {
        // catchfilebetweentags.sty leftover (GitHub #439). Four
        // required braces, optional trailing `[setup]`. No `*` form.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (
            after_bs + "CatchFileBetweenDelims".len(),
            VerbKind::CatchFileBetweenDelims,
        )
    } else if let Some(stripped) = tail.strip_prefix("CatchFileBetweenTags") {
        // catchfilebetweentags.sty leftover (GitHub #439). Three
        // required braces, optional trailing `[setup]`. Star form
        // is the same walk.
        let star = usize::from(stripped.starts_with('*'));
        let after_star = &stripped[star..];
        if after_star.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (
            after_bs + "CatchFileBetweenTags".len() + star,
            VerbKind::CatchFileBetweenTags,
        )
    } else if let Some(stripped) = tail.strip_prefix("ExecuteMetaData") {
        // catchfilebetweentags.sty leftover (GitHub #439). Optional
        // `[file]` then required `{tag}`. Star form is the same walk.
        let star = usize::from(stripped.starts_with('*'));
        let after_star = &stripped[star..];
        if after_star.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (
            after_bs + "ExecuteMetaData".len() + star,
            VerbKind::Lstinputlisting,
        )
    } else if let Some(name) = catchfile_leftover_cs_name(tail) {
        // catchfile.sty leftover (GitHub #462). Three required braces
        // `{macro}{file}{setup}`. Longer names first so this is not
        // CatchFile + leftover. No `*` form. `\CatchFileBetweenTags`
        // / `\CatchFileBetweenDelims` / `\ExecuteMetaData` stay their
        // own leftovers.
        (after_bs + name.len(), VerbKind::CatchFileDef)
    } else if let Some(stripped) = tail.strip_prefix("lstinputlisting") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (
            after_bs + "lstinputlisting".len(),
            VerbKind::Lstinputlisting,
        )
    } else if let Some(stripped) = tail.strip_prefix("verbatimtabinput") {
        // moreverb leftover file-input (GitHub #465). Optional
        // `[tabwidth]`, required `{filename}`. Star form allowed.
        // Matched before `verbatiminput` so this is not rejected as
        // leftover. Alphabetic leftover rejects a longer name.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (
            after_bs + "verbatimtabinput".len(),
            VerbKind::Lstinputlisting,
        )
    } else if let Some(stripped) = tail.strip_prefix("verbatimwrite") {
        // moreverb leftover (GitHub #471). Before `verb` so this is not
        // `\verb` + leftover. Required `{file}`. Starred twin is the
        // same walk. `\verbatimtabinput` / `\listinginput` /
        // `\verbatiminput` stay their own leftovers.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "verbatimwrite".len(), VerbKind::Lstinputlisting)
    } else if let Some(stripped) = tail.strip_prefix("verbinput") {
        // sverb leftover file-input. Before `verb` so this is not
        // `\verb` + leftover. Required `{file}`. No `*` form.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "verbinput".len(), VerbKind::Tcbinputlisting)
    } else if let Some(stripped) = tail.strip_prefix("verbwrite") {
        // sverb leftover write cmd. Before `verb` so this is not
        // `\verb` + leftover. Required `{file}` like `\verbatimwrite`.
        // The `verbwrite` / `verbwrite*` envs stay Code.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "verbwrite".len(), VerbKind::Lstinputlisting)
    } else if let Some(stripped) = tail.strip_prefix("verbatiminput") {
        // Before `verb` so `\verbatiminput` is not `\verb` + leftover.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "verbatiminput".len(), VerbKind::Verbatiminput)
    } else if let Some(stripped) = tail.strip_prefix("tcbinputlisting") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (
            after_bs + "tcbinputlisting".len(),
            VerbKind::Tcbinputlisting,
        )
    } else if let Some(stripped) = tail.strip_prefix("tcboxverb") {
        // tcolorbox leftover `\tcboxverb`: optional `[...]` then a
        // v-type delimiter or `{body}` like `\lstinline`.
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        (after_bs + "tcboxverb".len(), VerbKind::EscVerb)
    } else if let Some(name) = listings_leftover_cs_name(tail) {
        // listings leftover `\lstset` / `\lstdefinestyle` /
        // `\lstnewenvironment` / `\lstMakeShortInline` /
        // `\lstDeleteShortInline`. Longer names first.
        // `\lstinputlisting` / `\lstinline` stay their own leftovers.
        let kind = match name {
            "lstnewenvironment" => VerbKind::LstNewenvironment,
            "lstdefinestyle" | "lstdefinelanguage" | "lstdefineformat" | "lstalias" => {
                VerbKind::Listinginput
            }
            "lstset" | "lstloadlanguages" | "lstloadaspects" => VerbKind::Tcbinputlisting,
            "lstlistoflistings" => VerbKind::Listingcont,
            _ => VerbKind::LstMakeShortInline,
        };
        (after_bs + name.len(), kind)
    } else if let Some(name) = leftover_keyval_cs_name(tail) {
        // minted / fancyvrb / fvextra / pythontex / pyluatex / piton /
        // tcolorbox leftover keyval and replay cmds. Longer names first.
        // `\inputminted` / `\mint` / `\piton` / `\py` / `\tcbinputlisting`
        // stay their own leftovers.
        let kind = leftover_keyval_kind(name);
        let star = usize::from(
            name == "tcbline" && tail.get(name.len()..).is_some_and(|s| s.starts_with('*')),
        );
        (after_bs + name.len() + star, kind)
    } else if let Some((name, kind)) = pitoninputfile_cs_name(tail) {
        // Longer leftover name, case-distinct from `\piton` (GitHub
        // #406). T / F / TF siblings (GitHub #439) before the base
        // name so they are not alphabetic leftover.
        (after_bs + name.len(), kind)
    } else if let Some(stripped) = tail.strip_prefix("lstinline") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "lstinline".len(), VerbKind::Lstinline)
    } else if let Some(stripped) = tail.strip_prefix("spverb") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "spverb".len(), VerbKind::Delim)
    } else if let Some(stripped) = tail.strip_prefix("piton") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "piton".len(), VerbKind::Piton)
    } else if let Some(stripped) = tail.strip_prefix("mint") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "mint".len(), VerbKind::Mint)
    } else if let Some(name) = fvextra_buffer_leftover_cs_name(tail) {
        // fvextra leftover buffer cmds (GitHub #468). Longer names
        // first so `\VerbatimInsertBuffer` is not `\Verb` + leftover.
        // `\IterateBuffer` requires `{cmd}`; the others take optional
        // `[...]` only. No `*` form. `\UseVerb` / `\VerbatimInput`
        // stay their own leftovers.
        let kind = if name == "IterateBuffer" {
            VerbKind::FvextraIterateBuffer
        } else {
            VerbKind::FvextraBuffer
        };
        (after_bs + name.len(), kind)
    } else if let Some(name) = verbatiminput_cs_name(tail) {
        // Before `Verb`: `\VerbatimInput` is not `\Verb` + leftover.
        (after_bs + name.len(), VerbKind::Lstinputlisting)
    } else if let Some(name) = fancyvrb_shortverb_leftover_cs_name(tail) {
        // fancyvrb leftover `\DefineShortVerb` / `\UndefineShortVerb`
        // (GitHub #473). Optional `[...]` then required `{char}` for
        // `\DefineShortVerb`; required `{char}` for `\UndefineShortVerb`.
        // No `*` form. `\UseVerb` / `\Verb` stay their own leftovers.
        (after_bs + name.len(), VerbKind::Lstinputlisting)
    } else if let Some(name) = fancyvrb_leftover_cs_name(tail) {
        // fancyvrb leftover replay / leftover `\Verb` / fvextra
        // leftover `\EscVerb` (GitHub #457). Longer names first so
        // `\UseVerbatim` is not `\UseVerb` + leftover. `\Verb` stays
        // Delim. `\EscVerb` is delimiter or `{code}`. UseVerb family
        // is optional `[...]` then `{name}`.
        let kind = match name {
            "EscVerb" => VerbKind::EscVerb,
            "Verb" => VerbKind::Delim,
            _ => VerbKind::Lstinputlisting,
        };
        (after_bs + name.len(), kind)
    } else if let Some(stripped) = tail.strip_prefix("SaveVerb") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "SaveVerb".len(), VerbKind::SaveVerb)
    } else if let Some(name) = url_delim_cs_name(tail) {
        // url.sty `\url` / `\path` and hyperref `\nolinkurl`. Longer
        // name first is unnecessary (`url` is not a prefix of
        // `nolinkurl`). Alphabetic leftover rejects a longer name.
        // A `{` body stays on the generic `\cmd{arg}` path.
        (after_bs + name.len(), VerbKind::UrlDelim)
    } else if let Some(stripped) = tail.strip_prefix("verb") {
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        (after_bs + "verb".len(), VerbKind::Delim)
    } else {
        let name = match_extra_verb_command(tail, extra_verbatim_commands)?;
        (after_bs + name.len(), VerbKind::Delim)
    };

    // `\url` / `\path` / `\nolinkurl` have no star form. A following
    // `*` is not this span, so the generic command path can still see
    // `\url*{...}`.
    if kind == VerbKind::UrlDelim {
        if text.get(i..).is_some_and(|s| s.starts_with('*')) {
            return None;
        }
    } else if text.get(i..)?.starts_with('*') {
        i += 1;
    }

    // piton.sty brace syntax is not verbatim; leave `\piton{...}` to
    // the generic `\cmd{arg}` token. `{` is also not a legal piton
    // verb delimiter.
    if kind == VerbKind::Piton {
        let next = text.get(i..).and_then(|s| s.chars().next())?;
        if next == '{' {
            return None;
        }
    }

    // moreverb leftover `\listingcont` (GitHub #476). No args. Span is
    // the name only. Do not swallow following flush prose as Delim.
    if kind == VerbKind::Listingcont {
        return Some(i);
    }

    // fvextra leftover buffer cmds (GitHub #468). Optional `[...]`
    // for VerbatimInsertBuffer / InsertBuffer / IterateBuffer.
    // `\VerbatimClearBuffer` takes no args. `\IterateBuffer` then
    // requires `{cmd}`; no brace is not a span. The others end after
    // the optional.
    if matches!(
        kind,
        VerbKind::FvextraBuffer | VerbKind::FvextraIterateBuffer
    ) {
        let after_name = i;
        i = skip_ascii_ws(text, i);
        if text.get(i..).is_some_and(|s| s.starts_with('[')) {
            match skip_bracket_group(text, i) {
                Some(end) => i = skip_ascii_ws(text, end),
                None => return Some(line_end(text, i)),
            }
        } else if kind == VerbKind::FvextraBuffer {
            // No optional: span is the name only. Do not swallow
            // following flush prose as if it were a delimiter.
            return Some(after_name);
        }
        if kind == VerbKind::FvextraIterateBuffer {
            return skip_required_brace_groups(text, i, 1);
        }
        return Some(i);
    }

    // listings leftover `\lstnewenvironment{name}[n][default]{beg}{end}`.
    // Required name brace first. Begin/end groups nest so
    // `{\lstset{...}}` is one group. Missing a required brace is not
    // a span.
    if kind == VerbKind::LstNewenvironment {
        let after_name = skip_required_brace_groups(text, i, 1)?;
        i = skip_ascii_ws(text, after_name);
        for _ in 0..2 {
            if text.get(i..).is_some_and(|s| s.starts_with('[')) {
                match skip_bracket_group(text, i) {
                    Some(end) => i = skip_ascii_ws(text, end),
                    None => return Some(line_end(text, i)),
                }
            } else {
                break;
            }
        }
        for _ in 0..2 {
            let end = skip_nested_brace_group(text, i)?;
            i = skip_ascii_ws(text, end);
        }
        return Some(i);
    }

    if matches!(
        kind,
        VerbKind::Lstinline
            | VerbKind::Lstinputlisting
            | VerbKind::Mint
            | VerbKind::SaveVerb
            | VerbKind::PytxInline
            | VerbKind::Pythontexcustomc
            | VerbKind::Scontents
            | VerbKind::EscVerb
            | VerbKind::LstMakeShortInline
    ) {
        i = skip_ascii_ws(text, i);
        if text.get(i..).is_some_and(|s| s.starts_with('[')) {
            match skip_bracket_group(text, i) {
                Some(end) => i = skip_ascii_ws(text, end),
                None => return Some(line_end(text, i)),
            }
        }
    }

    // listings leftover `\lstMakeShortInline[opt]CHAR` /
    // `\lstDeleteShortInlineCHAR`. Optional already skipped. One
    // non-letter short-inline character. An ASCII-letter next token
    // is leftover prose, not a delimiter.
    if kind == VerbKind::LstMakeShortInline {
        let delim = text.get(i..).and_then(|s| s.chars().next())?;
        if delim == '\n' || delim.is_ascii_alphabetic() {
            return None;
        }
        return Some(i + delim.len_utf8());
    }

    // listings.sty `\lstinputlisting[opts]{file}` and fancyvrb
    // `\VerbatimInput[opts]{file}` (B/L twins) are brace-only.
    if matches!(kind, VerbKind::Lstinputlisting | VerbKind::Verbatiminput) {
        if kind == VerbKind::Verbatiminput {
            i = skip_ascii_ws(text, i);
        }
        if !text.get(i..).is_some_and(|s| s.starts_with('{')) {
            return None;
        }
        i += 1;
        return Some(find_unescaped_brace_close(text, i).unwrap_or_else(|| line_end(text, i)));
    }

    // tcolorbox `\tcbinputlisting{keyvals}` and sagetex
    // `\sageinput{file}` (GitHub #428) are one required brace group.
    // Nested braces so `\fvset{fontsize=\small}`-class keyvals with
    // `{...}` stay one span.
    if kind == VerbKind::Tcbinputlisting {
        return skip_nested_brace_group(text, i);
    }

    // moreverb `\listinginput[interval]{start-line}{filename}` (GitHub
    // #424). Optional interval, then two required brace groups. No
    // second brace is not a span. There is no `*` form. Nested braces
    // so `\lstdefinelanguage{lang}{morekeywords={foo}}` stays one span.
    if kind == VerbKind::Listinginput {
        i = skip_ascii_ws(text, i);
        if text.get(i..).is_some_and(|s| s.starts_with('[')) {
            match skip_bracket_group(text, i) {
                Some(end) => i = skip_ascii_ws(text, end),
                None => return Some(line_end(text, i)),
            }
        }
        for n in 0..2 {
            let end = skip_nested_brace_group(text, i)?;
            // Skip space between groups, not after the last
            // brace, so mid-line leftover does not swallow
            // the following prose space.
            i = if n + 1 < 2 {
                skip_ascii_ws(text, end)
            } else {
                end
            };
        }
        return Some(i);
    }

    // piton.sty `\PitonInputFile<spec>[opts]{file}` (`d < > O { } m`;
    // GitHub #406). Optional angle then optional brackets, then a
    // required brace file arg. T / F take one extra brace; TF takes
    // two (GitHub #439). No brace is not a span.
    if matches!(
        kind,
        VerbKind::PitonInputFile | VerbKind::PitonInputFileT | VerbKind::PitonInputFileTF
    ) {
        i = skip_ascii_ws(text, i);
        if text.get(i..).is_some_and(|s| s.starts_with('<')) {
            match skip_angle_group(text, i) {
                Some(end) => i = skip_ascii_ws(text, end),
                None => return Some(line_end(text, i)),
            }
        }
        if text.get(i..).is_some_and(|s| s.starts_with('[')) {
            match skip_bracket_group(text, i) {
                Some(end) => i = skip_ascii_ws(text, end),
                None => return Some(line_end(text, i)),
            }
        }
        let extra = match kind {
            VerbKind::PitonInputFileTF => 2,
            VerbKind::PitonInputFileT => 1,
            _ => 0,
        };
        return skip_required_brace_groups(text, i, 1 + extra);
    }

    // pythontex.sty leftover `\pythontexcustomc` (GitHub #449). Optional
    // `[begin|end]` already skipped. Required `{type}`, then delimiter
    // or `{code}` (`omv` / `\pytx@Inline[none]`). No type brace is not
    // a span. There is no `*` form.
    if kind == VerbKind::Pythontexcustomc {
        let end = skip_required_brace_groups(text, i, 1)?;
        i = skip_ascii_ws(text, end);
    }

    // pythonhighlight.sty leftover `\pyth` (GitHub #450). Delimiter or
    // `{code}` like `\lstinline`. No optional `[...]`. No `*` form.
    if kind == VerbKind::Pyth {
        i = skip_ascii_ws(text, i);
    }

    // scontents leftover `\Scontents` / `\Scontents*` (GitHub #451).
    // Optional `[...]` already skipped. Standard or verbatim arg:
    // delimiter or `{body}`. An ASCII-letter next token is not a
    // delimiter, so `\Scontents After.` is not a span.
    if kind == VerbKind::Scontents {
        i = skip_ascii_ws(text, i);
    }

    // sagetex leftover inline (GitHub #446). `\sageplot` takes optional
    // `[ltx opts][fmt]` then required `{graphics}`. `\sagestr` takes
    // required `{code}`. No brace is not a span. There is no `*` form.
    if kind == VerbKind::SagetexInline {
        i = skip_ascii_ws(text, i);
        for _ in 0..2 {
            if text.get(i..).is_some_and(|s| s.starts_with('[')) {
                match skip_bracket_group(text, i) {
                    Some(end) => i = skip_ascii_ws(text, end),
                    None => return Some(line_end(text, i)),
                }
            } else {
                break;
            }
        }
        return skip_required_brace_groups(text, i, 1);
    }

    // catchfilebetweentags.sty leftover (GitHub #439). Tags is three
    // required braces; Delims is four. Optional trailing `[setup]`.
    // A missing required brace is not a span.
    if matches!(
        kind,
        VerbKind::CatchFileBetweenTags | VerbKind::CatchFileBetweenDelims
    ) {
        let n = match kind {
            VerbKind::CatchFileBetweenDelims => 4,
            _ => 3,
        };
        // Nested braces so leftover `{O{}}` specs stay in the span.
        for k in 0..n {
            let end = skip_nested_brace_group(text, i)?;
            i = if k + 1 < n {
                skip_ascii_ws(text, end)
            } else {
                end
            };
        }
        let mut end = i;
        i = skip_ascii_ws(text, end);
        // leftover tcbmaketheorem / externalize take 5–6 brace groups.
        for _ in 0..2 {
            if !text.get(i..).is_some_and(|s| s.starts_with('{')) {
                break;
            }
            match skip_nested_brace_group(text, i) {
                Some(close) => {
                    end = close;
                    i = skip_ascii_ws(text, close);
                }
                None => break,
            }
        }
        if text.get(i..).is_some_and(|s| s.starts_with('[')) {
            return match skip_bracket_group(text, i) {
                Some(close) => Some(close),
                None => Some(line_end(text, i)),
            };
        }
        return Some(end);
    }

    // pythonhighlight.sty leftover (GitHub #443). Three required
    // braces `{file}{first}{last}`. A missing required brace is not
    // a span. There is no `*` form.
    // catchfile.sty leftover (GitHub #462): same three required braces
    // `{macro}{file}{setup}`. No optional trailing `[setup]`.
    if matches!(kind, VerbKind::Inputpython | VerbKind::CatchFileDef) {
        return skip_required_brace_groups(text, i, 3);
    }

    // pythonhighlight.sty leftover (GitHub #443). xparse `moo`:
    // required `{file}`, then optional `[first]` and `[last]`. No
    // brace is not a span. There is no `*` form.
    if kind == VerbKind::Inputpythonfile {
        let end = skip_required_brace_groups(text, i, 1)?;
        i = skip_ascii_ws(text, end);
        let mut last = end;
        for _ in 0..2 {
            if text.get(i..).is_some_and(|s| s.starts_with('[')) {
                match skip_bracket_group(text, i) {
                    Some(close) => {
                        last = close;
                        i = skip_ascii_ws(text, close);
                    }
                    None => return Some(line_end(text, i)),
                }
            } else {
                break;
            }
        }
        return Some(last);
    }

    if kind == VerbKind::Mint {
        if !text.get(i..).is_some_and(|s| s.starts_with('{')) {
            return None;
        }
        i += 1;
        match find_unescaped_brace_close(text, i) {
            Some(end) => i = skip_ascii_ws(text, end),
            None => return Some(line_end(text, i)),
        }
    }

    // After `{name}`, the next character is the delimiter (Verb / FV@Scan).
    if kind == VerbKind::SaveVerb {
        if !text.get(i..).is_some_and(|s| s.starts_with('{')) {
            return None;
        }
        i += 1;
        match find_unescaped_brace_close(text, i) {
            Some(end) => i = end,
            None => return Some(line_end(text, i)),
        }
    }

    // TeX drops spaces after a control word, and the undelimited
    // delimiter argument drops spaces too. The character after that
    // space is the delimiter.
    if matches!(kind, VerbKind::Delim | VerbKind::UrlDelim) {
        i = skip_ascii_ws(text, i);
    }

    let delim = text.get(i..).and_then(|s| s.chars().next())?;
    if delim == '\n' {
        return None;
    }
    // Braced `\url{...}` / `\path{...}` / `\nolinkurl{...}` stay on the
    // generic `\cmd{arg}` path. Do not retokenize them here.
    if kind == VerbKind::UrlDelim && delim == '{' {
        return None;
    }
    // pythontex `\py After.` is leftover prose, not `A` as a delimiter.
    // Same for `\pythontexcustomc{python} After.` after the type brace
    // and for `\pyth After.`.
    if matches!(
        kind,
        VerbKind::PytxInline
            | VerbKind::Pythontexcustomc
            | VerbKind::Pyth
            | VerbKind::Scontents
            | VerbKind::EscVerb
    ) && delim.is_ascii_alphabetic()
    {
        return None;
    }
    i += delim.len_utf8();

    let brace_body = matches!(
        kind,
        VerbKind::Lstinline
            | VerbKind::Mint
            | VerbKind::PytxInline
            | VerbKind::Pythontexcustomc
            | VerbKind::Pyth
            | VerbKind::Scontents
            | VerbKind::EscVerb
    ) && delim == '{';
    if brace_body {
        return Some(find_unescaped_brace_close(text, i).unwrap_or_else(|| line_end(text, i)));
    }

    while i < text.len() {
        let ch = text[i..].chars().next()?;
        if ch == '\n' {
            return Some(i);
        }
        if ch == delim {
            return Some(i + ch.len_utf8());
        }
        i += ch.len_utf8();
    }
    Some(text.len())
}

/// Built-in verb-like command shape (GitHub #245 minted `{lang}` body).
#[derive(Clone, Copy, PartialEq, Eq)]
enum VerbKind {
    /// `\verb` / `\spverb` / `\Verb` / extras: next character after
    /// dropped spaces is the delimiter.
    Delim,
    /// url.sty `\url` / `\path` and hyperref `\nolinkurl`: non-brace
    /// delimiter. `{` is not this span.
    UrlDelim,
    /// `\lstinline`: optional `[...]` then delimiter or `{...}`.
    Lstinline,
    /// `\lstinputlisting` / fancyvrb `\VerbatimInput` family /
    /// `\inputpy` / `\inputpycon` / `\inputpylab` / `\inputpylabcon` /
    /// `\inputsympy` / `\inputsympycon` / `\sageinput` / `\inputsc` /
    /// `\typestored` / `\getstored` / `\mergesc` / `\meaningsc` /
    /// `\foreachsc` / `\ExecuteMetaData` / fancyvrb leftover
    /// `\UseVerb` / `\UseVerbatim` / `\LUseVerbatim` / `\BUseVerbatim` /
    /// `\DefineShortVerb` / `\UndefineShortVerb`:
    /// optional `[...]` then required `{filename}` / `{name}` / `{tag}`
    /// / `{seq}` / `{char}`.
    Lstinputlisting,
    /// `\\verbatiminput`: required `{filename}` (verbatim.sty leftover).
    Verbatiminput,
    /// `\tcbinputlisting`: one required `{keyvals}` group.
    /// `\sageinput`: one required `{filename}` (sagetex leftover;
    /// GitHub #428). Same brace-file walk.
    Tcbinputlisting,
    /// `\listinginput`: optional `[interval]`, required `{start-line}`,
    /// required `{filename}` (moreverb leftover; GitHub #424).
    Listinginput,
    /// `\listingcont`: no args (moreverb leftover; GitHub #476). Span
    /// is the name only. No `*` form.
    Listingcont,
    /// `\PitonInputFile`: optional `<...>`, optional `[...]`, required
    /// `{filename}` (piton.sty leftover; GitHub #406).
    PitonInputFile,
    /// `\PitonInputFileT` / `\PitonInputFileF`: same optional args,
    /// `{file}`, then one extra required brace (GitHub #439).
    PitonInputFileT,
    /// `\PitonInputFileTF`: same optional args, `{file}`, then two
    /// extra required braces (GitHub #439).
    PitonInputFileTF,
    /// `\CatchFileBetweenTags`: three required braces, optional
    /// trailing `[setup]` (catchfilebetweentags leftover; GitHub #439).
    CatchFileBetweenTags,
    /// `\CatchFileBetweenDelims`: four required braces, optional
    /// trailing `[setup]` (catchfilebetweentags leftover; GitHub #439).
    CatchFileBetweenDelims,
    /// `\CatchFileDef` / `\CatchFileEdef`: three required braces
    /// `{macro}{file}{setup}` (catchfile.sty leftover; GitHub #462).
    CatchFileDef,
    /// `\inputpython`: three required braces `{file}{first}{last}`
    /// (pythonhighlight leftover; GitHub #443).
    Inputpython,
    /// `\inputpythonfile`: xparse `moo` — required `{file}`, optional
    /// `[first][last]` (pythonhighlight leftover; GitHub #443).
    Inputpythonfile,
    /// `\mintinline` / `\mint` / `\inputminted` / `\inputpygments` /
    /// `\pygment`: optional `[...]`, `{lang}`, then body.
    Mint,
    /// pythontex leftover inline (`\py` / `\pyc` / `\pys` / `\pyb` /
    /// `\pyv` / `\pycon` and twins / `\sympy` / `\pylab` and twins /
    /// `usefamily` `\ruby` / `\juliac` and twins): optional `[...]`,
    /// then delimiter or `{body}` (GitHub #441 / #445).
    /// An ASCII-letter next token is not a delimiter.
    PytxInline,
    /// sagetex leftover inline (`\sageplot` / `\sagestr`; GitHub #446):
    /// optional `[ltx opts][fmt]`, then required `{graphics}` / `{code}`.
    SagetexInline,
    /// pythontex leftover `\pythontexcustomc` (GitHub #449): optional
    /// `[begin|end]`, required `{type}`, then delimiter or `{code}`.
    /// An ASCII-letter next token is not a delimiter.
    Pythontexcustomc,
    /// pythonhighlight leftover `\pyth` (GitHub #450): delimiter or
    /// `{code}` like `\lstinline`. No optional `[...]`. No `*` form.
    /// An ASCII-letter next token is not a delimiter.
    Pyth,
    /// scontents leftover `\Scontents` / `\Scontents*` (GitHub #451):
    /// optional `[...]`, then a standard or verbatim arg (delimiter or
    /// `{body}`). An ASCII-letter next token is not a delimiter.
    Scontents,
    /// fvextra leftover `\EscVerb` (GitHub #457): optional `[...]`,
    /// then a delimiter or `{code}`. An ASCII-letter next token is not
    /// a delimiter.
    EscVerb,
    /// fvextra leftover `\VerbatimInsertBuffer` / `\InsertBuffer` /
    /// `\VerbatimClearBuffer` (GitHub #468): optional `[...]`, no
    /// required brace. No `*` form.
    FvextraBuffer,
    /// fvextra leftover `\IterateBuffer` (GitHub #468): optional
    /// `[...]`, then required `{cmd}`. No brace is not a span. No
    /// `*` form.
    FvextraIterateBuffer,
    /// listings leftover `\lstnewenvironment`: required `{name}`,
    /// optional `[n][default]`, then `{begin}{end}`. No `*` form.
    /// Do not invent env names from the constructor.
    LstNewenvironment,
    /// listings leftover `\lstMakeShortInline` / `\lstDeleteShortInline`:
    /// optional `[...]`, then one non-letter short-inline character.
    /// An ASCII-letter next token is not a delimiter. No `*` form.
    LstMakeShortInline,
    /// `\SaveVerb`: optional `[...]`, `{name}`, then delimiter body like `\Verb`.
    SaveVerb,
    /// `\piton`: verb-like delimiter except `{` (GitHub #305).
    Piton,
}

fn line_end(text: &str, from: usize) -> usize {
    text[from..]
        .find('\n')
        .map(|rel| from + rel)
        .unwrap_or(text.len())
}

/// fancyvrb.sty leftover `\VerbatimInput` / `\BVerbatimInput` /
/// `\LVerbatimInput` (`\FV@Command`; GitHub #399). Matched before
/// `\Verb` so `\VerbatimInput` is not `\Verb` plus leftover letters.
fn verbatiminput_cs_name(tail: &str) -> Option<&'static str> {
    for name in ["BVerbatimInput", "LVerbatimInput", "VerbatimInput"] {
        if let Some(after) = tail.strip_prefix(name)
            && !after.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            return Some(name);
        }
    }
    None
}

/// catchfile.sty leftover `\CatchFileDef` / `\CatchFileEdef` (GitHub
/// #462). Three required braces `{macro}{file}{setup}`. Longer names
/// first so this is not CatchFile + leftover. No `*` form.
/// `\CatchFileBetweenTags` / `\CatchFileBetweenDelims` /
/// `\ExecuteMetaData` stay their own leftovers.
pub(crate) fn catchfile_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in ["CatchFileEdef", "CatchFileDef"] {
        if let Some(after) = tail.strip_prefix(name) {
            if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
                return None;
            }
            return Some(name);
        }
    }
    None
}

/// pythontex.sty leftover `\pythontexcustomc` (GitHub #449). Optional
/// `[begin|end]`, required `{type}`, then delimiter or `{code}` body
/// (`omv` / `\pytx@Inline[none]`). Longer name first so it is not
/// `\py` + leftover. No `*` form (`newrobustcmd`). `\py` / `\inputpy`
/// stay their own leftovers. `\setpythontexcustomcode` is preamble-only.
pub(crate) fn pythontexcustomc_cs_name(tail: &str) -> Option<&'static str> {
    let after = tail.strip_prefix("pythontexcustomc")?;
    if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
        return None;
    }
    Some("pythontexcustomc")
}

/// pythonhighlight.sty leftover `\pyth` (GitHub #450). Delimiter or
/// `{code}` body like `\lstinline`. Longer name first so it is not
/// `\py` + leftover. No `*` form (`\newcommand*`). `\inputpython` /
/// `\inputpythonfile` / `\py` stay their own leftovers.
pub(crate) fn pyth_cs_name(tail: &str) -> Option<&'static str> {
    let after = tail.strip_prefix("pyth")?;
    if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
        return None;
    }
    Some("pyth")
}

/// scontents leftover cmds (GitHub #451). Longer names first so
/// `\typestored` is not a shorter name + leftover. `\Scontents` /
/// `\Scontents*` take optional `[...]` then a standard or verbatim
/// arg (`!s !O{}`). `\typestored` / `\getstored` / `\mergesc` /
/// `\meaningsc` / `\foreachsc` take optional `[...]` then `{seq}`
/// (`o m` / `O{-1} m`). Only `\Scontents` has a `*` form.
/// `\inputsc` stays its own leftover. `\newenvsc` is a constructor,
/// not this leftover. `\setupsc` / `\countsc` / `\cleanseqsc` take
/// optional `[...]` then a required `{seq}` like `\typestored`.
pub(crate) fn scontents_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "cleanseqsc",
        "typestored",
        "getstored",
        "meaningsc",
        "foreachsc",
        "Scontents",
        "countsc",
        "setupsc",
        "mergesc",
    ] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        let reject_star = name != "Scontents";
        if after.starts_with(|c: char| c.is_ascii_alphabetic() || (reject_star && c == '*')) {
            return None;
        }
        return Some(name);
    }
    None
}

/// fancyvrb leftover `\DefineShortVerb` / `\UndefineShortVerb`
/// (GitHub #473). Longer name first so `\UndefineShortVerb` is not
/// leftover. No `*` form (`\FV@Command` / `#1`). `\UseVerb` / `\Verb`
/// stay their own leftovers.
pub(crate) fn fancyvrb_shortverb_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in ["UndefineShortVerb", "DefineShortVerb"] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        return Some(name);
    }
    None
}

/// url.sty `\url` / `\path` and hyperref `\nolinkurl`. Alphabetic
/// leftover rejects a longer name (`\urlfoo`, `\pathological`). No
/// `*` form. A `{` body is not this span.
fn url_delim_cs_name(tail: &str) -> Option<&'static str> {
    for name in ["nolinkurl", "path", "url"] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        if after.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        return Some(name);
    }
    None
}

/// Leftover inline verb-span cmds (GitHub #452). Longer names first so
/// `\mintinline` is not `\mint` + leftover. `\verbatiminput` /
/// `\lstinputlisting` / `\inputminted` stay their own leftovers
/// (alphabetic leftover rejects a longer name). `\Verb` is not this
/// leftover. `\piton{...}` stays on the generic `\cmd{arg}` path
/// (GitHub #305). Star forms follow the existing unicode span.
pub(crate) fn verb_span_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "mintinline",
        "tcboxverb",
        "lstinline",
        "SaveVerb",
        "spverb",
        "piton",
        "mint",
        "verb",
    ] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        if after.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        return Some(name);
    }
    None
}

/// listings leftover cmds. Longer names first so `\lstnewenvironment`
/// is not `\lstset` + leftover. `\lstinputlisting` / `\lstinline` stay
/// their own leftovers (alphabetic leftover rejects a longer name).
/// `\lstset` takes one required `{keyvals}`. `\lstdefinestyle` takes
/// `{name}{keyvals}`. `\lstnewenvironment` takes `{name}` then optional
/// `[n][default]` then `{begin}{end}`. `\lstMakeShortInline` /
/// `\lstDeleteShortInline` take optional `[...]` then one short-inline
/// character. No `*` form. Do not invent env names from the constructor.
pub(crate) fn listings_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "lstnewenvironment",
        "lstlistoflistings",
        "lstdefineformat",
        "lstdefinelanguage",
        "lstdefinestyle",
        "lstloadlanguages",
        "lstloadaspects",
        "lstalias",
        "lstDeleteShortInline",
        "lstMakeShortInline",
        "lstset",
    ] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        return Some(name);
    }
    None
}

/// Leftover keyval / replay cmds. Longer names first so
/// `\setmintedinline` is not `\setminted` + leftover and
/// `\tcbuselistinglisting` is not a shorter name + leftover.
/// No `*` form. `\inputminted` / `\mint` / `\piton` / `\py` /
/// `\tcbinputlisting` / `\lstset` stay their own leftovers.
pub(crate) fn leftover_keyval_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "RecustomVerbatimEnvironment",
        "CustomVerbatimEnvironment",
        "DefineVerbatimEnvironment",
        "RecustomVerbatimCommand",
        "CustomVerbatimCommand",
        "DefineVerbatimCommand",
        "MintedRegisterTempFileExtension",
        "DeclareTCBInputListing",
        "ProvideTCBInputListing",
        "RenewTCBInputListing",
        "NewTCBInputListing",
        "renewtcbinputlisting",
        "newtcbinputlisting",
        "DeclareTCBListing",
        "ProvideTCBListing",
        "RenewTCBListing",
        "NewTCBListing",
        "DeclareTColorBox",
        "ProvideTColorBox",
        "RenewTColorBox",
        "NewTColorBox",
        "DeclareTotalTColorBox",
        "ProvideTotalTColorBox",
        "RenewTotalTColorBox",
        "NewTotalTColorBox",
        "DeclareTotalTCBoxFit",
        "ProvideTotalTCBoxFit",
        "RenewTotalTCBoxFit",
        "NewTotalTCBoxFit",
        "DeclareTotalTCBox",
        "ProvideTotalTCBox",
        "RenewTotalTCBox",
        "NewTotalTCBox",
        "DeclareTCBoxFit",
        "ProvideTCBoxFit",
        "RenewTCBoxFit",
        "DeclareTCBox",
        "ProvideTCBox",
        "RenewTCBox",
        "NewTCBoxFit",
        "NewTCBox",
        "renewtcbexternalizeenvironment",
        "newtcbexternalizeenvironment",
        "renewtcbexternalizetcolorbox",
        "newtcbexternalizetcolorbox",
        "renewtcolorbox",
        "tcolorboxenvironment",
        "newtcolorbox",
        "renewtcbtheorem",
        "newtcbtheorem",
        "NewTcbTheorem",
        "RenewTcbTheorem",
        "ProvideTcbTheorem",
        "DeclareTcbTheorem",
        "renewtcboxfit",
        "renewtcbox",
        "newtcboxfit",
        "newtcbox",
        "tcbincludegraphics",
        "tcbincludepdf",
        "tcbsubtitle",
        "tcbtitletext",
        "tcbtitle",
        "tcboxfit",
        "provideenvsc",
        "renewenvsc",
        "newenvsc",
        "tcbuselibrary",
        "tcbhighmath",
        "tcboxraisebase",
        "tcboxraise",
        "tcboxmath",
        "tcblistof",
        "tcbox",
        "renewmintedfile",
        "renewmintinline",
        "ProvidePitonEnvironment",
        "DeclarePitonEnvironment",
        "RenewPitonEnvironment",
        "NewPitonEnvironment",
        "tcbuselistinglisting",
        "tcbuselistingtext",
        "tcbusetemplisting",
        "tcbuselisting",
        "PitonClearUserFunctions",
        "renewtcblisting",
        "newtcblisting",
        "newmintedfile",
        "newmintinline",
        "renewminted",
        "renewmint",
        "savestdoutpythontex",
        "savestderrpythontex",
        "saveprintpythontex",
        "usestdoutpythontex",
        "usestderrpythontex",
        "useprintpythontex",
        "setpythontexprettyprinter",
        "setpythontexlistingenv",
        "setpythontexformatter",
        "setpythontexworkingdir",
        "setpythontexoutputdir",
        "setpythontexcontext",
        "setpygmentsformatter",
        "makepythontexfamily",
        "restartpythontexsession",
        "setpythontexpyglexer",
        "setpythontexautostdout",
        "setpythontexautoprint",
        "setpythontexpygopt",
        "setpygmentsprettyprinter",
        "setpygmentspygopt",
        "SetPitonIdentifier",
        "NewPitonLanguage",
        "setmintedinline",
        "newminted",
        "setpythontexfv",
        "setpygmentsfv",
        "stdoutpythontex",
        "stderrpythontex",
        "printpythontex",
        "usemintedstyle",
        "OptionalLocalPitonStyle",
        "SetPitonStyle",
        "PitonStyle",
        "PitonOptions",
        "fvinlineset",
        "tcbusetemp",
        "tcbsetforeverylisting",
        "tcbsetforeverylayer",
        "tcbsetmanagedlayers",
        "tcbsetmanagedlayer",
        "tcbsetmacrotowidthofnode",
        "tcbsetmacrotoheightofnode",
        "tcbsettowidthofnode",
        "tcbsettoheightofnode",
        "tcbsetfromto",
        "tcbsetfiltered",
        "tcbset",
        "tcbiffileprocess",
        "tcbifoddpageoroneside",
        "tcbifoddpage",
        "tcbifexternal",
        "tcbcontinuedraftmode",
        "tcbinterruptdraftmode",
        "tcbstartdraftmode",
        "tcbstopdraftmode",
        "tcbposterset",
        "tcbfontsize",
        "tcbEXTERNALIZE",
        "tcbitem",
        "tcbheightfromgroup",
        "tcbpatcharcangular",
        "tcbpatcharcround",
        "tcbstartrecording",
        "tcbstoprecording",
        "tcbinputrecords",
        "tcbsidebyside",
        "tcbsubskin",
        "tcbmakedocSubKeys",
        "tcbmakedocSubKey",
        "tcbmakeprefixed",
        "tcbhyperref",
        "tcbhypernode",
        "tcbmaketheorem",
        "endtcbverbatimwrite",
        "tcbverbatimwrite",
        "endtcbwritetemp",
        "tcbwritetemp",
        "tcbrecord",
        "tcbbreak",
        "refPathOperation",
        "brackets",
        "colFade",
        "colDef",
        "colOpt",
        "pbarg",
        "oarg",
        "marg",
        "meta",
        "sarg",
        "cs",
        "docAuxEnvironment",
        "docAuxCommand",
        "docKeyChoices",
        "docAuxKey",
        "docCounter",
        "docLength",
        "docColor",
        "docValue",
        "refAuxcs",
        "refCom",
        "refEnv",
        "refKey",
        "refAux",
        "refPkg",
        "tcbdocmarginnote",
        "tcbdocupdated",
        "tcbdocnote",
        "tcbdocnew",
        "tcbdocdescDefaultInitEmpty",
        "tcbdocdescDefaultInit",
        "tcbdocdescNoDefaultInit",
        "tcbdocdescInitEmpty",
        "tcbdocdescDefault",
        "tcbdocdescInit",
        "PyLTVerbatimEnv",
        "tcbindexbar",
        "tcbindex",
        "thetcbcounterof",
        "renewthetcbcounter",
        "tcbcounterof",
        "tcbglueto",
        "tcbdimto",
        "tcblower",
        "tcbline",
        "FancyVerbBreakByTokenAnywhereBreak",
        "FancyVerbBreakAnywhereBreak",
        "FancyVerbBreakBeforeBreak",
        "FancyVerbBreakAfterBreak",
        "FancyVerbBreakStart",
        "FancyVerbBreakStop",
        "FancyVerbRestoreCodes",
        "FancyVerbHighlightLine",
        "FancyVerbTab",
        "FancyVerbSpace",
        "FancyVerbFormatInline",
        "FancyVerbFormatLine",
        "FancyVerbFormatText",
        "FancyVerbFormatCom",
        "FancyVerbFormatTab",
        "DepythontexOff",
        "DepythontexOn",
        "Depythontex",
        "DepyListing",
        "DepyMacro",
        "DepyFile",
        "listoflistingscaption",
        "listingscaption",
        "lstlistingnamestyle",
        "lstlistlistingname",
        "lstlistingname",
        "VerbatimFootnotes",
        "setminted",
        "newmint",
        "pysession",
        "pyoptions",
        "listoflistings",
        "pyoption",
        "verbatimtabsize",
        "listingoffset",
        "listinglabel",
        "sagetexunpause",
        "sagetexpause",
        "pyif",
        "fvset",
    ] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        let reject_star = !matches!(
            name,
            "tcbline"
                | "refCom"
                | "refEnv"
                | "refKey"
                | "refPathOperation"
                | "docAuxCommand"
                | "docAuxEnvironment"
                | "docAuxKey"
                | "docCounter"
                | "docLength"
                | "docColor"
                | "docValue"
                | "docKeyChoices"
        );
        if after.starts_with(|c: char| c.is_ascii_alphabetic() || (reject_star && c == '*')) {
            return None;
        }
        return Some(name);
    }
    None
}

fn leftover_keyval_kind(name: &str) -> VerbKind {
    match name {
        "printpythontex"
        | "stdoutpythontex"
        | "stderrpythontex"
        | "PitonClearUserFunctions"
        | "tcbitem" => VerbKind::FvextraBuffer,
        "tcbuselistinglisting"
        | "tcbuselistingtext"
        | "tcbusetemplisting"
        | "tcbusetemp"
        | "tcbuselisting"
        | "lstlistoflistings"
        | "listoflistings"
        | "sagetexpause"
        | "sagetexunpause"
        | "tcbtitle"
        | "tcbtitletext"
        | "listinglabel"
        | "listingoffset"
        | "verbatimtabsize"
        | "listingscaption"
        | "listoflistingscaption"
        | "DepythontexOn"
        | "DepythontexOff"
        | "tcbstartrecording"
        | "tcbstoprecording"
        | "tcbinputrecords"
        | "tcbpatcharcangular"
        | "tcbpatcharcround"
        | "tcbline"
        | "restartpythontexsession"
        | "lstlistingname"
        | "lstlistingnamestyle"
        | "lstlistlistingname"
        | "VerbatimFootnotes"
        | "tcblower"
        | "tcbwritetemp"
        | "endtcbwritetemp"
        | "endtcbverbatimwrite"
        | "tcbbreak"
        | "DepyListing"
        | "FancyVerbBreakStart"
        | "FancyVerbBreakStop"
        | "FancyVerbBreakAnywhereBreak"
        | "FancyVerbBreakBeforeBreak"
        | "FancyVerbBreakAfterBreak"
        | "FancyVerbBreakByTokenAnywhereBreak"
        | "FancyVerbRestoreCodes"
        | "FancyVerbTab"
        | "FancyVerbSpace"
        | "tcbindex"
        | "tcbindexbar"
        | "tcbEXTERNALIZE"
        | "tcbdocdescNoDefaultInit"
        | "tcbdocdescInitEmpty"
        | "sarg"
        | "tcbcontinuedraftmode"
        | "tcbinterruptdraftmode"
        | "tcbstartdraftmode"
        | "tcbstopdraftmode"
        | "PyLTVerbatimEnv" => VerbKind::Listingcont,
        "setmintedinline"
        | "usemintedstyle"
        | "setminted"
        | "SetPitonStyle"
        | "PitonStyle"
        | "setpythontexprettyprinter"
        | "setpygmentsprettyprinter"
        | "tcbincludegraphics"
        | "tcbincludepdf"
        | "tcbsubtitle"
        | "tcboxfit"
        | "tcbox"
        | "tcbhyperref"
        | "docAuxKey"
        | "tcbhypernode"
        | "tcbverbatimwrite"
        | "tcbrecord"
        | "tcbdocmarginnote"
        | "tcbdocupdated"
        | "tcbdocnote"
        | "tcbdocnew"
        | "tcbdocdescDefaultInitEmpty"
        | "tcbdocdescInit"
        | "tcbdocdescDefault"
        | "Depythontex"
        | "DepyMacro"
        | "DepyFile"
        | "FancyVerbFormatInline"
        | "FancyVerbFormatLine"
        | "FancyVerbFormatText"
        | "FancyVerbFormatCom"
        | "FancyVerbFormatTab"
        | "FancyVerbHighlightLine" => VerbKind::Lstinputlisting,
        "pyoption"
        | "SetPitonIdentifier"
        | "NewPitonLanguage"
        | "setpythontexpyglexer"
        | "setpythontexpygopt"
        | "setpygmentspygopt"
        | "newmintedfile"
        | "newmintinline"
        | "newminted"
        | "newmint"
        | "renewmintedfile"
        | "renewmintinline"
        | "renewminted"
        | "renewmint"
        | "renewtcblisting"
        | "newtcblisting"
        | "newtcbinputlisting"
        | "renewtcbinputlisting"
        | "renewtcolorbox"
        | "newtcolorbox"
        | "renewtcbox"
        | "newtcbox"
        | "newtcboxfit"
        | "renewtcboxfit"
        | "tcolorboxenvironment"
        | "tcblistof"
        | "tcbsidebyside"
        | "tcbifoddpage"
        | "tcbifoddpageoroneside"
        | "tcbifexternal"
        | "tcbheightfromgroup"
        | "tcbmakeprefixed"
        | "tcbdimto"
        | "tcbglueto"
        | "renewthetcbcounter"
        | "setpythontexformatter"
        | "tcbdocdescDefaultInit"
        | "tcbsettowidthofnode"
        | "tcbsetmacrotowidthofnode"
        | "tcbsettoheightofnode"
        | "tcbsetmacrotoheightofnode"
        | "tcbsetfromto"
        | "tcbmakedocSubKeys"
        | "tcbmakedocSubKey" => VerbKind::Listinginput,
        "RecustomVerbatimEnvironment"
        | "CustomVerbatimEnvironment"
        | "DefineVerbatimEnvironment"
        | "RecustomVerbatimCommand"
        | "CustomVerbatimCommand"
        | "DefineVerbatimCommand" => VerbKind::LstNewenvironment,
        "NewTCBListing"
        | "DeclareTCBListing"
        | "RenewTCBListing"
        | "ProvideTCBListing"
        | "DeclareTColorBox"
        | "ProvideTColorBox"
        | "RenewTColorBox"
        | "NewTColorBox"
        | "DeclareTCBox"
        | "ProvideTCBox"
        | "RenewTCBox"
        | "NewTCBox"
        | "DeclareTCBoxFit"
        | "ProvideTCBoxFit"
        | "RenewTCBoxFit"
        | "NewTCBoxFit"
        | "newenvsc"
        | "renewenvsc"
        | "provideenvsc"
        | "NewTCBInputListing"
        | "RenewTCBInputListing"
        | "ProvideTCBInputListing"
        | "DeclareTCBInputListing"
        | "pyif"
        | "tcbsubskin" => VerbKind::LstNewenvironment,
        "ProvidePitonEnvironment"
        | "DeclarePitonEnvironment"
        | "RenewPitonEnvironment"
        | "NewPitonEnvironment"
        | "NewTotalTCBox"
        | "RenewTotalTCBox"
        | "ProvideTotalTCBox"
        | "DeclareTotalTCBox"
        | "newtcbtheorem"
        | "NewTcbTheorem"
        | "RenewTcbTheorem"
        | "ProvideTcbTheorem"
        | "DeclareTcbTheorem"
        | "NewTotalTColorBox"
        | "RenewTotalTColorBox"
        | "ProvideTotalTColorBox"
        | "DeclareTotalTColorBox"
        | "NewTotalTCBoxFit"
        | "RenewTotalTCBoxFit"
        | "ProvideTotalTCBoxFit"
        | "DeclareTotalTCBoxFit"
        | "renewtcbtheorem"
        | "tcbmaketheorem"
        | "tcbiffileprocess"
        | "newtcbexternalizeenvironment"
        | "renewtcbexternalizeenvironment"
        | "newtcbexternalizetcolorbox"
        | "renewtcbexternalizetcolorbox" => VerbKind::CatchFileBetweenDelims,
        "useprintpythontex" | "usestdoutpythontex" | "usestderrpythontex" => {
            VerbKind::Lstinputlisting
        }
        _ => VerbKind::Tcbinputlisting,
    }
}

/// fancyvrb leftover replay / leftover `\Verb` / fvextra leftover
/// `\EscVerb` (GitHub #457). Longer names first so `\UseVerbatim` is
/// not `\UseVerb` + leftover. `\SaveVerb` / `\VerbatimInput` stay
/// their own leftovers (alphabetic leftover rejects a longer name).
/// `\Piton{...}` is not a leftover user cmd. Star forms follow the
/// existing unicode span.
pub(crate) fn fancyvrb_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "LUseVerbatim",
        "BUseVerbatim",
        "UseVerbatim",
        "UseVerb",
        "EscVerb",
        "Verb",
    ] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        if after.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        return Some(name);
    }
    None
}

/// fvextra leftover buffer cmds (GitHub #468). Longer names first so
/// `\VerbatimInsertBuffer` is not `\Verb` + leftover. `\InsertBuffer`
/// / `\VerbatimInsertBuffer` take optional `[...]`. `\VerbatimClearBuffer`
/// takes no args. `\IterateBuffer` takes optional `[...]` then
/// `{cmd}`. `\ClearBuffer` / `\WriteBuffer` take optional `[...]`
/// like `\InsertBuffer`. No `*` form. `\UseVerb` / `\VerbatimInput`
/// stay their own leftovers.
pub(crate) fn fvextra_buffer_leftover_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "VerbatimInsertBuffer",
        "VerbatimClearBuffer",
        "BufferMdfivesum",
        "IterateBuffer",
        "InsertBuffer",
        "WriteBuffer",
        "ClearBuffer",
    ] {
        let Some(after) = tail.strip_prefix(name) else {
            continue;
        };
        if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*') {
            return None;
        }
        return Some(name);
    }
    None
}

/// sagetex leftover inline cmds (GitHub #446). Longer names first so
/// `\sageplot` / `\sagestr` are not `\sage` + leftover. `\sage` stays
/// the pythontex usefamily leftover (GitHub #445). `\sageinput` is a
/// separate leftover. No `*` form.
pub(crate) fn sagetex_inline_cs_name(tail: &str) -> Option<&'static str> {
    for name in ["sageplot", "sagestr"] {
        if let Some(after) = tail.strip_prefix(name)
            && !after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*')
        {
            return Some(name);
        }
    }
    None
}

/// pythontex.sty leftover default-family and `usefamily` inline cmds
/// (optional `[...]`, then delimiter or `{body}`; GitHub #441 / #445).
/// Longer names first so `\pycon` / `\pylab` / `\pyc` / `\rubyc` /
/// `\javascript` are not a shorter name + leftover. No `*` form
/// (`newrobustcmd`). Console families mint `c`/`s`/`v` twins, not `b`
/// (`MakeFamilyFVCons`). Regular `usefamily` leftovers mint `{name}`
/// / `{name}c` / `{name}s` / `{name}b` / `{name}v` (`MakeInlineFV` /
/// `MakeInlinecFV` / `MakeInlinesFV` / `MakeInlinebFV` /
/// `MakeInlinevFV`). `juliacon` / `Rcon` mint envs via
/// `\makepythontexfamily@con`, not these inlines. `\inputpy` /
/// `\inputpygments` / `\pygment` are separate leftovers.
pub(crate) fn pytx_inline_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "javascriptb",
        "javascriptc",
        "javascripts",
        "javascriptv",
        "javascript",
        "pyfilerepl",
        "pylabconc",
        "pylabcons",
        "pylabconv",
        "sympyconc",
        "sympycons",
        "sympyconv",
        "perlsixb",
        "perlsixc",
        "perlsixs",
        "perlsixv",
        "pylabcon",
        "pyfileq",
        "sympycon",
        "matlabb",
        "matlabc",
        "matlabs",
        "matlabv",
        "octaveb",
        "octavec",
        "octaves",
        "octavev",
        "perlsix",
        "juliab",
        "juliac",
        "julias",
        "juliav",
        "matlab",
        "octave",
        "pyconc",
        "pycons",
        "pyconv",
        "pylabb",
        "pylabc",
        "pylabs",
        "pylabv",
        "sympyb",
        "sympyc",
        "sympys",
        "sympyv",
        "bashb",
        "bashc",
        "bashs",
        "bashv",
        "julia",
        "perlb",
        "perlc",
        "perls",
        "perlv",
        "psixb",
        "psixc",
        "psixs",
        "psixv",
        "pyfile",
        "pycon",
        "pylab",
        "rubyb",
        "rubyc",
        "rubys",
        "rubyv",
        "rustb",
        "rustc",
        "rusts",
        "rustv",
        "sageb",
        "sagec",
        "sages",
        "sagev",
        "sympy",
        "bash",
        "perl",
        "psix",
        "ruby",
        "rust",
        "sage",
        "jlb",
        "jlc",
        "jls",
        "jlv",
        "jsb",
        "jsc",
        "jss",
        "jsv",
        "plb",
        "plc",
        "pls",
        "plv",
        "pycq",
        "pyb",
        "pyc",
        "pys",
        "pyv",
        "pyq",
        "rbb",
        "rbc",
        "rbs",
        "rbv",
        "rsb",
        "rsc",
        "rss",
        "rsv",
        "Rb",
        "Rc",
        "Rs",
        "Rv",
        "jl",
        "js",
        "pl",
        "py",
        "rb",
        "rs",
        "R",
    ] {
        if let Some(after) = tail.strip_prefix(name)
            && !after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*')
        {
            return Some(name);
        }
    }
    None
}

/// pythontex.sty leftover default-family file-input (optional `[...]`,
/// required `{file}`; GitHub #419 / #433). Longer names first so
/// `\inputpylab` / `\inputpycon` are not `\inputpy` + leftover.
/// `\inputpygments` is a separate leftover matched before this family.
fn inputpy_cs_name(tail: &str) -> Option<&'static str> {
    for name in [
        "inputpylabcon",
        "inputsympycon",
        "inputpylab",
        "inputpycon",
        "inputsympy",
        "inputpy",
    ] {
        if let Some(after) = tail.strip_prefix(name)
            && !after.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            return Some(name);
        }
    }
    None
}

/// piton.sty leftover `\PitonInputFile` family (GitHub #406 / #439).
/// Longer T / F / TF names first so they are not the base name plus
/// alphabetic leftover.
fn pitoninputfile_cs_name(tail: &str) -> Option<(&'static str, VerbKind)> {
    for (name, kind) in [
        ("PitonInputFileTF", VerbKind::PitonInputFileTF),
        ("PitonInputFileT", VerbKind::PitonInputFileT),
        ("PitonInputFileF", VerbKind::PitonInputFileT),
        ("PitonInputFile", VerbKind::PitonInputFile),
    ] {
        if let Some(after) = tail.strip_prefix(name)
            && !after.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            return Some((name, kind));
        }
    }
    None
}

/// Longest extra command name that is a prefix of `tail` and is not
/// followed by an ASCII letter (`\Verb` must not steal `\Verbatim`).
fn match_extra_verb_command<'a>(tail: &'a str, extras: &'a [String]) -> Option<&'a str> {
    let mut best: Option<&str> = None;
    for name in extras {
        if name.is_empty()
            || name == "verb"
            || name == "lstinline"
            || name == "lstinputlisting"
            || name == "spverb"
            || name == "mintinline"
            || name == "inputminted"
            || name == "inputpygments"
            || name == "pygment"
            || name == "inputpy"
            || name == "inputpycon"
            || name == "inputpylab"
            || name == "inputpylabcon"
            || name == "inputsympy"
            || name == "inputsympycon"
            || name == "inputsc"
            || name == "verbatiminput"
            || name == "tcbinputlisting"
            || pytx_inline_cs_name(name).is_some_and(|n| n == name.as_str())
            || sagetex_inline_cs_name(name).is_some_and(|n| n == name.as_str())
            || pythontexcustomc_cs_name(name).is_some_and(|n| n == name.as_str())
            || pyth_cs_name(name).is_some_and(|n| n == name.as_str())
            || scontents_leftover_cs_name(name).is_some_and(|n| n == name.as_str())
            || fancyvrb_leftover_cs_name(name).is_some_and(|n| n == name.as_str())
            || fancyvrb_shortverb_leftover_cs_name(name).is_some_and(|n| n == name.as_str())
            || fvextra_buffer_leftover_cs_name(name).is_some_and(|n| n == name.as_str())
            || listings_leftover_cs_name(name).is_some_and(|n| n == name.as_str())
            || leftover_keyval_cs_name(name).is_some_and(|n| n == name.as_str())
            || name == "tcboxverb"
            || name == "verbinput"
            || name == "verbwrite"
            || name == "listinginput"
            || name == "listingcont"
            || name == "verbatimtabinput"
            || name == "verbatimwrite"
            || name == "sageinput"
            || name == "inputpythonfile"
            || name == "inputpython"
            || name == "CatchFileBetweenTags"
            || name == "CatchFileBetweenDelims"
            || name == "ExecuteMetaData"
            || catchfile_leftover_cs_name(name).is_some_and(|n| n == name.as_str())
            || name == "mint"
            || name == "Verb"
            || name == "SaveVerb"
            || name == "VerbatimInput"
            || name == "BVerbatimInput"
            || name == "LVerbatimInput"
            || name == "piton"
            || name == "PitonInputFile"
            || name == "PitonInputFileT"
            || name == "PitonInputFileF"
            || name == "PitonInputFileTF"
        {
            continue;
        }
        let Some(stripped) = tail.strip_prefix(name.as_str()) else {
            continue;
        };
        if stripped.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        if best.is_none_or(|b| name.len() > b.len()) {
            best = Some(name.as_str());
        }
    }
    best
}

fn skip_ascii_ws(text: &str, mut i: usize) -> usize {
    while i < text.len() && matches!(text.as_bytes()[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

/// One `{...}` group with nested braces. Missing `{` is not a span.
/// An unclosed group runs to end of line.
fn skip_nested_brace_group(text: &str, mut i: usize) -> Option<usize> {
    i = skip_ascii_ws(text, i);
    if !text.get(i..).is_some_and(|s| s.starts_with('{')) {
        return None;
    }
    i += 1;
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return Some(i);
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    Some(text.len())
}

/// `n` required `{...}` groups. Missing a group is not a span.
/// An unclosed group runs to end of line.
fn skip_required_brace_groups(text: &str, mut i: usize, n: usize) -> Option<usize> {
    for _ in 0..n {
        i = skip_ascii_ws(text, i);
        if !text.get(i..).is_some_and(|s| s.starts_with('{')) {
            return None;
        }
        i += 1;
        match find_unescaped_brace_close(text, i) {
            Some(end) => i = end,
            None => return Some(line_end(text, i)),
        }
    }
    Some(i)
}

/// xparse `d < >` optional delimited argument (piton.sty
/// `\PitonInputFile`; GitHub #406). Not a nested group: first `>` on
/// the same line closes it.
fn skip_angle_group(text: &str, open_at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_at) != Some(&b'<') {
        return None;
    }
    let mut i = open_at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => return None,
            b'>' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn skip_bracket_group(text: &str, open_at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_at) != Some(&b'[') {
        return None;
    }
    let mut depth = 0;
    let mut i = open_at;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => return None,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_unescaped_brace_close(text: &str, mut i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'}' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Docutils Inliner.substitution_ref: `|text|` plus optional `_` / `__`.
/// Text may not begin or end with whitespace (line_block is `| `).
/// Start-string must be at BOS or after 7-bit non-alphanumeric, so
/// `\Verb|a.b|` is not a substitution (GitHub #233).
fn protect_rst_substitution_refs(text: &str, placeholders: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = rst_substitution_ref_span_end(text, i) {
            push_placeholder(&mut out, placeholders, &text[i..end]);
            i = end;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Byte end of a substitution_ref starting at `at`, or None.
fn rst_substitution_ref_span_end(text: &str, at: usize) -> Option<usize> {
    if !text.get(at..)?.starts_with('|') {
        return None;
    }
    if at > 0 {
        let prev = text[..at].chars().next_back()?;
        // Docutils start-string: whitespace or 7-bit non-alphanumeric.
        // A preceding `\` is an escape, not a start.
        if prev == '\\' || !prev.is_ascii() || prev.is_ascii_alphanumeric() {
            return None;
        }
    }
    let mut chars = text[at + 1..].chars();
    let first = chars.next()?;
    if first == '|' || first == '\n' || first.is_whitespace() {
        return None;
    }
    let mut last = first;
    let mut consumed = first.len_utf8();
    for ch in chars {
        if ch == '\n' {
            return None;
        }
        if ch == '|' {
            if last.is_whitespace() {
                return None;
            }
            let mut end = at + 1 + consumed + '|'.len_utf8();
            let mut unders = 0;
            for c in text[end..].chars() {
                if unders < 2 && c == '_' {
                    end += 1;
                    unders += 1;
                    continue;
                }
                if c.is_ascii_alphanumeric() {
                    return None;
                }
                break;
            }
            return Some(end);
        }
        last = ch;
        consumed += ch.len_utf8();
    }
    None
}

/// org-element-inline-src-block-parser / org-element-inline-babel-call-parser.
/// `src_LANG[headers]{body}` and `call_NAME[inside](args)[end]` stay one
/// object so an interior period is not a sentence or wrap boundary.
/// Footnote references and org-match-substring-regexp brace scripts run
/// in the same walk (GitHub #231 / #338).
fn protect_org_inline_src_and_call(text: &str, placeholders: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = org_inline_src_or_call_span_end(text, i)
            .or_else(|| org_footnote_reference_span_end(text, i))
            .or_else(|| org_brace_script_span_end(text, i))
        {
            push_placeholder(&mut out, placeholders, &text[i..end]);
            i = end;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn org_inline_src_or_call_span_end(text: &str, at: usize) -> Option<usize> {
    org_inline_src_span_end(text, at).or_else(|| org_inline_call_span_end(text, at))
}

/// org-footnote-re inline arm + org-element-footnote-reference-parser.
///
/// `[fn::def]` and `[fn:LABEL:def]` only. Standard `[fn:LABEL]` stays
/// prose so `See the claim.[fn:1]` is not split at `claim.`.
/// Closing `]` is scan-lists on `[]` (nested brackets). A newline
/// ends the object (org-footnote-re `.` / org-element successor
/// `line-end-position`).
fn org_footnote_reference_span_end(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    if !rest.starts_with("[fn:") {
        return None;
    }
    let bytes = text.as_bytes();
    let mut i = at + 4;
    while i < bytes.len() {
        let ch = text[i..].chars().next()?;
        if ch == '-' || ch == '_' || ch.is_alphanumeric() {
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    if i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    org_scan_lists_same_line(text, at, b'[', b']')
}

/// `scan-lists` on one pair, stopped at newline.
fn org_scan_lists_same_line(text: &str, open_at: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_at) != Some(&open) {
        return None;
    }
    let mut depth = 1usize;
    let mut i = open_at + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            return None;
        }
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

/// `\<` in org-element-inline-src-block-parser / inline-babel-call-parser
/// (`looking-at` `\<src_` / `\<call_`). Word-start, not symbol-start.
///
/// `org-element--object-lex` matches `[_^][-{(*+.,[:alnum:]]` first, so
/// after a word the subscript parser consumes `_src` / `_call` and the
/// leftover braces stay prose. `_src_` / `_call_` at BOL or after
/// whitespace is still an object (`\<` matches at `s`). Hyphen is not a
/// subscript opener here, so `foo-src_python` is an object. Word
/// characters (`asrc_`, `1src_`) are not.
fn org_inline_object_start(text: &str, at: usize) -> bool {
    let mut prevs = text[..at].chars().rev();
    let Some(prev) = prevs.next() else {
        return true;
    };
    if prev.is_alphanumeric() {
        return false;
    }
    if prev == '_'
        && let Some(before) = prevs.next()
        && before.is_alphanumeric()
    {
        return false;
    }
    true
}

/// org-element `scan-lists` on a one-pair syntax table. Newlines are
/// allowed (org-element 2015). Unmatched opener is not an object.
fn org_scan_lists(text: &str, open_at: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_at) != Some(&open) {
        return None;
    }
    let mut depth = 1usize;
    let mut i = open_at + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

/// `src_LANG` then optional `[parameters]` then required `{body}`.
/// `case-fold-search` is nil; language is `[^ \t\n[{]+`.
fn org_inline_src_span_end(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    if !rest.starts_with("src_") || !org_inline_object_start(text, at) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut i = at + 4;
    let lang_start = i;
    while i < bytes.len() && !matches!(bytes[i], b' ' | b'\t' | b'\n' | b'[' | b'{') {
        i += 1;
    }
    if i == lang_start {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'[' {
        i = org_scan_lists(text, i, b'[', b']')?;
    }
    if i >= bytes.len() || bytes[i] != b'{' {
        return None;
    }
    org_scan_lists(text, i, b'{', b'}')
}

/// `call_NAME` then optional `[inside-header]`, required `(arguments)`,
/// optional `[end-header]`. Name is `[^ \t\n[(]+`. An unmatched end-header
/// is not part of the object (org-element looking-at).
fn org_inline_call_span_end(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    if !rest.starts_with("call_") || !org_inline_object_start(text, at) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut i = at + 5;
    let name_start = i;
    while i < bytes.len() && !matches!(bytes[i], b' ' | b'\t' | b'\n' | b'[' | b'(') {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'[' {
        i = org_scan_lists(text, i, b'[', b']')?;
    }
    if i >= bytes.len() || bytes[i] != b'(' {
        return None;
    }
    i = org_scan_lists(text, i, b'(', b')')?;
    if i < bytes.len()
        && bytes[i] == b'['
        && let Some(end) = org_scan_lists(text, i, b'[', b']')
    {
        i = end;
    }
    Some(i)
}

/// org-match-substring-regexp brace/paren arms (Emacs 30.2 / GitHub #338).
///
/// `\\(\\S-\\)\\([_^]\\)` then `org-create-multibrace-regexp` on `{` `}`
/// or `(` `)` (`org_scan_lists` is the nest). Interior punct is not a
/// wrap boundary. Bare `H_2` / `x^n` is the other arm and is unchanged.
/// A space or `\` before `[_^]` is not a match (`\_` is escaped).
/// Distinct from latex-fragment `\(...\)` / `\name{arg}`. Leftover
/// `foo_call_name(1. 2)` is `_name` then `(...)`, not `_(...)`.
fn org_brace_script_span_end(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    let marker = rest.as_bytes().first()?;
    if *marker != b'_' && *marker != b'^' {
        return None;
    }
    if !org_brace_script_predecessor_ok(text, at) {
        return None;
    }
    let open_at = at + 1;
    let open = *text.as_bytes().get(open_at)?;
    let close = match open {
        b'{' => b'}',
        b'(' => b')',
        _ => return None,
    };
    org_scan_lists(text, open_at, open, close)
}

/// Emacs `\\S-` predecessor: one non-whitespace character. Reject `\` so
/// `\_` is not a subscript opener. BOL / after newline is not `\\S-`.
fn org_brace_script_predecessor_ok(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_some_and(|prev| !prev.is_whitespace() && prev != '\\')
}

/// Org `=`/`~`, Markdown backtick spans, CommonMark `*`/`**`, and GFM `~~`,
/// paired to the real closer.
///
/// Org markers follow the same walk as pandoc's org reader
/// (`verbatimBetween` / `emphasisStart` / `emphasisEnd`, the Emacs
/// `org-emphasis-regexp-components` defaults). The opener sits after a pre
/// character (start of text, whitespace, or `('"{`), the first and last
/// interior characters are not whitespace, and the closer is the first
/// matching marker whose next character is a post character (end of text,
/// whitespace, or `-.,:!?;'")}[`). A backslash is not a post character
/// here. The Org display-math opener skip uses its own post class.
/// Inner copies of the marker are content.
/// `pandoc -f org` reports those spans as `Code` inlines with class
/// `verbatim` or bare `Code`.
///
/// Markdown inline code uses CommonMark / pandoc fence-length matching: a
/// run of `n` backticks closes on the next run of exactly `n` backticks, so
/// a double span can hold a single backtick.
///
/// Markdown `*` / `**` use CommonMark flanking (not Org's pre/post classes).
/// GFM `~~strike~~` is an exact two-tilde run.
fn protect_paired_spans(text: &str, placeholders: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut none = NoCloser::default();
    while i < text.len() {
        note_split_bytes(1);
        if bytes[i] == b'`' {
            if let Some(end) = none.code_span(text, i) {
                push_placeholder(&mut out, placeholders, &text[i..end]);
                i = end;
                continue;
            }
        } else if bytes[i] == b'=' {
            if let Some(end) = none.org_span(text, i, '=') {
                push_placeholder(&mut out, placeholders, &text[i..end]);
                i = end;
                continue;
            }
        } else if bytes[i] == b'~' {
            // GFM `~~strike~~` before Org `~code~` so a double run is not
            // eaten as one org span that happens to close at the last tilde.
            if let Some(end) = none.strike_span(text, i) {
                push_placeholder(&mut out, placeholders, &text[i..end]);
                i = end;
                continue;
            }
            if let Some(end) = none.org_span(text, i, '~') {
                push_placeholder(&mut out, placeholders, &text[i..end]);
                i = end;
                continue;
            }
        } else if bytes[i] == b'*'
            && let Some(end) = none.emphasis_span(text, i)
        {
            push_placeholder(&mut out, placeholders, &text[i..end]);
            i = end;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Keep a Typst `#` call, `//` line comment, or `/* */` block atomic.
fn protect_typst_inline(text: &str, placeholders: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = crate::parser::typst::typst_protected_span_end(text, i)
            && end > i
        {
            push_placeholder(&mut out, placeholders, &text[i..end]);
            i = end;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Remember every `\x00PHn\x00` already in `text` as itself.
fn seed_literal_placeholders(text: &str, placeholders: &mut Vec<String>) {
    if !text.as_bytes().contains(&0) {
        return;
    }
    let mut i = 0;
    while i < text.len() {
        if let Some((idx, len)) = placeholder_at(text, i) {
            // A later token takes the next free index. An index past the
            // text cannot be that index, so the mark stays ordinary text.
            if idx > text.len() {
                i += len;
                continue;
            }
            if placeholders.len() <= idx {
                placeholders.resize(idx + 1, String::new());
            }
            if placeholders[idx].is_empty() {
                placeholders[idx] = text[i..i + len].to_string();
            }
            i += len;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }
}

fn push_placeholder(out: &mut String, placeholders: &mut Vec<String>, span: &str) {
    let idx = placeholders.len();
    placeholders.push(span.to_string());
    out.push_str(&format!("\x00PH{idx}\x00"));
}

#[cfg(test)]
thread_local! {
    static SPLIT_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bytes the sentence splitter looked at since the last take.
///
/// A walk counts each byte it steps over. Test builds only, so a search
/// that rereads the line shows up as more than twice the work for twice
/// the input.
fn note_split_bytes(n: usize) {
    #[cfg(test)]
    SPLIT_BYTES.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
    #[cfg(not(test))]
    {
        let _ = n;
    }
}

/// Bytes the sentence splitter looked at since the last take.
#[cfg(test)]
pub(crate) fn take_split_bytes() -> u64 {
    SPLIT_BYTES.with(|cell| cell.replace(0))
}

pub(crate) fn find_org_paired_span(text: &str, open_at: usize, marker: char) -> Option<usize> {
    // Sentence splitting and width wrap. No backslash in the post class:
    // `=a=\` stays open so the following words stay inside the span.
    find_org_paired_span_post(text, open_at, marker, false)
}

/// Verbatim span for the Org display-math opener search only.
///
/// Emacs Org's post class includes `\`, so `=cmd=\[` ends before `\[`.
/// The shared sentence and wrap matcher does not use this post class.
pub(crate) fn find_org_display_paired_span(
    text: &str,
    open_at: usize,
    marker: char,
) -> Option<usize> {
    find_org_paired_span_post(text, open_at, marker, true)
}

/// Searches for a closer that found none, for one walk through a text. The
/// same search from a later opener finds none either, and without this every
/// opener of a long line is searched to the end of the line.
#[derive(Default)]
struct NoCloser {
    /// By length of the run of backticks: where the line ends.
    code: HashMap<usize, usize>,
    /// Lengths of a run of `*`.
    emphasis: HashSet<usize>,
    strike: bool,
    /// By marker: where the line or the text without backticks ends.
    org: HashMap<char, usize>,
}

impl NoCloser {
    fn code_span(&mut self, text: &str, at: usize) -> Option<usize> {
        let run = count_ascii_run(text.as_bytes(), at, b'`');
        if self.code.get(&run).is_some_and(|&end| at < end) {
            return None;
        }
        let span = find_md_code_span(text, at);
        if span.is_none() {
            self.code.insert(run, end_of_line(text, at));
        }
        span
    }

    fn emphasis_span(&mut self, text: &str, at: usize) -> Option<usize> {
        let run = count_ascii_run(text.as_bytes(), at, b'*');
        if self.emphasis.contains(&run) || !md_emphasis_opens(text, at, run) {
            return None;
        }
        let span = find_md_emphasis_span(text, at);
        if span.is_none() {
            self.emphasis.insert(run);
        }
        span
    }

    fn strike_span(&mut self, text: &str, at: usize) -> Option<usize> {
        if self.strike || !md_strike_opens(text, at) {
            return None;
        }
        let span = find_md_strike_span(text, at);
        self.strike = span.is_none();
        span
    }

    fn org_span(&mut self, text: &str, at: usize, marker: char) -> Option<usize> {
        if self.org.get(&marker).is_some_and(|&end| at < end) || !org_span_opens(text, at, marker) {
            return None;
        }
        let span = find_org_paired_span(text, at, marker);
        if span.is_none() {
            // The search passed over code spans, a later opener may be in one.
            let line = end_of_line(text, at);
            let end = text[at..line].find('`').map_or(line, |rel| at + rel);
            self.org.insert(marker, end);
        }
        span
    }
}

fn end_of_line(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |rel| at + rel)
}

fn find_org_paired_span_post(
    text: &str,
    open_at: usize,
    marker: char,
    display_post: bool,
) -> Option<usize> {
    // pandoc org reader / org-emphasis-regexp-components defaults.
    // Border (forbidden at the inner edges) is whitespace.
    const POST: &str = " \t\n-.,:!?;'\")}[";
    // Display-math opener skip only. `\` lets `=cmd=\[` close.
    const DISPLAY_POST: &str = " \t\n-.,:!?;'\")}\\[";
    let post = if display_post { DISPLAY_POST } else { POST };

    if !org_span_opens(text, open_at, marker) {
        return None;
    }

    let after_open = open_at + marker.len_utf8();
    let mut j = after_open;
    while j < text.len() {
        let ch = text[j..].chars().next()?;
        note_split_bytes(ch.len_utf8());
        if ch == '\n' {
            return None;
        }
        // Markdown code can hold `=` / `~`; those are not Org closers.
        if ch == '`'
            && let Some(end) = find_md_code_span(text, j)
        {
            j = end;
            continue;
        }
        if ch == marker && j > after_open {
            let prev = text[..j].chars().next_back()?;
            if !prev.is_whitespace() {
                let after_close = j + marker.len_utf8();
                let post_ok =
                    after_close == text.len() || post.contains(text[after_close..].chars().next()?);
                if post_ok {
                    return Some(after_close);
                }
            }
        }
        j += ch.len_utf8();
    }
    None
}

/// Whether `marker` at `at` stands where an Org span may start.
fn org_span_opens(text: &str, at: usize, marker: char) -> bool {
    const PRE: &str = " \t\n('\"{";
    let before = text[..at].chars().next_back();
    let after = text[at + marker.len_utf8()..].chars().next();
    before.is_none_or(|c| PRE.contains(c)) && after.is_some_and(|c| !c.is_whitespace())
}

/// CommonMark flanking for `*` / `**` (and longer runs).
///
/// Edges of the text count as whitespace. A run can open when it is
/// left-flanking (and not also right-flanking unless the previous character
/// is punctuation). It closes on the nearest later run of `*` that is
/// right-flanking and satisfies the rule of three: the sum of opener and
/// closer lengths is not a multiple of 3, unless both lengths are.
fn find_md_emphasis_span(text: &str, open_at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_at) != Some(&b'*') {
        return None;
    }
    let n = count_ascii_run(bytes, open_at, b'*');
    if n == 0 {
        return None;
    }
    if !md_emphasis_opens(text, open_at, n) {
        return None;
    }

    let mut j = open_at + n;
    while j < text.len() {
        let ch = text[j..].chars().next()?;
        note_split_bytes(ch.len_utf8());
        if ch == '*' {
            let m = count_ascii_run(bytes, j, b'*');
            let c_before = md_edge_char(text, j, false);
            let c_after = md_edge_char(text, j + m, true);
            let (c_left, c_right) = md_flanking(c_before, c_after);
            let can_close = c_right && (!c_left || is_md_punctuation(c_after));
            let three_ok = !(n + m).is_multiple_of(3) || n.is_multiple_of(3);
            if can_close && three_ok && j > open_at + n {
                return Some(j + m);
            }
            j += m;
            continue;
        }
        j += ch.len_utf8();
    }
    None
}

/// Whether the run of `n` `*` at `at` can open emphasis.
fn md_emphasis_opens(text: &str, at: usize, n: usize) -> bool {
    let before = md_edge_char(text, at, false);
    let after = md_edge_char(text, at + n, true);
    let (left, right) = md_flanking(before, after);
    left && (!right || is_md_punctuation(before))
}

/// Whether the tildes at `at` can open a strikethrough.
fn md_strike_opens(text: &str, at: usize) -> bool {
    text[at..]
        .strip_prefix("~~")
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c != '~' && !c.is_whitespace())
}

/// GFM strikethrough: a run of exactly two `~` that is not followed by
/// whitespace, closed by the next exact `~~` that is not preceded by
/// whitespace.
fn find_md_strike_span(text: &str, open_at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if !md_strike_opens(text, open_at) {
        return None;
    }
    let after_open = open_at + 2;
    let mut j = after_open;
    while j < text.len() {
        let ch = text[j..].chars().next()?;
        note_split_bytes(ch.len_utf8());
        if ch == '~'
            && bytes.get(j + 1) == Some(&b'~')
            && bytes.get(j + 2) != Some(&b'~')
            && j > after_open
        {
            let prev = text[..j].chars().next_back()?;
            if !prev.is_whitespace() {
                return Some(j + 2);
            }
        }
        j += ch.len_utf8();
    }
    None
}

fn count_ascii_run(bytes: &[u8], start: usize, marker: u8) -> usize {
    let mut n = 0;
    while start + n < bytes.len() && bytes[start + n] == marker {
        n += 1;
    }
    n
}

fn md_edge_char(text: &str, byte: usize, after: bool) -> char {
    if after {
        if byte >= text.len() {
            '\n'
        } else {
            text[byte..].chars().next().unwrap_or('\n')
        }
    } else if byte == 0 {
        '\n'
    } else {
        text[..byte].chars().next_back().unwrap_or('\n')
    }
}

fn is_md_punctuation(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_punctuation()
    } else {
        !c.is_alphanumeric() && !c.is_whitespace()
    }
}

fn md_flanking(before: char, after: char) -> (bool, bool) {
    let after_ws = after.is_whitespace();
    let before_ws = before.is_whitespace();
    let after_p = is_md_punctuation(after);
    let before_p = is_md_punctuation(before);
    let left = !after_ws && (!after_p || before_ws || before_p);
    let right = !before_ws && (!before_p || after_ws || after_p);
    (left, right)
}

fn find_md_code_span(text: &str, open_at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_at) != Some(&b'`') {
        return None;
    }
    let mut n = 0usize;
    while open_at + n < bytes.len() && bytes[open_at + n] == b'`' {
        n += 1;
    }
    let mut j = open_at + n;
    while j < bytes.len() {
        note_split_bytes(1);
        if bytes[j] == b'\n' {
            return None;
        }
        if bytes[j] == b'`' {
            let mut m = 0usize;
            while j + m < bytes.len() && bytes[j + m] == b'`' {
                m += 1;
            }
            if m == n && j > open_at + n {
                return Some(j + m);
            }
            j += m;
        } else {
            j += 1;
        }
    }
    None
}

/// Byte ranges of inline tokens that wrapping must not split (links, images,
/// reference links `[text][ref]`, inline code, autolinks, math, Org `[[...]]`,
/// Org `[cite...]`, Org `[fn::…]` / `[fn:LABEL:…]`, Org `<<<...>>>` /
/// `<<...>>`, Org angular `<type:path with spaces>` (org-link-angle-re),
/// Org `{{{name}}}` / `{{{name(args)}}}`, Org timestamps
/// (`<YYYY-MM-DD…>`, `[YYYY-MM-DD…]`, ranges `--`, diary `<%%(...)>`),
/// Org latex-fragments (`\(...\)`, `$...$`, `\cmd{arg}`, `\cmd[opt]{arg}`),
/// LaTeX `\verb|...|` and the other delimiter verbs,
/// Org `src_lang{...}` / `call_name(...)`, Org brace `H_{...}` / `x^{...}`
/// (org-match-substring-regexp), RST `|fig. 1|` / `|name|_` / `|name|__`,
/// paired spans).
///
/// Ranges are half-open `[start, end)`, sorted, non-overlapping, and merged
/// when a regex match wraps a paired span.
pub fn atomic_inline_spans(text: &str) -> Vec<(usize, usize)> {
    atomic_inline_spans_in_format(text, None)
}

pub(crate) fn atomic_inline_spans_in_format(
    text: &str,
    format: Option<Format>,
) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut org_src_call_spans = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut none = NoCloser::default();
    while i < text.len() {
        if format == Some(Format::Typst)
            && let Some(end) = crate::parser::typst::typst_protected_span_end(text, i)
            && end > i
        {
            spans.push((i, end));
            i = end;
            continue;
        }
        if let Some(end) = rst_substitution_ref_span_end(text, i) {
            spans.push((i, end));
            i = end;
            continue;
        }
        if let Some(end) = org_inline_src_or_call_span_end(text, i) {
            spans.push((i, end));
            org_src_call_spans.push((i, end));
            i = end;
            continue;
        }
        if let Some(end) = org_footnote_reference_span_end(text, i) {
            spans.push((i, end));
            i = end;
            continue;
        }
        if let Some(end) = org_brace_script_span_end(text, i) {
            spans.push((i, end));
            org_src_call_spans.push((i, end));
            i = end;
            continue;
        }
        if bytes[i] == b'\\' {
            // `\verb|foo bar|` is one token. Sentence splitting already
            // hides it; width wrap still sees the restored spaces.
            if let Some(end) = latex_verb_span_end_with(text, i, &[]) {
                spans.push((i, end));
                i = end;
                continue;
            }
        }
        if bytes[i] == b'`' {
            if let Some(end) = none.code_span(text, i) {
                spans.push((i, end));
                i = end;
                continue;
            }
        } else if bytes[i] == b'=' || bytes[i] == b'~' {
            let marker = bytes[i] as char;
            if let Some(end) = none.org_span(text, i, marker) {
                spans.push((i, end));
                i = end;
                continue;
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }
    let token_regex = inline_token_regex(format);
    let mut from = 0;
    while from < text.len() {
        let Some(m) = token_regex.find_at(text, from) else {
            note_split_bytes(text.len().saturating_sub(from));
            break;
        };
        note_split_bytes(m.end().saturating_sub(from));
        let (ms, me) = (m.start(), m.end());
        if !inline_match_is_kept(text, ms, me) {
            // The closer failed its border. Try it as a new opener so
            // a real strike later on the same line is still found.
            let closer = me - 1;
            from = if closer > ms { closer } else { me };
            continue;
        }
        // Org `\<src_` / `\<call_` wins over the underline regex `_src_` /
        // `_call_` when `_src_python{...}` is an object (BOL / after
        // whitespace). Keep a regex match only when it wraps the whole
        // object (a link around the src).
        let steals_org = org_src_call_spans
            .iter()
            .any(|&(s, e)| ms < e && me > s && !(ms <= s && me >= e));
        if !steals_org {
            spans.push((ms, me));
        }
        from = me;
    }
    merge_byte_ranges(spans)
}

fn merge_byte_ranges(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if spans.len() <= 1 {
        return spans;
    }
    spans.sort_unstable_by_key(|&(start, _)| start);
    let mut out = Vec::with_capacity(spans.len());
    let mut cur = spans[0];
    for &(start, end) in &spans[1..] {
        if start <= cur.1 {
            cur.1 = cur.1.max(end);
        } else {
            out.push(cur);
            cur = (start, end);
        }
    }
    out.push(cur);
    out
}

/// Restore placeholders produced by [`protect_inline_tokens`] into each segment.
///
/// Later placeholders can wrap earlier ones (the regex pass runs after the
/// paired-span walk and may match a markdown link that already contains
/// `\x00PHn\x00`). Restore from the last index first so an outer wrapper
/// expands before its inner tokens.
pub fn restore_inline_tokens(segments: Vec<String>, placeholders: &[String]) -> Vec<String> {
    segments
        .into_iter()
        .map(|s| {
            let mut restored = String::with_capacity(s.len());
            restore_into(&mut restored, s.trim(), placeholders);
            restored
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Appends `text` with its placeholders expanded. A token holds only
/// placeholders that were made before its own.
fn restore_into(out: &mut String, text: &str, placeholders: &[String]) {
    let mut from = 0;
    while let Some(rel) = text[from..].find('\x00') {
        let at = from + rel;
        let known = placeholder_at(text, at)
            .and_then(|(idx, len)| Some((idx, len, placeholders.get(idx)?)));
        out.push_str(&text[from..at]);
        from = match known {
            Some((idx, len, original)) => {
                if original == &text[at..at + len] {
                    // The source already held this mark. It is not a token.
                    out.push_str(original);
                } else {
                    restore_into(out, original, &placeholders[..idx]);
                }
                at + len
            }
            None => {
                out.push('\x00');
                at + 1
            }
        };
    }
    out.push_str(&text[from..]);
}

impl SentenceSplitter for UnicodeSentenceSplitter {
    fn split(&self, text: &str) -> Vec<String> {
        self.split_with_tail(text, "")
    }

    fn split_with_tail(&self, source: &str, tail: &str) -> Vec<String> {
        let text = source.trim();
        if text.is_empty() {
            return vec![];
        }
        let tail = cap_probe_tail(tail);

        let (protected, placeholders) = self.protect_inline_tokens(text);

        // UAX #29 sentence bounds. `unicode_sentences()` filters
        // whitespace-only segments but also drops trailing closing
        // punctuation like `>` after a sentence-terminating `.`, which
        // clips inputs such as `Vec<...>` or `<a.>` at end-of-prose.
        // We re-collect from the unfiltered iterator and merge any
        // non-sentence tail back onto the preceding sentence.
        let raw_segments: Vec<&str> = merge_tail_punctuation(&protected);
        // `\x00PHn\x00` starts with `P` (UAX Upper). An attached token such
        // as `^{}` therefore looks like a sentence start (`".["]^{}a`).
        // A token after whitespace still starts a sentence (`End. *Bold*`).
        let raw_segments = merge_attached_placeholder_breaks(&protected, raw_segments);
        // `?` and `!` break even when the next letter is lowercase.
        // That cut has no whitespace, so it sits inside a word (`path?q`).
        // The render oracle rejects the new word. A placeholder still
        // opens a sentence (`Hello.^{} World`).
        let raw_segments = merge_breaks_inside_a_word(&protected, raw_segments);
        // A newline is an Org pre-character and a period is not. Keep a
        // break that would arm `~` / `=` only on the next pass.
        let raw_segments =
            merge_breaks_that_arm_org_spans(&protected, &placeholders, text, raw_segments);

        if raw_segments.is_empty() {
            return vec![text.to_string()];
        }

        // UAX SB8 will not break after ATerm when the next letter is
        // lowercase. Split same-line `iCloud` starts before abbreviation
        // merge so `e.g. iCloud` can rejoin.
        // The protected text and the raw slices exist for that merge.
        // Later passes own their strings. Drop the pair before those
        // copies so a long paragraph does not keep both buffers beside
        // the sentence list.
        let merged = {
            let expanded = split_before_lowercase_proper_nouns(raw_segments.iter().copied());
            // SB8 also keeps `stopped. 3 tests` joined; a number opens a
            // sentence, and the abbreviation merge below rejoins `Fig. 3`.
            let expanded = split_before_sentence_starts(&expanded, self.lowercase_starts);
            let refs: Vec<&str> = expanded.iter().map(String::as_str).collect();
            self.refine_segments_from_strs(&refs, tail)
        };
        drop(raw_segments);
        drop(protected);
        // Reattach while the segments still carry their blanks. A `*` after
        // one is a marker of its own, not a closer torn off `.`.
        let merged = reattach_leading_closer_runs(merged);
        let restored = restore_inline_tokens(merged, &placeholders);
        keep_wide_spaces(source, self.split_markup_sentences(restored))
    }
}

impl UnicodeSentenceSplitter {
    /// Apply abbreviation + delimiter-span merges to an already-segmented list.
    ///
    /// Used by the neural backend so `--neural` shares the same post-pipeline
    /// guarantees (dialogue quotes, `Dr.`, balanced spans) as the UAX path.
    pub fn refine_segments(&self, segments: Vec<String>) -> Vec<String> {
        if segments.is_empty() {
            return segments;
        }
        let refs: Vec<&str> = segments.iter().map(String::as_str).collect();
        self.refine_segments_from_strs(&refs, "")
    }

    fn refine_segments_from_strs(&self, raw_segments: &[&str], tail: &str) -> Vec<String> {
        let merged = merge_abbreviation_splits(
            raw_segments,
            &self.lang_abbrev_pattern,
            &self.lang_multi_pattern,
            &self.extra_abbreviations,
        );
        let merged = merge_quoted_punct_splits(merged);
        merge_splits_inside_delimiters(merged, tail)
    }
}

/// The quote probe reads at most [`LOOKAHEAD_RAW_MAX`] bytes past the paragraph.
fn cap_probe_tail(tail: &str) -> &str {
    if tail.len() <= LOOKAHEAD_RAW_MAX {
        return tail;
    }
    let mut end = LOOKAHEAD_RAW_MAX;
    while end > 0 && !tail.is_char_boundary(end) {
        end -= 1;
    }
    &tail[..end]
}

/// Walk the UAX #29 sentence bounds and merge any trailing non-sentence
/// segments back onto the preceding sentence. Without this glue, a prose
/// region ending in characters like `>` after a sentence-terminating `.`
/// would lose those characters: `Vec<...>` becomes `Vec<...`. The standard
/// `unicode_sentences()` filter silently discards such tails because they
/// contain no letter/digit/quote.
///
/// We never *split* further than the bounds iterator does; we only merge
/// adjacent fragments where one is a real sentence and its neighbour is
/// content-free (no alphanumeric characters). This mirrors the existing
/// `unicode_sentences()` filter rule but reattaches the tail rather than
/// dropping it.
fn merge_tail_punctuation(text: &str) -> Vec<&str> {
    use unicode_segmentation::UnicodeSegmentation;

    fn has_content(s: &str) -> bool {
        s.chars().any(|c| c.is_alphanumeric())
    }

    let bounds: Vec<&str> = text.split_sentence_bounds().collect();
    if bounds.is_empty() {
        return Vec::new();
    }

    // Build a merged Vec<&str> by walking left to right and re-slicing the
    // original `text` so we return `&str`s. The slice boundaries align
    // because `split_sentence_bounds` returns adjacent subslices.
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(bounds.len());
    let mut cursor: usize = 0;
    for seg in &bounds {
        let start = cursor;
        let end = cursor + seg.len();
        if has_content(seg) {
            merged.push((start, end));
        } else if let Some(last) = merged.last_mut() {
            // Glue onto the previous sentence.
            last.1 = end;
        } else {
            // Leading whitespace/punctuation only: preserve as a segment;
            // the downstream pipeline trims it.
            merged.push((start, end));
        }
        cursor = end;
    }

    merged.into_iter().map(|(s, e)| &text[s..e]).collect()
}

/// Drop a UAX break that exists only because a placeholder's `P` is Upper.
///
/// The break must sit on an attached `\x00PHn\x00` (no whitespace before
/// it). `".["]^{}a` is one sentence: after the token the letter is
/// lowercase. `End. *Bold* after` keeps its break: the token follows a
/// space, so it starts the next sentence. When the attached token is
/// followed by a real sentence start (`Hello.^{} World`), the break stays
/// in front of the token, which is where UAX put it.
fn merge_attached_placeholder_breaks<'a>(text: &'a str, segments: Vec<&'a str>) -> Vec<&'a str> {
    if segments.len() < 2 {
        return segments;
    }
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(segments.len());
    for seg in segments {
        let start = byte_offset(text, seg);
        let end = start + seg.len();
        if let Some(prev) = ranges.last_mut()
            && prev.1 == start
            && attached_placeholder_break_is_false(&text[prev.0..prev.1], &text[start..end])
        {
            prev.1 = end;
            continue;
        }
        ranges.push((start, end));
    }
    ranges.into_iter().map(|(s, e)| &text[s..e]).collect()
}

fn byte_offset(outer: &str, inner: &str) -> usize {
    let outer_start = outer.as_ptr().addr();
    let inner_start = inner.as_ptr().addr();
    debug_assert!(inner_start >= outer_start);
    debug_assert!(inner_start + inner.len() <= outer_start + outer.len());
    inner_start - outer_start
}

fn attached_placeholder_break_is_false(prev: &str, next: &str) -> bool {
    if prev.ends_with(char::is_whitespace) {
        return false;
    }
    let Some(after) = strip_leading_placeholders(next) else {
        return false;
    };
    !continuation_opens_sentence(after)
}

/// Text after a run of `\x00PHn\x00` marks, when `seg` starts with one.
fn strip_leading_placeholders(seg: &str) -> Option<&str> {
    let bytes = seg.as_bytes();
    let mut i = 0;
    if bytes.first() != Some(&0) {
        return None;
    }
    while i < bytes.len() && bytes[i] == 0 {
        let rest = seg.get(i + 1..)?;
        if !rest.starts_with("PH") {
            return None;
        }
        let after_ph = &rest[2..];
        let nul = after_ph.find('\x00')?;
        if nul == 0 || !after_ph[..nul].bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        i += 1 + 2 + nul + 1;
    }
    seg.get(i..)
}

fn continuation_opens_sentence(after_placeholder: &str) -> bool {
    let trimmed = after_placeholder.trim_start();
    let spaced = trimmed.len() < after_placeholder.len();
    if spaced && trimmed.starts_with(|c: char| c.is_ascii_digit()) {
        return true;
    }
    starts_sentence_after_closers(trimmed)
}

/// Drop a UAX break that lands inside a word.
///
/// A sentence cut after whitespace stays (`Done? Next`). `?` and `!`
/// also break when the next letter is lowercase and there is no space
/// (`path?q`). A period with no letter before it does the same before
/// an uppercase letter (`.S`, `1.S`). That cut is still one word.
/// `http` and `https` tokens hide their query string. Any other word
/// does not. A closer then a capital stays split (`(. aA.)A`). So does
/// `?` before `=` or `~`.
fn merge_breaks_inside_a_word<'a>(text: &'a str, segments: Vec<&'a str>) -> Vec<&'a str> {
    if segments.len() < 2 {
        return segments;
    }
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(segments.len());
    for seg in segments {
        let start = byte_offset(text, seg);
        let end = start + seg.len();
        if let Some(prev) = ranges.last_mut()
            && prev.1 == start
            && break_is_inside_a_word(&text[prev.0..prev.1], &text[start..end])
        {
            prev.1 = end;
            continue;
        }
        ranges.push((start, end));
    }
    ranges.into_iter().map(|(s, e)| &text[s..e]).collect()
}

fn break_is_inside_a_word(prev: &str, next: &str) -> bool {
    if prev.ends_with(char::is_whitespace) || next.starts_with(char::is_whitespace) {
        return false;
    }
    // `?` and `!` break before a lowercase letter. A period breaks
    // before an uppercase letter when no letter sits in front of it
    // (`.S`). A closer then a capital stays a new sentence (`(. aA.)A`).
    let Some(term) = prev.chars().last() else {
        return false;
    };
    if term != '?' && term != '!' && term != '.' {
        return false;
    }
    let Some(next_c) = next.chars().next() else {
        return false;
    };
    // `?="`=!a`` keeps the break. A newline there is Org PRE, and `=`
    // would close on the equals inside the code span.
    if matches!(next_c, '=' | '~') {
        return false;
    }
    // No space, so the mark and the next byte are one token.
    // A control byte is not a new sentence (`!\0s`, `.\u{e}W`).
    true
}

/// Drop a UAX break that exists only because the next pass would see a newline.
///
/// Org `~code~` / `=verbatim=` arm when the marker follows a pre character
/// (whitespace or `('"{`). A period is not in that class, so `.~a~` is
/// ordinary prose on this pass. UAX still breaks after the period when the
/// next letter is uppercase. The newline is a pre character, so the next
/// pass reads `~a~` as code and hides the brackets the span swallowed.
/// `.~`A`[ 0~.`` ` then splits before the leftover ticks. Keep the period
/// on the same line. A marker that already follows a pre character is
/// already code (`End. ~Code~ Next.`) and the break stays.
///
/// The closer search is the same `find_org_paired_span` the protector uses.
/// A hit is reused for later breaks that sit before that closer, and a
/// newline-free suffix with no closer is not scanned again.
fn merge_breaks_that_arm_org_spans<'a>(
    protected: &'a str,
    placeholders: &[String],
    original: &str,
    segments: Vec<&'a str>,
) -> Vec<&'a str> {
    if segments.len() < 2 {
        return segments;
    }
    const PRE: &str = " \t\n('\"{";
    let mut tilde_hit: Option<(usize, usize)> = None;
    let mut tilde_dead_at: Option<usize> = None;
    let mut eq_hit: Option<(usize, usize)> = None;
    let mut eq_dead_at: Option<usize> = None;
    let mut p_cursor = 0usize;
    let mut o_cursor = 0usize;
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(segments.len());
    for seg in segments {
        let start = byte_offset(protected, seg);
        let end = start + seg.len();
        advance_protected(protected, placeholders, &mut p_cursor, &mut o_cursor, start);
        let orig_at = o_cursor;
        let prev_ok = original[..orig_at]
            .chars()
            .next_back()
            .is_some_and(|c| !PRE.contains(c));
        let would = org_newline_would_arm(
            original,
            orig_at,
            &mut tilde_hit,
            &mut tilde_dead_at,
            &mut eq_hit,
            &mut eq_dead_at,
        );
        if prev_ok
            && would
            && let Some(prev) = ranges.last_mut()
            && prev.1 == start
        {
            prev.1 = end;
            continue;
        }
        ranges.push((start, end));
    }
    ranges.into_iter().map(|(s, e)| &protected[s..e]).collect()
}

/// Walk `protected` from `p` to `target`, keeping `o` on the matching
/// original byte. A placeholder stores the protected text it replaced,
/// including nested `\x00PHn\x00` marks, so its original width is the
/// expanded length.
fn advance_protected(
    protected: &str,
    placeholders: &[String],
    p: &mut usize,
    o: &mut usize,
    target: usize,
) {
    while *p < target {
        if let Some((idx, len)) = placeholder_at(protected, *p) {
            if *p + len > target {
                break;
            }
            match placeholders.get(idx).map(String::as_str) {
                Some(body) if body == &protected[*p..*p + len] => *o += len,
                Some(body) => *o += expanded_len(body, placeholders),
                None => *o += len,
            }
            *p += len;
            continue;
        }
        let Some(ch) = protected[*p..].chars().next() else {
            break;
        };
        let n = ch.len_utf8();
        if *p + n > target {
            break;
        }
        *o += n;
        *p += n;
    }
}

fn placeholder_at(text: &str, at: usize) -> Option<(usize, usize)> {
    if text.as_bytes().get(at) != Some(&0) {
        return None;
    }
    let rest = text.get(at + 1..)?.strip_prefix("PH")?;
    let nul = rest.find('\x00')?;
    if nul == 0 || !rest[..nul].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: usize = rest[..nul].parse().ok()?;
    Some((idx, 1 + 2 + nul + 1))
}

fn expanded_len(text: &str, placeholders: &[String]) -> usize {
    let mut i = 0usize;
    let mut n = 0usize;
    while i < text.len() {
        if let Some((idx, len)) = placeholder_at(text, i) {
            match placeholders.get(idx).map(String::as_str) {
                Some(body) if body == &text[i..i + len] => n += len,
                Some(body) => n += expanded_len(body, placeholders),
                None => n += len,
            }
            i += len;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        n += ch.len_utf8();
        i += ch.len_utf8();
    }
    n
}

fn org_newline_would_arm(
    original: &str,
    at: usize,
    tilde_hit: &mut Option<(usize, usize)>,
    tilde_dead_at: &mut Option<usize>,
    eq_hit: &mut Option<(usize, usize)>,
    eq_dead_at: &mut Option<usize>,
) -> bool {
    let marker = match original.as_bytes().get(at) {
        Some(b'~') => '~',
        Some(b'=') => '=',
        _ => return false,
    };
    let (hit, dead) = if marker == '~' {
        (tilde_hit, tilde_dead_at)
    } else {
        (eq_hit, eq_dead_at)
    };
    if dead.is_some_and(|from| at >= from) {
        return false;
    }
    if let Some(&(limit, closer)) = hit.as_ref()
        && at < limit
        && at + marker.len_utf8() < closer
        && org_opener_interior(original, at, marker)
    {
        return true;
    }
    let Some(rel_end) = find_org_paired_span(&original[at..], 0, marker) else {
        let interior = org_opener_interior(original, at, marker);
        if interior && !original[at..].contains('\n') {
            *dead = Some(at);
        }
        return false;
    };
    let closer = at + rel_end;
    // Later breaks before this closer share it. `limit` is the closer
    // byte so a break that lands on the closer itself probes again.
    *hit = Some((closer - marker.len_utf8(), closer));
    true
}

fn org_opener_interior(text: &str, at: usize, marker: char) -> bool {
    let after = at + marker.len_utf8();
    text[after..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace())
}

/// UAX SB8 refuses a break after ATerm when the next letter is lowercase.
/// A lowercase-starting proper noun (`iCloud`, `eBay`) is still a new
/// sentence. Split after `.!?` plus whitespace when the next token starts
/// lowercase and contains a later uppercase letter. Inline spans stay
/// protected, so this must run before placeholder restore.
fn split_before_lowercase_proper_nouns<'a, I>(segments: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut out = Vec::new();
    for seg in segments {
        push_lowercase_proper_noun_splits(&mut out, seg);
    }
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

fn push_lowercase_proper_noun_splits(out: &mut Vec<String>, seg: &str) {
    static START: LazyLock<Regex> = LazyLock::new(|| literal(r"[.!?]\s+[a-z]+[A-Z]"));
    // The last piece keeps its trailing blanks, so the abbreviation merge
    // still sees the UAX space before `~` / `$`.
    let mut from = 0usize;
    for found in START.find_iter(seg) {
        let end = found.start() + 1;
        let blanks = seg[end..].len() - seg[end..].trim_start().len();
        out.push(seg[from..end].trim().to_string());
        from = end + blanks;
    }
    if from < seg.len() {
        out.push(seg[from..].to_string());
    }
}

/// Split each segment after a terminator and whitespace when the next word
/// opens with a digit, or with a lowercase letter when `lowercase` is set.
/// A head with no letter (`1.` opening a list item, `...`) is not a
/// sentence, so the scan moves on to the next terminator.
/// A backslash-escaped terminator, or one inside a code span, is not a
/// sentence end.
fn split_before_sentence_starts(segments: &[String], lowercase: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(segments.len());
    for seg in segments {
        let chars: Vec<(usize, char)> = seg.char_indices().collect();
        let mut code = CodeSpans::new(seg);
        let mut from = 0usize;
        let mut i = 0usize;
        while i < chars.len() {
            let (at, c) = chars[i];
            note_split_bytes(c.len_utf8());
            if !matches!(c, '.' | '!' | '?') || escaped_punct(seg, at) || code.cover(at) {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < chars.len() && matches!(chars[j].1, '.' | '!' | '?') {
                j += 1;
            }
            let mut k = j;
            while k < chars.len() && chars[k].1.is_whitespace() {
                k += 1;
            }
            let opens = chars
                .get(k)
                .is_some_and(|&(_, n)| n.is_ascii_digit() || (lowercase && n.is_lowercase()));
            let end = chars.get(j).map_or(seg.len(), |&(at, _)| at);
            if k > j && opens && seg[from..end].chars().any(char::is_alphabetic) {
                out.push(seg[from..end].to_string());
                from = chars[k].0;
            }
            i = j.max(i + 1);
        }
        out.push(seg[from..].to_string());
    }
    out.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

fn merge_abbreviation_splits(
    segments: &[&str],
    abbrev_re: &Regex,
    multi_re: &Regex,
    extra: &[String],
) -> Vec<String> {
    let mut result: Vec<String> = Vec::with_capacity(segments.len());

    for &segment in segments {
        if let Some(prev) = result.last_mut()
            && (is_abbreviation_ending(prev, abbrev_re, multi_re, extra)
                || continues_journal_abbreviation_run(prev, segment))
        {
            push_segment_preserving_space(prev, segment);
        } else {
            result.push(segment.to_string());
        }
    }

    result
}

/// Append `piece` to `dest`, inserting a single space if neural/UAX segments
/// were trimmed and would otherwise glue `world.` + `How` into `world.How`.
///
/// Do not invent a space before a mark that was attached to the period in
/// the source. LaTeX `Eq.~\ref{}` uses `~` as a non-breaking space. Org
/// `~code~` pairing does not close before `\`, so abbreviation merge sees
/// `Eq.` + `~\ref` as two segments.
fn push_segment_preserving_space(dest: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    let next = piece.chars().next();
    let need_space = dest.chars().last().is_some_and(|c| !c.is_whitespace())
        && next.is_some_and(|c| {
            !c.is_whitespace() && (c.is_alphanumeric() || matches!(c, '"' | '\'' | '`' | '('))
        })
        // `!!a` is one UAX fragment; inventing `!! a` then splitting
        // `!! a` on the next pass is a wrap/SemBr cycle.
        && !dest.ends_with("!!")
        // After protect_inline_tokens, `.`` ` is `.` + leftover backtick
        // (`dest="…."`, `piece="`\\0PHn\\0"`). Inventing `. `` ` then
        // wrapping back is a SemBr cycle. Still invent a space when the
        // leftover ticks start a capital (`=(a=.`Aa` vs `=(a=.\n`Aa`).
        && !(dest.ends_with(['.', '!', '?'])
            && piece.starts_with('`')
            && !piece_starts_sentence_after_ticks(piece));
    if need_space {
        dest.push(' ');
    }
    dest.push_str(piece);
}

fn piece_starts_sentence_after_ticks(piece: &str) -> bool {
    let rest = piece.trim_start_matches('`');
    rest.len() < piece.len() && rest.starts_with(|c: char| c.is_uppercase())
}

/// Give a closer that was torn off its sentence back to it.
///
/// A segment right behind the previous one that begins with `*`, `_`,
/// `~`, or backticks and then whitespace closes that sentence
/// (`It works.** Next`). A run with a blank or a line break before it
/// (`2 s. ~ 5`, `* item`) stands alone and keeps the blank.
pub(crate) fn reattach_leading_closer_runs(segments: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(segments.len());
    let mut after_blank = false;
    for seg in segments {
        let attached = !after_blank && !seg.starts_with(char::is_whitespace);
        after_blank = seg.ends_with(char::is_whitespace);
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if attached
            && let Some((run, rest)) = leading_closer_run(trimmed)
            && let Some(prev) = out.last_mut()
        {
            prev.push_str(run);
            if !rest.is_empty() {
                out.push(rest.to_string());
            }
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

fn leading_closer_run(seg: &str) -> Option<(&str, &str)> {
    let bytes = seg.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b'*' | b'_' | b'~' | b'`') {
        i += 1;
    }
    if i == 0 || i >= bytes.len() || !bytes[i].is_ascii_whitespace() {
        return None;
    }
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    Some((&seg[..i], seg[j..].trim()))
}

/// Merge false splits caused by sentence punctuation inside quotes or parens.
/// E.g., `He said "wow!"` + `and left.` should stay as one sentence when
/// the next segment starts with a lowercase letter.
/// Split after `.!?` next to Markdown/Org closers, or after an RST
/// interpreted-text closer followed by `.!?`.
///
/// `**Bold sentence.** Next` is one UAX sentence because the period lives
/// inside the protected span. RST prefix `:role:`text`. puts the period
/// after the backtick; suffix `text`:role:. puts it after `:role:`.
/// `file:\S+` can also swallow the period on suffix `:file:.`, so UAX
/// sees one sentence. This post-pass runs after restore. Quotes are not
/// paired spans, so they already split. Mid-span periods (`**the end. Still bold**`)
/// have no closers after the period and stay one sentence.
fn split_after_markup_sentence_end(
    segments: Vec<String>,
    lowercase: bool,
    abbrev_re: &Regex,
    multi_re: &Regex,
    extra: &[String],
    format: Option<Format>,
) -> Vec<String> {
    let mut out = Vec::new();
    for seg in segments {
        let mut rest = seg.trim();
        while let Some((head, next)) =
            take_markup_terminal_sentence(rest, lowercase, abbrev_re, multi_re, extra, format)
        {
            out.push(head.to_string());
            rest = next;
        }
        if !rest.is_empty() {
            out.push(rest.to_string());
        }
    }
    out
}

/// The first sentence of `seg` that ends at a markup closer, and what
/// follows it.
fn take_markup_terminal_sentence<'a>(
    seg: &'a str,
    lowercase: bool,
    abbrev_re: &Regex,
    multi_re: &Regex,
    extra: &[String],
    format: Option<Format>,
) -> Option<(&'a str, &'a str)> {
    // Terminal `.!?` immediately before `**` / `*` / `_` / backticks /
    // `~~` / Org `/` `=` `+` / `](url)` / an escaped closer (`\*`), or an
    // RST interpreted-text closer then `.!?`, then whitespace, then a new
    // sentence.
    // A new sentence is an uppercase word, an opening quote plus an
    // uppercase word, or an opening backtick (a code span).
    // When lowercase starts are on, a lowercase word counts too.
    // A period inside a code span (`\`1.\``) or a backslash escape
    // (`1\.`) is not that terminator, even when a closer follows it.
    // Prefix closer is `:role:`text`. / `:domain:role:`text`. Suffix
    // closer is `text`:role:. / `text`:domain:role:. (the closer is
    // `:role:`, not the backtick). Opening ```` is not a closer. Role
    // charset has no `.` so `email:user.name:`host`. does not
    // false-split. An abbreviation before the closer
    // (`**e.g.** foo`, `[Example Inc.](url) now`) stays one sentence.
    static CAP: LazyLock<Regex> = LazyLock::new(|| {
        literal(
            r#"([.!?](?:\*{1,3}|_{1,3}|`+|~{1,2}|[/=+]|\]\([^)]*\)|\\[*_`~"'])+|:[A-Za-z][A-Za-z0-9_-]*(?::[A-Za-z][A-Za-z0-9_-]*)*:`[^`\n]+`[.!?]|`[^`\n]+`:[A-Za-z][A-Za-z0-9_-]*(?::[A-Za-z][A-Za-z0-9_-]*)*:[.!?])\s+([A-Z]|["'][A-Z]|`)"#,
        )
    });
    static CAP_LOWER: LazyLock<Regex> = LazyLock::new(|| {
        literal(
            r#"([.!?](?:\*{1,3}|_{1,3}|`+|~{1,2}|[/=+]|\]\([^)]*\)|\\[*_`~"'])+|:[A-Za-z][A-Za-z0-9_-]*(?::[A-Za-z][A-Za-z0-9_-]*)*:`[^`\n]+`[.!?]|`[^`\n]+`:[A-Za-z][A-Za-z0-9_-]*(?::[A-Za-z][A-Za-z0-9_-]*)*:[.!?])\s+([A-Za-z]|["'][A-Za-z]|`)"#,
        )
    });
    let re = if lowercase { &*CAP_LOWER } else { &*CAP };
    let mut code = CodeSpans::new(seg);
    let mut offset = 0usize;
    while offset < seg.len() {
        let c = re.captures(&seg[offset..])?;
        let head_end = offset + c.get(1)?.end();
        let rest = seg[offset + c.get(2)?.start()..].trim();
        if let Some(at) = markup_terminator_at(&seg[..head_end]) {
            // `**Bold.** Next` and `` `Code.` Next `` stay boundaries:
            // the closer's period still ends a sentence before a capital.
            // A lowercase word does not, and neither does an escaped period.
            // A backslash escapes no closer in a code span. In Org `\_ ` is an
            // entity that needs its blank.
            let escaped_closer = seg[at..head_end].contains('\\');
            let false_end = escaped_punct(seg, at)
                || (escaped_closer && format == Some(Format::Org))
                || ((escaped_closer || starts_lowercase_word(rest)) && code.cover(at))
                || (format == Some(Format::Typst)
                    && crate::parser::typst::typst_byte_in_raw(seg, at));
            if false_end {
                let step = seg[at..].chars().next().map_or(1, char::len_utf8);
                let next = at + step;
                if next <= offset {
                    return None;
                }
                offset = next;
                continue;
            }
        }
        let head = seg[..head_end].trim();
        if head.is_empty() || rest.is_empty() {
            return None;
        }
        if markup_head_is_abbreviation(head, abbrev_re, multi_re, extra) {
            return None;
        }
        // GitHub #374: `.` plus a capital looks like a markup sentence end,
        // but the backticks may sit inside a still-open quote/paren span.
        // Same protect + DelimState feed as newlines_respect_delimiter_spans.
        if markup_head_leaves_delim_span_open(head, rest, format) {
            return None;
        }
        return Some((head, rest));
    }
    None
}

/// Byte index of the `.!?` the markup-terminal pattern treated as the
/// sentence end: the punctuation immediately before the trailing closers.
fn markup_terminator_at(head: &str) -> Option<usize> {
    let bytes = head.as_bytes();
    let mut end = head.len();
    loop {
        if end == 0 {
            return None;
        }
        if bytes[end - 1] == b')'
            && let Some(open) = head[..end].rfind("](")
        {
            let dest = &head[open + 2..end];
            if dest.ends_with(')') && !dest[..dest.len() - 1].contains(')') {
                end = open;
                continue;
            }
        }
        let ch = head[..end].chars().next_back()?;
        let cut = end - ch.len_utf8();
        let core = strip_closer_escape(&head[..end], &head[..cut]);
        if core.len() < cut || matches!(ch, '*' | '_' | '`' | '~' | '/' | '=' | '+') {
            end = core.len();
            continue;
        }
        break;
    }
    let ch = head[..end].chars().next_back()?;
    if matches!(ch, '.' | '!' | '?') {
        Some(end - ch.len_utf8())
    } else {
        None
    }
}

/// True when `at` is a `.!?` preceded by an odd number of backslashes.
fn escaped_punct(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    if at == 0 || at >= bytes.len() {
        return false;
    }
    let mut i = at;
    let mut n = 0usize;
    while i > 0 && bytes[i - 1] == b'\\' {
        n += 1;
        i -= 1;
    }
    n % 2 == 1
}

/// True when `rest` opens with a lowercase word.
fn starts_lowercase_word(rest: &str) -> bool {
    rest.chars().next().is_some_and(|c| c.is_lowercase())
}

/// The Markdown backtick spans of a text, read from left to right.
///
/// The splitters ask about one full stop after another. Each question
/// reads on from the last one, so a paragraph is walked once.
struct CodeSpans<'a> {
    text: &'a str,
    read: usize,
    last: std::ops::Range<usize>,
}

impl<'a> CodeSpans<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            read: 0,
            last: 0..0,
        }
    }

    /// True when byte `at` sits inside a span. `at` never goes back.
    /// Emphasis, strike, and Org verbatim stay sentence ends before a
    /// capital (`**Bold.** Next`, `` `Code.` Next ``, `=Verbatim.= Next`).
    fn cover(&mut self, at: usize) -> bool {
        while self.read <= at && self.read < self.text.len() {
            let from = self.read;
            self.read = match find_md_code_span(self.text, from) {
                Some(end) => {
                    self.last = from..end;
                    end
                }
                None => from + 1,
            };
            // Each question reads on from the last one. Counting the step
            // makes a restart from the beginning show up as more work.
            note_split_bytes(self.read.saturating_sub(from).max(1));
        }
        self.last.start < at && at < self.last.end
    }
}

/// True when the word before the closer's period is an abbreviation
/// (`**e.g.**`, `[Example Inc.](url)`).
fn markup_head_is_abbreviation(
    head: &str,
    abbrev_re: &Regex,
    multi_re: &Regex,
    extra: &[String],
) -> bool {
    let core = strip_trailing_markup_for_abbrev(head);
    if !core.ends_with('.') {
        return false;
    }
    let last = core.split_whitespace().last().unwrap_or(core);
    let probe = last.trim_start_matches(['*', '_', '`', '~', '/', '=', '+', '[', '(']);
    if probe.is_empty() {
        return false;
    }
    is_abbreviation_ending(probe, abbrev_re, multi_re, extra)
}

fn strip_trailing_markup_for_abbrev(s: &str) -> &str {
    let mut core = s.trim_end();
    loop {
        let next = strip_md_link_suffix(core)
            .trim_end_matches(['*', '_', '`', '~', '/', '=', '+', ']', ')', '"', '\'']);
        let next = strip_closer_escape(core, next);
        if next.len() == core.len() {
            break;
        }
        core = next.trim_end();
    }
    core
}

fn strip_md_link_suffix(s: &str) -> &str {
    let Some(open) = s.rfind("](") else {
        return s;
    };
    let dest = &s[open + 2..];
    if dest.ends_with(')') { &s[..open] } else { s }
}

/// True when `head` still has an open DelimState span after inline tokens
/// are protected. Used so markup closer-split cannot invent a newline
/// inside a balanced quote (GitHub #374).
fn markup_head_leaves_delim_span_open(head: &str, rest: &str, format: Option<Format>) -> bool {
    let (protected, _) = protect_inline_tokens_in_format(head, &[], format);
    let mut state = DelimState::default();
    // `rest` holds the closer when a name letter sits in `head`
    // (`'See d'Artagnan today.** Next he left.'`).
    state.feed_with_tail(&protected, rest);
    state.is_inside()
}

fn merge_quoted_punct_splits(segments: Vec<String>) -> Vec<String> {
    let mut result: Vec<String> = Vec::with_capacity(segments.len());

    for segment in segments {
        if let Some(prev) = result.last_mut()
            // Previous segment ends with punctuation + closing quote/paren
            && QUOTED_PUNCT_END_RE.is_match(prev.trim_end())
            // Next segment starts with lowercase (continuation, not new sentence)
            && segment.trim_start().starts_with(char::is_lowercase)
        {
            push_segment_preserving_space(prev, &segment);
        } else {
            result.push(segment);
        }
    }

    result
}

/// Append `` `Capital `` onto a segment that already ends in `.!?`.
/// No space: a space is a new UAX boundary.
fn glue_tick_capital_after_punct(result: &mut Vec<String>, segment: &str) -> bool {
    if !result.last().is_some_and(|last| {
        last.ends_with(['.', '!', '?']) && piece_starts_sentence_after_ticks(segment)
    }) {
        return false;
    }
    if let Some(last) = result.last_mut() {
        last.push_str(segment);
    } else {
        result.push(segment.to_string());
    }
    true
}

/// How many bytes after a chunk an apostrophe probe may read.
///
/// A quotation rarely reaches past the paragraph, and a probe runs once
/// per ambiguous apostrophe while a span is open. The cap bounds the cost
/// of each probe on a long paragraph. A run of whitespace spends one byte
/// of it, see [`tail_cost`].
const LOOKAHEAD_TAIL_MAX: usize = 8192;

/// Raw bytes a tail read may cover, however much whitespace is present.
///
/// Whitespace is cheap in the budget, so this bounds the bytes a probe
/// walks and the window it copies. A window with more than seven times
/// [`LOOKAHEAD_TAIL_MAX`] bytes of surplus whitespace is cut here, and it
/// can read differently once a rewrite has collapsed that whitespace.
pub(crate) const LOOKAHEAD_RAW_MAX: usize = LOOKAHEAD_TAIL_MAX * 8;

/// Bytes of budget, counted back from the end of a window, in which a
/// finished apostrophe still counts as an event.
///
/// A window cut by the budget may hide the closer of the quotation that
/// follows the apostrophe, and a probe that read a little further would
/// see it. An apostrophe this near the end is treated as a possible
/// closer, so the name letter stays. The band is counted like the tail,
/// so a rewrite that collapses whitespace does not move an apostrophe in
/// or out of it.
const APOSTROPHE_CUT: usize = 21;

/// Bytes of a probe window that [`plain_quote_event_ahead`] reads.
const EVENT_SCAN: usize = 64;

/// True when a quote event sits in the first [`EVENT_SCAN`] bytes of
/// [`bytes[start..end]`] and every reading counts it.
///
/// A `'` is an event unless it is half of a LaTeX `''` or an escaped `\'`, or
/// letters touch it on both sides. This one is none of those: the bytes
/// around it are not `'` or a backslash, and one side is ASCII and not
/// alphanumeric (or the window ends there). The plan and the two-reading
/// probe both answer "keep" for a window that holds an event, so the
/// answer is known without building the plan. The byte at `start` is
/// skipped because its neighbour is outside the window.
fn plain_quote_event_ahead(bytes: &[u8], start: usize, end: usize) -> bool {
    let end = end.min(bytes.len());
    let stop = end.min(start.saturating_add(EVENT_SCAN));
    let mut at = start.saturating_add(1);
    while at < stop {
        if bytes[at] == b'\'' {
            let prev = bytes[at - 1];
            let next = bytes.get(at + 1).copied();
            let side = |byte: u8| byte.is_ascii() && !byte.is_ascii_alphanumeric();
            if prev != b'\''
                && prev != b'\\'
                && next != Some(b'\'')
                && (side(prev) || next.is_none_or(side))
            {
                return true;
            }
        }
        at += 1;
    }
    false
}

/// What `ch` spends of the lookahead budget.
///
/// A wrap, a join and a trim rewrite whitespace and nothing else: a run
/// of it becomes one space or one newline. A budget in raw bytes would
/// reach a different word on pass 2, so a closer near the cap
/// would be seen on one pass and missed on the other. Here a run spends
/// one byte, on its first char, and every other char spends its UTF-8
/// width. `after_ws` says whether the char before `ch` is whitespace.
#[inline]
fn tail_cost(ch: char, after_ws: bool) -> usize {
    if ch.is_whitespace() {
        usize::from(!after_ws)
    } else {
        ch.len_utf8()
    }
}

/// The char that starts at `at` in `text` and its width in bytes, or `None`
/// when `at` is out of bounds or not on a UTF-8 character boundary.
#[inline]
fn char_at(text: &str, at: usize) -> Option<(char, usize)> {
    let &byte = text.as_bytes().get(at)?;
    if byte < 0x80 {
        Some((char::from(byte), 1))
    } else {
        let ch = text.get(at..)?.chars().next()?;
        Some((ch, ch.len_utf8()))
    }
}

/// Whitespace bytes below U+0080, matching `char::is_whitespace`.
#[inline]
fn ascii_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Walk on from `end` while the budget lasts.
///
/// `content` is what the chars before `end` in the tail have spent and
/// `after_ws` says whether the char before `end` is whitespace. The walk
/// stops before the first char that would overspend the budget or cross
/// `raw_limit`. It returns the new end, the budget spent and whether the
/// last char is whitespace. A single-byte run is taken in one step: a
/// whitespace run spends one byte, and every other byte spends one.
fn extend_tail(
    text: &str,
    mut end: usize,
    mut content: usize,
    mut after_ws: bool,
    raw_limit: usize,
) -> (usize, usize, bool) {
    let limit = raw_limit.min(text.len());
    let bytes = text.as_bytes();
    while end < limit {
        let byte = bytes[end];
        if byte < 0x80 {
            if ascii_ws(byte) {
                let cost = usize::from(!after_ws);
                if content + cost > LOOKAHEAD_TAIL_MAX {
                    break;
                }
                content += cost;
                end += 1;
                while end < limit && bytes[end] < 0x80 && ascii_ws(bytes[end]) {
                    end += 1;
                }
                after_ws = true;
            } else {
                let room = LOOKAHEAD_TAIL_MAX.saturating_sub(content);
                let raw_room = limit - end;
                let mut n = 0usize;
                while n < room && n < raw_room {
                    let next = bytes[end + n];
                    if next >= 0x80 || ascii_ws(next) {
                        break;
                    }
                    n += 1;
                }
                if n == 0 {
                    break;
                }
                content += n;
                end += n;
                after_ws = false;
            }
        } else {
            let Some((ch, width)) = char_at(text, end) else {
                break;
            };
            let cost = tail_cost(ch, after_ws);
            if content + cost > LOOKAHEAD_TAIL_MAX || end + width > limit {
                break;
            }
            content += cost;
            end += width;
            after_ws = ch.is_whitespace();
        }
    }
    (end, content, after_ws)
}

/// Budget spent by `text[at..end]`, and whether the last char is whitespace.
fn spent_through(text: &str, mut at: usize, end: usize, mut after_ws: bool) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut spent = 0usize;
    while at < end {
        let byte = bytes[at];
        if byte < 0x80 {
            if ascii_ws(byte) {
                spent += usize::from(!after_ws);
                at += 1;
                while at < end && bytes[at] < 0x80 && ascii_ws(bytes[at]) {
                    at += 1;
                }
                after_ws = true;
            } else {
                let mut n = 0usize;
                while at + n < end {
                    let next = bytes[at + n];
                    if next >= 0x80 || ascii_ws(next) {
                        break;
                    }
                    n += 1;
                }
                spent += n;
                at += n;
                after_ws = false;
            }
        } else {
            let Some((ch, width)) = char_at(text, at) else {
                break;
            };
            spent += tail_cost(ch, after_ws);
            after_ws = ch.is_whitespace();
            at += width;
        }
    }
    (spent, after_ws)
}

/// The longest prefix of `tail` that the budget covers.
///
/// `after_ws` says whether the char before the tail is whitespace, so a
/// run that began before the tail is not counted twice.
fn capped_tail(after_ws: bool, tail: &str) -> &str {
    let (end, _, _) = extend_tail(tail, 0, 0, after_ws, LOOKAHEAD_RAW_MAX);
    &tail[..end]
}

/// The text that follows a chunk, as far as a probe may read it.
///
/// `cut` is true when the cap stopped the window short of more
/// content. See [`has_content_after`].
#[derive(Clone, Copy)]
struct TailView<'a> {
    text: &'a str,
    cut: bool,
}

/// True when text that is not whitespace follows byte `end` of `text`.
///
/// The window that ends at `end` is cut when this holds. A window cut
/// by the cap cannot show every closer, so a name letter keeps its
/// apostrophe. A window that reaches the end of the text can. Only
/// content counts, so a trailing newline never changes the answer
/// between the first pass and the second.
fn has_content_after(text: &str, end: usize) -> bool {
    !text[end..].trim_start().is_empty()
}

/// Closers of `)`, `]`, and `}` in a moving window.
///
/// The window is the chunk plus a tail that spends at most
/// [`LOOKAHEAD_TAIL_MAX`] bytes of budget. Nothing is read until a name
/// letter asks, and each later ask only reads the bytes the window gained
/// or left behind.
struct CloserWindow<'a> {
    bytes: &'a [u8],
    start: usize,
    end: usize,
    paren: u32,
    bracket: u32,
    brace: u32,
    ready: bool,
    /// Start of the tail whose cap is cached in [`Self::cap_end`].
    cap_start: usize,
    /// End of that cap, on a char boundary.
    cap_end: usize,
    /// Budget the chars in the cached tail have spent.
    cap_content: usize,
    /// Whether the char before [`Self::cap_start`] is whitespace.
    cap_start_after_ws: bool,
    /// Whether the char before [`Self::cap_end`] is whitespace.
    cap_end_after_ws: bool,
    cap_ready: bool,
}

impl<'a> CloserWindow<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            start: 0,
            end: 0,
            paren: 0,
            bracket: 0,
            brace: 0,
            ready: false,
            cap_start: 0,
            cap_end: 0,
            cap_content: 0,
            cap_start_after_ws: false,
            cap_end_after_ws: false,
            cap_ready: false,
        }
    }

    /// End index of the capped tail that starts at `tail_at` in `full`.
    ///
    /// Calls move forward through one paragraph. The first call reads the
    /// cap. Each later call gives back the budget of the chars that left
    /// the window and reads the chars that entered it. A call that jumps
    /// past the window, or back before it, reads the cap again.
    fn capped_tail_end(&mut self, full: &str, tail_at: usize) -> usize {
        let tail_at = tail_at.min(full.len());
        if !self.cap_ready || tail_at < self.cap_start || tail_at > self.cap_end {
            let after_ws = full[..tail_at]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
            let raw_limit = tail_at.saturating_add(LOOKAHEAD_RAW_MAX);
            let (end, content, end_after_ws) = extend_tail(full, tail_at, 0, after_ws, raw_limit);
            self.cap_start = tail_at;
            self.cap_end = end;
            self.cap_content = content;
            self.cap_start_after_ws = after_ws;
            self.cap_end_after_ws = end_after_ws;
            self.cap_ready = true;
            return end;
        }
        if tail_at > self.cap_start {
            let (spent, after_ws) =
                spent_through(full, self.cap_start, tail_at, self.cap_start_after_ws);
            self.cap_content = self.cap_content.saturating_sub(spent);
            self.cap_start = tail_at;
            self.cap_start_after_ws = after_ws;
        }
        let raw_limit = self.cap_start.saturating_add(LOOKAHEAD_RAW_MAX);
        let (end, content, end_after_ws) = extend_tail(
            full,
            self.cap_end,
            self.cap_content,
            self.cap_end_after_ws,
            raw_limit,
        );
        self.cap_end = end;
        self.cap_content = content;
        self.cap_end_after_ws = end_after_ws;
        end
    }

    fn range(bytes: &[u8], start: usize, end: usize) -> (u32, u32, u32) {
        let mut paren = 0u32;
        let mut bracket = 0u32;
        let mut brace = 0u32;
        for byte in &bytes[start..end] {
            match byte {
                b')' => paren = paren.saturating_add(1),
                b']' => bracket = bracket.saturating_add(1),
                b'}' => brace = brace.saturating_add(1),
                _ => {}
            }
        }
        (paren, bracket, brace)
    }

    fn counts(&mut self, start: usize, end: usize) -> (u32, u32, u32) {
        let end = end.min(self.bytes.len()).max(start.min(self.bytes.len()));
        let start = start.min(end);
        if !self.ready || start < self.start {
            let counts = Self::range(self.bytes, start, end);
            self.store(start, end, counts);
            return counts;
        }
        if start >= self.end {
            let counts = Self::range(self.bytes, start, end);
            self.store(start, end, counts);
            return counts;
        }
        if start > self.start {
            let (paren, bracket, brace) = Self::range(self.bytes, self.start, start);
            self.paren = self.paren.saturating_sub(paren);
            self.bracket = self.bracket.saturating_sub(bracket);
            self.brace = self.brace.saturating_sub(brace);
            self.start = start;
        }
        if end > self.end {
            let (paren, bracket, brace) = Self::range(self.bytes, self.end, end);
            self.paren = self.paren.saturating_add(paren);
            self.bracket = self.bracket.saturating_add(bracket);
            self.brace = self.brace.saturating_add(brace);
            self.end = end;
        } else if end < self.end {
            let (paren, bracket, brace) = Self::range(self.bytes, end, self.end);
            self.paren = self.paren.saturating_sub(paren);
            self.bracket = self.bracket.saturating_sub(bracket);
            self.brace = self.brace.saturating_sub(brace);
            self.end = end;
        }
        (self.paren, self.bracket, self.brace)
    }

    fn store(&mut self, start: usize, end: usize, counts: (u32, u32, u32)) {
        self.start = start;
        self.end = end;
        self.paren = counts.0;
        self.bracket = counts.1;
        self.brace = counts.2;
        self.ready = true;
    }

    /// True when an open paren, bracket, or brace has fewer closers than
    /// its depth in `[start, end)`.
    #[inline]
    fn outlives(&mut self, start: usize, end: usize, paren: i32, bracket: i32, brace: i32) -> bool {
        if paren <= 0 && bracket <= 0 && brace <= 0 {
            return false;
        }
        if start > self.bytes.len() {
            return false;
        }
        let (paren_ahead, bracket_ahead, brace_ahead) = self.counts(start, end);
        (paren > 0 && paren_ahead < paren as u32)
            || (bracket > 0 && bracket_ahead < bracket as u32)
            || (brace > 0 && brace_ahead < brace as u32)
    }
}

/// A set of byte offsets, one bit each, allocated on the first insert.
///
/// An empty set costs no memory. A full one costs one bit per byte of the
/// paragraph it indexes.
#[derive(Debug, Default)]
struct BitSet {
    words: Vec<u64>,
    len: usize,
}

impl BitSet {
    fn with_len(len: usize) -> Self {
        Self {
            words: Vec::new(),
            len,
        }
    }

    fn ensure(&mut self) {
        if self.words.is_empty() {
            self.words = vec![0; self.len / 64 + 1];
        }
    }

    fn set(&mut self, at: usize) {
        if at >= self.len {
            return;
        }
        self.ensure();
        self.words[at / 64] |= 1u64 << (at % 64);
    }

    /// Set every offset in `[start, end)`.
    fn set_range(&mut self, start: usize, end: usize) {
        let end = end.min(self.len);
        if start >= end {
            return;
        }
        self.ensure();
        let first = start / 64;
        let last = (end - 1) / 64;
        for (index, slot) in self.words.iter_mut().enumerate().take(last + 1).skip(first) {
            let mut mask = !0u64;
            if index == first {
                mask &= !0u64 << (start % 64);
            }
            if index == last {
                let bits = end - index * 64;
                if bits < 64 {
                    mask &= (1u64 << bits) - 1;
                }
            }
            *slot |= mask;
        }
    }

    fn contains(&self, at: usize) -> bool {
        if at >= self.len {
            return false;
        }
        let word = self.words.get(at / 64).copied().unwrap_or(0);
        ((word >> (at % 64)) & 1) == 1
    }

    /// True when any offset in `[start, end)` is set.
    fn any_in(&self, start: usize, end: usize) -> bool {
        let end = end.min(self.len);
        if self.words.is_empty() || start >= end {
            return false;
        }
        let first = start / 64;
        let last = (end - 1) / 64;
        for (index, slot) in self.words.iter().enumerate().take(last + 1).skip(first) {
            let mut word = *slot;
            if index == first {
                word &= !0u64 << (start % 64);
            }
            if index == last {
                let bits = end - index * 64;
                if bits < 64 {
                    word &= (1u64 << bits) - 1;
                }
            }
            if word != 0 {
                return true;
            }
        }
        false
    }
}

/// One pass over a paragraph, kept as three bit sets.
///
/// A later balance ask reads the bits of its own window and never feeds
/// the tail again. The sets are built on the first ask, belong to one
/// state, and are freed with it. Nothing outlives the paragraph.
/// The cost is one bit per paragraph byte for each set that has a member.
#[derive(Debug)]
struct ProbePlan {
    /// Offsets of every `'` that opens, closes, or equalizes a quote.
    events: BitSet,
    /// Offsets inside a multi-character token.
    /// A window that ends on one of them is not this plan's window.
    cuts: BitSet,
    /// Offsets at which a paren, bracket, brace, or non-ASCII quote is open.
    inside: BitSet,
}

impl ProbePlan {
    fn build(full: &str, latex_closers: Option<i32>) -> Self {
        let mut state = DelimState {
            latex_closers_ahead: latex_closers,
            latex_closers_budget: latex_closers,
            resolving: true,
            ..DelimState::default()
        };
        let mut sink = ProbeSink::new(full.len() + 1);
        state.feed_recording(full, &mut sink);
        sink.into_plan()
    }

    /// A quote event in `[start, end)` is a closer the cap can see.
    /// Seeing one keeps the name letter. Seeing none closes it only when
    /// no other delimiter is open at `end`. That covers "no closer
    /// anywhere". A name letter whose window the cap cut never asks, so
    /// "the closer sits at byte 8192" keeps the name letter.
    ///
    /// The plan was recorded with the whole paragraph, so it knows the
    /// character after every apostrophe. A window cut by the cap does
    /// not. An apostrophe on the last byte of the window therefore counts
    /// as an event, as it does in [`DelimState::balances_slow`].
    fn balances(&self, full: &str, start: usize, end: usize) -> Option<bool> {
        if self.cuts.contains(start) || self.cuts.contains(end) {
            return None;
        }
        let end = end.max(start);
        if ends_on_cut_apostrophe(full, start, end)
            || self.events.any_in(start, end)
            || cut_short_apostrophe(full, start, end)
        {
            return Some(false);
        }
        Some(!self.inside.contains(end))
    }
}

/// True when `[start, end)` ends on an apostrophe whose next character
/// the window cannot see.
///
/// The second half of a LaTeX `''` and an escaped `\'` are not apostrophes
/// here. The window start never counts: byte `start - 1` is the name
/// letter's own apostrophe.
fn ends_on_cut_apostrophe(full: &str, start: usize, end: usize) -> bool {
    let bytes = full.as_bytes();
    if end <= start || end > bytes.len() || bytes[end - 1] != b'\'' {
        return false;
    }
    !(end - 1 > start && matches!(bytes[end - 2], b'\'' | b'\\'))
}

/// True when `[start, end)` holds a finished apostrophe in its last
/// [`APOSTROPHE_CUT`] bytes of budget and no quote follows it there.
///
/// The band is counted like the tail, a whitespace run as one byte, see
/// [`band_start`]. The next character is read only inside the window. An
/// apostrophe on the last byte has no next character and is
/// [`ends_on_cut_apostrophe`].
fn cut_short_apostrophe(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    if end > bytes.len() || start >= end {
        return false;
    }
    let mut i = band_start(text, start, end);
    while i < end {
        if bytes[i] != b'\'' || !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let next = text[i + 1..end].chars().next();
        let later = &text[i + 1..end];
        if next.is_some_and(|c| c.is_alphanumeric())
            && !later.bytes().any(|byte| byte == b'\'' || byte == b'"')
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Where the last [`APOSTROPHE_CUT`] bytes of budget of the window
/// [`text[start..end]`] begin.
///
/// A whitespace run spends one byte, as it does in [`tail_cost`], so a
/// rewrite of whitespace leaves those words inside the band.
fn band_start(text: &str, start: usize, end: usize) -> usize {
    let mut spent = 0usize;
    let mut at = end;
    let mut later_ws = false;
    while at > start {
        let Some(ch) = text[start..at].chars().next_back() else {
            break;
        };
        let cost = if ch.is_whitespace() {
            usize::from(!later_ws)
        } else {
            ch.len_utf8()
        };
        if spent + cost > APOSTROPHE_CUT {
            break;
        }
        spent += cost;
        at -= ch.len_utf8();
        later_ws = ch.is_whitespace();
    }
    at
}

struct ProbeSink {
    events: BitSet,
    cuts: BitSet,
    inside: BitSet,
    /// Start of the open stretch where a non-ASCII-quote delimiter is open.
    inside_from: Option<usize>,
    shared_inside: bool,
}

impl ProbeSink {
    fn new(len: usize) -> Self {
        Self {
            events: BitSet::with_len(len),
            cuts: BitSet::with_len(len),
            inside: BitSet::with_len(len),
            inside_from: None,
            shared_inside: false,
        }
    }

    fn note_event(&mut self, at: usize) {
        self.events.set(at);
    }

    fn note_cut(&mut self, at: usize) {
        self.cuts.set(at);
    }

    fn note_shared(&mut self, consumed: usize, inside: bool) {
        if inside == self.shared_inside {
            return;
        }
        self.shared_inside = inside;
        if inside {
            self.inside_from = Some(consumed);
        } else if let Some(from) = self.inside_from.take() {
            self.inside.set_range(from, consumed);
        }
    }

    fn into_plan(mut self) -> ProbePlan {
        if let Some(from) = self.inside_from.take() {
            let end = self.inside.len;
            self.inside.set_range(from, end);
        }
        ProbePlan {
            events: self.events,
            cuts: self.cuts,
            inside: self.inside,
        }
    }
}

/// True when a resolving probe sees this `'` as a quote event.
///
/// A name letter and a contraction are not events. Every other `'` opens
/// or closes a quote, or leaves both readings closed.
fn is_quote_event(prev: Option<char>, before: Option<char>, next: Option<char>) -> bool {
    let prev_alnum = prev.is_some_and(|c| c.is_alphanumeric());
    let next_alnum = next.is_some_and(|c| c.is_alphanumeric());
    if prev_alnum && next_alnum {
        return !is_leading_name_apostrophe(prev, before) && next.is_some_and(|c| c.is_uppercase());
    }
    true
}

struct Anchor<'bytes, 'win> {
    abs: usize,
    chunk_len: usize,
    full: &'bytes str,
    window: &'win mut CloserWindow<'bytes>,
}

fn paragraph_needs_a_joined_copy(segments: &[String]) -> bool {
    segments.iter().any(|segment| {
        segment.bytes().any(|byte| {
            byte >= 0x80
                || matches!(
                    byte,
                    b'\'' | b'"' | b'`' | b'\\' | b'(' | b')' | b'[' | b']' | b'{' | b'}'
                )
        })
    })
}

#[cfg(test)]
thread_local! {
    static SEGMENT_VECS_LIVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SEGMENT_VEC_DEAD_BEFORE_RESULT: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// The piece vector. Dropping it before `result` is built is the memory fix.
struct SegmentVec(Vec<String>);

impl Drop for SegmentVec {
    fn drop(&mut self) {
        #[cfg(test)]
        SEGMENT_VECS_LIVE.with(|live| live.set(live.get().saturating_sub(1)));
    }
}

impl SegmentVec {
    fn new(segments: Vec<String>) -> Self {
        #[cfg(test)]
        SEGMENT_VECS_LIVE.with(|live| live.set(live.get() + 1));
        Self(segments)
    }
}

fn merge_splits_inside_delimiters(segments: Vec<String>, tail: &str) -> Vec<String> {
    // The closer window and the quote plan read past a piece boundary.
    // A paragraph with none of those bytes never reads a joined copy.
    // One piece moves into the join. More than one piece that does need
    // it is joined once and dropped before the loop builds `result`, so the
    // pieces, `full` and `result` are never all alive together.
    // `tail` is the document after this paragraph. It is not a segment,
    // so a closer past a blank line stays in the window and out of the output.
    if segments.len() != 1 && !paragraph_needs_a_joined_copy(&segments) {
        return merge_splits_piece_by_piece(segments);
    }
    // Lengths are u32 so a hundred thousand pieces do not keep a pair of
    // machine words beside the joined text. A piece of 4 GiB or more has
    // no u32 length, so its paragraph is fed piece by piece.
    let Some(lengths) = piece_lengths(segments.iter().map(String::len)) else {
        return merge_splits_piece_by_piece(segments);
    };
    let mut full = match <[String; 1]>::try_from(segments) {
        Ok([only]) => only,
        Err(segments) => {
            let tracked = SegmentVec::new(segments);
            // The tail joins the paragraph below, so reserve it here. A push on
            // an exactly sized copy would grow it to twice its size.
            let total: usize = lengths.iter().map(|len| *len as usize).sum();
            let mut joined = String::with_capacity(total + tail.len());
            for segment in &tracked.0 {
                joined.push_str(segment);
            }
            drop(tracked);
            #[cfg(test)]
            SEGMENT_VEC_DEAD_BEFORE_RESULT.with(|flag| {
                flag.set(SEGMENT_VECS_LIVE.with(|live| live.get() == 0));
            });
            joined
        }
    };
    if !tail.is_empty() {
        full.reserve_exact(tail.len());
        full.push_str(tail);
    }
    let mut result: Vec<String> = Vec::with_capacity(lengths.len());
    let mut state = DelimState::for_text(&full);
    let mut window = CloserWindow::new(full.as_bytes());
    let mut start = 0usize;

    for len in lengths {
        let end = start + len as usize;
        // Each feed passes the text after it, so an apostrophe sees a
        // closer in a later segment (`'See d'Artagnan today. He left.'`).
        let segment = &full[start..end];
        if state.is_inside() {
            if let Some((closers, rest)) = split_closers_then_new_sentence(&state, segment) {
                if let Some(last) = result.last_mut() {
                    push_segment_preserving_space(last, closers);
                } else {
                    result.push(closers.to_string());
                }
                state.feed_anchored(closers, start, &full, &mut window);
                if !rest.is_empty() {
                    result.push(rest.to_string());
                    let rest_at = start + segment.len() - rest.len();
                    state.feed_anchored(rest, rest_at, &full, &mut window);
                }
                start = end;
                continue;
            }
            // `.` + leftover `` `Capital `` is a UAX break. A newline here
            // sits inside the open span (`""`A`"`a`.`A"`). Glue with no
            // invented space.
            if glue_tick_capital_after_punct(&mut result, segment) {
                state.feed_anchored(segment, start, &full, &mut window);
                start = end;
                continue;
            }
            if let Some(last) = result.last_mut() {
                push_segment_preserving_space(last, segment);
            } else {
                result.push(segment.to_string());
            }
        } else if glue_tick_capital_after_punct(&mut result, segment) {
            // `=(a=` is an org span once a newline precedes `=`, so the
            // paren is hidden and this arm must glue the same ticks.
            state.feed_anchored(segment, start, &full, &mut window);
            start = end;
            continue;
        } else {
            result.push(segment.to_string());
        }
        state.feed_anchored(segment, start, &full, &mut window);
        start = end;
    }

    result
}

/// The length of each piece as a u32, or `None` when one does not fit.
fn piece_lengths(lengths: impl ExactSizeIterator<Item = usize>) -> Option<Vec<u32>> {
    let mut out = Vec::with_capacity(lengths.len());
    for len in lengths {
        out.push(u32::try_from(len).ok()?);
    }
    Some(out)
}

/// Merge pieces that never ask the closer window or the quote plan.
///
/// Feeding each piece is the same state as feeding their join, and the
/// join is not allocated.
fn merge_splits_piece_by_piece(segments: Vec<String>) -> Vec<String> {
    let mut result: Vec<String> = Vec::with_capacity(segments.len());
    let mut state = DelimState::for_segments(&segments);

    for segment in segments {
        if state.is_inside() {
            if let Some((closers, rest)) = split_closers_then_new_sentence(&state, &segment) {
                if let Some(last) = result.last_mut() {
                    push_segment_preserving_space(last, closers);
                } else {
                    result.push(closers.to_string());
                }
                state.feed(closers);
                if !rest.is_empty() {
                    result.push(rest.to_string());
                    state.feed(rest);
                }
                continue;
            }
            if glue_tick_capital_after_punct(&mut result, &segment) {
                state.feed(&segment);
                continue;
            }
            if let Some(last) = result.last_mut() {
                push_segment_preserving_space(last, &segment);
            } else {
                result.push(segment.clone());
            }
        } else if glue_tick_capital_after_punct(&mut result, &segment) {
            state.feed(&segment);
            continue;
        } else {
            result.push(segment.clone());
        }
        state.feed(&segment);
    }

    result
}

/// Leading span closers that finish the open delimiter, then a new sentence.
///
/// Walk shortest closer prefix that leaves `state` outside. A greedy take
/// of every `is_span_closer` char would feed `)"` and toggle the ASCII
/// quote back open, so `(. aA. )"A` never peels (GitHub #266 leftover).
fn split_closers_then_new_sentence<'a>(
    state: &DelimState,
    segment: &'a str,
) -> Option<(&'a str, &'a str)> {
    for (i, ch) in segment.char_indices() {
        if !is_span_closer(ch) {
            break;
        }
        let end = i + ch.len_utf8();
        let mut probe = state.clone();
        probe.feed(&segment[..end]);
        if probe.is_inside() {
            continue;
        }
        let rest = segment[end..].trim_start();
        if starts_sentence_after_closers(rest) {
            return Some((&segment[..end], rest));
        }
    }
    None
}

fn is_span_closer(ch: char) -> bool {
    matches!(
        ch,
        ')' | ']' | '}' | '"' | '\'' | '\u{201D}' | '\u{2019}' | '\u{00BB}'
    )
}

fn starts_sentence_after_closers(rest: &str) -> bool {
    let mut chars = rest.chars();
    match chars.next() {
        Some(c) if c.is_uppercase() => true,
        Some('"' | '\'' | '\u{201C}' | '\u{2018}' | '\u{00AB}') => {
            chars.next().is_some_and(|c| c.is_uppercase())
        }
        _ => false,
    }
}

/// Tracks delimiter nesting for span-aware sentence merging and invariants.
/// Public to tests so property checks can share the exact production logic.
#[derive(Debug, Default, Clone)]
pub struct DelimState {
    ascii_double_open: bool,
    /// Dialogue-style ASCII single quotes (`'Hello.'`), not apostrophes.
    ascii_single_open: bool,
    curly_double_depth: i32,
    curly_single_depth: i32,
    guillemet_depth: i32,
    latex_quote_depth: i32,
    paren_depth: i32,
    bracket_depth: i32,
    brace_depth: i32,
    /// Last character fed (survives chunk boundaries for apostrophe heuristics).
    last_char: Option<char>,
    /// Character before [`Self::last_char`]. Name-prefix apostrophes
    /// (`O'Brien`) need the boundary before the letter that precedes `'`.
    penultimate_char: Option<char>,
    /// When the previous chunk ended in `\`, the next `"` / `'` is escaped.
    pending_escape: bool,
    /// LaTeX `''` closers still ahead in the text, when known.
    /// A ```` with no `''` left to close it is literal, as an unmatched
    /// backtick run is in CommonMark, so it opens no span.
    latex_closers_ahead: Option<i32>,
    /// The closer budget from [`Self::for_text`], before this state
    /// consumes any `''`. A balance plan replays the paragraph with it.
    latex_closers_budget: Option<i32>,
    /// A balance probe is running. Ambiguous apostrophes keep the
    /// historical rule so the probe does not look ahead again.
    resolving: bool,
    /// Balance asks for this paragraph. Built on the first ask.
    plan: Option<Arc<ProbePlan>>,
}

impl DelimState {
    /// A state that knows how many `''` closers `text` holds, so a
    /// ```` with none left after it stays literal.
    pub fn for_text(text: &str) -> Self {
        let mut probe = DelimState {
            latex_closers_ahead: Some(0),
            // Only the `''` tally is kept. Apostrophe probes would rescan
            // the paragraph and then be thrown away.
            resolving: true,
            ..DelimState::default()
        };
        probe.feed(text);
        let closers = -probe.latex_closers_ahead.unwrap_or(0);
        DelimState {
            latex_closers_ahead: Some(closers),
            latex_closers_budget: Some(closers),
            ..DelimState::default()
        }
    }

    /// Same budget as [`Self::for_text`] on the pieces joined, without the join.
    fn for_segments(segments: &[String]) -> Self {
        let mut probe = DelimState {
            latex_closers_ahead: Some(0),
            resolving: true,
            ..DelimState::default()
        };
        for segment in segments {
            probe.feed(segment);
        }
        let closers = -probe.latex_closers_ahead.unwrap_or(0);
        DelimState {
            latex_closers_ahead: Some(closers),
            latex_closers_budget: Some(closers),
            ..DelimState::default()
        }
    }

    pub fn is_inside(&self) -> bool {
        self.ascii_single_open || self.shared_inside()
    }

    fn shared_inside(&self) -> bool {
        self.ascii_double_open
            || self.curly_double_depth > 0
            || self.curly_single_depth > 0
            || self.guillemet_depth > 0
            || self.latex_quote_depth > 0
            || self.paren_depth > 0
            || self.bracket_depth > 0
            || self.brace_depth > 0
    }

    /// Feed `text` and update nesting. Used both in the splitter merge pass
    /// and in regression/property tests that assert formatted output never
    /// places a newline while still inside a span.
    pub fn feed(&mut self, text: &str) {
        self.feed_with_tail(text, "");
    }

    /// Feed `text` as the slice of `full` that starts at `abs`.
    fn feed_anchored<'a>(
        &mut self,
        text: &str,
        abs: usize,
        full: &'a str,
        window: &mut CloserWindow<'a>,
    ) {
        let tail_at = abs + text.len();
        let tail_end = window.capped_tail_end(full, tail_at);
        let tail = &full[tail_at..tail_end];
        let tail_cut = has_content_after(full, tail_end);
        let anchor = Anchor {
            abs,
            chunk_len: text.len(),
            full,
            window,
        };
        self.feed_loop(text, tail, tail_cut, Some(anchor), None);
    }

    fn feed_recording(&mut self, text: &str, sink: &mut ProbeSink) {
        self.feed_loop(text, "", false, None, Some(sink));
    }

    /// Feed `text` when `tail` is the text that follows it.
    ///
    /// An ambiguous apostrophe (`d'Artagnan`, `o'clock`) decides between a
    /// closer and an apostrophe by looking at what is left. The splitter
    /// feeds one sentence at a time, so the closer of a quotation can sit
    /// in a later sentence. `tail` lets the probe see it. Only the first
    /// `LOOKAHEAD_TAIL_MAX` bytes of `tail` are read, which bounds the cost
    /// of a probe on a long paragraph. A run of whitespace spends one of
    /// them. `feed(text)` is `feed_with_tail` with an empty tail.
    pub(crate) fn feed_with_tail(&mut self, text: &str, tail: &str) {
        let after_ws = text.chars().next_back().is_some_and(char::is_whitespace);
        let capped = capped_tail(after_ws, tail);
        let tail_cut = has_content_after(tail, capped.len());
        self.feed_loop(text, capped, tail_cut, None, None);
    }

    fn feed_loop(
        &mut self,
        text: &str,
        tail: &str,
        tail_cut: bool,
        mut anchor: Option<Anchor<'_, '_>>,
        mut sink: Option<&mut ProbeSink>,
    ) {
        // Walk by char index without allocating a `Vec<char>` per call (hot
        // path: every segment in merge_splits_inside_delimiters + tests).
        let mut iter = text.char_indices().peekable();
        macro_rules! note_here {
            ($ch:expr) => {{
                if let Some(sink) = sink.as_deref_mut() {
                    let consumed = iter.peek().map(|(i, _)| *i).unwrap_or(text.len());
                    sink.note_shared(consumed, self.shared_inside());
                }
                self.note_char($ch);
            }};
        }
        while let Some((idx, ch)) = iter.next() {
            let prev = self.last_char;
            let next = iter.peek().map(|(_, next_ch)| *next_ch);

            if self.pending_escape {
                self.pending_escape = false;
                note_here!(ch);
                continue;
            }

            // LaTeX-style open `` and close '' (must run before single `'`).
            // Markdown fences use ``` — treat runs of 3+ backticks as neutral
            // so we do not leave latex_quote_depth stuck open across lines.
            if ch == '`' && next == Some('`') {
                let token_at = idx;
                let _ = iter.next(); // second `
                if iter.peek().is_some_and(|(_, tick)| *tick == '`') {
                    while iter.peek().is_some_and(|(_, tick)| *tick == '`') {
                        let _ = iter.next();
                    }
                    if let Some(sink) = sink.as_deref_mut() {
                        let consumed = iter.peek().map(|(i, _)| *i).unwrap_or(text.len());
                        let mut cut = token_at + 1;
                        while cut < consumed {
                            sink.note_cut(cut);
                            cut += 1;
                        }
                    }
                    note_here!('`');
                    continue;
                }
                if let Some(sink) = sink.as_deref_mut() {
                    sink.note_cut(token_at + 1);
                }
                if self
                    .latex_closers_ahead
                    .is_none_or(|ahead| ahead > self.latex_quote_depth)
                {
                    self.latex_quote_depth += 1;
                }
                note_here!('`');
                continue;
            }
            if ch == '\'' && next == Some('\'') {
                let token_at = idx;
                let _ = iter.next();
                if let Some(sink) = sink.as_deref_mut() {
                    sink.note_cut(token_at + 1);
                }
                if let Some(ahead) = self.latex_closers_ahead.as_mut() {
                    *ahead -= 1;
                }
                self.latex_quote_depth = (self.latex_quote_depth - 1).max(0);
                note_here!('\'');
                continue;
            }

            // Escaped ASCII quotes do not toggle (may span chunk boundary).
            if ch == '\\'
                && let Some((_, quoted)) = iter.next_if(|&(_, c)| matches!(c, '"' | '\''))
            {
                let token_at = idx;
                if let Some(sink) = sink.as_deref_mut() {
                    sink.note_cut(token_at + 1);
                }
                note_here!(quoted);
                continue;
            }
            if ch == '\\' && next.is_none() {
                self.pending_escape = true;
                note_here!('\\');
                continue;
            }

            match ch {
                '"' => self.ascii_double_open = !self.ascii_double_open,
                '\'' => {
                    let rest_at = idx + ch.len_utf8();
                    if let Some(sink) = sink.as_deref_mut()
                        && is_quote_event(prev, self.penultimate_char, next)
                    {
                        let base = anchor.as_ref().map(|item| item.abs).unwrap_or(0);
                        sink.note_event(base + rest_at - '\''.len_utf8());
                    }
                    self.feed_ascii_single(
                        prev,
                        next,
                        rest_at,
                        &text[rest_at..],
                        TailView {
                            text: tail,
                            cut: tail_cut,
                        },
                        anchor.as_mut(),
                    );
                }
                // Curly doubles “ ”
                '\u{201C}' => self.curly_double_depth += 1,
                '\u{201D}' => self.curly_double_depth = (self.curly_double_depth - 1).max(0),
                // Curly singles ‘ ’
                '\u{2018}' => self.curly_single_depth += 1,
                '\u{2019}' => {
                    // U+2019 is also a common apostrophe; only close when open,
                    // otherwise ignore (it's / don't).
                    if self.curly_single_depth > 0 {
                        self.curly_single_depth -= 1;
                    }
                }
                '\u{00AB}' => self.guillemet_depth += 1,
                '\u{00BB}' => self.guillemet_depth = (self.guillemet_depth - 1).max(0),
                '(' => self.paren_depth += 1,
                ')' => self.paren_depth = (self.paren_depth - 1).max(0),
                '[' => self.bracket_depth += 1,
                ']' => self.bracket_depth = (self.bracket_depth - 1).max(0),
                '{' if prev != Some('\\') => self.brace_depth += 1,
                '}' if prev != Some('\\') => {
                    self.brace_depth = (self.brace_depth - 1).max(0);
                }
                _ => {}
            }
            note_here!(ch);
        }
    }

    fn note_char(&mut self, ch: char) {
        self.penultimate_char = self.last_char;
        self.last_char = Some(ch);
    }

    /// ASCII `'` is ambiguous (dialogue vs apostrophe). Open only in opener
    /// context; never toggle on in-word apostrophes (`don't`, `it's`).
    ///
    /// A closer glued to the next letter (`'x!!A'A`, `'?!!a'a`) is not an
    /// apostrophe. Uppercase is always a closer. A lowercase letter is a
    /// closer only when that reading finishes outside and keeping the
    /// apostrophe does not (`'?!!a'a`). Contractions stay open (`'don't'`),
    /// because both readings finish outside. A leading `O'` / `D'` / `L'`
    /// (`'O'Brien'`) stays an apostrophe too, unless only the closing
    /// reading finishes outside (`'a!!A.d'A`, `'x!!A d'A`). Then the quote
    /// closes, by the same test that a lowercase letter gets.
    ///
    /// That close needs a window that reaches the end of the text it may
    /// read. When the cap cut the window (`TailView::cut`), a closer can sit past
    /// the cut. The name letter then keeps the apostrophe without asking,
    /// as it did before the probe existed. The cut is counted in
    /// whitespace-collapsed units, so the first pass and the second agree.
    #[inline]
    fn feed_ascii_single(
        &mut self,
        prev: Option<char>,
        next: Option<char>,
        rest_at: usize,
        rest: &str,
        tail: TailView<'_>,
        mut anchor: Option<&mut Anchor<'_, '_>>,
    ) {
        let prev_alnum = prev.is_some_and(|c| c.is_alphanumeric());
        let next_alnum = next.is_some_and(|c| c.is_alphanumeric());
        // Classic apostrophe: letter/digit on both sides.
        if prev_alnum && next_alnum {
            let name_apostrophe = is_leading_name_apostrophe(prev, self.penultimate_char);
            let uppercase = next.is_some_and(|c| c.is_uppercase());
            // The balance probe decides every case except an uppercase
            // letter after a plain letter, which always closes.
            // An open paren, bracket, or brace that this window cannot
            // close keeps both readings inside, so the probe is skipped.
            let ask = self.ascii_single_open && !self.resolving && (name_apostrophe || !uppercase);
            // A name letter whose window the cap cut keeps the apostrophe.
            // A closer may sit past the cut, and develop never closed there.
            let cut_name = name_apostrophe && tail.cut;
            let probe = ask && !cut_name;
            let blocked = probe && anchor_blocks(anchor.as_deref_mut(), rest_at, self);
            let balances = probe && !blocked && self.quote_balances(rest, tail.text, anchor);
            // A name letter and a word contraction (`don't`, `it's`) use the
            // 8192-byte plan. A bare `n't` uses the current sentence only,
            // which is as far as the unanchored splitter looks.
            let bare_nt =
                prev == Some('n') && !self.penultimate_char.is_some_and(|c| c.is_alphanumeric());
            let closes = if bare_nt {
                ask && !blocked && self.segment_contraction_closes(rest)
            } else if name_apostrophe {
                balances
            } else {
                uppercase || balances
            };
            if self.ascii_single_open && closes {
                self.ascii_single_open = false;
            }
            return;
        }
        if self.ascii_single_open {
            // Prefer close; trailing possessive `papers'` has prev alnum and
            // no next alnum — treat as close if we were open, else ignore.
            self.ascii_single_open = false;
            return;
        }
        // Open only at dialogue-like boundaries.
        let opener = match prev {
            None => true,
            Some(c) if c.is_whitespace() => true,
            Some('(' | '[' | '{' | '"' | '\u{201C}' | '\u{00AB}') => true,
            Some('.' | '!' | '?' | ':' | ';' | ',') => true,
            _ => false,
        };
        if opener {
            self.ascii_single_open = true;
        }
    }

    /// A bare `n't` closes when the current sentence finishes outside under
    /// the closed reading and inside under the kept reading.
    ///
    /// The 8192-byte plan is not used. A closer in the next sentence does
    /// not keep this fragment open.
    fn segment_contraction_closes(&self, rest: &str) -> bool {
        if !self.ascii_single_open {
            return false;
        }
        let mut closed = self.clone();
        closed.resolving = true;
        closed.plan = None;
        closed.ascii_single_open = false;
        closed.note_char('\'');
        closed.feed(rest);
        if closed.is_inside() {
            return false;
        }
        let mut kept = self.clone();
        kept.resolving = true;
        kept.plan = None;
        kept.note_char('\'');
        kept.feed(rest);
        kept.is_inside()
    }

    /// True when closing this quote is the reading that finishes outside.
    ///
    /// The probe uses the historical apostrophe rule (`resolving`) so it
    /// cannot call itself. `'?!!a'a` closes; `'don't'` does not.
    ///
    /// `rest` plus `tail` is the capped window. A paragraph-level
    /// [`ProbePlan`] answers that window without feeding it again.
    fn quote_balances(
        &mut self,
        rest: &str,
        tail: &str,
        anchor: Option<&mut Anchor<'_, '_>>,
    ) -> bool {
        if !self.ascii_single_open {
            return false;
        }
        if let Some(anchor) = anchor {
            let start = anchor.abs + anchor.chunk_len - rest.len();
            let end = anchor.abs + anchor.chunk_len + tail.len();
            // A quote event close by keeps the apostrophe. Most paragraphs
            // end that way, and they never pay for a plan.
            if plain_quote_event_ahead(anchor.full.as_bytes(), start, end) {
                return false;
            }
            if let Some(answer) = self.balances_planned(anchor.full, start, end) {
                return answer;
            }
        }
        let mut window = String::with_capacity(rest.len() + tail.len());
        window.push_str(rest);
        window.push_str(tail);
        self.balances_slow(&window)
    }

    fn balances_planned(&mut self, full: &str, start: usize, end: usize) -> Option<bool> {
        let budget = self.latex_closers_budget;
        let plan = self
            .plan
            .get_or_insert_with(|| Arc::new(ProbePlan::build(full, budget)));
        let end = end.min(full.len()).max(start.min(full.len()));
        let start = start.min(end);
        plan.balances(full, start, end)
    }

    /// The two-reading probe over a window that is not indexed.
    ///
    /// The kept reading also records the quote events of the window. Any
    /// event is a closer the window can see, so the name letter stays, as
    /// [`ProbePlan::balances`] answers. Without an event the name letter
    /// closes only when the closed reading finishes outside and the kept
    /// reading finishes inside.
    ///
    /// The window is the whole text this probe may read. An apostrophe on
    /// its last byte has no next character, so it counts as an event.
    fn balances_slow(&self, rest: &str) -> bool {
        if !self.ascii_single_open {
            return false;
        }
        let mut kept = self.clone();
        kept.resolving = true;
        kept.plan = None;
        kept.note_char('\'');
        let mut sink = ProbeSink::new(rest.len() + 1);
        kept.feed_recording(rest, &mut sink);
        if sink.events.any_in(0, rest.len())
            || cut_short_apostrophe(rest, 0, rest.len())
            || !kept.is_inside()
        {
            return false;
        }
        let mut closed = self.clone();
        closed.resolving = true;
        closed.plan = None;
        closed.ascii_single_open = false;
        closed.note_char('\'');
        closed.feed(rest);
        !closed.is_inside()
    }
}

#[inline]
fn anchor_blocks(anchor: Option<&mut Anchor<'_, '_>>, rest_at: usize, state: &DelimState) -> bool {
    let Some(anchor) = anchor else {
        return false;
    };
    let start = anchor.abs + rest_at;
    let chunk_end = anchor.abs + anchor.chunk_len;
    // The window the quote probe reads, so both end on the same word.
    let end = anchor
        .window
        .capped_tail_end(anchor.full, chunk_end)
        .max(start);
    anchor.window.outlives(
        start,
        end,
        state.paren_depth,
        state.bracket_depth,
        state.brace_depth,
    )
}

/// `O'Brien`, `D'Artagnan`, `L'Homme`: the letter before `'` is a one-letter
/// name prefix at a word boundary, not the end of a quoted span.
fn is_leading_name_apostrophe(prev: Option<char>, before: Option<char>) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    matches!(prev, 'O' | 'D' | 'L' | 'o' | 'd' | 'l')
        && !before.is_some_and(|c| c.is_alphanumeric())
}

/// Return `true` if `formatted` never inserts a **mid-document** line break
/// while a delimiter span tracked by [`DelimState`] is still open.
///
/// A trailing final `\n` (POSIX text) is ignored even if a span is still open
/// (unbalanced input like a lone `{`). Any earlier `\n` while `is_inside()`
/// is rejected.
///
/// Inline code / links / emphasis are stripped via [`protect_inline_tokens`]
/// first so brackets inside `` `[` `` do not count as real spans (same as the
/// production splitter path).
///
/// Implementation feeds whole lines (not per-char) so apostrophe heuristics
/// see real `prev`/`next` neighbors; fails when a prior line left a span open.
pub fn newlines_respect_delimiter_spans(formatted: &str) -> bool {
    let trimmed_end = formatted.trim_end_matches('\n');
    if trimmed_end.is_empty() {
        return true;
    }
    let (protected, _) = protect_inline_tokens(trimmed_end);
    let mut state = DelimState::for_text(&protected);
    let mut window = CloserWindow::new(protected.as_bytes());
    let mut line_start = 0usize;
    for line in protected.split('\n') {
        if state.is_inside() {
            return false;
        }
        // The text after the line, newline included, so an apostrophe
        // sees a closer on a later line.
        let tail_at = line_start + line.len();
        state.feed_anchored(line, line_start, &protected, &mut window);
        line_start = tail_at + 1;
    }
    true
}

/// A citation prints a journal as a run of capitalised abbreviations
/// (`Front. Chem. 8`, `Ann. Phys.`, `J. Org. Chem.`).
/// The list holds the common ISO 4 words, but a run can open on a word it
/// leaves out because the word also ends sentences (`Front`, `Org`).
/// Hold the break after a capitalised word and its period when the next
/// piece opens on a listed journal word with its own period.
/// A title such as `Dr.` or `Fig.` opening the next piece is not a journal
/// word, so `We used Python. Fig. 3 shows` still splits.
fn continues_journal_abbreviation_run(prev: &str, next: &str) -> bool {
    static PREV_RE: LazyLock<Regex> =
        LazyLock::new(|| literal(r"(?:^|[\s(\[])\p{Lu}\p{Ll}{0,11}\.$"));
    static NEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
        let alts = abbreviations::JOURNAL_ABBREVIATIONS.join("|");
        literal(&format!(r"^(?:{alts})\.(?:\s|$|[,;:)\]])"))
    });
    PREV_RE.is_match(prev.trim_end()) && NEXT_RE.is_match(next.trim_start())
}

fn is_abbreviation_ending(s: &str, abbrev_re: &Regex, multi_re: &Regex, extra: &[String]) -> bool {
    let trimmed = s.trim_end();
    if !trimmed.ends_with('.') {
        return false;
    }
    let before_dot = &trimmed[..trimmed.len() - 1];

    if abbrev_re.is_match(before_dot) {
        return true;
    }

    if multi_re.is_match(before_dot) {
        return true;
    }

    extra.iter().any(|word| ends_in_word(before_dot, word))
}

/// Does `text` end in `word`, with a blank or nothing in front of it?
fn ends_in_word(text: &str, word: &str) -> bool {
    text.strip_suffix(word)
        .is_some_and(|head| head.chars().next_back().is_none_or(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_searches_find_what_a_fresh_search_finds() {
        let pieces = [
            "`", "``", "*", "**", "***", "~", "~~", "=", "a", "b.", " ", " ", "\n", "(", ")",
            "\u{e9}",
        ];
        let mut state = 7u64;
        let mut next = |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize % n
        };
        for _ in 0..20_000 {
            let text: String = (0..1 + next(24))
                .map(|_| pieces[next(pieces.len())])
                .collect();
            let mut none = NoCloser::default();
            for (at, c) in text.char_indices() {
                match c {
                    '`' => assert_eq!(
                        none.code_span(&text, at),
                        find_md_code_span(&text, at),
                        "{text:?} {at}"
                    ),
                    '*' => assert_eq!(
                        none.emphasis_span(&text, at),
                        find_md_emphasis_span(&text, at),
                        "{text:?} {at}"
                    ),
                    '~' | '=' => {
                        assert_eq!(
                            none.strike_span(&text, at),
                            find_md_strike_span(&text, at),
                            "{text:?} {at}"
                        );
                        assert_eq!(
                            none.org_span(&text, at, c),
                            find_org_paired_span(&text, at, c),
                            "{text:?} {at}"
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn placeholders_are_restored_from_the_outside_in() {
        let placeholders: Vec<String> = ["`a`", "[\0PH0\0](u)", "x"].map(String::from).into();
        let segments = [" See \0PH1\0 and \0PH2\0. ", "\0PH0\0\0PH7\0\0", "  "]
            .map(String::from)
            .into();
        assert_eq!(
            restore_inline_tokens(segments, &placeholders),
            ["See [`a`](u) and x.", "`a`\0PH7\0\0"]
        );
    }

    /// Long lines of short tokens. Eight times the input used to be allowed
    /// twenty-four times the clock. `log(24)/log(8)` is 1.53, so one
    /// doubling stays under 2.8. A search that rereads the line is four
    /// times the work.
    #[test]
    fn long_lines_of_short_tokens_split_in_linear_time() {
        let splitter = UnicodeSentenceSplitter::new().with_format(Format::Markdown);
        for unit in [
            "`a`. ", "[a](b). ", "$a$. ", "*a ", "**a ", "~~a ", "=a ", "`a ",
        ] {
            let bytes = |n: usize| {
                let text = unit.repeat(n);
                take_split_bytes();
                std::hint::black_box(splitter.split(&text));
                take_split_bytes()
            };
            let (short, long) = (bytes(2_000), bytes(4_000));
            assert!(short > 0, "{unit:?} looked at nothing");
            assert!(
                long.saturating_mul(10) < short.saturating_mul(28),
                "{unit:?}: {short} then {long}"
            );
            // Eight times the repeats may cost twenty-four times the bytes.
            // A scan from the start of the line is sixty-four times the work,
            // and the doubling above fails first.
            let wide = bytes(32_000);
            assert!(
                wide < long.saturating_mul(24),
                "{unit:?}: {long} then {wide}"
            );
        }
    }

    #[test]
    fn a_false_org_strike_does_not_swallow_a_later_one() {
        let text = "+bad \"+good+ next.";
        let spans = atomic_inline_spans_in_format(text, Some(Format::Org));
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == "+good+"),
            "{spans:?}"
        );
        assert!(
            spans.iter().all(|&(s, e)| &text[s..e] != "+bad \"+"),
            "{spans:?}"
        );
    }

    #[test]
    fn inline_token_regex_selects_format_specific_emphasis() {
        for text in ["A/B works. C/D works.", "a+b works. C+d works."] {
            assert!(inline_token_regex(None).is_match(text));
            assert!(inline_token_regex(Some(Format::Org)).is_match(text));
            for format in [
                Format::Markdown,
                Format::Plaintext,
                Format::Latex,
                Format::Rst,
            ] {
                assert!(
                    !inline_token_regex(Some(format)).is_match(text),
                    "{format:?}: {text}"
                );
            }
        }
        for text in [
            "foo_bar works. Baz_qux works.",
            "été_bar works. Baz_qux works.",
            "2_bar works. Baz_3 works.",
            "foo_bar works. Baz_ works.",
            "_bar works. Baz_qux works.",
        ] {
            assert!(inline_token_regex(None).is_match(text));
            assert!(inline_token_regex(Some(Format::Org)).is_match(text));
            assert!(
                !inline_token_regex(Some(Format::Markdown)).is_match(text),
                "{text}"
            );
        }
        for text in [
            "_First. Second_",
            "__First. Second__",
            "___First. Second___",
            "(_First. Second_)",
        ] {
            assert!(
                inline_token_regex(Some(Format::Markdown)).is_match(text),
                "{text}"
            );
        }
    }

    #[test]
    fn markdown_markup_guard_sees_delimiters_between_slashes() {
        let text = "A/B (\"Quoted C/D `code.` Still quoted\") ends. Next sentence.";
        assert_eq!(
            UnicodeSentenceSplitter::new()
                .with_format(Format::Markdown)
                .split(text),
            vec![
                "A/B (\"Quoted C/D `code.` Still quoted\") ends.",
                "Next sentence."
            ]
        );
    }

    fn split(text: &str) -> Vec<String> {
        UnicodeSentenceSplitter::new().split(text)
    }

    #[test]
    fn period_then_latex_quotes_does_not_invent_space() {
        assert_eq!(
            split("^{`}`.`` A0`"),
            vec!["^{`}`.`` A0`".to_string()],
            "must not invent space between . and ``"
        );
    }

    #[test]
    fn single_quote_bang_capital_stays_one_sentence() {
        assert_eq!(
            split("'!!A'A"),
            vec!["'!!A'A".to_string()],
            "UAX/refine must keep balanced '!!A' as one sentence"
        );
        // The closer is `A'A`, not an apostrophe, even with a letter before `!!`.
        assert_eq!(split("'x!!A'A"), vec!["'x!!A'A".to_string()]);
    }

    #[test]
    fn name_apostrophe_inside_quotes_is_not_a_closer() {
        assert_eq!(
            split("'O'Brien left early.' Then."),
            vec!["'O'Brien left early.'".to_string(), "Then.".to_string()]
        );
        assert_eq!(
            split("He said 'don't stop.' Next."),
            vec!["He said 'don't stop.'".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn closer_after_a_name_letter_closes_when_only_that_reading_balances() {
        // d, o and l before a quote read as a name prefix (d'Artagnan).
        // A quote that closes a span the bang split opened is a closer,
        // so the span invariant and the splitter agree on the same text.
        for text in [
            "'a!!A.d'A",
            "'a!!!A.d'A",
            "'Go!!Now.d'A",
            "'x!!A d'A",
            "'x!!A o'A",
            "'x!!A l'A",
        ] {
            let mut state = DelimState::for_text(text);
            state.feed(text);
            assert!(!state.is_inside(), "span stays open in {text:?}");
            assert_eq!(split(text), vec![text.to_string()], "{text:?}");
        }
    }

    #[test]
    fn name_letter_apostrophe_stays_when_the_closer_is_in_a_later_sentence() {
        // The closer sits in the next segment. The probe for d, o and l
        // must read it, or the apostrophe closes and a newline lands
        // inside the quotation.
        for text in [
            "'See d'Artagnan today. He left.'",
            "'Come at six o'clock sharp. He left.'",
            "'Ask l'Homme once. He left.'",
            "'He said d'Artagnan left. He returned. Then he slept.'",
            "'I don't know. He left.'",
        ] {
            assert_eq!(split(text), vec![text.to_string()], "{text:?}");
            let mut state = DelimState::for_text(text);
            state.feed(text);
            assert!(!state.is_inside(), "span stays open in {text:?}");
        }
    }

    #[test]
    fn feed_with_tail_reads_a_closer_past_the_chunk() {
        let text = "'See d'Artagnan today. He left.'";
        let cut = text.find("He").expect("second sentence");
        let mut state = DelimState::for_text(text);
        state.feed_with_tail(&text[..cut], &text[cut..]);
        assert!(state.is_inside(), "apostrophe must not close the quote");
        state.feed_with_tail(&text[cut..], "");
        assert!(!state.is_inside(), "closer must close the quote");
    }

    #[test]
    fn feed_anchored_reads_a_closer_past_the_chunk() {
        let text = "'See d'Artagnan today. He left.'";
        let cut = text.find("He").expect("second sentence");
        let mut state = DelimState::for_text(text);
        let mut window = CloserWindow::new(text.as_bytes());
        state.feed_anchored(&text[..cut], 0, text, &mut window);
        assert!(state.is_inside(), "apostrophe must not close the quote");
        state.feed_anchored(&text[cut..], cut, text, &mut window);
        assert!(!state.is_inside(), "closer must close the quote");
    }

    #[test]
    fn feed_with_tail_keeps_a_name_letter_when_the_cap_cuts_the_tail() {
        let head = "'See d'Artagnan today. ";
        let long = "Note this well. ".repeat(600);
        let mut cut = DelimState::for_text(head);
        cut.feed_with_tail(head, &long);
        assert!(cut.is_inside(), "a cut window keeps the apostrophe");
        let short = "Note this well. ".repeat(100);
        let mut whole = DelimState::for_text(head);
        whole.feed_with_tail(head, &short);
        assert!(!whole.is_inside(), "a window to the end closes it");
    }

    #[test]
    fn whitespace_after_the_window_does_not_make_it_cut() {
        let head = "'See d'Artagnan today. ";
        let body = "Z".repeat(LOOKAHEAD_TAIL_MAX);
        let mut spaced = DelimState::for_text(head);
        spaced.feed_with_tail(head, &format!("{body}\n\n"));
        assert!(!spaced.is_inside(), "only whitespace follows the window");
        let mut more = DelimState::for_text(head);
        more.feed_with_tail(head, &format!("{body}\n\ny"));
        assert!(more.is_inside(), "a word follows the window");
    }

    #[test]
    fn closer_past_a_blank_line_keeps_the_name_letter_open() {
        use crate::sentence::SentenceSplitter;
        let text = "'See d'Artagnan today. He left.";
        let tail = "\n\nTail sentence.'";
        let splitter = UnicodeSentenceSplitter::new();
        assert_eq!(splitter.split_with_tail(text, tail), vec![text.to_string()]);
        assert_eq!(
            splitter.split(text),
            vec!["'See d'Artagnan today.".to_string(), "He left.".to_string()]
        );
    }

    #[test]
    fn name_letter_apostrophe_closes_when_no_closer_follows_in_any_sentence() {
        assert_eq!(
            split("'Come at six o'clock sharp. He left."),
            vec![
                "'Come at six o'clock sharp.".to_string(),
                "He left.".to_string()
            ]
        );
    }

    #[test]
    fn capped_tail_cuts_on_a_char_boundary() {
        let tail = format!("a{}", "é".repeat(LOOKAHEAD_TAIL_MAX));
        let cut = capped_tail(false, &tail);
        assert_eq!(cut.len(), LOOKAHEAD_TAIL_MAX - 1);
        assert_eq!(cut, &tail[..LOOKAHEAD_TAIL_MAX - 1]);
        assert_eq!(capped_tail(false, "short"), "short");
    }

    /// A run of whitespace spends one byte of the budget, however long
    /// the run is.
    #[test]
    fn a_whitespace_run_spends_one_byte_of_the_tail_budget() {
        let long = " ".repeat(100);
        for run in [" ", "  ", long.as_str(), "\n", "\n\n", " \n\t \r\n "] {
            let tail = format!("{}{}{}", "x".repeat(10), run, "y".repeat(9000));
            let want = 10 + run.len() + (LOOKAHEAD_TAIL_MAX - 11);
            assert_eq!(capped_tail(false, &tail).len(), want, "{run:?}");
        }
        let nbsp = "\u{00A0}".repeat(40);
        let tail = format!("{}{}{}", "x".repeat(10), nbsp, "y".repeat(9000));
        let want = 10 + nbsp.len() + (LOOKAHEAD_TAIL_MAX - 11);
        assert_eq!(capped_tail(false, &tail).len(), want, "nbsp");
        // A run that began before the tail is not a new run.
        let tail = format!("{}{}", " ".repeat(5), "y".repeat(9000));
        assert_eq!(capped_tail(true, &tail).len(), 5 + LOOKAHEAD_TAIL_MAX);
        assert_eq!(capped_tail(false, &tail).len(), 5 + LOOKAHEAD_TAIL_MAX - 1);
    }

    /// A whitespace run keeps an apostrophe inside the 21-byte band
    /// when the raw distance is longer than 21 bytes.
    #[test]
    fn band_keeps_an_apostrophe_past_a_whitespace_run() {
        let text = format!("d'Z{}{}", " ".repeat(30), "y".repeat(15));
        let apo = text.find('\'').expect("apostrophe");
        let band = band_start(&text, 0, text.len());
        assert!(band <= apo, "band {band} apostrophe {apo}");
        assert!(cut_short_apostrophe(&text, 0, text.len()));
        let raw = text.len().saturating_sub(21);
        assert!(raw > apo, "raw band {raw} must miss the apostrophe");
    }

    /// A paren closer after a long space run stays inside the budget window.
    #[test]
    fn anchor_window_includes_a_paren_closer_past_a_space_run() {
        let full = format!("d'Z{})", " ".repeat(9000));
        let mut window = CloserWindow::new(full.as_bytes());
        let state = DelimState {
            paren_depth: 1,
            ..DelimState::default()
        };
        let mut anchor = Anchor {
            abs: 0,
            chunk_len: 3,
            full: &full,
            window: &mut window,
        };
        let blocked = anchor_blocks(Some(&mut anchor), 1, &state);
        assert!(!blocked, "closer past the space run");
        let raw_end = 3 + 8192;
        let closer = full.rfind(')').expect("closer");
        assert!(closer > raw_end, "raw end {raw_end} closer {closer}");
    }

    /// The sliding cap and a fresh cut name equal byte ranges.
    #[test]
    fn capped_tail_cursor_matches_a_fresh_cut() {
        fn reference(after_ws: bool, tail: &str) -> &str {
            let mut spent = 0usize;
            let mut prev_ws = after_ws;
            let mut end = 0usize;
            for (at, ch) in tail.char_indices() {
                let cost = if ch.is_whitespace() {
                    usize::from(!prev_ws)
                } else {
                    ch.len_utf8()
                };
                let next = at + ch.len_utf8();
                if spent + cost > LOOKAHEAD_TAIL_MAX || next > LOOKAHEAD_RAW_MAX {
                    break;
                }
                spent += cost;
                prev_ws = ch.is_whitespace();
                end = next;
            }
            &tail[..end]
        }
        let samples = [
            "See d'Artagnan today. He left. ".repeat(400),
            "'See d'Artagnan today. He left.'\n".repeat(800),
            format!("a{}", "é\n".repeat(9000)),
            "\n".repeat(20_000),
            " \n ".repeat(3_000),
            "no break here".repeat(100),
            format!("a{}b", " ".repeat(70_000)),
            "x  y\t\tz\n\n w ".repeat(2_000),
        ];
        for text in samples {
            assert_eq!(capped_tail(false, &text), reference(false, &text));
            let mut window = CloserWindow::new(text.as_bytes());
            let mut at = 0usize;
            for ch in text.chars() {
                let end = window.capped_tail_end(&text, at);
                if at < 200 || at.is_multiple_of(61) {
                    let after_ws = text[..at]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_whitespace);
                    let fresh = reference(after_ws, &text[at..]);
                    assert_eq!(&text[at..end], fresh, "at {at}");
                    assert_eq!(
                        &text[at..end],
                        capped_tail(after_ws, &text[at..]),
                        "at {at}"
                    );
                }
                at += ch.len_utf8();
            }
        }
    }

    #[test]
    fn name_letter_closer_far_in_the_same_sentence_stays() {
        let input = format!("'See d'Artagnan {} today. He left.'", "x".repeat(20_000));
        assert_eq!(split(&input), vec![input]);
    }

    #[test]
    fn name_letter_closer_inside_the_tail_cap_stays() {
        let gap = "Note this well. ".repeat(100);
        let input = format!("'See d'Artagnan today. {gap}He left.'");
        assert_eq!(split(&input), vec![input]);
    }

    #[test]
    fn name_letter_closer_past_the_tail_cap_stays() {
        let gap = "Note this well. ".repeat(600);
        let input = format!("'See d'Artagnan today. {gap}He left.'");
        assert_eq!(split(&input), vec![input]);
    }

    #[test]
    fn name_letter_without_a_closer_keeps_when_the_cap_cuts_the_window() {
        let long = "Note this well. ".repeat(600);
        let cut = format!("'See d'Artagnan today. {long}Then he left.");
        assert_eq!(split(&cut), vec![cut.clone()]);
        let short = "Note this well. ".repeat(100);
        let whole = format!("'See d'Artagnan today. {short}Then he left.");
        let parts = split(&whole);
        assert!(parts.len() > 1, "{}", parts.len());
        assert!(parts[0].contains("d'Artagnan"), "{:?}", parts.first());
        assert!(!parts[0].contains("Then he left"), "{:?}", parts.first());
    }

    /// The closer's byte index in the tail after the first sentence.
    /// 8191 is the last byte the probe may read. 8192 is the first it may not.
    fn quotation_with_closer_at(at: usize) -> String {
        let piece = "He left.'";
        let quote_in_piece = piece.len() - 1;
        assert_eq!(&piece[quote_in_piece..], "'");
        assert!(at >= quote_in_piece);
        let pad = at - quote_in_piece;
        let unit = "Note this well. ";
        let mut text = String::from("'See d'Artagnan today. ");
        text.push_str(&unit.repeat(pad / unit.len()));
        text.push_str(&"Z".repeat(pad % unit.len()));
        text.push_str(piece);
        text
    }

    /// A tail whose byte 8191 is an apostrophe and whose byte 8192 is the
    /// letter after it. The cap hides that letter. No closer follows.
    fn quotation_with_apostrophe_on_the_cap(before: &str, after: &str, glued: bool) -> String {
        let head = "'See d'Artagnan today. ";
        let lead = "He left. ";
        let sep = if glued { "" } else { " " };
        let pad = LOOKAHEAD_TAIL_MAX - 1 - lead.len() - sep.len() - before.len();
        let unit = "Note this well. ";
        let mut text = String::from(head);
        text.push_str(lead);
        text.push_str(&unit.repeat(pad / unit.len()));
        text.push_str(&"Z".repeat(pad % unit.len()));
        text.push_str(sep);
        text.push_str(before);
        let quote_at = text.len() - head.len();
        assert_eq!(quote_at, LOOKAHEAD_TAIL_MAX - 1);
        text.push('\'');
        text.push_str(after);
        text.push_str(" and so on.");
        text
    }

    /// Apostrophe on tail byte 8191, letter on byte 8192, then ` well. He left.'`.
    ///
    /// Develop keeps `d'Z`, `o'B` and `l'Q` on one line and splits a bare
    /// `n't` once, with a first line of 8222 bytes.
    fn cap_edge_paragraph(pair: &str) -> String {
        let head = "'See d'Artagnan today. ";
        let apo = pair.find('\'').expect("apostrophe");
        let filler = LOOKAHEAD_TAIL_MAX - 1 - apo;
        let unit = "Note this well. ";
        let mut text = String::from(head);
        text.push_str(&unit.repeat(filler / unit.len()));
        text.push_str(&" ".repeat(filler % unit.len()));
        text.push_str(pair);
        text.push_str(" well. He left.'");
        let abs = head.len() + LOOKAHEAD_TAIL_MAX - 1;
        assert_eq!(text.as_bytes()[abs], b'\'', "{pair}");
        text
    }

    #[test]
    fn cap_edge_newline_count_matches_the_unanchored_split() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};
        for pair in ["d'Z", "o'B", "l'Q", " n't", "n't"] {
            let input = cap_edge_paragraph(pair);
            let parts = split(&input);
            if pair.contains('n') {
                assert_eq!(parts.len(), 2, "{pair}");
                assert_eq!(parts[0].len(), 8222, "{pair}");
                assert!(parts[1].contains("He left."), "{pair}");
            } else {
                assert_eq!(parts, vec![input.clone()], "{pair}");
            }
            for width in [0usize, 40, 80] {
                for back in [true, false] {
                    let mut cfg = FormatConfig {
                        format: Format::Plaintext,
                        max_width: width,
                        ..Default::default()
                    };
                    if !back {
                        cfg = cfg.without_safety_backstops();
                    }
                    let out = format_text(&input, &cfg).unwrap();
                    let nl = out.matches('\n').count();
                    let first = out.lines().next().unwrap_or("").len();
                    let (want_nl, want_first) = match (pair.contains('n'), width) {
                        (true, 0) => (1, 8222),
                        (false, 0) => (0, input.len()),
                        (_, 40) => (220, 38),
                        (true, 80) => (103, 80),
                        (false, 80) => (102, 80),
                        _ => unreachable!("width is 0, 40, or 80"),
                    };
                    assert_eq!(nl, want_nl, "{pair} width {width} back {back}");
                    assert_eq!(first, want_first, "{pair} width {width} back {back}");
                }
            }
        }
    }

    /// A run of spaces sits immediately before the cap-edge apostrophe.
    ///
    /// Widths 0, 40 and 80, with the render check on and off. Formatting
    /// the output again must equal the first format. The closer sits 17
    /// bytes after the apostrophe, so it is in the window or the apostrophe
    /// is in the band for every run length here. The cases with a farther
    /// closer are in the grid tests that follow.
    #[test]
    fn space_run_before_the_cap_apostrophe_survives_the_second_pass() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};
        for spaces in 1..=40 {
            for pair in ["d'Z", "o'B", "l'Q", " n't", "n't"] {
                let input = cap_edge_with_spaces(pair, spaces);
                let bare_nt = pair.contains('n');
                for width in [0usize, 40, 80] {
                    for back in [true, false] {
                        let mut cfg = FormatConfig {
                            format: Format::Plaintext,
                            max_width: width,
                            ..Default::default()
                        };
                        if !back {
                            cfg = cfg.without_safety_backstops();
                        }
                        let out = format_text(&input, &cfg).unwrap();
                        let again = format_text(&out, &cfg).unwrap();
                        assert_eq!(
                            again, out,
                            "second pass {pair} spaces {spaces} width {width} back {back}"
                        );
                        let nl = out.matches('\n').count();
                        let first = out.lines().next().unwrap_or("").len();
                        let wide_40 = match pair {
                            " n't" => spaces <= 4,
                            "n't" => spaces <= 5,
                            _ => spaces <= 15,
                        };
                        let (want_nl, want_first) = match (bare_nt, width) {
                            (true, 0) => (1, 8222),
                            (false, 0) => (0, input.len()),
                            (true, 40) => (if wide_40 { 221 } else { 220 }, 38),
                            (false, 40) => (if wide_40 { 220 } else { 219 }, 38),
                            (true, 80) => (103, 80),
                            (false, 80) => (102, 80),
                            _ => unreachable!("width is 0, 40, or 80"),
                        };
                        assert_eq!(
                            nl, want_nl,
                            "{pair} spaces {spaces} width {width} back {back}"
                        );
                        assert_eq!(
                            first, want_first,
                            "{pair} spaces {spaces} width {width} back {back}"
                        );
                    }
                }
            }
        }
    }

    fn cap_edge_with_spaces(pair: &str, spaces: usize) -> String {
        let head = "'See d'Artagnan today. ";
        let apo = pair.find('\'').expect("apostrophe");
        let body = LOOKAHEAD_TAIL_MAX - 1 - spaces - apo;
        let unit = "Note this well. ";
        let mut text = String::from(head);
        text.push_str(&unit.repeat(body / unit.len()));
        text.push_str(&"Z".repeat(body % unit.len()));
        text.push_str(&" ".repeat(spaces));
        text.push_str(pair);
        text.push_str(" well. He left.'");
        let abs = head.len() + LOOKAHEAD_TAIL_MAX - 1;
        assert_eq!(text.as_bytes()[abs], b'\'', "{pair} {spaces}");
        text
    }

    /// The cap-edge paragraph with the closer pushed `extra` bytes further
    /// out. The apostrophe of `pair` is the 8192nd byte after the first
    /// sentence whatever `spaces` is, so the run of spaces before it only
    /// moves the apostrophe once the run is counted as one byte.
    fn cap_edge_gap(pair: &str, spaces: usize, extra: usize) -> String {
        let head = "'See d'Artagnan today. ";
        let apo = pair.find('\'').expect("apostrophe");
        let body = LOOKAHEAD_TAIL_MAX - 1 - spaces - apo;
        let unit = "Note this well. ";
        let mut text = String::from(head);
        text.push_str(&unit.repeat(body / unit.len()));
        text.push_str(&"Z".repeat(body % unit.len()));
        text.push_str(&" ".repeat(spaces));
        text.push_str(pair);
        text.push_str(" well. ");
        if extra > 0 {
            text.push_str(&"x".repeat(extra));
            text.push(' ');
        }
        text.push_str("He left.'");
        let abs = head.len() + LOOKAHEAD_TAIL_MAX - 1;
        assert_eq!(text.as_bytes()[abs], b'\'', "{pair} {spaces} {extra}");
        text
    }

    /// Every run of whitespace in `text` as one space, with the ends trimmed.
    fn collapse_runs(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut in_run = false;
        for ch in text.chars() {
            if ch.is_whitespace() {
                if !in_run {
                    out.push(' ');
                }
                in_run = true;
            } else {
                out.push(ch);
                in_run = false;
            }
        }
        out.trim().to_string()
    }

    /// A wrap or a join rewrites whitespace and nothing else, so the
    /// split of a paragraph must not change when its whitespace runs shrink
    /// to one space, wherever the closer sits against the cap.
    #[test]
    fn split_does_not_depend_on_the_length_of_a_whitespace_run() {
        for pair in ["d'Z", "o'B", "l'Q", "n't", " n't"] {
            for spaces in [1usize, 8, 16, 20, 21, 22, 23, 24, 32, 40, 60] {
                for extra in [0usize, 2, 4, 6, 8, 12, 13, 20, 30, 44] {
                    let input = cap_edge_gap(pair, spaces, extra);
                    let wide: Vec<String> = split(&input)
                        .iter()
                        .map(|part| collapse_runs(part))
                        .collect();
                    let narrow: Vec<String> = split(&collapse_runs(&input))
                        .iter()
                        .map(|part| collapse_runs(part))
                        .collect();
                    assert_eq!(wide, narrow, "{pair} spaces {spaces} extra {extra}");
                }
            }
        }
    }

    /// Those paragraphs through format_text.
    /// With the render check off, pass 2 must equal pass 1.
    /// The widths put a wrap on both sides of the cap.
    #[test]
    fn cap_edge_second_pass_equals_the_first_at_every_width() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};
        for pair in ["d'Z", "o'B", "l'Q", "d'A", "n't"] {
            for spaces in [1usize, 16, 22, 40] {
                for extra in [0usize, 4, 6, 8, 12, 13, 30, 44] {
                    let input = cap_edge_gap(pair, spaces, extra);
                    for width in [0usize, 79, 80, 81, 100] {
                        let cfg = FormatConfig {
                            format: Format::Plaintext,
                            max_width: width,
                            ..Default::default()
                        }
                        .without_safety_backstops();
                        let out = format_text(&input, &cfg).unwrap();
                        let again = format_text(&out, &cfg).unwrap();
                        assert_eq!(
                            again, out,
                            "{pair} spaces {spaces} extra {extra} width {width}"
                        );
                    }
                }
            }
        }
    }

    /// A closer at the cap or up to 60 bytes past it.
    /// Pass 1 may split the paragraph into sentences.
    /// Pass 2 reads the newlines pass 1 wrote and must equal pass 1.
    #[test]
    fn closer_past_the_cap_second_pass_equals_the_first_at_every_width() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};
        for at in 8180..=8260usize {
            let input = quotation_with_closer_at(at);
            for width in [0usize, 40, 79, 80, 81, 100] {
                let cfg = FormatConfig {
                    format: Format::Plaintext,
                    max_width: width,
                    ..Default::default()
                }
                .without_safety_backstops();
                let out = format_text(&input, &cfg).unwrap();
                let again = format_text(&out, &cfg).unwrap();
                assert_eq!(again, out, "closer at {at} width {width}");
            }
        }
    }

    #[test]
    fn segment_vector_is_dropped_before_the_result_is_built() {
        SEGMENT_VEC_DEAD_BEFORE_RESULT.with(|flag| flag.set(false));
        let line = "'See d'Artagnan today. He left.'\n";
        let input = line.repeat(64);
        let parts = split(input.trim_end());
        assert!(parts.len() > 1, "{}", parts.len());
        assert!(
            SEGMENT_VEC_DEAD_BEFORE_RESULT.with(|flag| flag.get()),
            "the segment vector was still alive when result was built"
        );
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_piece_with_no_u32_length_is_not_indexed() {
        let too_long = u32::MAX as usize + 1;
        assert_eq!(piece_lengths([3, 5].into_iter()), Some(vec![3, 5]));
        assert_eq!(piece_lengths([3, too_long].into_iter()), None);
        assert_eq!(piece_lengths([too_long].into_iter()), None);
    }

    #[test]
    fn apostrophe_on_the_last_byte_of_the_cap_keeps_the_quote_open() {
        for (before, after, glued) in [
            ("d", "Z", false),
            ("o", "B", false),
            ("l", "Q", false),
            ("n", "t", false),
            ("n", "t", true),
        ] {
            let input = quotation_with_apostrophe_on_the_cap(before, after, glued);
            let start = "'See d'".len();
            let end = "'See d'Artagnan today. ".len() + LOOKAHEAD_TAIL_MAX;
            assert_eq!(input.as_bytes()[end - 1], b'\'', "{before}'{after}");
            assert!(input[end..].starts_with(after), "{before}'{after}");
            let mut state = DelimState::for_text(&input);
            state.feed(&input[..start - 1]);
            state.ascii_single_open = true;
            assert!(!state.balances_slow(&input[start..end]), "{before}'{after}");
            let plan = ProbePlan::build(&input, state.latex_closers_budget);
            assert_eq!(
                plan.balances(&input, start, end),
                Some(false),
                "{before}'{after}"
            );
            assert_eq!(split(&input), vec![input.clone()], "{before}'{after}");
        }
    }

    #[test]
    fn name_letter_closer_on_either_side_of_the_tail_cap_stays() {
        use unicode_segmentation::UnicodeSegmentation;
        for at in [8191usize, 8192] {
            let input = quotation_with_closer_at(at);
            let bounds = input.split_sentence_bounds().collect::<Vec<_>>();
            assert_eq!(bounds[0], "'See d'Artagnan today. ", "at {at}");
            let quote_at = input.rfind('\'').expect("closer");
            assert_eq!(quote_at - bounds[0].len(), at, "at {at}");
            assert_eq!(split(&input), vec![input], "closer at {at} keeps the quote");
        }
    }

    #[test]
    fn name_letter_past_the_cap_matches_develop_at_every_width() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};
        for at in [8185usize, 8191, 8192, 8193, 8250, 9500] {
            let input = quotation_with_closer_at(at);
            assert_eq!(split(&input), vec![input.clone()], "closer at {at}");
            for width in [0usize, 40, 79, 80, 81, 100] {
                let cfg = FormatConfig {
                    format: Format::Plaintext,
                    max_width: width,
                    ..Default::default()
                }
                .without_safety_backstops();
                let out = format_text(&input, &cfg).unwrap();
                if width == 0 {
                    assert_eq!(out, input, "closer at {at}");
                }
                assert_eq!(
                    format_text(&out, &cfg).unwrap(),
                    out,
                    "closer at {at} width {width}"
                );
            }
        }
    }

    #[test]
    fn closed_quotes_past_the_tail_cap_stay_whole() {
        let unit = "'See d'Artagnan today. He left.' ";
        let input = unit.repeat(249);
        let parts = split(input.trim_end());
        assert!(parts.len() > 1, "{}", parts.len());
        for part in &parts {
            assert!(
                part.contains("d'Artagnan") && part.contains("He left."),
                "split inside a closed quote: {part:?}"
            );
        }
    }

    #[test]
    fn closed_quotes_with_a_cut_tail_stay_whole() {
        let unit = "'See d'Artagnan today. He left.' ";
        let mut input = unit.repeat(300);
        input.push_str("'See d'Artagnan today");
        let parts = split(&input);
        let closed = "'See d'Artagnan today. He left.'";
        assert_eq!(parts.len(), 301);
        for (index, part) in parts.iter().enumerate().take(300) {
            assert_eq!(part, closed, "part {index}");
        }
        assert_eq!(parts[300], "'See d'Artagnan today");
    }

    #[test]
    fn closed_quote_before_a_stray_quote_stays_whole() {
        let notes = " Note this well.".repeat(20);
        let input = format!("'See d'Artagnan today. He left.' '{notes}");
        let parts = split(&input);
        assert!(
            parts
                .iter()
                .any(|part| part.contains("d'Artagnan") && part.contains("He left.")),
            "the closed quote split: {parts:?}"
        );
    }

    #[test]
    fn stray_quote_after_a_closed_one_does_not_split_it() {
        let parts = split("'See d'Artagnan today. He left.' '");
        assert!(
            parts
                .iter()
                .any(|part| part.contains("d'Artagnan") && part.contains("He left.")),
            "the closed quote split: {parts:?}"
        );
    }

    #[test]
    fn closer_window_matches_a_fresh_count() {
        let text = "a) b] c} d) e (more) tail }";
        let bytes = text.as_bytes();
        let mut window = CloserWindow::new(bytes);
        let starts = [0usize, 1, 2, 4, 8, 11, 12, 14, bytes.len()];
        let ends = [0usize, 2, 5, 8, 11, 16, bytes.len(), bytes.len() + 4];
        for &start in &starts {
            for &end in &ends {
                let got = window.counts(start, end);
                let lo = start.min(bytes.len());
                let hi = end.min(bytes.len()).max(lo);
                assert_eq!(got, CloserWindow::range(bytes, lo, hi), "{start}..{end}");
            }
        }
        // Walk backward after a forward scan. The cache must recount.
        assert_eq!(window.counts(0, 2), (1, 0, 0));
        assert!(!window.outlives(bytes.len() + 1, bytes.len() + 8, 1, 0, 0));
        assert!(!window.outlives(0, bytes.len(), 0, 0, 0));
        assert!(window.outlives(0, 1, 1, 0, 0));
        assert!(!window.outlives(0, bytes.len(), 1, 1, 1));
    }

    /// The plan and the two-reading probe must give one answer for every
    /// ambiguous apostrophe and every window both can read. Returns the
    /// number of answers compared.
    fn assert_plan_matches_slow(text: &str) -> usize {
        let budget = DelimState::for_text(text).latex_closers_budget;
        let plan = ProbePlan::build(text, budget);
        let bytes = text.as_bytes();
        let mut asked = 0;
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] != b'\'' {
                index += 1;
                continue;
            }
            // A latex `''` and an escaped `\'` never reach the probe.
            let prev_byte = index.checked_sub(1).map(|at| bytes[at]);
            let next_byte = bytes.get(index + 1).copied();
            if prev_byte == Some(b'\'') || prev_byte == Some(b'\\') || next_byte == Some(b'\'') {
                index += 1;
                continue;
            }
            let start = index + 1;
            let mut state = DelimState::for_text(text);
            state.feed(&text[..index]);
            state.ascii_single_open = true;
            // Every end for a short text. A long text gets a spread and a
            // dense band around the cap, where an apostrophe can be the
            // last byte the probe reads.
            let cap = (start + LOOKAHEAD_TAIL_MAX).min(text.len());
            let ends: Vec<usize> = if text.len() <= 256 {
                (start..=text.len()).collect()
            } else {
                let mut ends = vec![start, start + 8, start + 64, text.len()];
                ends.extend(cap.saturating_sub(24)..=(cap + 24).min(text.len()));
                ends
            };
            for end in ends {
                let end = end.min(text.len());
                if end < start || !text.is_char_boundary(end) {
                    continue;
                }
                let slow = state.balances_slow(&text[start..end]);
                match plan.balances(text, start, end) {
                    Some(fast) => {
                        assert_eq!(fast, slow, "plan at {start}..{end} in {text:?}");
                        asked += 1;
                    }
                    None => assert!(
                        plan.cuts.contains(start) || plan.cuts.contains(end),
                        "missing plan at {start}..{end} in {text:?}"
                    ),
                }
            }
            index += 1;
        }
        asked
    }

    #[test]
    fn probe_plan_matches_the_slow_balance() {
        let mut samples = vec![
            "'See d'Artagnan today. He left.'".to_string(),
            "'Come at six o'clock sharp. He left.'".to_string(),
            "'Ask l'Homme once. He left.'".to_string(),
            "'I don't know. He left.'".to_string(),
            "'O'Brien left.'".to_string(),
            "'D'Artagnan said hi'".to_string(),
            "('See d'Artagnan today. He left.')".to_string(),
            "['See d'Artagnan today.']".to_string(),
            "{'See d'Artagnan today.'}".to_string(),
            "\"'See d'Artagnan today.'\"".to_string(),
            "'See d'Artagnan today. He left.' 'And o'clock too.'".to_string(),
            "a'b don't it's".to_string(),
            "\\'See d\\'Artagnan.'".to_string(),
            "``d'Artagnan'' today. He left.'".to_string(),
            "'See d'Artagnan today. He left.' '".to_string(),
            "'See d'Artagnan today. He left.' 'Ask l'Homme. He left.'".to_string(),
            "'a'b d'A 'c' d'E'".to_string(),
            "(a 'b d'A) c' d'E".to_string(),
            "'a!!A.d'A".to_string(),
            "('a!!A.d'A".to_string(),
            format!("{} ", "'See d'Artagnan today. He left.'").repeat(3),
            format!("{} ", "'See d'Artagnan today. He left.'").repeat(12),
        ];
        samples.push(quotation_with_closer_at(40));
        samples.push(quotation_with_closer_at(8191));
        for (before, after, glued) in [("d", "Z", false), ("o", "B", false), ("n", "t", true)] {
            samples.push(quotation_with_apostrophe_on_the_cap(before, after, glued));
        }
        for pair in ["d'Z", "o'B", "l'Q", " n't", "n't"] {
            samples.push(cap_edge_paragraph(pair));
        }
        let mut asked = 0;
        for text in &samples {
            asked += assert_plan_matches_slow(text);
        }
        assert!(asked > 100, "{asked}");
    }

    #[test]
    fn plain_event_shortcut_agrees_with_the_plan_and_the_slow_probe() {
        let alphabet = ["'", " ", "d", "A", "\\", "`"];
        let mut layer = vec![String::new()];
        let mut shortcuts = 0usize;
        for _ in 0..5 {
            let mut next = Vec::with_capacity(layer.len() * alphabet.len());
            for prefix in &layer {
                for symbol in alphabet {
                    let mut text = prefix.clone();
                    text.push_str(symbol);
                    next.push(text);
                }
            }
            for text in &next {
                let bytes = text.as_bytes();
                let budget = DelimState::for_text(text).latex_closers_budget;
                let plan = ProbePlan::build(text, budget);
                for index in 0..bytes.len() {
                    if bytes[index] != b'\'' {
                        continue;
                    }
                    let prev_byte = index.checked_sub(1).map(|at| bytes[at]);
                    let next_byte = bytes.get(index + 1).copied();
                    if prev_byte == Some(b'\'')
                        || prev_byte == Some(b'\\')
                        || next_byte == Some(b'\'')
                    {
                        continue;
                    }
                    let start = index + 1;
                    let mut state = DelimState::for_text(text);
                    state.feed(&text[..index]);
                    state.ascii_single_open = true;
                    for end in start..=text.len() {
                        if !plain_quote_event_ahead(bytes, start, end) {
                            continue;
                        }
                        shortcuts += 1;
                        assert!(
                            !state.balances_slow(&text[start..end]),
                            "slow at {start}..{end} in {text:?}"
                        );
                        assert_ne!(
                            plan.balances(text, start, end),
                            Some(true),
                            "plan at {start}..{end} in {text:?}"
                        );
                    }
                }
            }
            layer = next;
        }
        assert_eq!(shortcuts, 932);
    }

    #[test]
    fn plain_event_shortcut_reads_only_the_first_bytes_of_the_window() {
        let mut far = "Artagnan today ".to_string();
        far.push_str(&"x".repeat(EVENT_SCAN));
        far.push_str(" now.'");
        assert!(!plain_quote_event_ahead(far.as_bytes(), 0, far.len()));
        assert!(plain_quote_event_ahead(b"Art. He left.'", 0, 14));
        assert!(!plain_quote_event_ahead(b"'Art", 0, 4));
        assert!(!plain_quote_event_ahead(b"A d'A", 0, 5));
        assert!(!plain_quote_event_ahead(b"A ''", 0, 4));
        assert!(!plain_quote_event_ahead(b"A \\' x", 0, 6));
    }

    #[test]
    fn probe_plan_matches_the_slow_balance_on_short_strings() {
        let alphabet = ["'", " ", "d", "A", ".", "("];
        let mut layer = vec![String::new()];
        let mut asked = 0;
        for _ in 0..5 {
            let mut next = Vec::with_capacity(layer.len() * alphabet.len());
            for prefix in &layer {
                for symbol in alphabet {
                    let mut text = prefix.clone();
                    text.push_str(symbol);
                    next.push(text);
                }
            }
            for text in &next {
                asked += assert_plan_matches_slow(text);
            }
            layer = next;
        }
        assert!(asked > 1_000, "{asked}");
    }

    #[test]
    fn closed_quote_then_stray_quote_keeps_the_name_letter_in_both_probes() {
        let text = "'See d'Artagnan today. He left.' '";
        let start = text.find("d'").expect("name letter") + 2;
        let mut state = DelimState::for_text(text);
        state.feed(&text[..start - 1]);
        state.ascii_single_open = true;
        assert!(!state.balances_slow(&text[start..]));
        let plan = ProbePlan::build(text, state.latex_closers_budget);
        assert_eq!(plan.balances(text, start, text.len()), Some(false));
    }

    #[test]
    fn bit_set_ranges_and_membership() {
        let mut bits = BitSet::with_len(200);
        assert!(!bits.any_in(0, 200));
        assert!(!bits.contains(3));
        bits.set(3);
        bits.set(64);
        bits.set(199);
        bits.set(200);
        assert!(bits.contains(3) && bits.contains(64) && bits.contains(199));
        assert!(!bits.contains(200) && !bits.contains(4));
        assert!(bits.any_in(0, 4) && !bits.any_in(4, 64) && bits.any_in(4, 65));
        assert!(!bits.any_in(65, 199) && bits.any_in(65, 200) && !bits.any_in(10, 10));
        let mut range = BitSet::with_len(300);
        range.set_range(60, 130);
        assert!(!range.contains(59) && range.contains(60) && range.contains(129));
        assert!(!range.contains(130));
        assert!(range.any_in(129, 300) && !range.any_in(130, 300) && !range.any_in(0, 60));
        range.set_range(290, 400);
        assert!(range.contains(299) && !range.contains(300));
    }

    #[test]
    fn name_apostrophe_stays_when_both_readings_finish_outside() {
        for text in ["'D'Artagnan said hi'", "'O'Brien left.'", "'x L'Homme y'"] {
            let mut state = DelimState::for_text(text);
            state.feed(text);
            assert!(!state.is_inside(), "span stays open in {text:?}");
        }
        assert_eq!(
            split("'O'Brien left early.' Then."),
            vec!["'O'Brien left early.'".to_string(), "Then.".to_string()]
        );
    }

    #[test]
    fn journal_abbreviations_hold_the_sentence() {
        for (journal, rest) in [
            ("J. Chem. Phys.", "150, 154105 (2019)"),
            ("Front. Chem.", "8, 589 (2020)"),
            ("J. Chem. Theory Comput.", "17, 3 (2021)"),
            ("Modelling Simul. Mater. Sci. Eng.", "12, 3 (2004)"),
            ("SIAM J. Sci. Comput.", "4, 5 (1983)"),
            ("ACM Trans. Math. Softw.", "1, 2 (1975)"),
            ("SIAM J. Optim.", "3, 1 (1993)"),
            ("J. Am. Chem. Soc.", "141, 2 (2019)"),
            ("Phys. Rev. Lett.", "77, 3865 (1996)"),
        ] {
            let text = format!("See Smith, {journal} {rest} for details. The next one opens.");
            assert_eq!(
                split(&text),
                vec![
                    format!("See Smith, {journal} {rest} for details."),
                    "The next one opens.".to_string(),
                ],
                "{journal} must not end a sentence"
            );
        }
    }

    #[test]
    fn journal_abbreviation_runs_hold_through_unlisted_words() {
        // `Org` and `Ann` end sentences on their own and are not listed;
        // the listed word after them keeps the run whole.
        assert_eq!(
            split("It appeared in J. Org. Chem. 84, 1 and Ann. Phys. 4, 2. Done."),
            vec![
                "It appeared in J. Org. Chem. 84, 1 and Ann. Phys. 4, 2.",
                "Done."
            ]
        );
    }

    #[test]
    fn journal_runs_leave_ordinary_breaks_alone() {
        assert_eq!(
            split("We used Python. Fig. 3 shows the rest."),
            vec!["We used Python.", "Fig. 3 shows the rest."]
        );
        assert_eq!(
            split("The mode is written in Org. It reflows."),
            vec!["The mode is written in Org.", "It reflows."]
        );
        assert_eq!(
            split("I met Ann. She waved."),
            vec!["I met Ann.", "She waved."]
        );
    }

    #[test]
    fn journal_abbreviations_hold_in_every_language() {
        let de = UnicodeSentenceSplitter::for_lang("de", &[]);
        assert_eq!(
            de.split("Siehe J. Chem. Phys. 150, 1 (2019). Danach mehr."),
            vec!["Siehe J. Chem. Phys. 150, 1 (2019).", "Danach mehr."]
        );
    }

    #[test]
    fn a_number_opens_a_sentence() {
        assert_eq!(
            split("It stopped. 3 tests failed."),
            vec!["It stopped.", "3 tests failed."]
        );
        assert_eq!(
            split("See Fig. 3 and Eq. 2 for the rate. Done."),
            vec!["See Fig. 3 and Eq. 2 for the rate.", "Done."]
        );
        assert_eq!(
            split("The tracker has 0.9.3 now. It holds."),
            vec!["The tracker has 0.9.3 now.", "It holds."]
        );
    }

    #[test]
    fn closing_emphasis_stays_on_the_sentence_it_closes() {
        assert_eq!(
            split("It works.** Next one."),
            vec!["It works.**", "Next one."]
        );
        assert_eq!(
            split("It works.* Next one."),
            vec!["It works.*", "Next one."]
        );
        let prose = "Topics include: * Product requirements - what pages exist? What functionality lives on them?\n* Technical requirements";
        assert_eq!(
            split(prose),
            vec![
                "Topics include: * Product requirements - what pages exist?",
                "What functionality lives on them?",
                "* Technical requirements",
            ]
        );
    }

    #[test]
    fn markup_closer_splits_before_code_span_and_lowercase() {
        assert_eq!(
            split("**Note.** `foo` runs now. Fine."),
            vec!["**Note.**", "`foo` runs now.", "Fine."]
        );
        let collection = "**Collection error on 0004c3d (ubuntu and macos).** setup-python now installs PyPy 8.0.0. numpy 2.4.6 only ships pp73 wheels.";
        assert_eq!(
            split(collection),
            vec![collection.to_string()],
            "lowercase after a closer stays joined until asked"
        );
        let on = UnicodeSentenceSplitter::new().with_lowercase_starts(true);
        assert_eq!(
            on.split(collection),
            vec![
                "**Collection error on 0004c3d (ubuntu and macos).**",
                "setup-python now installs PyPy 8.0.0.",
                "numpy 2.4.6 only ships pp73 wheels.",
            ]
        );
        assert_eq!(
            split("[Example Inc.](url) now works."),
            vec!["[Example Inc.](url) now works."]
        );
        assert_eq!(split("**e.g.** foo bar."), vec!["**e.g.** foo bar."]);
        assert_eq!(
            on.split("[Example Inc.](url) now works."),
            vec!["[Example Inc.](url) now works."]
        );
        assert_eq!(on.split("**e.g.** foo bar."), vec!["**e.g.** foo bar."]);
    }

    #[test]
    fn period_inside_code_span_or_escape_is_not_a_sentence_end() {
        let on = UnicodeSentenceSplitter::new().with_lowercase_starts(true);
        let cases = [
            "`pip install -e .` and then the rest.",
            "`1.` into the list.",
            "1\\. and the rest.",
            "See 1\\. and the rest.",
            "See 1\\. Next stays here.",
        ];
        for text in cases {
            assert_eq!(split(text), vec![text.to_string()], "default {text:?}");
            assert_eq!(on.split(text), vec![text.to_string()], "lowercase {text:?}");
        }
        // A capital after a code span still ends the sentence. The period
        // before the closer is the boundary; only a lowercase follower is not.
        assert_eq!(
            split("`Code sentence.` Next one."),
            vec!["`Code sentence.`".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            on.split("`pip install -e .` Next stays here."),
            vec![
                "`pip install -e .`".to_string(),
                "Next stays here.".to_string(),
            ]
        );
        assert_eq!(
            split("See `file`. Next one."),
            vec!["See `file`.".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            on.split("See `file`. Next one."),
            vec!["See `file`.".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            on.split("Done. `pip install -e .` and go."),
            vec![
                "Done.".to_string(),
                "`pip install -e .` and go.".to_string(),
            ]
        );
    }

    #[test]
    fn a_lowercase_start_opens_a_sentence_only_when_asked() {
        let text = "Restart it. packsetd reloads the pack.";
        assert_eq!(split(text), vec![text.to_string()], "SB8 by default");
        let claims = UnicodeSentenceSplitter::new().with_lowercase_starts(true);
        assert_eq!(
            claims.split(text),
            vec!["Restart it.", "packsetd reloads the pack."]
        );
        assert_eq!(
            claims.split("Use a ring, e.g. the instanton. It converges."),
            vec!["Use a ring, e.g. the instanton.", "It converges."]
        );
        assert_eq!(
            claims.split("1. first item. 2. second item."),
            vec!["1. first item.", "2. second item."]
        );
    }

    #[test]
    fn simple_sentences() {
        assert_eq!(
            split("Hello world. This is a test. Another sentence here."),
            vec!["Hello world.", "This is a test.", "Another sentence here."]
        );
    }

    #[test]
    fn abbreviation_dr() {
        assert_eq!(
            split("Dr. Smith went home. He was tired."),
            vec!["Dr. Smith went home.", "He was tired."]
        );
    }

    #[test]
    fn abbreviation_eg() {
        assert_eq!(
            split("Use a formatter, e.g. snapper. It works well."),
            vec!["Use a formatter, e.g. snapper.", "It works well."]
        );
    }

    #[test]
    fn abbreviation_fig() {
        assert_eq!(
            split("See Fig. 3 for details. The results are clear."),
            vec!["See Fig. 3 for details.", "The results are clear."]
        );
    }

    #[test]
    fn placeholder_restore_survives_regex_wrapping_backticks() {
        // Pathological backtick salad from proptest: the regex pass can wrap
        // a paired-span placeholder in a `[...](...)` match. Restore must
        // expand the outer token first or `\x00PHn\x00` leaks into output.
        let input = "`0`[`0``a`` `{``A`](`a` `)";
        let out = split(input);
        let joined = out.join("\n");
        assert!(!joined.contains('\u{0}'), "placeholder leaked: {joined:?}");
        let again = split(&joined);
        assert_eq!(again, out);
    }

    #[test]
    fn wrt_abbreviation_does_not_split() {
        assert_eq!(
            split("Computed w.r.t. $x$. Next."),
            vec!["Computed w.r.t. $x$.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn latex_inline_math_parens_stay_atomic() {
        assert_eq!(
            split(r"According to X, \(E=mc^2\). Next."),
            vec![
                r"According to X, \(E=mc^2\).".to_string(),
                "Next.".to_string(),
            ]
        );
    }

    #[test]
    fn latex_inline_math_interior_backslash_stays_atomic() {
        // GitHub #336 / snapper-e6tw: org-element \(...\) allows `\alpha`.
        let frag = r"\(\alpha. \beta\)";
        let text = r"The root is \(\alpha. \beta\) today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == frag),
            "\\( with interior \\\\ must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == frag),
            "fragment must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                r"The root is \(\alpha. \beta\) today.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    #[test]
    fn latex_inline_math_and_dollar_without_backslash_stay_atomic() {
        assert_eq!(
            split(r"See \( x = 1. \) here. Next."),
            vec![r"See \( x = 1. \) here.".to_string(), "Next.".to_string()]
        );
        assert_eq!(
            split("See $a. b$ here. Next."),
            vec!["See $a. b$ here.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn latex_command_optional_arg_stays_atomic() {
        // GitHub #336 / snapper-e6tw: org-element `\name[opt]{arg}`.
        let frag = r"\sqrt[2]{a. b}";
        let text = r"See \sqrt[2]{a. b} today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == frag),
            "\\sqrt[2]{{a. b}} must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == frag),
            "\\sqrt[2]{{a. b}} must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                r"See \sqrt[2]{a. b} today.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    #[test]
    fn latex_verb_inner_punct_stays_atomic() {
        let text = r"Use \verb|a.b! c| here. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\verb|a.b! c|"),
            "verb span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![r"Use \verb|a.b! c| here.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn latex_verb_letter_delimiter_stays_atomic() {
        for cmd in [r"\verb", r"\verb*", r"\Verb", r"\spverb"] {
            // `z` is the delimiter. `Next` contains `x`, so an `x`
            // delimiter closes inside that word.
            let text = format!("See {cmd} zCode. Next. Morez here. Done.");
            let span = format!("{cmd} zCode. Next. Morez");
            assert_eq!(
                latex_verb_span_end_with(&span, 0, &[]),
                Some(span.len()),
                "{cmd} letter delimiter must close on the letter"
            );
            assert_eq!(
                split(&text),
                vec![format!("See {span} here."), "Done.".to_string()],
                "{cmd} letter body must stay one span and the next sentence must split"
            );
        }
        let symbol = r"See \verb|Code. Next| here. Done.";
        assert_eq!(
            split(symbol),
            vec![
                r"See \verb|Code. Next| here.".to_string(),
                "Done.".to_string()
            ]
        );
    }

    #[test]
    fn latex_url_char_delimiter_stays_atomic() {
        for (cmd, body) in [
            (r"\url", r"http://example.com/A. B"),
            (r"\path", r"Foo. Bar"),
            (r"\nolinkurl", r"http://example.com/A. B"),
        ] {
            let span = format!("{cmd}|{body}|");
            let text = format!("See {span} here. Done.");
            assert_eq!(
                latex_verb_span_end_with(&span, 0, &[]),
                Some(span.len()),
                "{cmd} character delimiter must close on the delimiter"
            );
            assert_eq!(
                split(&text),
                vec![format!("See {span} here."), "Done.".to_string()],
                "{cmd} character body must stay one span and the next sentence must split"
            );
            let braced = format!(r"See {cmd}{{{body}}} here. Done.");
            assert_eq!(
                latex_verb_span_end_with(&format!(r"{cmd}{{{body}}}"), 0, &[]),
                None,
                "{cmd} braced form must stay off the delimiter scanner"
            );
            assert_eq!(
                split(&braced),
                vec![format!(r"See {cmd}{{{body}}} here."), "Done.".to_string(),],
                "{cmd} braced form must stay one span and the next sentence must split"
            );
        }
        assert_eq!(latex_verb_span_end_with(r"\urlfoo|a.b|", 0, &[]), None);
        assert_eq!(
            latex_verb_span_end_with(r"\pathological|a.b|", 0, &[]),
            None
        );
    }

    #[test]
    fn latex_spverb_inner_percent_stays_atomic() {
        let text = r"See \spverb|a.b%| please. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\spverb|a.b%|"),
            "spverb span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\spverb|a.b%|", 0, &[]),
            Some(r"\spverb|a.b%|".len())
        );
        assert_eq!(
            latex_verb_span_end_with(r"\spverbatim|x.y|", 0, &[]),
            None,
            "spverb must not match as a prefix of spverbatim"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \spverb|a.b%| please.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    #[test]
    fn latex_fancyvrb_verb_inner_punct_stays_atomic() {
        // GitHub #243: fancyvrb `\Verb` / `\Verb*` use the same
        // delimiter-body scan as `\verb`.
        let text = r"Use \Verb|a.b! c| here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\Verb|a.b! c|"),
            "Verb span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Verb|a.b! c|", 0, &[]),
            Some(r"\Verb|a.b! c|".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \Verb|a.b! c| here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_fancyvrb_verb_star_inner_punct_stays_atomic() {
        let text = r"Use \Verb*|a.b! c| here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\Verb*|a.b! c|"),
            "Verb* span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Verb*|a.b! c|", 0, &[]),
            Some(r"\Verb*|a.b! c|".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \Verb*|a.b! c| here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_fancyvrb_verb_inner_percent_stays_atomic() {
        let text = r"Code \Verb!%! here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\Verb!%!"),
            "Verb span with inner % must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"Code \Verb!%! here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn extra_verbatim_command_is_tokenized_like_verb() {
        let text = r"Use \MyVerb|a.b! c| here. Next.";
        let extras = ["MyVerb".to_string()];
        let (_, placeholders) = protect_inline_tokens_with(text, &extras);
        assert!(
            placeholders.iter().any(|p| p == r"\MyVerb|a.b! c|"),
            "extra MyVerb span must be protected, got {placeholders:?}"
        );
        assert!(
            !protect_inline_tokens(text)
                .1
                .iter()
                .any(|p| p == r"\MyVerb|a.b! c|"),
            "unlisted MyVerb must not be protected"
        );
    }

    #[test]
    fn extra_verb_does_not_steal_verbatim() {
        assert_eq!(
            latex_verb_span_end_with(r"\Verbatim|x.y|", 0, &[]),
            None,
            "Verb must not match as a prefix of Verbatim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Verb|x.y|", 0, &[]),
            Some(r"\Verb|x.y|".len())
        );
        let extras = ["MyVerb".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\MyVerbatim|x.y|", 0, &extras),
            None,
            "MyVerb must not match as a prefix of MyVerbatim"
        );
        let text = r"Use \Verbatim|x.y| here. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().all(|p| p != r"\Verbatim|x.y|"),
            "Verbatim must not become a verb span, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![r"Use \Verbatim|x.y| here.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn latex_lstinline_inner_percent_stays_atomic() {
        let text = r"Code \lstinline!%! here. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\lstinline!%!"),
            "lstinline span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![r"Code \lstinline!%! here.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn latex_lstinline_optional_args_stay_atomic() {
        let text = r"See \lstinline[language=TeX]!a.b%! please. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\lstinline[language=TeX]!a.b%!"),
            "lstinline with optional args must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \lstinline[language=TeX]!a.b%! please.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    /// Ticket fixture (GitHub #391): listings.sty `\lstinputlisting{file}`
    /// is one token like `\lstinline`; following `After.` still splits.
    #[test]
    fn latex_lstinputlisting_stays_atomic() {
        let text = r"See \lstinputlisting{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\lstinputlisting{foo.py}"),
            "lstinputlisting span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \lstinputlisting{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        let opts = r"See \lstinputlisting[language=Python]{foo.py} here. After.";
        let (_, opt_ph) = protect_inline_tokens(opts);
        assert!(
            opt_ph
                .iter()
                .any(|p| p == r"\lstinputlisting[language=Python]{foo.py}"),
            "lstinputlisting optional args must be protected, got {opt_ph:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting[language=Python]{foo.py}", 0, &[]),
            Some(r"\lstinputlisting[language=Python]{foo.py}".len())
        );
        assert_eq!(
            split(opts),
            vec![
                r"See \lstinputlisting[language=Python]{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting foo.py", 0, &[]),
            None,
            "lstinputlisting without a brace file arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinline{foo.py}", 0, &[]),
            Some(r"\lstinline{foo.py}".len()),
            "lstinputlisting must not steal lstinline"
        );
    }

    /// Ticket fixture (GitHub #245): minted.sty `\mintinline{lang}|body|`
    /// is one token; following `Next sentence.` still splits.
    #[test]
    fn latex_mintinline_lang_delim_stays_atomic() {
        let text = r"Use \mintinline{python}|a.b! c| here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\mintinline{python}|a.b! c|"),
            "mintinline lang+delim span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\mintinline{python}|a.b! c|", 0, &[]),
            Some(r"\mintinline{python}|a.b! c|".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \mintinline{python}|a.b! c| here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_mintinline_lang_brace_body_stays_atomic() {
        let text = r"Use \mintinline{python}{a.b! c} here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\mintinline{python}{a.b! c}"),
            "mintinline lang+brace body must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \mintinline{python}{a.b! c} here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_mint_lang_delim_stays_atomic() {
        let text = r"Use \mint{python}|a.b! c| here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\mint{python}|a.b! c|"),
            "mint lang+delim span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\mint{python}|a.b! c|", 0, &[]),
            Some(r"\mint{python}|a.b! c|".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \mint{python}|a.b! c| here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_mint_lang_brace_body_stays_atomic() {
        let text = r"Use \mint{python}{a.b! c} here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\mint{python}{a.b! c}"),
            "mint lang+brace body must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \mint{python}{a.b! c} here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_mint_does_not_steal_minted() {
        assert_eq!(
            latex_verb_span_end_with(r"\minted{python}|x.y|", 0, &[]),
            None,
            "mint must not match as a prefix of minted"
        );
        let text = r"Use \minted{python}|x.y| here. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().all(|p| p != r"\minted{python}|x.y|"),
            "minted must not become a mint span, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \minted{python}|x.y| here.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn latex_mintinline_optional_args_stay_atomic() {
        let text = r"See \mintinline[escapeinside=||]{python}|a.b%| please. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\mintinline[escapeinside=||]{python}|a.b%|"),
            "mintinline with optional args must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \mintinline[escapeinside=||]{python}|a.b%| please.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    /// Ticket fixture (GitHub #394): minted.sty `\inputminted{lang}{file}`
    /// is one token like `\mintinline`; following `After.` still splits.
    #[test]
    fn latex_inputminted_stays_atomic() {
        let text = r"See \inputminted{python}{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\inputminted{python}{foo.py}"),
            "inputminted span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted{python}{foo.py}", 0, &[]),
            Some(r"\inputminted{python}{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \inputminted{python}{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        let opts = r"See \inputminted[linenos]{python}{foo.py} here. After.";
        let (_, opt_ph) = protect_inline_tokens(opts);
        assert!(
            opt_ph
                .iter()
                .any(|p| p == r"\inputminted[linenos]{python}{foo.py}"),
            "inputminted optional args must be protected, got {opt_ph:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted[linenos]{python}{foo.py}", 0, &[]),
            Some(r"\inputminted[linenos]{python}{foo.py}".len())
        );
        assert_eq!(
            split(opts),
            vec![
                r"See \inputminted[linenos]{python}{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted*{python}{foo.py}", 0, &[]),
            Some(r"\inputminted*{python}{foo.py}".len())
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted foo.py", 0, &[]),
            None,
            "inputminted without a {{lang}} arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\mintinline{python}|a.b! c|", 0, &[]),
            Some(r"\mintinline{python}|a.b! c|".len()),
            "inputminted must not steal mintinline"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\mint{python}|a.b! c|", 0, &[]),
            Some(r"\mint{python}|a.b! c|".len()),
            "inputminted must not steal mint"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\input{foo.py}", 0, &[]),
            None,
            "inputminted must not steal \\input"
        );
    }

    /// Ticket fixture (GitHub #399): fancyvrb.sty `\VerbatimInput{file}`
    /// is one leftover token; following `After.` still splits. B/L
    /// twins and optional `[...]` are the same class.
    #[test]
    fn latex_verbatiminput_stays_atomic() {
        let text = r"See \VerbatimInput{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\VerbatimInput{foo.py}"),
            "VerbatimInput span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInput{foo.py}", 0, &[]),
            Some(r"\VerbatimInput{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \VerbatimInput{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        let opts = r"See \VerbatimInput[numbers=left]{foo.py} here. After.";
        let (_, opt_ph) = protect_inline_tokens(opts);
        assert!(
            opt_ph
                .iter()
                .any(|p| p == r"\VerbatimInput[numbers=left]{foo.py}"),
            "VerbatimInput optional args must be protected, got {opt_ph:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInput[numbers=left]{foo.py}", 0, &[]),
            Some(r"\VerbatimInput[numbers=left]{foo.py}".len())
        );
        assert_eq!(
            split(opts),
            vec![
                r"See \VerbatimInput[numbers=left]{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\BVerbatimInput{foo.py}", 0, &[]),
            Some(r"\BVerbatimInput{foo.py}".len())
        );
        assert_eq!(
            latex_verb_span_end_with(r"\LVerbatimInput{foo.py}", 0, &[]),
            Some(r"\LVerbatimInput{foo.py}".len())
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInput foo.py", 0, &[]),
            None,
            "VerbatimInput without a brace file arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Verb|a.b! c|", 0, &[]),
            Some(r"\Verb|a.b! c|".len()),
            "VerbatimInput must not steal Verb"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted{python}{foo.py}", 0, &[]),
            Some(r"\inputminted{python}{foo.py}".len()),
            "VerbatimInput must not steal inputminted"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len()),
            "VerbatimInput must not steal lstinputlisting"
        );
    }

    /// Ticket fixture (GitHub #400): tcolorbox `\tcbinputlisting{keyvals}`
    /// is one leftover command; following `After.` still splits.
    #[test]
    fn latex_tcbinputlisting_stays_atomic() {
        let text = r"See \tcbinputlisting{listing file=foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\tcbinputlisting{listing file=foo.py}"),
            "tcbinputlisting span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcbinputlisting{listing file=foo.py}", 0, &[]),
            Some(r"\tcbinputlisting{listing file=foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \tcbinputlisting{listing file=foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcbinputlisting {listing file=foo.py}", 0, &[]),
            Some(r"\tcbinputlisting {listing file=foo.py}".len())
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcbinputlisting foo.py", 0, &[]),
            None,
            "tcbinputlisting without a keyval group is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len()),
            "tcbinputlisting must not steal lstinputlisting"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted{python}{foo.py}", 0, &[]),
            Some(r"\inputminted{python}{foo.py}".len()),
            "tcbinputlisting must not steal inputminted"
        );
    }

    /// Ticket fixture (GitHub #406): piton.sty `\PitonInputFile{file}`
    /// is one leftover command; following `After.` still splits.
    #[test]
    fn latex_pitoninputfile_stays_atomic() {
        let text = r"See \PitonInputFile{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\PitonInputFile{foo.py}"),
            "PitonInputFile span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile{foo.py}", 0, &[]),
            Some(r"\PitonInputFile{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \PitonInputFile{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile[language=python]{foo.py}", 0, &[]),
            Some(r"\PitonInputFile[language=python]{foo.py}".len())
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile<python>{foo.py}", 0, &[]),
            Some(r"\PitonInputFile<python>{foo.py}".len()),
            "PitonInputFile optional angle spec must stay in the span"
        );
        let range = r"\PitonInputFile<1-10>[language=python]{foo.py}";
        assert_eq!(
            latex_verb_span_end_with(range, 0, &[]),
            Some(range.len()),
            "PitonInputFile d<> plus optional args must stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile foo.py", 0, &[]),
            None,
            "PitonInputFile without a brace file arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcbinputlisting{listing file=foo.py}", 0, &[]),
            Some(r"\tcbinputlisting{listing file=foo.py}".len()),
            "PitonInputFile must not steal tcbinputlisting"
        );
    }

    /// Ticket fixture (GitHub #419): pythontex.sty `\inputpy{file}` /
    /// `\inputpycon{file}` are leftover file-input commands; following
    /// `After.` still splits. `\inputpygments` is not stolen.
    #[test]
    fn latex_inputpy_stays_atomic() {
        let text = r"See \inputpy{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\inputpy{foo.py}"),
            "inputpy span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \inputpy{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        let con = r"See \inputpycon{foo.py} here. After.";
        let (_, con_ph) = protect_inline_tokens(con);
        assert!(
            con_ph.iter().any(|p| p == r"\inputpycon{foo.py}"),
            "inputpycon span must be protected, got {con_ph:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpycon{foo.py}", 0, &[]),
            Some(r"\inputpycon{foo.py}".len())
        );
        assert_eq!(
            split(con),
            vec![
                r"See \inputpycon{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy[firstline=1]{foo.py}", 0, &[]),
            Some(r"\inputpy[firstline=1]{foo.py}".len()),
            "inputpy optional args must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy foo.py", 0, &[]),
            None,
            "inputpy without a brace file arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpygments{python}{foo.py}", 0, &[]),
            Some(r"\inputpygments{python}{foo.py}".len()),
            "inputpy must not steal inputpygments"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted{python}{foo.py}", 0, &[]),
            Some(r"\inputminted{python}{foo.py}".len()),
            "inputpy must not steal inputminted"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len()),
            "inputpy must not steal lstinputlisting"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcbinputlisting{listing file=foo.py}", 0, &[]),
            Some(r"\tcbinputlisting{listing file=foo.py}".len()),
            "inputpy must not steal tcbinputlisting"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile{foo.py}", 0, &[]),
            Some(r"\PitonInputFile{foo.py}".len()),
            "inputpy must not steal PitonInputFile"
        );
    }

    /// Ticket fixture (GitHub #433): pythontex.sty `\inputpylab{file}` /
    /// `\inputsympy{file}` and con twins are the same leftover family
    /// as `\inputpy`. Following `After.` still splits. inputpy /
    /// listinginput / sageinput unchanged. A configured extra of the
    /// same name must not re-tokenize the no-brace form as Delim.
    #[test]
    fn latex_inputpylab_inputsympy_stays_atomic() {
        for name in ["inputpylab", "inputpylabcon", "inputsympy", "inputsympycon"] {
            let cmd = format!("\\{name}{{foo.py}}");
            let text = format!("See {cmd} here. After.");
            let (_, placeholders) = protect_inline_tokens(&text);
            assert!(
                placeholders.iter().any(|p| p == &cmd),
                "{name} span must be protected, got {placeholders:?}"
            );
            assert_eq!(latex_verb_span_end_with(&cmd, 0, &[]), Some(cmd.len()));
            assert_eq!(
                split(&text),
                vec![format!("See {cmd} here."), "After.".to_string()]
            );
            let opts = format!("\\{name}[sess]{{foo.py}}");
            assert_eq!(
                latex_verb_span_end_with(&opts, 0, &[]),
                Some(opts.len()),
                "{name} optional session must stay in the span"
            );
            let no_brace = format!("\\{name} foo.py");
            assert_eq!(
                latex_verb_span_end_with(&no_brace, 0, &[]),
                None,
                "{name} without a brace file arg is not a verb span"
            );
            let extras = [name.to_string()];
            assert_eq!(
                latex_verb_span_end_with(&no_brace, 0, &extras),
                None,
                "configured extra {name} must not re-tokenize the no-brace form as Delim"
            );
            assert_eq!(
                latex_verb_span_end_with(&cmd, 0, &extras),
                Some(cmd.len()),
                "configured extra {name} must keep the brace form as leftover"
            );
        }
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "inputpy must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpycon{foo.py}", 0, &[]),
            Some(r"\inputpycon{foo.py}".len()),
            "inputpycon must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}{foo.py}", 0, &[]),
            Some(r"\listinginput{1}{foo.py}".len()),
            "listinginput must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageinput{foo.sage}", 0, &[]),
            Some(r"\sageinput{foo.sage}".len()),
            "sageinput must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpygments{python}{foo.py}", 0, &[]),
            Some(r"\inputpygments{python}{foo.py}".len()),
            "inputpylab must not steal inputpygments"
        );
    }

    /// Ticket fixture (GitHub #437): scontents.sty `\inputsc{name}` is
    /// one leftover sequence-replay command; following `After.` still
    /// splits. Optional `[keys]` stay in the span. No `*` form.
    /// inputpy / listinginput / sageinput unchanged. A configured extra
    /// of the same name must not re-tokenize the no-brace form as Delim.
    #[test]
    fn latex_inputsc_stays_atomic() {
        let cmd = r"\inputsc{foo}";
        let text = r"See \inputsc{foo} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cmd),
            "inputsc span must be protected, got {placeholders:?}"
        );
        assert_eq!(latex_verb_span_end_with(cmd, 0, &[]), Some(cmd.len()));
        assert_eq!(
            split(text),
            vec![r"See \inputsc{foo} here.".to_string(), "After.".to_string()]
        );
        let opts = r"\inputsc[print-env=verbatim]{foo}";
        assert_eq!(
            latex_verb_span_end_with(opts, 0, &[]),
            Some(opts.len()),
            "inputsc optional keys must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputsc foo", 0, &[]),
            None,
            "inputsc without a brace name is not a verb span"
        );
        let extras = ["inputsc".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\inputsc foo", 0, &extras),
            None,
            "configured extra inputsc must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &extras),
            Some(cmd.len()),
            "configured extra inputsc must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputsc*{foo}", 0, &[]),
            None,
            "inputsc has no star form"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "inputpy must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}{foo.py}", 0, &[]),
            Some(r"\listinginput{1}{foo.py}".len()),
            "listinginput must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageinput{foo.sage}", 0, &[]),
            Some(r"\sageinput{foo.sage}".len()),
            "sageinput must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\input{foo}", 0, &[]),
            None,
            "inputsc must not steal \\input"
        );
    }

    /// Ticket fixture (GitHub #424): moreverb `\listinginput{start}{file}`
    /// is one leftover file-input command; following `After.` still
    /// splits. Optional `[interval]` stays in the span. No `*` form.
    /// listing / listingcont / verbatiminput / inputpy unchanged.
    #[test]
    fn latex_listinginput_stays_atomic() {
        let text = r"See \listinginput{1}{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\listinginput{1}{foo.py}"),
            "listinginput span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}{foo.py}", 0, &[]),
            Some(r"\listinginput{1}{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \listinginput{1}{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput[2]{1}{foo.py}", 0, &[]),
            Some(r"\listinginput[2]{1}{foo.py}".len()),
            "listinginput optional interval must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput {1} {foo.py}", 0, &[]),
            Some(r"\listinginput {1} {foo.py}".len()),
            "listinginput may skip space between brace groups"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}", 0, &[]),
            None,
            "listinginput without a filename brace is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput foo.py", 0, &[]),
            None,
            "listinginput without brace args is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput*{1}{foo.py}", 0, &[]),
            None,
            "listinginput has no star form"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatiminput{foo.py}", 0, &[]),
            Some(r"\verbatiminput{foo.py}".len()),
            "listinginput must not steal verbatiminput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "listinginput must not steal inputpy"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcbinputlisting{listing file=foo.py}", 0, &[]),
            Some(r"\tcbinputlisting{listing file=foo.py}".len()),
            "listinginput must not steal tcbinputlisting"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile{foo.py}", 0, &[]),
            Some(r"\PitonInputFile{foo.py}".len()),
            "listinginput must not steal PitonInputFile"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len()),
            "listinginput must not steal lstinputlisting"
        );
    }

    /// Ticket fixture (GitHub #465): moreverb `\verbatimtabinput{file}`
    /// / `\verbatimtabinput*` stay one leftover file-input command;
    /// following `After.` still splits. Optional `[tabwidth]` stays in
    /// the span. extras skip so a configured extra does not
    /// re-tokenize the no-brace form as Delim. listinginput /
    /// verbatiminput unchanged.
    #[test]
    fn latex_verbatimtabinput_stays_atomic() {
        let text = r"See \verbatimtabinput{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\verbatimtabinput{foo.py}"),
            "verbatimtabinput span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput{foo.py}", 0, &[]),
            Some(r"\verbatimtabinput{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \verbatimtabinput{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput[8]{foo.py}", 0, &[]),
            Some(r"\verbatimtabinput[8]{foo.py}".len()),
            "verbatimtabinput optional tabwidth must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput*{foo.py}", 0, &[]),
            Some(r"\verbatimtabinput*{foo.py}".len()),
            "verbatimtabinput star form must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput*[8]{foo.py}", 0, &[]),
            Some(r"\verbatimtabinput*[8]{foo.py}".len()),
            "verbatimtabinput star plus tabwidth must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput {foo.py}", 0, &[]),
            Some(r"\verbatimtabinput {foo.py}".len()),
            "verbatimtabinput may skip space before the file brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput foo.py", 0, &[]),
            None,
            "verbatimtabinput without a brace file arg is not a verb span"
        );
        let extras = ["verbatimtabinput".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput foo.py", 0, &extras),
            None,
            "configured extra verbatimtabinput must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput{foo.py}", 0, &extras),
            Some(r"\verbatimtabinput{foo.py}".len()),
            "configured extra verbatimtabinput must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatiminput{foo.py}", 0, &[]),
            Some(r"\verbatiminput{foo.py}".len()),
            "verbatimtabinput must not steal verbatiminput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}{foo.py}", 0, &[]),
            Some(r"\listinginput{1}{foo.py}".len()),
            "verbatimtabinput must not steal listinginput"
        );
    }

    /// Ticket fixture (GitHub #471): moreverb `\verbatimwrite{file}`
    /// / `\verbatimwrite*` stay one leftover file-input command;
    /// following `After.` still splits. extras skip so a configured
    /// extra does not re-tokenize the no-brace form as Delim.
    /// verbatimtabinput / listinginput / verbatiminput unchanged.
    #[test]
    fn latex_verbatimwrite_stays_atomic() {
        let text = r"See \verbatimwrite{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\verbatimwrite{foo.py}"),
            "verbatimwrite span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite{foo.py}", 0, &[]),
            Some(r"\verbatimwrite{foo.py}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \verbatimwrite{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite*{foo.py}", 0, &[]),
            Some(r"\verbatimwrite*{foo.py}".len()),
            "verbatimwrite star form must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite {foo.py}", 0, &[]),
            Some(r"\verbatimwrite {foo.py}".len()),
            "verbatimwrite may skip space before the file brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite foo.py", 0, &[]),
            None,
            "verbatimwrite without a brace file arg is not a verb span"
        );
        let extras = ["verbatimwrite".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite foo.py", 0, &extras),
            None,
            "configured extra verbatimwrite must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite{foo.py}", 0, &extras),
            Some(r"\verbatimwrite{foo.py}".len()),
            "configured extra verbatimwrite must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimtabinput{foo.py}", 0, &[]),
            Some(r"\verbatimtabinput{foo.py}".len()),
            "verbatimwrite must not steal verbatimtabinput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}{foo.py}", 0, &[]),
            Some(r"\listinginput{1}{foo.py}".len()),
            "verbatimwrite must not steal listinginput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatiminput{foo.py}", 0, &[]),
            Some(r"\verbatiminput{foo.py}".len()),
            "verbatimwrite must not steal verbatiminput"
        );
    }

    /// Ticket fixture (GitHub #476): moreverb `\listingcont` stays one
    /// leftover command (name only); following `After.` still splits.
    /// extras skip so a configured extra does not re-tokenize the
    /// no-brace form as Delim. listinginput / verbatimwrite unchanged.
    #[test]
    fn latex_listingcont_stays_atomic() {
        let text = r"See \listingcont here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\listingcont"),
            "listingcont span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listingcont", 0, &[]),
            Some(r"\listingcont".len())
        );
        assert_eq!(
            split(text),
            vec![r"See \listingcont here.".to_string(), "After.".to_string()]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listingcont After.", 0, &[]),
            Some(r"\listingcont".len()),
            "listingcont span is the name only"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listingcont*", 0, &[]),
            None,
            "listingcont has no star form"
        );
        let extras = ["listingcont".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\listingcont After.", 0, &extras),
            Some(r"\listingcont".len()),
            "configured extra listingcont must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\listinginput{1}{foo.py}", 0, &[]),
            Some(r"\listinginput{1}{foo.py}".len()),
            "listingcont must not steal listinginput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbatimwrite{foo.py}", 0, &[]),
            Some(r"\verbatimwrite{foo.py}".len()),
            "listingcont must not steal verbatimwrite"
        );
    }

    /// Ticket fixture (GitHub #473): fancyvrb leftover
    /// `\DefineShortVerb{\|}` / `\UndefineShortVerb{\|}` stay one
    /// leftover command; following `After.` still splits. extras skip
    /// so a configured extra does not re-tokenize the no-brace form as
    /// Delim. `\UseVerb` unchanged.
    #[test]
    fn latex_defineshortverb_stays_atomic() {
        let text = r"See \DefineShortVerb{\|} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\DefineShortVerb{\|}"),
            "DefineShortVerb span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb{\|}", 0, &[]),
            Some(r"\DefineShortVerb{\|}".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \DefineShortVerb{\|} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UndefineShortVerb{\|}", 0, &[]),
            Some(r"\UndefineShortVerb{\|}".len()),
            "UndefineShortVerb brace form must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb[commandchars=\\\{\}]{\|}", 0, &[]),
            Some(r"\DefineShortVerb[commandchars=\\\{\}]{\|}".len()),
            "DefineShortVerb optional then brace must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb {\|}", 0, &[]),
            Some(r"\DefineShortVerb {\|}".len()),
            "DefineShortVerb may skip space before the char brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb After.", 0, &[]),
            None,
            "DefineShortVerb without a brace char arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb*{\|}", 0, &[]),
            None,
            "DefineShortVerb has no star form"
        );
        let extras = [
            "DefineShortVerb".to_string(),
            "UndefineShortVerb".to_string(),
        ];
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb After.", 0, &extras),
            None,
            "configured extra DefineShortVerb must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UndefineShortVerb After.", 0, &extras),
            None,
            "configured extra UndefineShortVerb must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\DefineShortVerb{\|}", 0, &extras),
            Some(r"\DefineShortVerb{\|}".len()),
            "configured extra DefineShortVerb must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb{foo}", 0, &[]),
            Some(r"\UseVerb{foo}".len()),
            "DefineShortVerb must not steal UseVerb"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Verb|x|", 0, &[]),
            Some(r"\Verb|x|".len()),
            "DefineShortVerb must not steal Verb"
        );
    }

    /// Ticket fixture (GitHub #468): fvextra leftover buffer cmds stay
    /// one span. `\VerbatimInsertBuffer[opt]` / `\InsertBuffer[opt]` /
    /// `\VerbatimClearBuffer` need no brace. `\IterateBuffer[opt]{cmd}`
    /// requires the brace. extras skip so a configured extra does not
    /// re-tokenize the no-brace form as Delim. `\UseVerb` stays its
    /// own leftover.
    #[test]
    fn latex_fvextra_buffer_leftover_cmds_stay_atomic() {
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInsertBuffer[foo]", 0, &[]),
            Some(r"\VerbatimInsertBuffer[foo]".len()),
            "VerbatimInsertBuffer optional is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInsertBuffer", 0, &[]),
            Some(r"\VerbatimInsertBuffer".len()),
            "VerbatimInsertBuffer with no optional is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimClearBuffer", 0, &[]),
            Some(r"\VerbatimClearBuffer".len()),
            "VerbatimClearBuffer is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\InsertBuffer[foo]", 0, &[]),
            Some(r"\InsertBuffer[foo]".len()),
            "InsertBuffer optional is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\IterateBuffer[foo]{\do}", 0, &[]),
            Some(r"\IterateBuffer[foo]{\do}".len()),
            "IterateBuffer optional then cmd brace is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\IterateBuffer{\do}", 0, &[]),
            Some(r"\IterateBuffer{\do}".len()),
            "IterateBuffer cmd brace is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\IterateBuffer After.", 0, &[]),
            None,
            "IterateBuffer without a brace cmd is not a verb span"
        );
        assert_eq!(
            split("See \\VerbatimInsertBuffer[foo] here. After."),
            vec![
                r"See \VerbatimInsertBuffer[foo] here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            fvextra_buffer_leftover_cs_name("VerbatimInsertBuffer[foo]"),
            Some("VerbatimInsertBuffer"),
            "VerbatimInsertBuffer is this leftover"
        );
        assert_eq!(
            fvextra_buffer_leftover_cs_name("UseVerb{foo}"),
            None,
            "UseVerb stays its own leftover"
        );
        assert_eq!(
            fvextra_buffer_leftover_cs_name("VerbatimInput{foo}"),
            None,
            "VerbatimInput stays its own leftover"
        );
        assert_eq!(
            fvextra_buffer_leftover_cs_name("VerbatimInsertBufferX"),
            None,
            "alphabetic leftover rejects a longer name"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInsertBuffer*[foo]", 0, &[]),
            None,
            "VerbatimInsertBuffer has no star form"
        );

        let extras = [
            "VerbatimInsertBuffer".to_string(),
            "IterateBuffer".to_string(),
        ];
        assert_eq!(
            latex_verb_span_end_with(r"\IterateBuffer After.", 0, &extras),
            None,
            "configured extra IterateBuffer must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInsertBuffer After.", 0, &extras),
            Some(r"\VerbatimInsertBuffer".len()),
            "configured extra VerbatimInsertBuffer must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\IterateBuffer[foo]{\do}", 0, &extras),
            Some(r"\IterateBuffer[foo]{\do}".len()),
            "configured extra IterateBuffer must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb{foo}", 0, &[]),
            Some(r"\UseVerb{foo}".len()),
            "fvextra buffer leftover must not steal UseVerb"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\ClearBuffer", 0, &[]),
            Some(r"\ClearBuffer".len()),
            "ClearBuffer is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\WriteBuffer[foo]", 0, &[]),
            Some(r"\WriteBuffer[foo]".len()),
            "WriteBuffer optional is a leftover span"
        );
    }

    #[test]
    fn latex_listings_leftover_cmds_stay_atomic() {
        assert_eq!(
            latex_verb_span_end_with(r"\lstset{language=Python}", 0, &[]),
            Some(r"\lstset{language=Python}".len()),
            "lstset keyvals stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstdefinestyle{mystyle}{language=Python}", 0, &[]),
            Some(r"\lstdefinestyle{mystyle}{language=Python}".len()),
            "lstdefinestyle two braces stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstMakeShortInline|", 0, &[]),
            Some(r"\lstMakeShortInline|".len()),
            "lstMakeShortInline short char stays a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstMakeShortInline After.", 0, &[]),
            None,
            "lstMakeShortInline letter is not a delimiter"
        );
        assert_eq!(
            latex_verb_span_end_with(
                r"\lstnewenvironment{mylst}{\lstset{language=Python}}{}",
                0,
                &[]
            ),
            Some(r"\lstnewenvironment{mylst}{\lstset{language=Python}}{}".len()),
            "lstnewenvironment constructor stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len()),
            "listings leftover must not steal lstinputlisting"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\tcboxverb{First. Second.}", 0, &[]),
            Some(r"\tcboxverb{First. Second.}".len()),
            "tcboxverb brace body stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbinput{foo.py}", 0, &[]),
            Some(r"\verbinput{foo.py}".len()),
            "verbinput file stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbwrite{foo.py}", 0, &[]),
            Some(r"\verbwrite{foo.py}".len()),
            "verbwrite file stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pyfile{foo.py}", 0, &[]),
            Some(r"\pyfile{foo.py}".len()),
            "pyfile stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\setupsc{print-cmd=true}", 0, &[]),
            Some(r"\setupsc{print-cmd=true}".len()),
            "setupsc stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstloadlanguages{Python}", 0, &[]),
            Some(r"\lstloadlanguages{Python}".len()),
            "lstloadlanguages stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\setminted{style=bw}", 0, &[]),
            Some(r"\setminted{style=bw}".len()),
            "setminted stays one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\printpythontex", 0, &[]),
            Some(r"\printpythontex".len()),
            "printpythontex is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\fvset{fontsize=\small}", 0, &[]),
            Some(r"\fvset{fontsize=\small}".len()),
            "fvset stays one span"
        );
        let extras = vec!["lstset".to_string(), "verbwrite".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\lstset After.", 0, &extras),
            None,
            "configured extra lstset must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\verbwrite After.", 0, &extras),
            None,
            "configured extra verbwrite must not re-tokenize the no-brace form as Delim"
        );
    }

    /// Ticket fixture (GitHub #446): sagetex leftover inline
    /// `\sageplot[ltx opts][fmt]{graphics}` and `\sagestr{code}` stay
    /// one span. Following `After.` still splits. Longer names first
    /// so `\sageplot` / `\sagestr` / `\sageinput` are not `\sage` +
    /// leftover. extras skip so a configured extra does not
    /// re-tokenize the no-brace form as Delim. `\sage` stays the
    /// pythontex usefamily leftover. `\sageinput` stays its own span.
    #[test]
    fn latex_sagetex_inline_cmds_stay_atomic() {
        let plot = r"\sageplot{plot(sin(x))}";
        let text = r"See \sageplot{plot(sin(x))} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == plot),
            "sageplot span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(plot, 0, &[]),
            Some(plot.len()),
            "sageplot brace body must stay one span"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \sageplot{plot(sin(x))} here.".to_string(),
                "After.".to_string()
            ]
        );
        let opts = r"\sageplot[width=.75\textwidth]{plot(sin(x), x, 0, 2*pi)}";
        assert_eq!(
            latex_verb_span_end_with(opts, 0, &[]),
            Some(opts.len()),
            "sageplot optional ltx opts must stay in the span"
        );
        let fmt = r"\sageplot[][png]{plot(sin(x), x, 0, pi)}";
        assert_eq!(
            latex_verb_span_end_with(fmt, 0, &[]),
            Some(fmt.len()),
            "sageplot optional fmt must stay in the span"
        );
        let both = r"\sageplot[height=4cm][png]{plot(sin(x))}";
        assert_eq!(
            latex_verb_span_end_with(both, 0, &[]),
            Some(both.len()),
            "sageplot both optional args must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageplot {plot(sin(x))}", 0, &[]),
            Some(r"\sageplot {plot(sin(x))}".len()),
            "sageplot may skip space before the graphics brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageplot After.", 0, &[]),
            None,
            "sageplot without a brace is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageplot*{plot(sin(x))}", 0, &[]),
            None,
            "sageplot has no star form"
        );

        let sagestr = r"\sagestr{foo}";
        let sagestr_text = r"See \sagestr{foo} here. After.";
        let (_, sagestr_ph) = protect_inline_tokens(sagestr_text);
        assert!(
            sagestr_ph.iter().any(|p| p == sagestr),
            "sagestr span must be protected, got {sagestr_ph:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(sagestr, 0, &[]),
            Some(sagestr.len()),
            "sagestr brace body must stay one span"
        );
        assert_eq!(
            split(sagestr_text),
            vec![r"See \sagestr{foo} here.".to_string(), "After.".to_string()]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sagestr {foo}", 0, &[]),
            Some(r"\sagestr {foo}".len()),
            "sagestr may skip space before the code brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sagestr After.", 0, &[]),
            None,
            "sagestr without a brace is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sagestr*{foo}", 0, &[]),
            None,
            "sagestr has no star form"
        );

        assert_eq!(
            sagetex_inline_cs_name("sageplot{plot(sin(x))}"),
            Some("sageplot"),
            "sageplot must not be sage + leftover"
        );
        assert_eq!(
            sagetex_inline_cs_name("sagestr{foo}"),
            Some("sagestr"),
            "sagestr must not be sage + leftover"
        );
        assert_eq!(
            sagetex_inline_cs_name("sage{1+1}"),
            None,
            "sage stays the pythontex usefamily leftover"
        );
        assert_eq!(
            sagetex_inline_cs_name("sageinput{foo.sage}"),
            None,
            "sageinput is not this leftover"
        );

        let extras_plot = ["sageplot".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\sageplot After.", 0, &extras_plot),
            None,
            "configured extra sageplot must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(plot, 0, &extras_plot),
            Some(plot.len()),
            "configured extra sageplot must keep the brace form as leftover"
        );
        let extras_str = ["sagestr".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\sagestr After.", 0, &extras_str),
            None,
            "configured extra sagestr must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(sagestr, 0, &extras_str),
            Some(sagestr.len()),
            "configured extra sagestr must keep the brace form as leftover"
        );

        assert_eq!(
            latex_verb_span_end_with(r"\sage{1+1}", 0, &[]),
            Some(r"\sage{1+1}".len()),
            "sage brace form must stay the usefamily leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sage|1+1|", 0, &[]),
            Some(r"\sage|1+1|".len()),
            "sage delimiter form must stay the usefamily leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageinput{foo.sage}", 0, &[]),
            Some(r"\sageinput{foo.sage}".len()),
            "sageplot leftover must not steal sageinput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sagec{1+1}", 0, &[]),
            Some(r"\sagec{1+1}".len()),
            "sagetex inline must not steal usefamily sagec"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sages{puts 1}", 0, &[]),
            Some(r"\sages{puts 1}".len()),
            "sagestr must not steal usefamily sages"
        );
    }

    /// Ticket fixture (GitHub #449): pythontex.sty leftover
    /// `\pythontexcustomc[begin|end]{type}{code}` stays one span
    /// (brace or `|delim|` body). Following `After.` still splits.
    /// Longer name first so it is not `\py` + leftover. extras skip
    /// so a configured extra does not re-tokenize the no-brace form
    /// as Delim. `\py` / `\inputpy` stay their own spans.
    #[test]
    fn latex_pythontexcustomc_stays_atomic() {
        let cmd = r"\pythontexcustomc{python}{import numpy}";
        let text = r"See \pythontexcustomc{python}{import numpy} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cmd),
            "pythontexcustomc span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &[]),
            Some(cmd.len()),
            "pythontexcustomc brace body must stay one span"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \pythontexcustomc{python}{import numpy} here.".to_string(),
                "After.".to_string()
            ]
        );
        let opts = r"\pythontexcustomc[begin]{python}{import numpy}";
        assert_eq!(
            latex_verb_span_end_with(opts, 0, &[]),
            Some(opts.len()),
            "pythontexcustomc optional begin must stay in the span"
        );
        let end_opts = r"\pythontexcustomc[end]{python}{import numpy}";
        assert_eq!(
            latex_verb_span_end_with(end_opts, 0, &[]),
            Some(end_opts.len()),
            "pythontexcustomc optional end must stay in the span"
        );
        let delim = r"\pythontexcustomc{python}|import numpy|";
        assert_eq!(
            latex_verb_span_end_with(delim, 0, &[]),
            Some(delim.len()),
            "pythontexcustomc delimiter body must stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pythontexcustomc {python}{import numpy}", 0, &[]),
            Some(r"\pythontexcustomc {python}{import numpy}".len()),
            "pythontexcustomc may skip space before the type brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pythontexcustomc After.", 0, &[]),
            None,
            "pythontexcustomc without a type brace is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pythontexcustomc{python} After.", 0, &[]),
            None,
            "pythontexcustomc letter after type is not a delimiter"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pythontexcustomc*{python}{import numpy}", 0, &[]),
            None,
            "pythontexcustomc has no star form"
        );

        assert_eq!(
            pythontexcustomc_cs_name("pythontexcustomc{python}{import numpy}"),
            Some("pythontexcustomc"),
            "pythontexcustomc must not be py + leftover"
        );
        assert_eq!(
            pythontexcustomc_cs_name("py{print(1)}"),
            None,
            "py stays the default-family leftover"
        );

        let extras = ["pythontexcustomc".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\pythontexcustomc After.", 0, &extras),
            None,
            "configured extra pythontexcustomc must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &extras),
            Some(cmd.len()),
            "configured extra pythontexcustomc must keep the brace form as leftover"
        );

        assert_eq!(
            latex_verb_span_end_with(r"\py{print(1)}", 0, &[]),
            Some(r"\py{print(1)}".len()),
            "pythontexcustomc leftover must not steal py"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "pythontexcustomc leftover must not steal inputpy"
        );
    }

    /// Ticket fixture (GitHub #450): pythonhighlight.sty leftover
    /// `\pyth{code}` / `\pyth|code|` stays one span. Following
    /// `After.` still splits. Longer name first so it is not `\py` +
    /// leftover. extras skip so a configured extra does not
    /// re-tokenize the no-brace form as Delim. `\inputpython` /
    /// `\inputpythonfile` / `\pythontexcustomc` / `\py` stay their
    /// own spans.
    #[test]
    fn latex_pyth_stays_atomic() {
        let cmd = r"\pyth{print(1)}";
        let text = r"See \pyth{print(1)} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cmd),
            "pyth span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &[]),
            Some(cmd.len()),
            "pyth brace body must stay one span"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \pyth{print(1)} here.".to_string(),
                "After.".to_string()
            ]
        );
        let delim = r"\pyth|print(1)|";
        assert_eq!(
            latex_verb_span_end_with(delim, 0, &[]),
            Some(delim.len()),
            "pyth delimiter body must stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pyth {print(1)}", 0, &[]),
            Some(r"\pyth {print(1)}".len()),
            "pyth may skip space before the body"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pyth After.", 0, &[]),
            None,
            "pyth without a body is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pyth*{print(1)}", 0, &[]),
            None,
            "pyth has no star form"
        );

        assert_eq!(
            pyth_cs_name("pyth{print(1)}"),
            Some("pyth"),
            "pyth must not be py + leftover"
        );
        assert_eq!(
            pyth_cs_name("py{print(1)}"),
            None,
            "py stays the default-family leftover"
        );

        let extras = ["pyth".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\pyth After.", 0, &extras),
            None,
            "configured extra pyth must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &extras),
            Some(cmd.len()),
            "configured extra pyth must keep the brace form as leftover"
        );

        assert_eq!(
            latex_verb_span_end_with(r"\py{print(1)}", 0, &[]),
            Some(r"\py{print(1)}".len()),
            "pyth leftover must not steal py"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython{foo.py}{1}{20}", 0, &[]),
            Some(r"\inputpython{foo.py}{1}{20}".len()),
            "pyth leftover must not steal inputpython"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpythonfile{foo.py}", 0, &[]),
            Some(r"\inputpythonfile{foo.py}".len()),
            "pyth leftover must not steal inputpythonfile"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pythontexcustomc{python}{import numpy}", 0, &[]),
            Some(r"\pythontexcustomc{python}{import numpy}".len()),
            "pyth leftover must not steal pythontexcustomc"
        );
    }

    /// Ticket fixture (GitHub #451): scontents leftover cmds stay one
    /// span. Following `After.` still splits. Longer names first.
    /// extras skip so a configured extra does not re-tokenize the
    /// no-brace form as Delim. `\inputsc` stays its own leftover.
    #[test]
    fn latex_scontents_leftover_cmds_stay_atomic() {
        let cmd = r"\Scontents*{foo bar}";
        let text = r"See \Scontents*{foo bar} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cmd),
            "Scontents* span must be protected, got {placeholders:?}"
        );
        assert_eq!(latex_verb_span_end_with(cmd, 0, &[]), Some(cmd.len()));
        assert_eq!(
            split(text),
            vec![
                r"See \Scontents*{foo bar} here.".to_string(),
                "After.".to_string()
            ]
        );

        for cmd in [
            r"\Scontents{foo bar}",
            r"\typestored{foo}",
            r"\getstored{foo}",
            r"\mergesc{foo}",
            r"\meaningsc{foo}",
            r"\foreachsc{foo}",
        ] {
            assert_eq!(
                latex_verb_span_end_with(cmd, 0, &[]),
                Some(cmd.len()),
                "{cmd} must stay one span"
            );
            let text = format!("See {cmd} here. After.");
            assert_eq!(
                split(&text),
                vec![format!("See {cmd} here."), "After.".to_string()]
            );
        }

        assert_eq!(
            latex_verb_span_end_with(r"\Scontents[print-cmd=true]{foo bar}", 0, &[]),
            Some(r"\Scontents[print-cmd=true]{foo bar}".len()),
            "Scontents optional keys must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\typestored[1]{foo}", 0, &[]),
            Some(r"\typestored[1]{foo}".len()),
            "typestored optional index must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\getstored[1]{foo}", 0, &[]),
            Some(r"\getstored[1]{foo}".len()),
            "getstored optional index must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Scontents*|foo bar|", 0, &[]),
            Some(r"\Scontents*|foo bar|".len()),
            "Scontents* verbatim delimiter must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Scontents {foo bar}", 0, &[]),
            Some(r"\Scontents {foo bar}".len()),
            "Scontents may skip space before the body brace"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Scontents After.", 0, &[]),
            None,
            "Scontents without a body is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\typestored foo", 0, &[]),
            None,
            "typestored without a brace seq arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\typestored*{foo}", 0, &[]),
            None,
            "typestored has no star form"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\newenvsc{foo}", 0, &[]),
            None,
            "newenvsc is a constructor, not this leftover"
        );
        assert_eq!(
            scontents_leftover_cs_name("typestored{foo}"),
            Some("typestored"),
            "typestored is the longest leftover name"
        );
        assert_eq!(
            scontents_leftover_cs_name("Scontents*{foo bar}"),
            Some("Scontents"),
            "Scontents star form is this leftover"
        );
        assert_eq!(
            scontents_leftover_cs_name("inputsc{foo}"),
            None,
            "inputsc stays its own leftover"
        );
        assert_eq!(
            scontents_leftover_cs_name("newenvsc{foo}"),
            None,
            "newenvsc is not this leftover"
        );
        assert_eq!(
            scontents_leftover_cs_name("ScontentsFileDate"),
            None,
            "alphabetic leftover rejects a longer name"
        );

        let extras = ["Scontents".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\Scontents After.", 0, &extras),
            None,
            "configured extra Scontents must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Scontents{foo bar}", 0, &extras),
            Some(r"\Scontents{foo bar}".len()),
            "configured extra Scontents must keep the brace form as leftover"
        );
        let type_extras = ["typestored".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\typestored foo", 0, &type_extras),
            None,
            "configured extra typestored must not re-tokenize the no-brace form as Delim"
        );

        assert_eq!(
            latex_verb_span_end_with(r"\inputsc{foo}", 0, &[]),
            Some(r"\inputsc{foo}".len()),
            "scontents leftover must not steal inputsc"
        );
    }

    /// Ticket fixture (GitHub #457): fancyvrb leftover replay /
    /// leftover `\Verb` / fvextra leftover `\EscVerb` stay one span.
    /// Longer names first so `\UseVerbatim` is not `\UseVerb` + leftover.
    /// extras skip so a configured extra does not re-tokenize the
    /// no-brace form as Delim. `\SaveVerb` / `\VerbatimInput` stay
    /// their own leftovers.
    #[test]
    fn latex_fancyvrb_leftover_cmds_stay_atomic() {
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb{foo}", 0, &[]),
            Some(r"\UseVerb{foo}".len()),
            "UseVerb name brace is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb*{foo}", 0, &[]),
            Some(r"\UseVerb*{foo}".len()),
            "UseVerb star form is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb[formatcom=\small]{foo}", 0, &[]),
            Some(r"\UseVerb[formatcom=\small]{foo}".len()),
            "UseVerb optional keys then name brace is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerbatim{foo}", 0, &[]),
            Some(r"\UseVerbatim{foo}".len()),
            "UseVerbatim is not UseVerb plus leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\LUseVerbatim{foo}", 0, &[]),
            Some(r"\LUseVerbatim{foo}".len()),
            "LUseVerbatim name brace is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\BUseVerbatim{foo}", 0, &[]),
            Some(r"\BUseVerbatim{foo}".len()),
            "BUseVerbatim name brace is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Verb|print(1)|", 0, &[]),
            Some(r"\Verb|print(1)|".len()),
            "leftover Verb delimiter body is a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\EscVerb|print(1)|", 0, &[]),
            Some(r"\EscVerb|print(1)|".len()),
            "EscVerb delimiter body is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\EscVerb{print(1)}", 0, &[]),
            Some(r"\EscVerb{print(1)}".len()),
            "EscVerb brace body is a leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb After.", 0, &[]),
            None,
            "UseVerb without a brace name is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\EscVerb After.", 0, &[]),
            None,
            "EscVerb ASCII-letter next token is not a delimiter"
        );
        assert_eq!(
            fancyvrb_leftover_cs_name("UseVerbatim{foo}"),
            Some("UseVerbatim"),
            "UseVerbatim is the longer leftover name"
        );
        assert_eq!(
            fancyvrb_leftover_cs_name("UseVerb{foo}"),
            Some("UseVerb"),
            "UseVerb is this leftover"
        );
        assert_eq!(
            fancyvrb_leftover_cs_name("SaveVerb{foo}"),
            None,
            "SaveVerb stays its own leftover"
        );
        assert_eq!(
            fancyvrb_leftover_cs_name("VerbatimInput{foo}"),
            None,
            "VerbatimInput stays its own leftover"
        );
        assert_eq!(
            fancyvrb_leftover_cs_name("UseVerbatimInput"),
            None,
            "alphabetic leftover rejects a longer name"
        );

        let extras = ["UseVerb".to_string(), "EscVerb".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb After.", 0, &extras),
            None,
            "configured extra UseVerb must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\EscVerb After.", 0, &extras),
            None,
            "configured extra EscVerb must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\UseVerb{foo}", 0, &extras),
            Some(r"\UseVerb{foo}".len()),
            "configured extra UseVerb must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\EscVerb|print(1)|", 0, &extras),
            Some(r"\EscVerb|print(1)|".len()),
            "configured extra EscVerb must keep the delim form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\SaveVerb{foo}|print(1)|", 0, &[]),
            Some(r"\SaveVerb{foo}|print(1)|".len()),
            "fancyvrb leftover must not steal SaveVerb"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\VerbatimInput{foo.py}", 0, &[]),
            Some(r"\VerbatimInput{foo.py}".len()),
            "fancyvrb leftover must not steal VerbatimInput"
        );
    }

    /// Ticket fixture (GitHub #439): pythontex.sty `\inputpygments`
    /// / `\pygment` stay one leftover command; following `After.`
    /// still splits. Tokenized like inputminted. extras skip so a
    /// configured extra does not re-tokenize the no-brace form as
    /// Delim. inputpy / inputminted unchanged.
    #[test]
    fn latex_inputpygments_pygment_stay_atomic() {
        let cmd = r"\inputpygments{python}{foo.py}";
        let text = r"See \inputpygments{python}{foo.py} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cmd),
            "inputpygments span must be protected, got {placeholders:?}"
        );
        assert_eq!(latex_verb_span_end_with(cmd, 0, &[]), Some(cmd.len()));
        assert_eq!(
            split(text),
            vec![
                r"See \inputpygments{python}{foo.py} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpygments[linenos]{python}{foo.py}", 0, &[]),
            Some(r"\inputpygments[linenos]{python}{foo.py}".len()),
            "inputpygments optional args must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpygments foo.py", 0, &[]),
            None,
            "inputpygments without a {{lang}} arg is not a verb span"
        );
        let extras = ["inputpygments".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\inputpygments foo.py", 0, &extras),
            None,
            "configured extra inputpygments must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &extras),
            Some(cmd.len()),
            "configured extra inputpygments must keep the brace form as leftover"
        );

        let pygment = r"\pygment{python}{print(1)}";
        assert_eq!(
            latex_verb_span_end_with(pygment, 0, &[]),
            Some(pygment.len()),
            "pygment {{lang}}{{code}} must stay one span"
        );
        assert_eq!(
            split(r"See \pygment{python}{print(1)} here. After."),
            vec![
                r"See \pygment{python}{print(1)} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pygment{python}|print(1)|", 0, &[]),
            Some(r"\pygment{python}|print(1)|".len()),
            "pygment delimiter body must stay in the span"
        );
        let pygment_extras = ["pygment".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\pygment python", 0, &pygment_extras),
            None,
            "configured extra pygment must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pygments{python}{print(1)}", 0, &[]),
            None,
            "pygment must not steal pygments"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "inputpygments must not steal inputpy"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputminted{python}{foo.py}", 0, &[]),
            Some(r"\inputminted{python}{foo.py}".len()),
            "inputpygments must not steal inputminted"
        );
    }

    /// Ticket fixture (GitHub #443): pythonhighlight.sty leftover
    /// `\inputpython{file}{first}{last}` and `\inputpythonfile{file}`
    /// / `\inputpythonfile{file}[first][last]` stay one span.
    /// Following `After.` still splits. extras skip so a configured
    /// extra does not re-tokenize the no-brace form as Delim.
    /// `\lstinputlisting` / `\inputpy` stay their own spans.
    #[test]
    fn latex_inputpython_cmds_stay_atomic() {
        let cmd = r"\inputpython{foo.py}{1}{20}";
        let text = r"See \inputpython{foo.py}{1}{20} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cmd),
            "inputpython span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &[]),
            Some(cmd.len()),
            "inputpython three braces must stay one span"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \inputpython{foo.py}{1}{20} here.".to_string(),
                "After.".to_string()
            ]
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython foo.py", 0, &[]),
            None,
            "inputpython without braces is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython{foo.py}", 0, &[]),
            None,
            "inputpython with one brace is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython{foo.py}{1}", 0, &[]),
            None,
            "inputpython missing a required brace is not a verb span"
        );
        let extras = ["inputpython".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython foo.py", 0, &extras),
            None,
            "configured extra inputpython must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(cmd, 0, &extras),
            Some(cmd.len()),
            "configured extra inputpython must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython*{foo.py}{1}{20}", 0, &[]),
            None,
            "inputpython has no star form"
        );

        let file = r"\inputpythonfile{foo.py}";
        assert_eq!(
            latex_verb_span_end_with(file, 0, &[]),
            Some(file.len()),
            "inputpythonfile required file must stay one span"
        );
        let ranged = r"\inputpythonfile{foo.py}[1][20]";
        assert_eq!(
            latex_verb_span_end_with(ranged, 0, &[]),
            Some(ranged.len()),
            "inputpythonfile optional line range must stay in the span"
        );
        let first_only = r"\inputpythonfile{foo.py}[1]";
        assert_eq!(
            latex_verb_span_end_with(first_only, 0, &[]),
            Some(first_only.len()),
            "inputpythonfile one optional must stay in the span"
        );
        assert_eq!(
            split(r"See \inputpythonfile{foo.py}[1][20] here. After."),
            vec![
                r"See \inputpythonfile{foo.py}[1][20] here.".to_string(),
                "After.".to_string()
            ]
        );
        let file_extras = ["inputpythonfile".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\inputpythonfile foo.py", 0, &file_extras),
            None,
            "configured extra inputpythonfile must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(file, 0, &file_extras),
            Some(file.len()),
            "configured extra inputpythonfile must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpythonfile*{foo.py}", 0, &[]),
            None,
            "inputpythonfile has no star form"
        );
        assert_eq!(
            latex_verb_span_end_with(ranged, 0, &[]),
            Some(ranged.len()),
            "inputpython must not steal inputpythonfile"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "inputpython must not steal inputpy"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\lstinputlisting{foo.py}", 0, &[]),
            Some(r"\lstinputlisting{foo.py}".len()),
            "inputpython must not steal lstinputlisting"
        );
    }

    /// Ticket fixture (GitHub #441): pythontex.sty leftover inline
    /// `\py` / `\pyc` / `\pys` / `\pyb` / `\pyv` / `\pycon` and twins /
    /// `\sympy` / `\pylab` and twins stay one span (brace or `|delim|`
    /// body). Following `After.` still splits. Longer names first.
    /// extras skip so a configured extra does not re-tokenize the
    /// no-body form as Delim. `\inputpy` / `\inputpygments` /
    /// `\pygment` stay their own spans.
    #[test]
    fn latex_pytx_inline_cmds_stay_atomic() {
        let names = [
            "py", "pyc", "pys", "pyb", "pyv", "pycon", "pyconc", "pycons", "pyconv", "sympy",
            "sympyc", "sympys", "sympyb", "sympyv", "sympycon", "pylab", "pylabc", "pylabs",
            "pylabb", "pylabv", "pylabcon",
        ];
        for name in names {
            let cmd = format!("\\{name}{{print(1)}}");
            let text = format!("See {cmd} here. After.");
            let (_, placeholders) = protect_inline_tokens(&text);
            assert!(
                placeholders.iter().any(|p| p == &cmd),
                "{name} span must be protected, got {placeholders:?}"
            );
            assert_eq!(
                latex_verb_span_end_with(&cmd, 0, &[]),
                Some(cmd.len()),
                "{name} brace body must stay one span"
            );
            assert_eq!(
                split(&text),
                vec![format!("See {cmd} here."), "After.".to_string()]
            );
            let delim = format!("\\{name}|print(1)|");
            assert_eq!(
                latex_verb_span_end_with(&delim, 0, &[]),
                Some(delim.len()),
                "{name} delimiter body must stay one span"
            );
            let opts = format!("\\{name}[sess]{{print(1)}}");
            assert_eq!(
                latex_verb_span_end_with(&opts, 0, &[]),
                Some(opts.len()),
                "{name} optional args must stay in the span"
            );
            let no_body = format!("\\{name} After.");
            assert_eq!(
                latex_verb_span_end_with(&no_body, 0, &[]),
                None,
                "{name} without a body is not a verb span"
            );
            let extras = [name.to_string()];
            assert_eq!(
                latex_verb_span_end_with(&no_body, 0, &extras),
                None,
                "configured extra {name} must not re-tokenize the no-body form as Delim"
            );
            assert_eq!(
                latex_verb_span_end_with(&cmd, 0, &extras),
                Some(cmd.len()),
                "configured extra {name} must keep the brace form as leftover"
            );
        }
        assert_eq!(
            latex_verb_span_end_with(r"\pycon{print(1)}", 0, &[]),
            Some(r"\pycon{print(1)}".len()),
            "pycon must not be py + leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pylab{print(1)}", 0, &[]),
            Some(r"\pylab{print(1)}".len()),
            "pylab must not be py + leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pyc{print(1)}", 0, &[]),
            Some(r"\pyc{print(1)}".len()),
            "pyc must not be py + leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "py inline must not steal inputpy"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpygments{python}{foo.py}", 0, &[]),
            Some(r"\inputpygments{python}{foo.py}".len()),
            "py inline must not steal inputpygments"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\pygment{python}{print(1)}", 0, &[]),
            Some(r"\pygment{python}{print(1)}".len()),
            "py inline must not steal pygment"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\py*{print(1)}", 0, &[]),
            None,
            "pythontex inline has no star form"
        );
    }

    /// Ticket fixture (GitHub #445): pythontex.sty leftover
    /// `usefamily` inline cmds stay one span (brace or `|delim|`
    /// body). Following `After.` still splits. Longer names first so
    /// `\rubyc` is not `\ruby` + leftover. extras skip so a configured
    /// extra does not re-tokenize the no-body form as Delim. `\py` /
    /// `\inputpy` / `\inputpython` stay their own spans. `juliacon` /
    /// `Rcon` mint envs, not these inlines.
    #[test]
    fn latex_pytx_usefamily_inline_cmds_stay_atomic() {
        const FAMILIES: &[&str] = &[
            "ruby",
            "rb",
            "julia",
            "jl",
            "matlab",
            "octave",
            "bash",
            "sage",
            "rust",
            "rs",
            "R",
            "perl",
            "pl",
            "perlsix",
            "psix",
            "javascript",
            "js",
        ];
        let mut names = Vec::new();
        for family in FAMILIES {
            names.push(family.to_string());
            for suffix in ["c", "s", "b", "v"] {
                names.push(format!("{family}{suffix}"));
            }
        }
        for name in &names {
            let cmd = format!("\\{name}{{puts 1}}");
            let text = format!("See {cmd} here. After.");
            let (_, placeholders) = protect_inline_tokens(&text);
            assert!(
                placeholders.iter().any(|p| p == &cmd),
                "{name} span must be protected, got {placeholders:?}"
            );
            assert_eq!(
                latex_verb_span_end_with(&cmd, 0, &[]),
                Some(cmd.len()),
                "{name} brace body must stay one span"
            );
            assert_eq!(
                split(&text),
                vec![format!("See {cmd} here."), "After.".to_string()]
            );
            let delim = format!("\\{name}|puts 1|");
            assert_eq!(
                latex_verb_span_end_with(&delim, 0, &[]),
                Some(delim.len()),
                "{name} delimiter body must stay one span"
            );
            let opts = format!("\\{name}[sess]{{puts 1}}");
            assert_eq!(
                latex_verb_span_end_with(&opts, 0, &[]),
                Some(opts.len()),
                "{name} optional args must stay in the span"
            );
            let no_body = format!("\\{name} After.");
            assert_eq!(
                latex_verb_span_end_with(&no_body, 0, &[]),
                None,
                "{name} without a body is not a verb span"
            );
            let extras = [name.to_string()];
            assert_eq!(
                latex_verb_span_end_with(&no_body, 0, &extras),
                None,
                "configured extra {name} must not re-tokenize the no-body form as Delim"
            );
            assert_eq!(
                latex_verb_span_end_with(&cmd, 0, &extras),
                Some(cmd.len()),
                "configured extra {name} must keep the brace form as leftover"
            );
        }
        assert_eq!(
            pytx_inline_cs_name("rubyc{puts 1}"),
            Some("rubyc"),
            "rubyc must not be ruby + leftover"
        );
        assert_eq!(
            pytx_inline_cs_name("ruby{puts 1}"),
            Some("ruby"),
            "ruby base name must stay ruby"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\rubyc{puts 1}", 0, &[]),
            Some(r"\rubyc{puts 1}".len()),
            "rubyc must not be ruby + leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\juliac{1+1}", 0, &[]),
            Some(r"\juliac{1+1}".len()),
            "juliac ticket fixture must stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\javascriptc{1}", 0, &[]),
            Some(r"\javascriptc{1}".len()),
            "javascriptc must not be js + leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\perlsix{1}", 0, &[]),
            Some(r"\perlsix{1}".len()),
            "perlsix must not be perl + leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\juliacon{1+1}", 0, &[]),
            None,
            "juliacon mints envs, not these inlines"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\Rcon{1+1}", 0, &[]),
            None,
            "Rcon mints envs, not these inlines"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\py{print(1)}", 0, &[]),
            Some(r"\py{print(1)}".len()),
            "py inline must stay unchanged"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpy{foo.py}", 0, &[]),
            Some(r"\inputpy{foo.py}".len()),
            "usefamily inline must not steal inputpy"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\inputpython{foo.py}{1}{20}", 0, &[]),
            Some(r"\inputpython{foo.py}{1}{20}".len()),
            "usefamily inline must not steal inputpython"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\sageinput{foo.sage}", 0, &[]),
            Some(r"\sageinput{foo.sage}".len()),
            "sage inline must not steal sageinput"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\ruby*{puts 1}", 0, &[]),
            None,
            "usefamily inline has no star form"
        );
    }

    /// Ticket fixture (GitHub #439): catchfilebetweentags leftover
    /// commands stay one span; following `After.` still splits.
    /// extras skip the no-brace form.
    #[test]
    fn latex_catchfile_cmds_stay_atomic() {
        let tags = r"\CatchFileBetweenTags{\tmp}{foo.tex}{TAG}";
        let text = r"See \CatchFileBetweenTags{\tmp}{foo.tex}{TAG} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == tags),
            "CatchFileBetweenTags span must be protected, got {placeholders:?}"
        );
        assert_eq!(latex_verb_span_end_with(tags, 0, &[]), Some(tags.len()));
        assert_eq!(
            split(text),
            vec![
                r"See \CatchFileBetweenTags{\tmp}{foo.tex}{TAG} here.".to_string(),
                "After.".to_string()
            ]
        );
        let delims = r"\CatchFileBetweenDelims{\tmp}{foo.tex}{START}{END}";
        assert_eq!(
            latex_verb_span_end_with(delims, 0, &[]),
            Some(delims.len()),
            "CatchFileBetweenDelims four braces must stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(
                r"\CatchFileBetweenDelims{\tmp}{foo.tex}{START}{END}[\makeatletter]",
                0,
                &[]
            ),
            Some(r"\CatchFileBetweenDelims{\tmp}{foo.tex}{START}{END}[\makeatletter]".len()),
            "CatchFileBetweenDelims optional setup must stay in the span"
        );
        let exec = r"\ExecuteMetaData{TAG}";
        assert_eq!(latex_verb_span_end_with(exec, 0, &[]), Some(exec.len()));
        assert_eq!(
            latex_verb_span_end_with(r"\ExecuteMetaData[foo.tex]{TAG}", 0, &[]),
            Some(r"\ExecuteMetaData[foo.tex]{TAG}".len()),
            "ExecuteMetaData optional file must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileBetweenTags foo.tex", 0, &[]),
            None,
            "CatchFileBetweenTags without braces is not a verb span"
        );
        let extras = ["CatchFileBetweenTags".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileBetweenTags foo.tex", 0, &extras),
            None,
            "configured extra CatchFileBetweenTags must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(tags, 0, &extras),
            Some(tags.len()),
            "configured extra CatchFileBetweenTags must keep the brace form as leftover"
        );
        let exec_extras = ["ExecuteMetaData".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\ExecuteMetaData TAG", 0, &exec_extras),
            None,
            "configured extra ExecuteMetaData must not re-tokenize the no-brace form as Delim"
        );
        let tags_star = r"\CatchFileBetweenTags*{\tmp}{foo.tex}{TAG}";
        assert_eq!(
            latex_verb_span_end_with(tags_star, 0, &[]),
            Some(tags_star.len()),
            "CatchFileBetweenTags* is leftover"
        );
        let exec_star = r"\ExecuteMetaData*{TAG}";
        assert_eq!(
            latex_verb_span_end_with(exec_star, 0, &[]),
            Some(exec_star.len()),
            "ExecuteMetaData* is leftover"
        );
    }

    /// Ticket fixture (GitHub #462): catchfile leftover `\CatchFileDef`
    /// / `\CatchFileEdef` stay one span; following `After.` still
    /// splits. extras skip the no-brace form. Longer names first so
    /// this is not CatchFile + leftover.
    #[test]
    fn latex_catchfile_def_cmds_stay_atomic() {
        let def = r"\CatchFileDef{\foo}{foo.py}{}";
        let text = r"See \CatchFileDef{\foo}{foo.py}{} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == def),
            "CatchFileDef span must be protected, got {placeholders:?}"
        );
        assert_eq!(latex_verb_span_end_with(def, 0, &[]), Some(def.len()));
        assert_eq!(
            split(text),
            vec![
                r"See \CatchFileDef{\foo}{foo.py}{} here.".to_string(),
                "After.".to_string()
            ]
        );
        let edef = r"\CatchFileEdef{\foo}{foo.py}{}";
        assert_eq!(
            latex_verb_span_end_with(edef, 0, &[]),
            Some(edef.len()),
            "CatchFileEdef three braces must stay one span"
        );
        assert_eq!(
            split(r"See \CatchFileEdef{\foo}{foo.py}{} here. After."),
            vec![
                r"See \CatchFileEdef{\foo}{foo.py}{} here.".to_string(),
                "After.".to_string()
            ]
        );
        let tags = r"\CatchFileBetweenTags{\tmp}{foo.tex}{TAG}";
        assert_eq!(
            latex_verb_span_end_with(tags, 0, &[]),
            Some(tags.len()),
            "CatchFileBetweenTags must stay one leftover span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileDef foo.py", 0, &[]),
            None,
            "CatchFileDef without braces is not a verb span"
        );
        let extras = ["CatchFileDef".to_string(), "CatchFileEdef".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileDef foo.py", 0, &extras),
            None,
            "configured extra CatchFileDef must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileEdef foo.py", 0, &extras),
            None,
            "configured extra CatchFileEdef must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(def, 0, &extras),
            Some(def.len()),
            "configured extra CatchFileDef must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileDef*{\foo}{foo.py}{}", 0, &[]),
            None,
            "CatchFileDef has no star form"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\CatchFileEdef*{\foo}{foo.py}{}", 0, &[]),
            None,
            "CatchFileEdef has no star form"
        );
    }

    /// Ticket fixture (GitHub #439): piton.sty `\PitonInputFileT` /
    /// `\PitonInputFileF` / `\PitonInputFileTF` stay one leftover
    /// span. `\PitonInputFile` unchanged. extras skip the no-brace
    /// form.
    #[test]
    fn latex_pitoninputfile_siblings_stay_atomic() {
        let t = r"\PitonInputFileT{foo.py}{true}";
        assert_eq!(
            latex_verb_span_end_with(t, 0, &[]),
            Some(t.len()),
            "PitonInputFileT must stay one span"
        );
        assert_eq!(
            split(r"See \PitonInputFileT{foo.py}{true} here. After."),
            vec![
                r"See \PitonInputFileT{foo.py}{true} here.".to_string(),
                "After.".to_string()
            ]
        );
        let f = r"\PitonInputFileF{foo.py}{false}";
        assert_eq!(latex_verb_span_end_with(f, 0, &[]), Some(f.len()));
        let tf = r"\PitonInputFileTF{foo.py}{true}{false}";
        assert_eq!(latex_verb_span_end_with(tf, 0, &[]), Some(tf.len()));
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFileT<python>{foo.py}{true}", 0, &[]),
            Some(r"\PitonInputFileT<python>{foo.py}{true}".len()),
            "PitonInputFileT optional angle must stay in the span"
        );
        assert_eq!(
            latex_verb_span_end_with(
                r"\PitonInputFileTF<1-10>[language=python]{foo.py}{t}{f}",
                0,
                &[]
            ),
            Some(r"\PitonInputFileTF<1-10>[language=python]{foo.py}{t}{f}".len()),
            "PitonInputFileTF d<> plus optional args must stay one span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFile{foo.py}", 0, &[]),
            Some(r"\PitonInputFile{foo.py}".len()),
            "PitonInputFile must stay a span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFileT foo.py", 0, &[]),
            None,
            "PitonInputFileT without a brace file arg is not a verb span"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFileT{foo.py}", 0, &[]),
            None,
            "PitonInputFileT without the extra brace is not a verb span"
        );
        let extras = ["PitonInputFileT".to_string()];
        assert_eq!(
            latex_verb_span_end_with(r"\PitonInputFileT foo.py", 0, &extras),
            None,
            "configured extra PitonInputFileT must not re-tokenize the no-brace form as Delim"
        );
        assert_eq!(
            latex_verb_span_end_with(t, 0, &extras),
            Some(t.len()),
            "configured extra PitonInputFileT must keep the brace form as leftover"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\piton|done. Next|", 0, &[]),
            Some(r"\piton|done. Next|".len()),
            "PitonInputFileT must not steal piton"
        );
    }

    /// Ticket fixture (GitHub #275): fancyvrb `\SaveVerb{name}|body|`
    /// is one token; following `After.` still splits.
    #[test]
    fn latex_fancyvrb_saveverb_name_delim_stays_atomic() {
        let text = r"Use \SaveVerb{foo}|done. Next| here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\SaveVerb{foo}|done. Next|"),
            "SaveVerb name+delim span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\SaveVerb{foo}|done. Next|", 0, &[]),
            Some(r"\SaveVerb{foo}|done. Next|".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \SaveVerb{foo}|done. Next| here.".to_string(),
                "After.".to_string()
            ]
        );
    }

    #[test]
    fn latex_saveverb_does_not_steal_saveverbatim() {
        assert_eq!(
            latex_verb_span_end_with(r"\SaveVerbatim|x.y|", 0, &[]),
            None,
            "SaveVerb must not match as a prefix of SaveVerbatim"
        );
        let text = r"Use \SaveVerbatim|x.y| here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().all(|p| p != r"\SaveVerbatim|x.y|"),
            "SaveVerbatim must not become a SaveVerb span, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"Use \SaveVerbatim|x.y| here.".to_string(),
                "After.".to_string()
            ]
        );
    }

    #[test]
    fn latex_saveverb_star_and_optional_args_stay_atomic() {
        assert_eq!(
            latex_verb_span_end_with(r"\SaveVerb*{foo}|done. Next|", 0, &[]),
            Some(r"\SaveVerb*{foo}|done. Next|".len())
        );
        let text = r"See \SaveVerb[aftersave=\relax]{foo}|a.b%| please. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == r"\SaveVerb[aftersave=\relax]{foo}|a.b%|"),
            "SaveVerb optional args must be protected, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \SaveVerb[aftersave=\relax]{foo}|a.b%| please.".to_string(),
                "After.".to_string()
            ]
        );
    }

    /// Ticket fixture (GitHub #305): piton.sty `\piton|done. Next|` is
    /// one token like `\verb`; `\piton{done. Next}` stays one token via
    /// generic cmd-arg and does not consume the rest of the line.
    #[test]
    fn latex_piton_pipe_stays_atomic() {
        let text = r"See \piton|done. Next| here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\piton|done. Next|"),
            "piton pipe span must be protected, got {placeholders:?}"
        );
        assert_eq!(
            latex_verb_span_end_with(r"\piton|done. Next|", 0, &[]),
            Some(r"\piton|done. Next|".len())
        );
        assert_eq!(
            split(text),
            vec![
                r"See \piton|done. Next| here.".to_string(),
                "After.".to_string()
            ]
        );
        let pct = r"See \piton|a.b%| please. Next.";
        let (_, pct_ph) = protect_inline_tokens(pct);
        assert!(
            pct_ph.iter().any(|p| p == r"\piton|a.b%|"),
            "inner % of \\piton|...| must stay in the span, got {pct_ph:?}"
        );
        assert_eq!(
            split(pct),
            vec![r"See \piton|a.b%| please.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn latex_piton_brace_stays_on_generic_cmd_arg() {
        assert_eq!(
            latex_verb_span_end_with(r"\piton{done. Next}", 0, &[]),
            None,
            "\\piton{{...}} must not be a verb span"
        );
        let text = r"See \piton{done. Next} here. After.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\piton{done. Next}"),
            "\\piton{{done. Next}} must stay one generic cmd-arg, got {placeholders:?}"
        );
        assert!(
            placeholders.iter().all(|p| p != text),
            "\\piton{{...}} must not swallow the rest of the line, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                r"See \piton{done. Next} here.".to_string(),
                "After.".to_string()
            ]
        );
    }

    #[test]
    fn unmatched_latex_verb_extends_to_eol() {
        let text = r"See \verb|a%b. Next";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == r"\verb|a%b. Next"),
            "unmatched verb must run to EOL, got {placeholders:?}"
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn latex_nbsp_after_abbrev_stays_attached() {
        // `Eq.~\ref{}` is one token in LaTeX. Org `~code~` pairing does
        // not take a closer before `\`, so abbreviation merge must not
        // insert a space between `Eq.` and `~`.
        let text = r"See Fig. ~1, Eq.~\ref{eq:diff}, and Dr. Smith. Next.";
        assert_eq!(
            split(text),
            vec![
                r"See Fig. ~1, Eq.~\ref{eq:diff}, and Dr. Smith.".to_string(),
                "Next.".to_string(),
            ]
        );
    }

    #[test]
    fn empty_input() {
        assert_eq!(split(""), Vec::<String>::new());
    }

    #[test]
    fn single_sentence() {
        assert_eq!(split("Just one sentence."), vec!["Just one sentence."]);
    }

    #[test]
    fn question_and_exclamation() {
        assert_eq!(
            split("Is this working? Yes! It is."),
            vec!["Is this working?", "Yes!", "It is."]
        );
    }

    #[test]
    fn no_trailing_period() {
        assert_eq!(
            split("First sentence. Second without period"),
            vec!["First sentence.", "Second without period"]
        );
    }

    #[test]
    fn extra_abbreviations() {
        // "Abstr" is not a built-in abbreviation, so the default splitter
        // would break at "Abstr." The extra list prevents that.
        let splitter = UnicodeSentenceSplitter::with_extra_abbreviations(&[
            "Abstr".to_string(),
            "Suppl".to_string(),
        ]);
        assert_eq!(
            splitter.split("See Abstr. 5 for details. The results follow."),
            vec!["See Abstr. 5 for details.", "The results follow."]
        );
        // Without extra, "Abstr." would cause a false break:
        let default = UnicodeSentenceSplitter::new();
        let result = default.split("See Abstr. 5 for details. The results follow.");
        // Default splits at "Abstr." since it doesn't know the abbreviation
        assert!(result.len() > 1);
    }

    #[test]
    fn inline_org_link_preserved() {
        assert_eq!(
            split("See [[https://example.com][Ex. Site]] for details. Then continue."),
            vec![
                "See [[https://example.com][Ex. Site]] for details.",
                "Then continue."
            ]
        );
    }

    #[test]
    fn inline_org_angle_link_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #335 / snapper-rhqk: ol.el org-link-angle-re allows
        // spaces, so `<file:fig. 1.png>` stays one token. `Next.` still
        // splits. Bracket `[[file:fig. 1.png]]` stays its own token.
        let angle = "<file:fig. 1.png>";
        let bracket = "[[file:fig. 1.png]]";
        let text = "See <file:fig. 1.png> today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == angle),
            "angle link must be one token, got {placeholders:?}"
        );
        assert!(
            !placeholders.iter().any(|p| p == "file:fig"),
            "bare file: must not steal the angle link, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == angle),
            "angle link must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See <file:fig. 1.png> today.".to_string(),
                "Next.".to_string()
            ]
        );
        let bracket_text = "See [[file:fig. 1.png]] today. Next.";
        let (_, bracket_ph) = protect_inline_tokens(bracket_text);
        assert!(
            bracket_ph.iter().any(|p| p == bracket),
            "bracket link must stay one token, got {bracket_ph:?}"
        );
        assert_eq!(
            split(bracket_text),
            vec![
                "See [[file:fig. 1.png]] today.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    #[test]
    fn rust_generic_bound_is_not_an_org_angle_link() {
        let text = "Use Vec<T: Bound> today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p == "<T: Bound>"),
            "Pascal-case generic must not match org-link-angle-re, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec!["Use Vec<T: Bound> today.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn org_angle_link_folded_continuation_is_one_token() {
        // Emacs org-link-angle-re folded arm: `\n[ \t]*[^> \t\n][^>\n]*`.
        let link = "<file:fig.\n  1.png>";
        let text = "See <file:fig.\n  1.png> today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == link),
            "folded angle link must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See <file:fig.\n  1.png> today.".to_string(),
                "Next.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_radio_target_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #211 / snapper-gz10: org-element radio targets
        // `<<<contents>>>` stay one token so an interior period is not
        // a sentence boundary. `Next sentence.` still splits.
        let radio = "<<<the Fourier. transform>>>";
        let text = "See <<<the Fourier. transform>>> in the text. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == radio),
            "radio target must be one token, got {placeholders:?}"
        );
        assert!(
            !placeholders
                .iter()
                .any(|p| p == "<<the Fourier. transform>>"),
            "radio must not collapse to the inner angle target, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == radio),
            "radio target must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See <<<the Fourier. transform>>> in the text.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_angle_target_interior_punct_is_not_a_sentence_boundary() {
        // Same class as radio: org-element-target-parser `<<sec. intro>>`.
        let target = "<<sec. intro>>";
        let text = "See <<sec. intro>> in the text. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == target),
            "angle target must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == target),
            "angle target must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See <<sec. intro>> in the text.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_macro_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #212 / snapper-aunh: org-element-macro-parser
        // {{{name}}} / {{{name(args)}}} stay one token so an interior
        // period is not a sentence boundary. `Next sentence.` still splits.
        let mac = "{{{cite(Smith. 2020)}}}";
        let text = "See {{{cite(Smith. 2020)}}} for the source. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == mac),
            "org macro must be one token, got {placeholders:?}"
        );
        assert!(
            !placeholders.iter().any(|p| p == "{{cite(Smith. 2020)}}"),
            "two-brace form is not a macro, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == mac),
            "macro must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See {{{cite(Smith. 2020)}}} for the source.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_macro_without_args_is_one_token() {
        let mac = "{{{title}}}";
        let text = "See {{{title}}} for the source. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == mac),
            "no-arg macro must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See {{{title}}} for the source.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn two_brace_form_is_not_an_org_macro() {
        let text = "See {{cite(Smith. 2020)}} for the source. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders
                .iter()
                .any(|p| p.contains("{{cite") || p.contains("Smith. 2020")),
            "two-brace {{...}} must not be a macro token, got {placeholders:?}"
        );
    }

    #[test]
    fn unclosed_org_macro_is_not_an_inline_token() {
        let text = "See {{{cite(Smith. 2020 for the source. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p.contains("{{{cite")),
            "unclosed macro must not swallow the sentence, got {placeholders:?}"
        );
    }

    #[test]
    fn inline_org_timestamp_range_is_one_token() {
        // GitHub #248 / snapper-c0fn: org-element-timestamp-parser.
        // Active range stays one token. `Next sentence.` still splits.
        let ts = "<2024-01-01 Mon 10:00>--<2024-01-02 Tue 12:00>";
        let text =
            "Meet at <2024-01-01 Mon 10:00>--<2024-01-02 Tue 12:00> then leave. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == ts),
            "timestamp range must be one token, got {placeholders:?}"
        );
        assert!(
            !placeholders
                .iter()
                .any(|p| p == "<2024-01-01 Mon 10:00>" || p == "<2024-01-02 Tue 12:00>"),
            "range must not fall back to two singles, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == ts),
            "timestamp range must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "Meet at <2024-01-01 Mon 10:00>--<2024-01-02 Tue 12:00> then leave.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_timestamp_repeater_interior_punct_is_not_a_sentence_boundary() {
        // `.+1w` is org repeater-type catch-up; the period is not a boundary.
        let ts = "<2024-01-01 Mon .+1w>";
        let text = "Meet at <2024-01-01 Mon .+1w> then leave. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == ts),
            "active timestamp with repeater must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "Meet at <2024-01-01 Mon .+1w> then leave.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_inactive_timestamp_is_one_token() {
        let ts = "[2024-01-01 Mon 10:00]";
        let text = "Logged [2024-01-01 Mon 10:00] then leave. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == ts),
            "inactive timestamp must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "Logged [2024-01-01 Mon 10:00] then leave.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_diary_sexp_is_one_token() {
        let ts = "<%%(equal (calendar-day-of-week date) 1.)>";
        let text = "Meet at <%%(equal (calendar-day-of-week date) 1.)> then leave. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == ts),
            "diary sexp timestamp must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "Meet at <%%(equal (calendar-day-of-week date) 1.)> then leave.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_inactive_timestamp_range_is_one_token() {
        let ts = "[2024-01-01 Mon 10:00]--[2024-01-02 Tue 12:00]";
        let text =
            "Logged [2024-01-01 Mon 10:00]--[2024-01-02 Tue 12:00] then leave. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == ts),
            "inactive timestamp range must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "Logged [2024-01-01 Mon 10:00]--[2024-01-02 Tue 12:00] then leave.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn angle_autolink_is_not_an_org_timestamp() {
        let text = "See <https://example.com> today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == "<https://example.com>"),
            "autolink must stay an autolink, got {placeholders:?}"
        );
        assert!(
            !placeholders
                .iter()
                .any(|p| p.starts_with("<20") || p.contains("%%")),
            "autolink must not match as a timestamp, got {placeholders:?}"
        );
    }

    #[test]
    fn inline_org_macro_args_may_span_lines() {
        // org-element-macro-parser args are `(?:.|\n)*?`.
        let mac = "{{{cite(Smith.\n2020)}}}";
        let text = "See {{{cite(Smith.\n2020)}}} for the source. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == mac),
            "multiline-arg macro must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See {{{cite(Smith.\n2020)}}} for the source.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_src_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #214 / snapper-pdtw: org-element-inline-src-block-parser
        // `src_lang{...}` stays one token. `Next sentence.` still splits.
        let src = "src_python{print(1. 2)}";
        let text = "Use src_python{print(1. 2)} today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == src),
            "inline src must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == src),
            "inline src must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "Use src_python{print(1. 2)} today.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_src_headers_and_nested_braces_stay_one_token() {
        let src = "src_python[:results output]{d = {1. 2}}";
        let text = "Use src_python[:results output]{d = {1. 2}} today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == src),
            "header + nested braces must stay one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "Use src_python[:results output]{d = {1. 2}} today.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_call_interior_punct_is_not_a_sentence_boundary() {
        // Same class: org-element-inline-babel-call-parser `call_name(...)`.
        let call = "call_name(1. 2)";
        let text = "Use call_name(1. 2) today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == call),
            "inline babel call must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == call),
            "inline babel call must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "Use call_name(1. 2) today.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_call_headers_and_nested_parens_stay_one_token() {
        let call = "call_name[:results output](f(1. 2))[:results html]";
        let text = "Use call_name[:results output](f(1. 2))[:results html] today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == call),
            "call headers + nested parens must stay one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "Use call_name[:results output](f(1. 2))[:results html] today.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn ordinary_call_parens_are_not_an_inline_org_call() {
        // `call_name(...)` is the babel object. Bare `print(1. 2)` is prose
        // and must not become an atomic wrap span.
        let text = "Use print(1. 2) today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p.contains("print(1. 2)")),
            "ordinary parens must not be an inline call, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            !spans
                .iter()
                .any(|&(s, e)| text[s..e].contains("print(1. 2)")),
            "ordinary parens must not be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        let parts = split(text);
        assert_eq!(parts.last().map(String::as_str), Some("Next sentence."));
        assert!(
            parts.iter().any(|p| p.contains("today.")),
            "prose after the parens must stay in the first sentence, got {parts:?}"
        );
    }

    #[test]
    fn inline_org_src_matches_after_leading_underscore() {
        // `_src_` at BOL / after space is `\<src_`. Hyphen is not a
        // subscript opener here, so `foo-src_python` is an object.
        let src = "src_python{print(1. 2)}";
        for (text, first) in [
            (
                "See _src_python{print(1. 2)} today. Next sentence.",
                "See _src_python{print(1. 2)} today.",
            ),
            (
                "See foo-src_python{print(1. 2)} today. Next sentence.",
                "See foo-src_python{print(1. 2)} today.",
            ),
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                placeholders.iter().any(|p| p == src),
                "src_ after leading _ or hyphen must be one token, got {placeholders:?} for {text:?}"
            );
            let spans = atomic_inline_spans(text);
            assert!(
                spans.iter().any(|&(s, e)| &text[s..e] == src),
                "src_ after leading _ or hyphen must be an atomic wrap span, got {:?} for {text:?}",
                spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
            );
            assert_eq!(
                split(text),
                vec![first.to_string(), "Next sentence.".to_string()]
            );
        }
    }

    #[test]
    fn inline_org_src_after_word_underscore_is_subscript() {
        // org-element--object-regexp matches the subscript first, so
        // `foo_src_` / `x_src_` are not inline-src-block. Leftover braces
        // stay prose.
        let src = "src_python{print(1. 2)}";
        for text in [
            "See foo_src_python{print(1. 2)} today. Next sentence.",
            "See x_src_python{print(1. 2)} today. Next sentence.",
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                !placeholders.iter().any(|p| p.contains(src) || p == src),
                "src_ after word-underscore is a subscript, got {placeholders:?} for {text:?}"
            );
            let spans = atomic_inline_spans(text);
            assert!(
                !spans.iter().any(|&(s, e)| text[s..e].contains(src)),
                "src_ after word-underscore must not be an atomic wrap span, got {:?} for {text:?}",
                spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
            );
            let parts = split(text);
            assert!(
                parts.iter().any(|p| p.contains("Next sentence.")),
                "Next sentence. still splits, got {parts:?} for {text:?}"
            );
        }
    }

    #[test]
    fn inline_org_brace_subscript_is_atomic_wrap_span() {
        // GitHub #338 / snapper-upgw: org-match-substring-regexp brace
        // arm. `H_{2. 0}` stays one wrap token. `Next.` still splits.
        let token = "_{2. 0}";
        let text = "See H_{2. 0} today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == token),
            "brace subscript must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == token),
            "brace subscript must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec!["See H_{2. 0} today.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn inline_org_brace_superscript_is_atomic_wrap_span() {
        let token = "^{n. 1}";
        let text = "See x^{n. 1} today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == token),
            "brace superscript must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == token),
            "brace superscript must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec!["See x^{n. 1} today.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn no_space_org_brace_subscript_is_unchanged() {
        let token = "_{2.0}";
        let text = "See H_{2.0} today. Next.";
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == token),
            "no-space brace form stays one span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec!["See H_{2.0} today.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn space_before_org_brace_script_is_not_a_span() {
        let text = "See _{2. 0} today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p.contains("_{2. 0}")),
            "space before [_^] is not a subscript, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            !spans.iter().any(|&(s, e)| text[s..e].contains("_{2. 0}")),
            "space before [_^] must not be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
    }

    #[test]
    fn bol_org_brace_script_is_not_a_span() {
        // `\\S-` requires a predecessor. `_{2. 0}` at BOL is not a match.
        let text = "_{2. 0} today. Next.";
        let spans = atomic_inline_spans(text);
        assert!(
            !spans.iter().any(|&(s, e)| text[s..e].contains("_{2. 0}")),
            "BOL [_^] must not be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
    }

    #[test]
    fn escaped_org_brace_script_is_not_a_span() {
        let text = "See H\\_{2. 0} today. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p.contains("_{2. 0}")),
            "backslash before [_^] is not a subscript, got {placeholders:?}"
        );
    }

    #[test]
    fn inline_org_paren_subscript_is_atomic_wrap_span() {
        // Same regexp: org-create-multibrace-regexp on `(` `)`.
        let token = "_(2. 0)";
        let text = "See H_(2. 0) today. Next.";
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == token),
            "paren subscript must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec!["See H_(2. 0) today.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn org_export_snippet_html5_and_hyphen_backends_stay_atomic() {
        // GitHub #354 / snapper-sxte: org-element backend is [-A-Za-z0-9]+.
        for token in ["@@html5:1. 2@@", "@@html-5:1. 2@@", "@@latex:1. 2@@"] {
            let text = format!("See {token} today. Next.");
            let spans = atomic_inline_spans(&text);
            assert!(
                spans.iter().any(|&(s, e)| &text[s..e] == token),
                "{token} must be an atomic wrap span, got {:?}",
                spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
            );
            assert_eq!(
                split(&text),
                vec![format!("See {token} today."), "Next.".to_string()]
            );
        }
    }

    #[test]
    fn inline_org_src_requires_word_boundary() {
        // Word char before `s` is not `\<`. `case-fold-search` is nil.
        for text in [
            "asrc_python{print(1. 2)} today. Next sentence.",
            "1src_python{print(1. 2)} today. Next sentence.",
            "SRC_python{print(1. 2)} today. Next sentence.",
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                !placeholders
                    .iter()
                    .any(|p| p.contains("src_python{print(1. 2)}")
                        || p.contains("SRC_python{print(1. 2)}")),
                "src_ must not match after a word char or when folded, got {placeholders:?} for {text:?}"
            );
        }
    }

    #[test]
    fn inline_org_call_matches_after_leading_underscore() {
        let call = "call_name(1. 2)";
        for (text, first) in [
            (
                "See _call_name(1. 2) today. Next sentence.",
                "See _call_name(1. 2) today.",
            ),
            (
                "See foo-call_name(1. 2) today. Next sentence.",
                "See foo-call_name(1. 2) today.",
            ),
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                placeholders.iter().any(|p| p == call),
                "call_ after leading _ or hyphen must be one token, got {placeholders:?} for {text:?}"
            );
            let spans = atomic_inline_spans(text);
            assert!(
                spans.iter().any(|&(s, e)| &text[s..e] == call),
                "call_ after leading _ or hyphen must be an atomic wrap span, got {:?} for {text:?}",
                spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
            );
            assert_eq!(
                split(text),
                vec![first.to_string(), "Next sentence.".to_string()]
            );
        }
    }

    #[test]
    fn inline_org_call_after_word_underscore_is_subscript() {
        let call = "call_name(1. 2)";
        for text in [
            "See foo_call_name(1. 2) today. Next sentence.",
            "See x_call_name(1. 2) today. Next sentence.",
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                !placeholders.iter().any(|p| p.contains(call) || p == call),
                "call_ after word-underscore is a subscript, got {placeholders:?} for {text:?}"
            );
            let spans = atomic_inline_spans(text);
            assert!(
                !spans.iter().any(|&(s, e)| text[s..e].contains(call)),
                "call_ after word-underscore must not be an atomic wrap span, got {:?} for {text:?}",
                spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
            );
            let parts = split(text);
            assert!(
                parts.iter().any(|p| p.contains("Next sentence.")),
                "Next sentence. still splits, got {parts:?} for {text:?}"
            );
        }
    }

    #[test]
    fn inline_org_call_requires_word_boundary() {
        for text in [
            "acall_name(1. 2) today. Next sentence.",
            "1call_name(1. 2) today. Next sentence.",
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                !placeholders.iter().any(|p| p.contains("call_name(1. 2)")),
                "call_ must not match after a word char, got {placeholders:?} for {text:?}"
            );
        }
    }

    #[test]
    fn inline_org_cite_page_locator_is_not_a_sentence_boundary() {
        // EN_ABBREVIATIONS has `pp` but not `p`. Bracket-depth merge can
        // glue a UAX split, but wrap still cuts on `p. 7` unless the
        // org-element citation is one inline token.
        let cite = "[cite/t:see;@foo p. 7;@bar pp. 4;by foo]";
        let text = "See [cite/t:see;@foo p. 7;@bar pp. 4;by foo]. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cite),
            "org citation must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == cite),
            "citation must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See [cite/t:see;@foo p. 7;@bar pp. 4;by foo].".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_org_footnote_reference_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #231 / snapper-gjkj: org-element-footnote-reference-parser
        // `[fn:: …]` stays one token so an interior period is not a
        // sentence boundary. `Next sentence.` still splits.
        let note = "[fn:: the Fourier. transform]";
        let text = "See [fn:: the Fourier. transform] in the notes. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == note),
            "inline footnote must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == note),
            "inline footnote must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See [fn:: the Fourier. transform] in the notes.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn named_inline_org_footnote_reference_is_one_token() {
        let note = "[fn:note: the Fourier. transform]";
        let text = "See [fn:note: the Fourier. transform] in the notes. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == note),
            "named inline footnote must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See [fn:note: the Fourier. transform] in the notes.".to_string(),
                "Next sentence.".to_string()
            ]
        );
        let hyphen = "[fn:foo-bar: the Fourier. transform]";
        let hyphen_text = "See [fn:foo-bar: the Fourier. transform] in the notes. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(hyphen_text);
        assert!(
            placeholders.iter().any(|p| p == hyphen),
            "hyphen label must stay one token, got {placeholders:?}"
        );
        assert_eq!(
            split(hyphen_text),
            vec![
                "See [fn:foo-bar: the Fourier. transform] in the notes.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn standard_org_footnote_reference_is_not_an_inline_token() {
        // `[fn:1]` is org-footnote-re standard, not the inline arm.
        // Protecting it would split `See the claim.[fn:1]` at `claim.`.
        let text = "See the claim.[fn:1] Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p == "[fn:1]"),
            "standard [fn:1] must not be a token, got {placeholders:?}"
        );
        let parts = split(text);
        assert!(
            parts.iter().any(|p| p.contains("See the claim.[fn:1]")),
            "standard ref must stay on the preceding sentence, got {parts:?}"
        );
    }

    #[test]
    fn unclosed_inline_org_footnote_is_not_an_inline_token() {
        let text = "See [fn:: the Fourier. transform in the notes. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p.contains("[fn::")),
            "unclosed inline footnote must not swallow the sentence, got {placeholders:?}"
        );
    }

    #[test]
    fn nested_bracket_inline_org_footnote_is_one_token() {
        // org-element scan-lists on [] so `[fig. 1]` and `[[link]]` stay inside.
        let note = "[fn:: see [fig. 1]]";
        let text = "See [fn:: see [fig. 1]] in the notes. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == note),
            "nested-bracket footnote must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See [fn:: see [fig. 1]] in the notes.".to_string(),
                "Next sentence.".to_string()
            ]
        );
        let link = "[fn:: see [[https://ex.com][ex. site]]]";
        let link_text = "See [fn:: see [[https://ex.com][ex. site]]] in the notes. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(link_text);
        assert!(
            placeholders.iter().any(|p| p == link),
            "nested [[link]] must stay inside the footnote, got {placeholders:?}"
        );
        assert_eq!(
            split(link_text),
            vec![
                "See [fn:: see [[https://ex.com][ex. site]]] in the notes.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_rst_substitution_ref_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #233 / snapper-15i9: Docutils Inliner.substitution_ref
        // `|fig. 1|` stays one token so an interior period is not a
        // sentence boundary. `Next sentence.` still splits.
        let sub = "|fig. 1|";
        let text = "See |fig. 1| in the caption. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == sub),
            "substitution_ref must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == sub),
            "substitution_ref must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See |fig. 1| in the caption.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn rst_substitution_ref_hyperlink_suffix_stays_one_token() {
        for sub in ["|fig. 1|_", "|fig. 1|__"] {
            let text = format!("See {sub} in the caption. Next sentence.");
            let (_, placeholders) = protect_inline_tokens(&text);
            assert!(
                placeholders.iter().any(|p| p == sub),
                "suffixed substitution_ref must be one token, got {placeholders:?} for {sub}"
            );
            assert_eq!(
                split(&text),
                vec![
                    format!("See {sub} in the caption."),
                    "Next sentence.".to_string()
                ]
            );
        }
    }

    #[test]
    fn rst_line_block_and_open_bar_are_not_substitution_refs() {
        // Docutils line_block is `| ` (space after opener). Unclosed
        // `|fig. 1` is not substitution_ref. Leading/trailing space
        // inside the bars is invalid. `\Verb|...|` is a fancyvrb verb
        // token (GitHub #243), not a substitution_ref.
        for text in [
            "| This is a line. Another sentence.",
            "See |fig. 1 in the caption. Next sentence.",
            "See | fig. 1| in the caption. Next sentence.",
            "See |fig. 1 | in the caption. Next sentence.",
        ] {
            let (_, placeholders) = protect_inline_tokens(text);
            assert!(
                !placeholders.iter().any(|p| p.contains("fig. 1")
                    || p.contains("This is a line")
                    || p.starts_with("| ")),
                "invalid / line-block `|` must not be a token, got {placeholders:?} for {text:?}"
            );
        }
        let parts = split("See |fig. 1 in the caption. Next sentence.");
        assert_eq!(parts.last().map(String::as_str), Some("Next sentence."));
        assert!(
            parts.iter().any(|p| p.contains("fig.")),
            "unclosed |fig. 1 must still expose the interior period, got {parts:?}"
        );
    }

    #[test]
    fn rst_version_substitution_ref_is_one_token_and_still_splits() {
        // snapper-t0th: `|version|` stays Prose. The closer period is
        // still a sentence end.
        let sub = "|version|";
        let text = "The current release is |version|. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == sub),
            "|version| must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "The current release is |version|.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_math_preserved() {
        assert_eq!(
            split("The value $x = 3.14$ matters. Next sentence."),
            vec!["The value $x = 3.14$ matters.", "Next sentence."]
        );
    }

    #[test]
    fn dollar_math_closed_by_period_stays_one_span() {
        let math = "$See this. Then that.$";
        let text = "See $See this. Then that.$ today. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == math),
            "period-closed math must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See $See this. Then that.$ today.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn shortcut_reference_label_stays_one_span() {
        let link = "[Theorem. Proof]";
        let text = "See [Theorem. Proof] for details. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == link),
            "shortcut label must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See [Theorem. Proof] for details.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn pandoc_citation_stays_one_span() {
        let cite = "[@doe2020, see this. Then that]";
        let text = "See [@doe2020, see this. Then that] for details. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == cite),
            "pandoc citation must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See [@doe2020, see this. Then that] for details.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_markdown_link_preserved() {
        assert_eq!(
            split("Visit [Example Inc.](https://example.com) now. Then read more."),
            vec![
                "Visit [Example Inc.](https://example.com) now.",
                "Then read more."
            ]
        );
    }

    #[test]
    fn inline_markdown_reference_link_interior_punct_is_not_a_sentence_boundary() {
        // GitHub #215 / snapper-e8g6: CM 6.3 `[text][ref]` must stay one
        // token so an interior period is not a sentence boundary.
        let link = "[the Fourier. transform][wiki]";
        let text = "See [the Fourier. transform][wiki] for details. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == link),
            "reference link must be one token, got {placeholders:?}"
        );
        let spans = atomic_inline_spans(text);
        assert!(
            spans.iter().any(|&(s, e)| &text[s..e] == link),
            "reference link must be an atomic wrap span, got {:?}",
            spans.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>()
        );
        assert_eq!(
            split(text),
            vec![
                "See [the Fourier. transform][wiki] for details.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn inline_markdown_collapsed_reference_link_interior_punct() {
        let link = "[the Fourier. transform][]";
        let text = "See [the Fourier. transform][] for details. Next sentence.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == link),
            "collapsed reference must be one token, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec![
                "See [the Fourier. transform][] for details.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn markdown_link_reference_definition_is_not_an_inline_token() {
        let text = "[wiki]: https://example.org/fourier";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            !placeholders.iter().any(|p| p.contains("[wiki]:")),
            "LRD must not be swallowed as [text][ref], got {placeholders:?}"
        );
    }

    #[test]
    fn inline_code_preserved() {
        assert_eq!(
            split("Use `std.io.Read` for input. Then process."),
            vec!["Use `std.io.Read` for input.", "Then process."]
        );
    }

    #[test]
    fn autolink_preserved() {
        assert_eq!(
            split("Visit <https://example.com/a.b> today. Then read more."),
            vec!["Visit <https://example.com/a.b> today.", "Then read more."]
        );
    }

    #[test]
    fn atomic_inline_spans_cover_wrap_tokens() {
        let text = "See [the example site](https://ex.com) and `some long code` plus $E = m$ and [[https://example.com][the example site]] and <https://ex.com/a>.";
        let spans = atomic_inline_spans(text);
        let tokens: Vec<&str> = spans.iter().map(|&(s, e)| &text[s..e]).collect();
        assert!(
            tokens.contains(&"[the example site](https://ex.com)"),
            "markdown link: {tokens:?}"
        );
        assert!(
            tokens.contains(&"`some long code`"),
            "inline code: {tokens:?}"
        );
        assert!(tokens.contains(&"$E = m$"), "math: {tokens:?}");
        assert!(
            tokens.contains(&"[[https://example.com][the example site]]"),
            "org link: {tokens:?}"
        );
        assert!(
            tokens.contains(&"<https://ex.com/a>"),
            "autolink: {tokens:?}"
        );
    }

    #[test]
    fn org_bold_with_internal_period_not_split() {
        // Splitting would leave a line starting with `*Bold...` (false headline).
        assert_eq!(
            split("End of first. *Bold spans period. Continues* after."),
            vec!["End of first.", "*Bold spans period. Continues* after."]
        );
    }

    #[test]
    fn org_verbatim_inner_equals_pairs_to_the_real_closer() {
        // `pandoc -f org` makes two Code inlines, class verbatim, contents
        // `x = 1 -- note.` and `s = "x"`. A `=[^=]+=` regex instead closes
        // on the inner `=` and leaves the period after `note.` unprotected.
        let text = r#"so =x = 1 -- note.= reflows while =s = "x"= does not."#;
        let (protected, placeholders) = protect_inline_tokens(text);
        assert_eq!(
            placeholders,
            vec![
                r#"=x = 1 -- note.="#.to_string(),
                r#"=s = "x"="#.to_string(),
            ],
            "pairing must not close on the inner `=`; got {placeholders:?} from {protected:?}"
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn org_verbatim_inner_equals_alone_stays_one_sentence() {
        let text = "so =x = 1 -- note.= reflows here.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert_eq!(placeholders, vec!["=x = 1 -- note.=".to_string()]);
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn org_verbatim_second_span_alone_does_not_need_inner_equals() {
        let text = r#"so =x -- note.= reflows while =s = "x"= does not."#;
        let (_, placeholders) = protect_inline_tokens(text);
        assert_eq!(
            placeholders,
            vec!["=x -- note.=".to_string(), r#"=s = "x"="#.to_string(),]
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn org_code_span_with_dot_pl_stays_atomic() {
        let text = "~latexindent.pl~ covers LaTeX only. Snapper handles Org.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert_eq!(placeholders, vec!["~latexindent.pl~".to_string()]);
        assert_eq!(
            split(text),
            vec![
                "~latexindent.pl~ covers LaTeX only.".to_string(),
                "Snapper handles Org.".to_string(),
            ]
        );
    }

    #[test]
    fn markdown_code_span_with_dot_pl_stays_atomic() {
        let text = "`latexindent.pl` covers LaTeX only. Snapper handles Org.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert_eq!(placeholders, vec!["`latexindent.pl`".to_string()]);
        assert_eq!(
            split(text),
            vec![
                "`latexindent.pl` covers LaTeX only.".to_string(),
                "Snapper handles Org.".to_string(),
            ]
        );
    }

    #[test]
    fn org_code_inner_tilde_pairs_to_the_real_closer() {
        let text = r#"so ~x ~ 1 -- note.~ reflows while ~s ~ "x"~ does not."#;
        let (_, placeholders) = protect_inline_tokens(text);
        assert_eq!(
            placeholders,
            vec![
                r#"~x ~ 1 -- note.~"#.to_string(),
                r#"~s ~ "x"~"#.to_string(),
            ]
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn markdown_double_backticks_can_hold_a_backtick() {
        let text = r#"see ``x ` 1 -- note.`` and ``s ` "x"`` too."#;
        let (_, placeholders) = protect_inline_tokens(text);
        assert_eq!(
            placeholders,
            vec![
                r#"``x ` 1 -- note.``"#.to_string(),
                r#"``s ` "x"``"#.to_string(),
            ]
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn org_italic_with_internal_period_not_split() {
        assert_eq!(
            split("Lead-in. /Italic has a period. Still italic/ trail."),
            vec!["Lead-in.", "/Italic has a period. Still italic/ trail."]
        );
    }

    #[test]
    fn angle_bracket_tail_after_period_preserved() {
        // UAX #29 can drop a lone `>` after `.` without merge_tail_punctuation.
        assert_eq!(
            split("snapshot field is Box[T], not Vec[T]"),
            vec!["snapshot field is Box[T], not Vec[T]"]
        );
        assert_eq!(split("see <a.>"), vec!["see <a.>"]);
    }

    #[test]
    fn double_quoted_span_with_internal_period_not_split() {
        assert_eq!(
            split(r#"He said "Hello world. How are you?" Then he left."#),
            vec![r#"He said "Hello world. How are you?""#, "Then he left."]
        );
    }

    #[test]
    fn curly_double_quoted_span_with_internal_period_not_split() {
        assert_eq!(
            split("He said \u{201C}Hello world. How are you?\u{201D} Then he left."),
            vec![
                "He said \u{201C}Hello world. How are you?\u{201D}",
                "Then he left."
            ]
        );
    }

    #[test]
    fn quoted_title_with_abbrev_stays_one_sentence() {
        assert_eq!(
            split(r#"See the note "Fig. 3 is wrong." in the appendix."#),
            vec![r#"See the note "Fig. 3 is wrong." in the appendix."#]
        );
    }

    #[test]
    fn plaintext_format_keeps_dialogue_quote_together() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "He said \"Hello world. How are you?\" Then he left.\n";
        let cfg = FormatConfig {
            format: Format::Plaintext,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            !out.contains("world.\nHow"),
            "must not break inside ASCII double quotes, got:\n{out}"
        );
        assert!(
            out.contains("you?\"\nThen") || out.contains("you?\" Then"),
            "may break after closing quote; got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn paren_span_with_internal_period_capital_not_split() {
        assert_eq!(
            split("See (Fig. 3 is wrong. Really.) Next."),
            vec!["See (Fig. 3 is wrong. Really.)", "Next."]
        );
    }

    #[test]
    fn paren_space_before_closer_then_capital_splits_like_tight_closer() {
        // GitHub #266: UAX breaks `(. aA. )A` after the space. Glue only
        // `)`, not `)A`, and keep the space: it is part of the text. The
        // tight form already splits after `)`.
        assert_eq!(
            split("(. aA. )A"),
            vec!["(. aA. )".to_string(), "A".to_string()]
        );
        assert_eq!(
            split("(. aA.)A"),
            vec!["(. aA.)".to_string(), "A".to_string()]
        );
    }

    #[test]
    fn paren_space_before_closer_quote_then_capital_splits() {
        // snapper-rgxt: UAX of `(. aA. )"A` is `(. aA. ` + `)"A`. Glue
        // only `)`; quote+capital is the next sentence. Greedy `)"` would
        // toggle DelimState back inside.
        assert_eq!(
            split(r#"(. aA. )"A"#),
            vec![r#"(. aA. )"#.to_string(), r#""A"#.to_string()]
        );
        assert_eq!(
            split(r#"(. aA. )'A"#),
            vec![r#"(. aA. )"#.to_string(), r#"'A"#.to_string()]
        );
    }

    #[test]
    fn space_before_closer_survives_a_lowercase_proper_noun() {
        for word in ["Phone", "iPhone"] {
            assert_eq!(
                split(&format!("See (the notes. {word} works. ) Next one.")),
                vec![
                    format!("See (the notes. {word} works. )"),
                    "Next one.".to_string()
                ]
            );
        }
    }

    #[test]
    fn bracket_span_with_internal_period_not_split() {
        assert_eq!(
            split("See [note. One] more."),
            vec!["See [note. One] more."]
        );
    }

    #[test]
    fn latex_style_quotes_with_internal_period_not_split() {
        assert_eq!(
            split("He said ``Hello world. How?'' Then."),
            vec!["He said ``Hello world. How?''", "Then."]
        );
    }

    #[test]
    fn escaped_ascii_quote_does_not_toggle_early() {
        // Backslash-escaped quotes are common in code-ish plaintext; do not
        // treat `\"` as ending the outer dialogue span.
        let out = split(r#"She said "He said \"no.\" Then left." Done."#);
        assert_eq!(out.len(), 2, "got {out:?}");
        assert!(
            out[0].contains(r#"\"no.\""#) || out[0].contains("no."),
            "{out:?}"
        );
        assert_eq!(out[1], "Done.");
    }

    #[test]
    fn single_quoted_dialogue_with_internal_period_not_split() {
        assert_eq!(
            split("He said 'Hello world. How are you?' Then he left."),
            vec!["He said 'Hello world. How are you?'", "Then he left."]
        );
    }

    #[test]
    fn apostrophe_contractions_still_split_sentences() {
        assert_eq!(
            split("Don't split here. Next sentence."),
            vec!["Don't split here.", "Next sentence."]
        );
        assert_eq!(
            split("It's fine. She said 'Go. Now.' Done."),
            vec!["It's fine.", "She said 'Go. Now.'", "Done."]
        );
    }

    #[test]
    fn curly_single_quoted_dialogue_not_split() {
        assert_eq!(
            split("He said \u{2018}Hello world. How?\u{2019} Then."),
            vec!["He said \u{2018}Hello world. How?\u{2019}", "Then."]
        );
    }

    #[test]
    fn newlines_invariant_holds_on_dialogue_output() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let samples = [
            "He said \"Hello world. How are you?\" Then he left.\n",
            "He said 'Hello world. How are you?' Then he left.\n",
            "See (Fig. 3 is wrong. Really.) Next.\n",
            "See [note. One] more. Trailing.\n",
            "He said ``Hello world. How?'' Then.\n",
            "Don't stop. It's ok. Done.\n",
            // Brackets inside inline code are opaque (protect_inline_tokens);
            // outer `[…].` closes before the period, so a following sentence
            // break is allowed.
            "[`[`].A\"\"]\"}\"''\n",
        ];
        let cfg = FormatConfig {
            format: Format::Plaintext,
            ..Default::default()
        }
        .without_safety_backstops();
        for input in samples {
            let out = format_text(input, &cfg).unwrap();
            assert!(
                newlines_respect_delimiter_spans(&out),
                "newline inside delimiter span for input {input:?}, out:\n{out}"
            );
            assert_eq!(
                format_text(&out, &cfg).unwrap(),
                out,
                "idempotence {input:?}"
            );
        }
    }

    #[test]
    fn quoted_exclamation_no_false_split() {
        assert_eq!(
            split(r#"He said "wow!" and left. She agreed."#),
            vec![r#"He said "wow!" and left."#, "She agreed."]
        );
        assert_eq!(
            split("He said “wow!” and left. She agreed."),
            vec![
                "He said “wow!” and left.".to_string(),
                "She agreed.".to_string()
            ]
        );
        assert_eq!(
            split("He said «wow!» and left. She agreed."),
            vec![
                "He said «wow!» and left.".to_string(),
                "She agreed.".to_string()
            ]
        );
        assert_eq!(
            split("He said {wow!} and left. She agreed."),
            vec![
                "He said {wow!} and left.".to_string(),
                "She agreed.".to_string()
            ]
        );
    }

    #[test]
    fn paren_exclamation_no_false_split() {
        assert_eq!(
            split("He replied (with emphasis!) loudly. She agreed."),
            vec!["He replied (with emphasis!) loudly.", "She agreed."]
        );
    }

    #[test]
    fn paren_question_no_false_split() {
        assert_eq!(
            split("The answer (really?) surprised them. Next sentence."),
            vec!["The answer (really?) surprised them.", "Next sentence."]
        );
    }

    #[test]
    fn url_trailing_period_not_swallowed() {
        assert_eq!(
            split("Visit https://example.com/path. Then read more."),
            vec!["Visit https://example.com/path.", "Then read more."]
        );
    }

    #[test]
    fn url_with_query_trailing_period() {
        assert_eq!(
            split("See https://example.com/path?q=1&r=2. Next sentence."),
            vec!["See https://example.com/path?q=1&r=2.", "Next sentence."]
        );
    }

    #[test]
    fn org_file_token_trailing_punct_not_swallowed() {
        // GitHub #169: `file:\S+` used to eat the period so
        // `See file:/tmp/foo. Next` stayed one sentence.
        let (_, placeholders) = protect_inline_tokens("See file:/tmp/foo. Next");
        assert!(
            placeholders.iter().any(|p| p == "file:/tmp/foo"),
            "file: token must stop before sentence punct, got {placeholders:?}"
        );
        assert!(
            !placeholders.iter().any(|p| p.contains("file:/tmp/foo.")),
            "file: token must not swallow trailing period, got {placeholders:?}"
        );
        assert_eq!(
            split("See file:/tmp/foo. Next"),
            vec!["See file:/tmp/foo.".to_string(), "Next".to_string()]
        );
        assert_eq!(
            split("See file:/tmp/foo. Next sentence."),
            vec![
                "See file:/tmp/foo.".to_string(),
                "Next sentence.".to_string()
            ]
        );
        assert_eq!(
            split("See file:/tmp/foo! Next sentence."),
            vec![
                "See file:/tmp/foo!".to_string(),
                "Next sentence.".to_string()
            ]
        );
        assert_eq!(
            split("See file:/tmp/foo? Next sentence."),
            vec![
                "See file:/tmp/foo?".to_string(),
                "Next sentence.".to_string()
            ]
        );
        // Mid-path dots stay inside the token (same as URL path segments).
        assert_eq!(
            split("See file:/tmp/foo.org. Next sentence."),
            vec![
                "See file:/tmp/foo.org.".to_string(),
                "Next sentence.".to_string()
            ]
        );
    }

    #[test]
    fn ellipsis_splits() {
        assert_eq!(
            split("Sentence one... Sentence two."),
            vec!["Sentence one...", "Sentence two."]
        );
    }

    #[test]
    fn quoted_period_end_of_sentence() {
        // "done." followed by uppercase Start is a real sentence boundary
        assert_eq!(
            split(r#"End of quote: "done." Start again."#),
            vec![r#"End of quote: "done.""#, "Start again."]
        );
    }

    #[test]
    fn markdown_strong_with_internal_period_not_split() {
        // CommonMark `**`: a period next to the closer is still inside the span.
        let text = "This is **the end. Still bold** after.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == "**the end. Still bold**"),
            "strong span must be one token, got {placeholders:?}"
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn markdown_strong_may_split_after_closer() {
        assert_eq!(
            split("It is **complex**. Equity is hard."),
            vec![
                "It is **complex**.".to_string(),
                "Equity is hard.".to_string()
            ]
        );
    }

    #[test]
    fn markdown_period_inside_closers_is_a_sentence_end() {
        assert_eq!(
            split("**Bold sentence.** Next one."),
            vec!["**Bold sentence.**".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            split("*Italic sentence.* Next one."),
            vec!["*Italic sentence.*".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            split("/Italic sentence./ Next one."),
            vec!["/Italic sentence./".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            split("=Verbatim sentence.= Next one."),
            vec!["=Verbatim sentence.=".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            split("+Strike sentence.+ Next one."),
            vec!["+Strike sentence.+".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            split("`Code sentence.` Next one."),
            vec!["`Code sentence.`".to_string(), "Next one.".to_string()]
        );
        assert_eq!(
            split("[Link sentence.](http://x.com) Next one."),
            vec![
                "[Link sentence.](http://x.com)".to_string(),
                "Next one.".to_string()
            ]
        );
        assert_eq!(
            split("Visit [Example Inc.](https://example.com) now. Then read more."),
            vec![
                "Visit [Example Inc.](https://example.com) now.".to_string(),
                "Then read more.".to_string()
            ]
        );
        assert_eq!(
            split("**Bold sentence.** \"Quoted next.\""),
            vec![
                "**Bold sentence.**".to_string(),
                "\"Quoted next.\"".to_string()
            ]
        );
        // PR #52 CI seed: period before backticks, then quote-backtick.
        // Next token is not a capital letter, so this is not a new sentence.
        assert_eq!(split("`.`` \"`"), vec!["`.`` \"`".to_string()]);
        // GitHub #374: quote, then `.` , space, capital. The markup
        // closer-split must not break inside the still-open ASCII quote.
        let seed_374: String = [
            '"', '.', '`', ' ', 'A', '`', '\'', '`', '`', 'a', 'a', 'a', '0', '`', '"', '0',
        ]
        .into_iter()
        .collect();
        assert_eq!(split(&seed_374), vec![seed_374.clone()]);
    }

    #[test]
    fn rst_role_closer_period_is_a_sentence_end() {
        assert_eq!(
            split("The task is in :file:`README.md`. Use this section for questions."),
            vec![
                "The task is in :file:`README.md`.".to_string(),
                "Use this section for questions.".to_string()
            ]
        );
        assert_eq!(
            split("The task is in ``README.md``. Use this section for questions."),
            vec![
                "The task is in ``README.md``.".to_string(),
                "Use this section for questions.".to_string()
            ]
        );
        assert_eq!(
            split("The task is in `README.md`:file:. Use this section for questions."),
            vec![
                "The task is in `README.md`:file:.".to_string(),
                "Use this section for questions.".to_string()
            ]
        );
        assert_eq!(
            split("See `RFC 2119`:rfc:keyword:. Next sentence."),
            vec![
                "See `RFC 2119`:rfc:keyword:.".to_string(),
                "Next sentence.".to_string()
            ]
        );
        assert_eq!(
            split("See `README.md`:file:. now continue."),
            vec!["See `README.md`:file:. now continue.".to_string()]
        );
    }

    #[test]
    fn markdown_period_inside_closers_survives_format_roundtrip() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text("**Bold sentence.** Next one.\n", &cfg).unwrap();
        assert_eq!(out, "**Bold sentence.**\nNext one.\n");
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn org_markdown_style_bold_period_splits_without_headline() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Org,
            ..Default::default()
        };
        let out = format_text("**CLI backend.** Pandoc 2.x on =PATH=.\n", &cfg).unwrap();
        assert_eq!(out, "**CLI backend.**\nPandoc 2.x on =PATH=.\n");
        assert!(
            !out.lines().any(|l| {
                let stars = l.chars().take_while(|c| *c == '*').count();
                stars > 0 && l[stars..].starts_with(' ')
            }),
            "split must not invent an org headline, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn markdown_em_with_internal_period_not_split() {
        let text = "This is *the end. Still em* after.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == "*the end. Still em*"),
            "em span must be one token, got {placeholders:?}"
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn markdown_strike_with_internal_period_not_split() {
        let text = "This is ~~the end. Still strike~~ after.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders
                .iter()
                .any(|p| p == "~~the end. Still strike~~"),
            "strike span must be one token, got {placeholders:?}"
        );
        assert_eq!(split(text), vec![text.to_string()]);
    }

    #[test]
    fn markdown_strong_inner_star_does_not_close_early() {
        // Org `*bold*` closes on the first inner `*`. CommonMark flanking
        // keeps `**a * b. C**` as one strong span, so the period stays inside.
        let text = "Wrap **a * b. C** after. Next.";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == "**a * b. C**"),
            "must not close strong on the inner star, got {placeholders:?}"
        );
        assert_eq!(
            split(text),
            vec!["Wrap **a * b. C** after.".to_string(), "Next.".to_string()]
        );
    }

    #[test]
    fn markdown_emphasis_format_text_does_not_break_inside_span() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let out = format_text("This is **the end. Still bold** after.\n", &cfg).unwrap();
        assert!(
            !out.contains("end.\nStill"),
            "must not split inside **...**, got:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);

        let out = format_text("It is **complex**. Equity is hard.\n", &cfg).unwrap();
        assert!(
            out.contains("**complex**.") && out.contains("Equity is hard."),
            "may split after the closer, got:\n{out}"
        );
        assert!(
            !out.contains("**complex.\n"),
            "must not split before the closer, got:\n{out}"
        );
    }

    #[test]
    fn org_equals_does_not_pair_through_markdown_code_span() {
        // #77 keep-break puts a newline after `?`. That newline is Org PRE,
        // so `=` would otherwise close on the `=` inside `` `=!a` ``.
        let text = "?=\"`=!a`";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == "`=!a`"),
            "backtick span must stay one token, got {placeholders:?}"
        );
        assert_eq!(split(text), vec!["?".to_string(), "=\"`=!a`".to_string()]);

        let text = "?\n=\"`=!a`";
        let (_, placeholders) = protect_inline_tokens(text);
        assert!(
            placeholders.iter().any(|p| p == "`=!a`"),
            "keep-break newline must not let Org `=` steal the inner equals, got {placeholders:?}"
        );
        assert_eq!(split(text), vec!["?".to_string(), "=\"`=!a`".to_string()]);
    }

    #[test]
    fn backslash_after_verbatim_keeps_parent_sentence_bytes() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        // Parent 29950b87. A shared post class that treats `\` as closing
        // `=` would split the first sentence of each of these.
        let shared = [
            (
                "Set =a=\\ now. Then =b=. Done.\n",
                "Set =a=\\ now. Then =b=.\nDone.\n",
            ),
            (
                "See =cmd=\\ note. And =ok=. Next.\n",
                "See =cmd=\\ note. And =ok=.\nNext.\n",
            ),
        ];
        let formats = [
            Format::Org,
            Format::Latex,
            Format::Markdown,
            Format::Rst,
            Format::Typst,
            Format::Plaintext,
        ];
        for format in formats {
            let cfg = FormatConfig {
                format,
                ..Default::default()
            }
            .without_safety_backstops();
            for (input, expected) in shared {
                let out = format_text(input, &cfg).unwrap();
                assert_eq!(out, expected, "{format:?} got:\n{out}");
                assert_eq!(format_text(&out, &cfg).unwrap(), out, "{format:?}");
            }
            let keep = "Keep =foo=\\[bar= baz. Next.\n";
            let keep_expected = if format == Format::Latex {
                // `\[` opens a display, which stays on the line of the text.
                keep
            } else {
                "Keep =foo=\\[bar= baz.\nNext.\n"
            };
            let out = format_text(keep, &cfg).unwrap();
            assert_eq!(out, keep_expected, "{format:?} got:\n{out}");
            assert_eq!(format_text(&out, &cfg).unwrap(), out, "{format:?}");
        }
    }

    #[test]
    fn plaintext_bang_inside_code_span_stays_atomic_after_keep_break() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "?=\"`=!a`\n";
        let cfg = FormatConfig {
            format: Format::Plaintext,
            max_width: 0,
            ..Default::default()
        }
        .without_safety_backstops();
        let out = format_text(input, &cfg).unwrap();
        assert!(
            !out.contains("=!\n"),
            "must not split inside `=!a`, got:\n{out:?}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }

    #[test]
    fn keeps_break_before_lowercase_proper_noun() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let input = "First sentence.\niCloud starts the second sentence.\n";
        for format in [
            Format::Markdown,
            Format::Plaintext,
            Format::Org,
            Format::Latex,
            Format::Rst,
        ] {
            let cfg = FormatConfig {
                format,
                max_width: 0,
                ..Default::default()
            };
            let out = format_text(input, &cfg).unwrap();
            assert_eq!(
                out, input,
                "{format:?} must keep the break before iCloud, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }

    /// One stack frame per sentence would overflow a test thread here.
    #[test]
    fn long_paragraphs_split_without_recursion() {
        let proper_nouns = "See. iCloud ".repeat(30_000);
        let pieces = split_before_lowercase_proper_nouns([proper_nouns.as_str()]);
        assert_eq!(pieces.len(), 30_001);
        assert_eq!(pieces[1], "iCloud See.");
        assert_eq!(pieces[30_000], "iCloud ", "the last piece keeps its blank");

        let bold = "**Bold.** Next ".repeat(20_000);
        let pieces = UnicodeSentenceSplitter::new()
            .with_format(Format::Markdown)
            .split_markup_sentences(vec![bold]);
        assert_eq!(pieces.len(), 20_001);
        assert_eq!(pieces[1], "Next **Bold.**");
        assert_eq!(pieces[20_000], "Next");
    }

    #[test]
    fn splits_same_line_lowercase_proper_noun() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        assert_eq!(
            split("First sentence. iCloud starts the second sentence."),
            vec![
                "First sentence.".to_string(),
                "iCloud starts the second sentence.".to_string()
            ]
        );
        assert_eq!(
            split("Stop! iCloud starts now."),
            vec!["Stop!".to_string(), "iCloud starts now.".to_string()]
        );
        assert_eq!(
            split("Ready? iPhone is here."),
            vec!["Ready?".to_string(), "iPhone is here.".to_string()]
        );
        // UAX SB8: all-lowercase continuation stays one sentence.
        assert_eq!(
            split("First sentence. icloud starts the second sentence."),
            vec!["First sentence. icloud starts the second sentence.".to_string()]
        );
        assert_eq!(
            split("Use e.g. iCloud for storage."),
            vec!["Use e.g. iCloud for storage.".to_string()]
        );
        assert_eq!(
            split("`First sentence. iCloud stays.`"),
            vec!["`First sentence. iCloud stays.`".to_string()]
        );
        assert_eq!(
            split("This is **the end. iCloud still** after."),
            vec!["This is **the end. iCloud still** after.".to_string()]
        );

        let input = "First sentence. iCloud starts the second sentence.";
        let expected = "First sentence.\niCloud starts the second sentence.";
        for format in [
            Format::Markdown,
            Format::Plaintext,
            Format::Org,
            Format::Latex,
            Format::Rst,
        ] {
            let cfg = FormatConfig {
                format,
                max_width: 0,
                ..Default::default()
            };
            let out = format_text(input, &cfg).unwrap();
            assert_eq!(
                out, expected,
                "{format:?} must split the same-line iCloud fixture, got:\n{out}"
            );
            assert_eq!(format_text(&out, &cfg).unwrap(), out);
        }
    }
}
