//! Line-start construct classifier.
//!
//! Wrap and the render check both call [`classify_line_start`]. A line
//! whose class is `Some` would open a block if a reflow wrote it at that
//! column. Plaintext has no list grammar, so it always returns `None`.

use crate::format::Format;
use crate::parser::markdown::{behind_quote_markers, item_opens_quote};

/// A block opener a reflow must not create.
///
/// Variants name the construct the format parser would read.
/// A caller outside this crate must end its match with a wildcard arm.
/// A later variant then compiles without a change to that caller.
///
/// ```
/// use snapper_fmt::line_start::LineStart;
///
/// fn opens_org_link(kind: LineStart) -> bool {
///     match kind {
///         LineStart::OrgBracketLink => true,
///         _ => false,
///     }
/// }
///
/// assert!(!opens_org_link(LineStart::OrgHeading));
/// ```
///
/// ```compile_fail
/// use snapper_fmt::line_start::LineStart;
///
/// fn label(kind: LineStart) -> &'static str {
///     match kind {
///         LineStart::OrgDiary => "org-diary",
///         LineStart::OrgTable => "org-table",
///         LineStart::OrgTableRule => "org-table-rule",
///         LineStart::OrgKeyword => "org-keyword",
///         LineStart::OrgHeading => "org-heading",
///         LineStart::OrgBullet => "org-bullet",
///         LineStart::OrgMath => "org-math",
///         LineStart::OrgExport => "org-export",
///         LineStart::OrgFootnote => "org-footnote",
///         LineStart::OrgBracketLink => "org-bracket-link",
///         LineStart::OrgPlainLink => "org-plain-link",
///         LineStart::OrgBegin => "org-begin",
///         LineStart::OrgDrawer => "org-drawer",
///         LineStart::OrgFixed => "org-fixed",
///         LineStart::OrgRule => "org-rule",
///         LineStart::OrgPlanning => "org-planning",
///         LineStart::OrgLineBreak => "org-line-break",
///         LineStart::OrgOrdered => "org-ordered",
///         LineStart::MdFence => "md-fence",
///         LineStart::MdRule => "md-rule",
///         LineStart::MdQuote => "md-quote",
///         LineStart::MdHeading => "md-heading",
///         LineStart::MdTask => "md-task",
///         LineStart::MdBullet => "md-bullet",
///         LineStart::MdOrdered => "md-ordered",
///         LineStart::MdDefinition => "md-definition",
///         LineStart::MdFootnoteDef => "md-footnote-def",
///         LineStart::MdLinkRef => "md-link-ref",
///         LineStart::MdHtml => "md-html",
///         LineStart::MdMath => "md-math",
///         LineStart::MdTable => "md-table",
///         LineStart::MdDiv => "md-div",
///         LineStart::LatexComment => "latex-comment",
///         LineStart::LatexEnv => "latex-env",
///         LineStart::LatexDisplay => "latex-display",
///         LineStart::LatexItem => "latex-item",
///         LineStart::LatexSection => "latex-section",
///         LineStart::RstDoctest => "rst-doctest",
///         LineStart::RstLineBlock => "rst-line-block",
///         LineStart::RstDirective => "rst-directive",
///         LineStart::RstList => "rst-list",
///         LineStart::RstField => "rst-field",
///         LineStart::RstOption => "rst-option",
///         LineStart::RstUnderline => "rst-underline",
///         LineStart::RstSimpleTable => "rst-simple-table",
///         LineStart::RstGrid => "rst-grid",
///         LineStart::RstJinja => "rst-jinja",
///         LineStart::RstAnon => "rst-anon",
///         LineStart::RstPlus => "rst-plus",
///         LineStart::TypstFence => "typst-fence",
///         LineStart::TypstComment => "typst-comment",
///         LineStart::TypstHeading => "typst-heading",
///         LineStart::TypstList => "typst-list",
///         LineStart::TypstMath => "typst-math",
///         LineStart::TypstHash => "typst-hash",
///         LineStart::AdocDelim => "adoc-delim",
///         LineStart::AdocStructure => "adoc-structure",
///         LineStart::AdocList => "adoc-list",
///         LineStart::AdocAdmonition => "adoc-admonition",
///     }
/// }
///
/// let _ = label(LineStart::OrgDiary);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LineStart {
    OrgDiary,
    OrgTable,
    OrgTableRule,
    OrgKeyword,
    OrgHeading,
    OrgBullet,
    OrgMath,
    OrgExport,
    OrgFootnote,
    OrgBracketLink,
    OrgPlainLink,
    OrgBegin,
    OrgDrawer,
    OrgFixed,
    OrgRule,
    OrgPlanning,
    OrgLineBreak,
    OrgOrdered,
    MdFence,
    MdRule,
    MdQuote,
    MdHeading,
    MdTask,
    MdBullet,
    MdOrdered,
    MdDefinition,
    MdFootnoteDef,
    MdLinkRef,
    MdHtml,
    MdMath,
    MdTable,
    MdDiv,
    LatexComment,
    LatexEnv,
    LatexDisplay,
    LatexItem,
    LatexSection,
    RstDoctest,
    RstLineBlock,
    RstDirective,
    RstList,
    RstField,
    RstOption,
    RstUnderline,
    RstSimpleTable,
    RstGrid,
    RstJinja,
    RstAnon,
    RstPlus,
    TypstFence,
    TypstComment,
    TypstHeading,
    TypstList,
    TypstMath,
    TypstHash,
    AdocDelim,
    AdocStructure,
    AdocList,
    AdocAdmonition,
}

impl LineStart {
    /// Short name used in measurement logs.
    pub fn label(self) -> &'static str {
        match self {
            Self::OrgDiary => "org-diary",
            Self::OrgTable => "org-table",
            Self::OrgTableRule => "org-table-rule",
            Self::OrgKeyword => "org-keyword",
            Self::OrgHeading => "org-heading",
            Self::OrgBullet => "org-bullet",
            Self::OrgMath => "org-math",
            Self::OrgExport => "org-export",
            Self::OrgFootnote => "org-footnote",
            Self::OrgBracketLink => "org-bracket-link",
            Self::OrgPlainLink => "org-plain-link",
            Self::OrgBegin => "org-begin",
            Self::OrgDrawer => "org-drawer",
            Self::OrgFixed => "org-fixed",
            Self::OrgRule => "org-rule",
            Self::OrgPlanning => "org-planning",
            Self::OrgLineBreak => "org-line-break",
            Self::OrgOrdered => "org-ordered",
            Self::MdFence => "md-fence",
            Self::MdRule => "md-rule",
            Self::MdQuote => "md-quote",
            Self::MdHeading => "md-heading",
            Self::MdTask => "md-task",
            Self::MdBullet => "md-bullet",
            Self::MdOrdered => "md-ordered",
            Self::MdDefinition => "md-definition",
            Self::MdFootnoteDef => "md-footnote-def",
            Self::MdLinkRef => "md-link-ref",
            Self::MdHtml => "md-html",
            Self::MdMath => "md-math",
            Self::MdTable => "md-table",
            Self::MdDiv => "md-div",
            Self::LatexComment => "latex-comment",
            Self::LatexEnv => "latex-env",
            Self::LatexDisplay => "latex-display",
            Self::LatexItem => "latex-item",
            Self::LatexSection => "latex-section",
            Self::RstDoctest => "rst-doctest",
            Self::RstLineBlock => "rst-line-block",
            Self::RstDirective => "rst-directive",
            Self::RstList => "rst-list",
            Self::RstField => "rst-field",
            Self::RstOption => "rst-option",
            Self::RstUnderline => "rst-underline",
            Self::RstSimpleTable => "rst-simple-table",
            Self::RstGrid => "rst-grid",
            Self::RstJinja => "rst-jinja",
            Self::RstAnon => "rst-anon",
            Self::RstPlus => "rst-plus",
            Self::TypstFence => "typst-fence",
            Self::TypstComment => "typst-comment",
            Self::TypstHeading => "typst-heading",
            Self::TypstList => "typst-list",
            Self::TypstMath => "typst-math",
            Self::TypstHash => "typst-hash",
            Self::AdocDelim => "adoc-delim",
            Self::AdocStructure => "adoc-structure",
            Self::AdocList => "adoc-list",
            Self::AdocAdmonition => "adoc-admonition",
        }
    }
}

/// Class of `line` if putting that line here would open a block.
///
/// `None` means the line stays prose. Leading spaces are part of the
/// line: an indented org `[fn::` is not a column-0 footnote.
pub fn classify_line_start(format: Format, line: &str) -> Option<LineStart> {
    match format {
        Format::Plaintext => None,
        Format::Org => classify_org(line),
        Format::Markdown => classify_md(line),
        Format::Latex => classify_latex(line),
        Format::Rst => classify_rst(line),
        Format::Typst => classify_typst(line),
        Format::AsciiDoc => classify_adoc(line),
    }
}

/// True when a space between `prose` and `next_line` would open a block.
///
/// A line that is only `-` is prose. The next line joined with a space
/// is `- %`, which Typst and AsciiDoc read as a list. The newline has
/// to stay. A line that already opens a block is left to the parser.
pub(crate) fn space_join_opens_block(format: Format, prose: &str, next_line: &str) -> bool {
    if prose.is_empty() {
        return false;
    }
    let Some(last) = prose.rsplit(['\n', '\r']).next() else {
        return false;
    };
    if last.is_empty() || classify_line_start(format, last).is_some() {
        return false;
    }
    let next = next_line.trim();
    if next.is_empty() {
        return false;
    }
    let joined = format!("{last} {next}");
    classify_line_start(format, &joined).is_some()
}

/// True when each output token that opens a construct opened that
/// construct in `original`.
///
/// Tokens are whitespace-separated. Markdown ASCII punctuation escapes
/// are undone so a wrap-created `\-` aligns with the source `-`.
pub fn line_starts_preserved(format: Format, original: &str, output: &str) -> bool {
    // Plain text has no block opener. Every token is prose, and splitting
    // the words would allocate once per word without changing the answer.
    if format == Format::Plaintext {
        return true;
    }
    #[cfg(test)]
    note_line_start_bytes(original.len().saturating_add(output.len()));
    let source = aligned_tokens(format, original);
    let written = aligned_tokens(format, output);
    let n = source.len().min(written.len());
    for i in 0..n {
        if let Some(kind) = written[i].1
            && (source[i].1 != Some(kind) || source[i].0 != written[i].0)
        {
            return false;
        }
    }
    written
        .get(n..)
        .is_none_or(|rest| rest.iter().all(|(_, kind)| kind.is_none()))
}

/// What the words of one rewrite say about LaTeX line starts.
///
/// `Drop` is final: the words are unchanged and a line the rewrite writes
/// opens a command the source did not open on that word. That failure does
/// not depend on any other rewrite that also keeps the words, so a search
/// does not have to reparse the file to reject it. `Shift` is a rewrite
/// whose words changed. `Unknown` is a range that is not text, or a `//`
/// comment, which makes a line's class depend on the line above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineStartFate {
    Keep,
    Drop,
    /// The words changed. `delta` is how many whitespace tokens the
    /// replacement adds. A negative delta glues tokens that a newline
    /// used to separate, which shifts every later line-start token.
    Shift {
        delta: i32,
    },
    Unknown,
}

/// True when a line's class depends on whether the previous line was `//`.
pub(crate) fn latex_line_starts_depend_on_earlier_lines(input: &str) -> bool {
    input.lines().any(|line| slash_comment_rest(line).is_some())
}

/// Line-start fate of replacing `input[start..end]` with `repl`.
///
/// The check covers the whole lines the replacement touches. The caller
/// has already rejected a file where `//` comments carry state in.
pub(crate) fn latex_rewrite_line_start_fate(
    input: &str,
    start: usize,
    end: usize,
    repl: &str,
) -> LineStartFate {
    if start > end || end > input.len() || input.get(start..end).is_none() {
        return LineStartFate::Unknown;
    }
    let (from, to) = covering_lines(input, start, end);
    let Some(orig) = input.get(from..to) else {
        return LineStartFate::Unknown;
    };
    let mut next = String::with_capacity(orig.len() - (end - start) + repl.len());
    next.push_str(&input[from..start]);
    next.push_str(repl);
    next.push_str(&input[end..to]);
    crate::note_salvage_bytes(orig.len().saturating_add(next.len()));
    if next.lines().any(|line| slash_comment_rest(line).is_some()) {
        return LineStartFate::Unknown;
    }
    let left = aligned_tokens(Format::Latex, orig);
    let right = aligned_tokens(Format::Latex, &next);
    let same_words = left.len() == right.len() && left.iter().zip(&right).all(|(a, b)| a.0 == b.0);
    if !same_words {
        let delta = i32::try_from(right.len())
            .unwrap_or(i32::MAX)
            .saturating_sub(i32::try_from(left.len()).unwrap_or(i32::MAX));
        // A line-start token that moved inside these lines stays wrong
        // however the rest of the file is rewritten: the other rewrites
        // cover other bytes. Reject it before a search reparses the file.
        let n = left.len().min(right.len());
        let moved = (0..n).any(|i| {
            right[i]
                .1
                .is_some_and(|kind| left[i].1 != Some(kind) || left[i].0 != right[i].0)
        }) || right
            .get(n..)
            .is_some_and(|rest| rest.iter().any(|(_, kind)| kind.is_some()));
        if moved {
            return LineStartFate::Drop;
        }
        return LineStartFate::Shift { delta };
    }
    if line_starts_preserved(Format::Latex, orig, &next) {
        LineStartFate::Keep
    } else {
        LineStartFate::Drop
    }
}

/// Whether replacing `input[start..end]` still renders on the lines it
/// touches. A failure here is a failure for the whole file: the other
/// rewrites cover other bytes, so they cannot put this reading back.
pub(crate) fn latex_rewrite_renders(
    input: &str,
    start: usize,
    end: usize,
    repl: &str,
    format_code: bool,
    config: &crate::FormatConfig,
) -> bool {
    if start > end || end > input.len() || input.get(start..end).is_none() {
        return false;
    }
    let (from, to) = covering_lines(input, start, end);
    let Some(orig) = input.get(from..to) else {
        return false;
    };
    let mut next = String::with_capacity(orig.len() - (end - start) + repl.len());
    next.push_str(&input[from..start]);
    next.push_str(repl);
    next.push_str(&input[end..to]);
    crate::note_salvage_bytes(orig.len().saturating_add(next.len()));
    crate::oracle::matches_ex(Format::Latex, orig, &next, format_code, Some(config))
}

/// Byte offset of each line whose first token opens a construct.
pub(crate) fn latex_line_start_offsets(input: &str) -> Vec<usize> {
    crate::note_salvage_bytes(input.len());
    let mut out = Vec::new();
    let mut offset = 0;
    for line in input.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        if classify_line_start(Format::Latex, body).is_some() {
            out.push(offset);
        }
        offset += line.len();
    }
    out
}

/// Whole lines that overlap `[start, end)`.
fn covering_lines(input: &str, start: usize, end: usize) -> (usize, usize) {
    let start = start.min(input.len());
    let end = end.min(input.len()).max(start);
    let from = input[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if end == start {
        return (from, end);
    }
    let to = if input[..end].ends_with('\n') {
        end
    } else {
        match input[end..].find('\n') {
            Some(i) => end + i + 1,
            None => input.len(),
        }
    };
    (from, to)
}

/// Whitespace tokens in line-start alignment order.
///
/// Markdown quote continuations omit the repeated `>`. ASCII punctuation
/// escapes are undone so `\-` aligns with `-`.
pub fn aligned_token_text(format: Format, text: &str) -> Vec<String> {
    aligned_tokens(format, text)
        .into_iter()
        .map(|(token, _)| token)
        .collect()
}

/// One entry per whitespace token. `Some` only on the first token of a
/// line whose class is not prose.
pub fn token_line_starts(format: Format, text: &str) -> Vec<Option<LineStart>> {
    aligned_tokens(format, text)
        .into_iter()
        .map(|(_, kind)| kind)
        .collect()
}

#[cfg(test)]
thread_local! {
    static LINE_START_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bytes split into line-start tokens since the last take.
#[cfg(test)]
fn note_line_start_bytes(n: usize) {
    LINE_START_BYTES.with(|cell| cell.set(cell.get().saturating_add(n as u64)));
}

/// Bytes charged by [`note_line_start_bytes`] since the last call.
#[cfg(test)]
fn take_line_start_bytes() -> u64 {
    LINE_START_BYTES.with(|cell| cell.replace(0))
}

fn aligned_tokens(format: Format, text: &str) -> Vec<(String, Option<LineStart>)> {
    let mut out = Vec::new();
    let mut quote_open = false;
    let mut slash_open = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        if body.split_whitespace().next().is_none() {
            quote_open = false;
            slash_open = false;
            continue;
        }
        let (kind, scan) = line_tokens(format, body, &mut quote_open, &mut slash_open);
        let mut first = true;
        for raw in scan.split_whitespace() {
            let token = if format == Format::Markdown {
                crate::oracle::md_unescape_ascii_punct(raw)
            } else {
                raw.to_string()
            };
            if first {
                out.push((token, kind));
                first = false;
            } else {
                out.push((token, None));
            }
        }
    }
    out
}

/// Tokens that participate in alignment, and the class of the first one.
///
/// A Markdown quote continuation repeats `>`. That marker is not a new
/// token, so it stays out of the stream. The first `>` of a quote stays,
/// also behind a list marker.
fn line_tokens<'a>(
    format: Format,
    body: &'a str,
    quote_open: &mut bool,
    slash_open: &mut bool,
) -> (Option<LineStart>, &'a str) {
    if let Some(rest) = slash_comment_rest(body) {
        if *slash_open {
            *quote_open = false;
            return (classify_line_start(format, rest), rest);
        }
        *slash_open = true;
        *quote_open = false;
        return (classify_line_start(format, body), body);
    }
    *slash_open = false;
    if format == Format::Markdown
        && let Some(rest) = behind_quote_markers(body)
    {
        if *quote_open {
            return (classify_line_start(format, rest), rest);
        }
        *quote_open = true;
        return (classify_line_start(format, body), body);
    }
    let kind = classify_line_start(format, body);
    // A line of text goes on with the quote above it without the marker.
    *quote_open =
        format == Format::Markdown && ((*quote_open && kind.is_none()) || item_opens_quote(body));
    (kind, body)
}

/// Text after a `//` comment marker, when `line` is that kind of comment.
fn slash_comment_rest(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = t.strip_prefix("//")?;
    if rest.starts_with('/') {
        return None;
    }
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn classify_org(line: &str) -> Option<LineStart> {
    // org-element-paragraph-separate: `%%(` is column-0 only.
    if line.starts_with("%%(") {
        return Some(LineStart::OrgDiary);
    }
    let t = line.trim_start();
    if t.starts_with('|') {
        return Some(LineStart::OrgTable);
    }
    if crate::parser::org::org_table_rule_line(t) {
        return Some(LineStart::OrgTableRule);
    }
    if t.starts_with('#') {
        return Some(LineStart::OrgKeyword);
    }
    let stars = t.bytes().take_while(|&b| b == b'*').count();
    if stars > 0 && (t.len() == stars || matches!(t.as_bytes()[stars], b' ' | b'\t')) {
        return Some(LineStart::OrgHeading);
    }
    if t == "-"
        || t == "+"
        || t.starts_with("- ")
        || t.starts_with("+ ")
        || t.starts_with("-\t")
        || t.starts_with("+\t")
    {
        return Some(LineStart::OrgBullet);
    }
    if t.starts_with("$$") {
        return Some(LineStart::OrgMath);
    }
    if crate::parser::org::org_export_snippet_starts(t) {
        return Some(LineStart::OrgExport);
    }
    // Column-0 `[fn:` is the ox-hugo break. A trimmed `[fn:LABEL]` is
    // still a definition when the line is indented.
    if line.starts_with("[fn:")
        || crate::parser::org::org_footnote_definition_marker_len(t).is_some()
    {
        return Some(LineStart::OrgFootnote);
    }
    // The parser reads a bracket link as structure only when the link
    // is the whole line. A link with more words is a sentence.
    if crate::parser::org::org_standalone_bracket_link(t) {
        return Some(LineStart::OrgBracketLink);
    }
    if crate::parser::org::org_plain_link_starts(t) {
        return Some(LineStart::OrgPlainLink);
    }
    if t.starts_with("\\begin{") {
        return Some(LineStart::OrgBegin);
    }
    if crate::reflow::org_drawer_first_token(t) {
        return Some(LineStart::OrgDrawer);
    }
    if crate::reflow::org_fixed_width(t) {
        return Some(LineStart::OrgFixed);
    }
    if crate::reflow::org_horizontal_rule(t) {
        return Some(LineStart::OrgRule);
    }
    if crate::reflow::org_planning_or_clock(t) {
        return Some(LineStart::OrgPlanning);
    }
    // A line that is only `\\` is a line-break object. A mid-line `\\`
    // stays on its line.
    if crate::parser::org::org_line_break_at(line) == Some(0) {
        return Some(LineStart::OrgLineBreak);
    }
    if crate::reflow::ordered_list_start(t) {
        return Some(LineStart::OrgOrdered);
    }
    None
}

fn classify_md(line: &str) -> Option<LineStart> {
    let t = line.trim_start();
    if t.starts_with("```") || t.starts_with("~~~") {
        return Some(LineStart::MdFence);
    }
    if t.starts_with('>') {
        return Some(LineStart::MdQuote);
    }
    if crate::reflow::atx_heading_start(t) {
        return Some(LineStart::MdHeading);
    }
    // A one-character `-` token is also a setext mark. A list line
    // (`- item`, `-`) is a list. A solid `---` stays a rule.
    if crate::reflow::md_list_start(t) {
        if is_md_task(t) {
            return Some(LineStart::MdTask);
        }
        if crate::reflow::md_ordered_list_start(t) {
            return Some(LineStart::MdOrdered);
        }
        return Some(LineStart::MdBullet);
    }
    if crate::reflow::thematic_or_setext_token(t) {
        return Some(LineStart::MdRule);
    }
    if crate::parser::markdown::md_definition_list_marker_len(t).is_some() {
        return Some(LineStart::MdDefinition);
    }
    if t.starts_with("[^") && t.contains("]:") {
        return Some(LineStart::MdFootnoteDef);
    }
    if crate::reflow::md_link_ref_def(t) {
        return Some(LineStart::MdLinkRef);
    }
    if crate::reflow::md_html_opener(t) {
        return Some(LineStart::MdHtml);
    }
    if t.starts_with("$$") {
        return Some(LineStart::MdMath);
    }
    if t.starts_with('|') {
        return Some(LineStart::MdTable);
    }
    if crate::parser::markdown::is_pandoc_div_fence(t) {
        return Some(LineStart::MdDiv);
    }
    None
}

fn is_md_task(line: &str) -> bool {
    let rest = line.trim_start_matches(['-', '*', '+']);
    let rest = rest
        .strip_prefix(' ')
        .or_else(|| rest.strip_prefix('\t'))
        .unwrap_or("");
    rest.starts_with("[ ]") || rest.starts_with("[x]") || rest.starts_with("[X]")
}

fn classify_latex(line: &str) -> Option<LineStart> {
    let t = line.trim_start();
    if t.starts_with('%') {
        return Some(LineStart::LatexComment);
    }
    if crate::parser::latex::line_opens_latex_env(t).is_some() {
        return Some(LineStart::LatexEnv);
    }
    if t.starts_with("\\[") || t.starts_with("$$") {
        return Some(LineStart::LatexDisplay);
    }
    if let Some(after) = t.strip_prefix("\\item")
        && !after.starts_with(|c: char| c.is_ascii_alphabetic())
    {
        return Some(LineStart::LatexItem);
    }
    const CMDS: &[&str] = &[
        "\\part",
        "\\chapter",
        "\\section",
        "\\subsection",
        "\\subsubsection",
        "\\paragraph",
        "\\subparagraph",
        "\\addsec",
        "\\addchap",
        "\\addpart",
    ];
    for cmd in CMDS {
        if let Some(after) = t.strip_prefix(cmd)
            && (after.is_empty()
                || after.starts_with('{')
                || after.starts_with('[')
                || after.starts_with('*')
                || after.starts_with(' '))
        {
            return Some(LineStart::LatexSection);
        }
    }
    None
}

fn classify_rst(line: &str) -> Option<LineStart> {
    let t = line.trim_start();
    if crate::parser::rst::is_rst_doctest_opener(t) {
        return Some(LineStart::RstDoctest);
    }
    if crate::parser::rst::rst_line_block_marker_len(line).is_some() {
        return Some(LineStart::RstLineBlock);
    }
    if t == ".." || t.starts_with(".. ") || t.starts_with("..\t") {
        return Some(LineStart::RstDirective);
    }
    if crate::parser::rst::rst_list_marker_len(line).is_some() {
        return Some(LineStart::RstList);
    }
    if crate::parser::rst::is_rst_field_list_line(t) {
        return Some(LineStart::RstField);
    }
    if crate::parser::rst::rst_option_column_len(t).is_some() {
        return Some(LineStart::RstOption);
    }
    // A first token that is only adornment punctuation (`===`, `::`)
    // is a section or a literal even when more words follow on the line.
    if let Some(token) = t.split_whitespace().next()
        && crate::parser::rst::is_underline(token)
    {
        return Some(LineStart::RstUnderline);
    }
    if crate::parser::rst::is_simple_table_border(t) {
        return Some(LineStart::RstSimpleTable);
    }
    if crate::parser::rst::is_rst_grid_table_top(t) {
        return Some(LineStart::RstGrid);
    }
    if crate::parser::rst::is_rst_jinja_statement(t) {
        return Some(LineStart::RstJinja);
    }
    if crate::parser::rst::is_rst_anonymous_target(t) {
        return Some(LineStart::RstAnon);
    }
    if t.starts_with('+') {
        return Some(LineStart::RstPlus);
    }
    None
}

fn classify_typst(line: &str) -> Option<LineStart> {
    match crate::parser::typst::typst_line_start_tag(line)? {
        "fence" => Some(LineStart::TypstFence),
        "comment" => Some(LineStart::TypstComment),
        "heading" => Some(LineStart::TypstHeading),
        "list" => Some(LineStart::TypstList),
        "math" => Some(LineStart::TypstMath),
        "hash" => Some(LineStart::TypstHash),
        _ => None,
    }
}

fn classify_adoc(line: &str) -> Option<LineStart> {
    match crate::parser::asciidoc::adoc_line_start_tag(line)? {
        "delim" => Some(LineStart::AdocDelim),
        "structure" => Some(LineStart::AdocStructure),
        "list" => Some(LineStart::AdocList),
        "admonition" => Some(LineStart::AdocAdmonition),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(format: Format, line: &str) -> Option<&'static str> {
        classify_line_start(format, line).map(LineStart::label)
    }

    #[test]
    fn org_column0_fn_forms_are_footnotes() {
        assert_eq!(kind(Format::Org, "[fn:label] body"), Some("org-footnote"));
        assert_eq!(
            kind(Format::Org, "[fn:: inline note]"),
            Some("org-footnote")
        );
        assert_eq!(
            kind(Format::Org, "[fn:name: inline note]"),
            Some("org-footnote")
        );
        assert_eq!(kind(Format::Org, "  [fn:label] body"), Some("org-footnote"));
        assert_eq!(kind(Format::Org, "  [fn:: inline note]"), None);
        assert_eq!(kind(Format::Org, "see [fn:: inline note]"), None);
    }

    #[test]
    fn org_line_break_is_only_a_whole_line() {
        assert_eq!(kind(Format::Org, r"\\"), Some("org-line-break"));
        assert_eq!(kind(Format::Org, r"\\  "), Some("org-line-break"));
        assert_eq!(kind(Format::Org, r"  \\"), None);
        assert_eq!(kind(Format::Org, r"words \\"), None);
    }

    #[test]
    fn org_seed_markers_keep_their_classes() {
        assert_eq!(kind(Format::Org, "* Heading"), Some("org-heading"));
        assert_eq!(kind(Format::Org, "*bold*"), None);
        assert_eq!(kind(Format::Org, "- item"), Some("org-bullet"));
        assert_eq!(kind(Format::Org, "+ item"), Some("org-bullet"));
        assert_eq!(kind(Format::Org, "1. item"), Some("org-ordered"));
        assert_eq!(kind(Format::Org, "1) item"), Some("org-ordered"));
        assert_eq!(kind(Format::Org, "a. item"), None);
        assert_eq!(kind(Format::Org, "A. item"), None);
        assert_eq!(kind(Format::Org, "#+BEGIN_SRC"), Some("org-keyword"));
        assert_eq!(kind(Format::Org, ":LOGBOOK:"), Some("org-drawer"));
        assert_eq!(kind(Format::Org, ":END:"), Some("org-drawer"));
        assert_eq!(kind(Format::Org, "| a | b |"), Some("org-table"));
        assert_eq!(kind(Format::Org, "-----"), Some("org-rule"));
        assert_eq!(
            kind(Format::Org, "[[https://example.com]]"),
            Some("org-bracket-link")
        );
        assert_eq!(
            kind(Format::Org, "[[https://example.com][name]]"),
            Some("org-bracket-link")
        );
        assert_eq!(
            kind(Format::Org, "  [[https://example.com]]"),
            Some("org-bracket-link")
        );
        assert_eq!(kind(Format::Org, "[[https://example.com]] stays"), None);
        assert_eq!(
            kind(Format::Org, "[[https://example.com][name]] stays"),
            None
        );
        assert_eq!(
            kind(
                Format::Org,
                "[[https://example.com]], [[https://a.example]] or [[https://b.example]]"
            ),
            None
        );
        assert_eq!(kind(Format::Org, "<<target>>"), None);
        assert_eq!(kind(Format::Org, "12345"), None);
        assert_eq!(kind(Format::Plaintext, "- item"), None);
    }

    #[test]
    fn markdown_seed_markers_keep_their_classes() {
        assert_eq!(kind(Format::Markdown, "# Title"), Some("md-heading"));
        assert_eq!(kind(Format::Markdown, "> quote"), Some("md-quote"));
        assert_eq!(kind(Format::Markdown, "- item"), Some("md-bullet"));
        assert_eq!(kind(Format::Markdown, "* item"), Some("md-bullet"));
        assert_eq!(kind(Format::Markdown, "+ item"), Some("md-bullet"));
        assert_eq!(kind(Format::Markdown, "- [ ] task"), Some("md-task"));
        assert_eq!(kind(Format::Markdown, "- [x] task"), Some("md-task"));
        assert_eq!(kind(Format::Markdown, "1. item"), Some("md-ordered"));
        assert_eq!(kind(Format::Markdown, "1) item"), Some("md-ordered"));
        assert_eq!(
            kind(Format::Markdown, "[^x]: note"),
            Some("md-footnote-def")
        );
        assert_eq!(kind(Format::Markdown, "[id]: url"), Some("md-link-ref"));
        assert_eq!(kind(Format::Markdown, "| a | b |"), Some("md-table"));
        assert_eq!(kind(Format::Markdown, "---"), Some("md-rule"));
        assert_eq!(kind(Format::Markdown, "==="), Some("md-rule"));
        assert_eq!(kind(Format::Markdown, "```"), Some("md-fence"));
        assert_eq!(kind(Format::Markdown, "~~~"), Some("md-fence"));
        assert_eq!(kind(Format::Markdown, ":::"), Some("md-div"));
        assert_eq!(kind(Format::Markdown, "<div>"), Some("md-html"));
        assert_eq!(kind(Format::Markdown, "    code"), None);
        assert_eq!(kind(Format::Markdown, r"\- item"), None);
    }

    #[test]
    fn plain_text_has_no_line_start_to_scan() {
        let text = "The fox jumps over the dog. ".repeat(200);
        let wrapped = text.replace(". ", ".\n");
        take_line_start_bytes();
        assert!(line_starts_preserved(Format::Plaintext, &text, &wrapped));
        assert_eq!(take_line_start_bytes(), 0, "plain text never opens a block");
    }

    #[test]
    fn latex_and_rst_seed_markers() {
        assert_eq!(kind(Format::Latex, "% comment"), Some("latex-comment"));
        assert_eq!(kind(Format::Latex, r"\begin{quote}"), Some("latex-env"));
        assert_eq!(kind(Format::Latex, r"\end{quote}"), Some("latex-env"));
        assert_eq!(kind(Format::Latex, r"\item one"), Some("latex-item"));
        assert_eq!(kind(Format::Latex, r"\["), Some("latex-display"));
        assert_eq!(kind(Format::Latex, "$$"), Some("latex-display"));
        assert_eq!(kind(Format::Latex, r"\section{T}"), Some("latex-section"));
        assert_eq!(kind(Format::Rst, ".. note::"), Some("rst-directive"));
        assert_eq!(kind(Format::Rst, ":field: x"), Some("rst-field"));
        assert_eq!(kind(Format::Rst, "==="), Some("rst-underline"));
        assert_eq!(kind(Format::Rst, "---"), Some("rst-underline"));
        assert_eq!(kind(Format::Rst, "~~~"), Some("rst-underline"));
        assert_eq!(kind(Format::Rst, "* item"), Some("rst-list"));
        assert_eq!(kind(Format::Rst, "- item"), Some("rst-list"));
        assert_eq!(kind(Format::Rst, "+ item"), Some("rst-list"));
        assert_eq!(kind(Format::Rst, "1. item"), Some("rst-list"));
        assert_eq!(kind(Format::Rst, "#. item"), Some("rst-list"));
        assert_eq!(kind(Format::Rst, "| line"), Some("rst-line-block"));
        assert_eq!(kind(Format::Rst, ">>>"), Some("rst-doctest"));
        assert_eq!(kind(Format::Rst, "::"), Some("rst-underline"));
    }

    #[test]
    fn typst_and_asciidoc_seed_markers() {
        assert_eq!(kind(Format::Typst, "= Title"), Some("typst-heading"));
        assert_eq!(kind(Format::Typst, "- item"), Some("typst-list"));
        assert_eq!(kind(Format::Typst, "+ item"), Some("typst-list"));
        assert_eq!(kind(Format::Typst, "#let x = 1"), Some("typst-hash"));
        assert_eq!(kind(Format::AsciiDoc, "===="), Some("adoc-delim"));
        assert_eq!(kind(Format::AsciiDoc, "----"), Some("adoc-delim"));
        assert_eq!(
            kind(Format::AsciiDoc, "NOTE: look"),
            Some("adoc-admonition")
        );
        assert_eq!(kind(Format::AsciiDoc, "// comment"), Some("adoc-structure"));
    }

    #[test]
    fn preserved_rejects_a_new_column0_footnote() {
        let source = "works well [fn:: now managed by hand] today.\n";
        let broken = "works well\n[fn:: now managed by hand] today.\n";
        assert!(line_starts_preserved(Format::Org, source, source));
        assert!(!line_starts_preserved(Format::Org, source, broken));
    }

    #[test]
    fn preserved_reads_the_quote_marker_of_a_later_line_as_a_repetition() {
        for (source, output) in [
            ("> - One. Two.\n", "> - One.\n>   Two.\n"),
            ("- > One. Two.\n", "- > One.\n  > Two.\n"),
            ("1.  > One. Two.\n", "1.  > One.\n    > Two.\n"),
            ("- a\n  - > One. Two.\n", "- a\n  - > One.\n    > Two.\n"),
            (
                "> One. Two\nlazy text.\n> 1) not an item\n",
                "> One.\n> Two lazy text.\n> 1) not an item\n",
            ),
        ] {
            assert!(
                line_starts_preserved(Format::Markdown, source, output),
                "{source:?}"
            );
        }
        for (source, output) in [
            ("- One. Two.\n", "- One.\n  > Two.\n"),
            ("> One. 2) Two.\n", "> One.\n> 2) Two.\n"),
            ("- > One. - Two.\n", "- > One.\n  > - Two.\n"),
        ] {
            assert!(
                !line_starts_preserved(Format::Markdown, source, output),
                "{source:?}"
            );
        }
    }

    #[test]
    fn preserved_allows_a_markdown_escape() {
        let source = "A line with - a bullet word inside it.\n";
        let escaped = "A line with\n\\- a bullet word inside it.\n";
        assert!(line_starts_preserved(Format::Markdown, source, escaped));
    }

    #[test]
    fn compile_fail_doctest_names_every_variant() {
        let src = include_str!("line_start.rs");
        let enum_at = src.find("pub enum LineStart {").expect("enum");
        let enum_end = src[enum_at..].find("\n}").expect("enum end");
        let mut variants = Vec::new();
        for line in src[enum_at..enum_at + enum_end].lines() {
            let t = line.trim();
            let Some(name) = t.strip_suffix(',') else {
                continue;
            };
            if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && !name.contains(' ') {
                variants.push(name.to_string());
            }
        }
        let doc_at = src.find("```compile_fail").expect("compile_fail");
        let doc_end = src[doc_at..].find("\n/// ```").expect("compile_fail end");
        let doc = &src[doc_at..doc_at + doc_end];
        assert!(
            !doc.contains("_ =>"),
            "wildcard would hide a removed attribute"
        );
        assert!(!variants.is_empty(), "enum has variants");
        for name in &variants {
            let arm = format!("LineStart::{name} =>");
            assert!(doc.contains(&arm), "doctest missing {name}");
        }
    }
}
