pub mod asciidoc;
#[cfg(test)]
mod direct_cases;
pub mod latex;
pub mod markdown;
pub mod org;
#[cfg(feature = "pandoc")]
pub mod pandoc;
pub mod plaintext;
pub mod rst;
pub mod span;
mod tex_reading;
pub mod typst;

pub use span::{
    ByteSpan, CodeSpans, Line, ProseBuf, RegionOrigin, SpannedRegion, flush_prose_spanned,
    iter_lines, join_prose_gap, join_prose_gap_string, push_prose_line,
};
pub use tex_reading::tex_reading;

/// A region of text classified by a format parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Region {
    /// Prose text that should be reflowed with semantic line breaks.
    Prose(String),
    /// Structural content that must pass through unchanged.
    Structure(String),
    /// Blank line(s) preserved as paragraph separators.
    BlankLines(String),
    /// A fenced code block. `header` and `footer` carry the fence lines
    /// (with their trailing newline) verbatim. `body` is the raw block
    /// contents between the fences; the reflow stage may rewrite comments
    /// inside `body` per the `[code]` configuration. `lang` is `None`
    /// when the parser could not infer a language identifier.
    Code {
        lang: Option<String>,
        header: String,
        body: String,
        footer: String,
    },
}

/// Trait for format-specific parsers that classify text into regions.
pub trait FormatParser {
    /// Classify `input` and record source byte ranges where possible.
    fn parse_full(&self, input: &str) -> Vec<SpannedRegion>;

    /// Classify `input` into regions, dropping recorded spans.
    fn parse(&self, input: &str) -> Vec<Region> {
        self.parse_full(input)
            .into_iter()
            .map(|s| s.region)
            .collect()
    }
}

/// Per-source-line prose payload from the same `parse_full` walk format uses.
///
/// `None` means the line has no prose rewrite range (structure, code, blank,
/// pragma-off). `Some` is the original-source slice the parser sent to the
/// splitter for that line (list/quote body, mid-line comment prefix).
/// `config` supplies `[latex]` extras; `None` keeps the built-in lists.
pub fn source_line_payloads(
    input: &str,
    format: crate::format::Format,
    config: Option<&crate::FormatConfig>,
) -> Vec<Option<String>> {
    let spanned = parser_for_format_config(format, config).parse_full(input);
    iter_lines(input)
        .into_iter()
        .map(|line| line_prose_payload(input, line, &spanned, format))
        .collect()
}

fn line_prose_payload(
    input: &str,
    line: Line<'_>,
    spanned: &[SpannedRegion],
    format: crate::format::Format,
) -> Option<String> {
    use crate::format::Format;
    let lo = line.start;
    let hi = line.start + line.text.len();
    let mut out = String::new();
    for sr in spanned {
        if !matches!(sr.region, Region::Prose(_)) {
            continue;
        }
        let Some(origin) = sr.origin else {
            continue;
        };
        let span = origin.whole();
        let start = span.start.max(lo);
        let end = span.end.min(hi);
        if start < end {
            let piece = &input[start..end];
            let text = match format {
                // A later line of a quoted paragraph starts with its markers.
                Format::Markdown if span.start < lo => markdown::behind_quote_markers(piece),
                _ => None,
            };
            out.push_str(text.unwrap_or(piece));
        }
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Create the appropriate parser for a given format (built-in lists only).
pub fn parser_for_format(format: crate::format::Format) -> Box<dyn FormatParser> {
    parser_for_format_config(format, None)
}

/// Create a parser, applying `[latex]` extras from `config` when present.
pub fn parser_for_format_config(
    format: crate::format::Format,
    config: Option<&crate::FormatConfig>,
) -> Box<dyn FormatParser> {
    use crate::format::Format;
    match format {
        Format::Org => Box::new(org::OrgParser),
        Format::Latex => Box::new(latex::LatexParser::from_config(config)),
        Format::Markdown => Box::new(markdown::MarkdownParser),
        Format::Rst => Box::new(rst::RstParser),
        Format::Plaintext => Box::new(plaintext::PlaintextParser),
        Format::Typst => Box::new(typst::TypstParser),
        Format::AsciiDoc => Box::new(asciidoc::AsciiDocParser),
    }
}

/// Flush accumulated prose into the region list, clearing the buffer.
///
/// Prefer [`flush_prose_spanned`] in native parsers so the rewrite range
/// is recorded. This helper remains for tests and the pandoc AST path.
pub fn flush_prose(prose: &mut String, regions: &mut Vec<Region>) {
    if !prose.is_empty() {
        regions.push(Region::Prose(prose.clone()));
        prose.clear();
    }
}

/// Comment payload after a format-specific marker (`# `, `% `, `<!-- -->`).
fn pragma_payload(line: &str) -> &str {
    let trimmed = line.trim();
    trimmed
        .strip_prefix("# ")
        .or_else(|| trimmed.strip_prefix("% "))
        .or_else(|| {
            trimmed
                .strip_prefix("<!-- ")
                .and_then(|s| s.strip_suffix(" -->"))
        })
        .unwrap_or(trimmed)
        .trim()
}

/// Check if a line contains a snapper pragma.
/// Returns Some(false) for "snapper:off", Some(true) for "snapper:on", None otherwise.
pub fn check_pragma(line: &str) -> Option<bool> {
    match pragma_payload(line) {
        "snapper:off" => Some(false),
        "snapper:on" => Some(true),
        _ => None,
    }
}

/// `% snapper:no-preamble` (or the same payload after `# ` / `<!-- -->`).
pub fn is_no_preamble_pragma(line: &str) -> bool {
    pragma_payload(line) == "snapper:no-preamble"
}

/// LaTeX files stay in preamble mode until `\begin{document}` unless the
/// file is a body fragment: an explicit `snapper:no-preamble` line, or no
/// `\begin{document}` and no class/package header.
pub fn latex_starts_in_preamble(input: &str) -> bool {
    if input.lines().any(is_no_preamble_pragma) {
        return false;
    }
    if input.contains(r"\begin{document}") {
        return true;
    }
    input.contains(r"\documentclass")
        || input.contains(r"\ProvidesPackage")
        || input.contains(r"\ProvidesClass")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pragma_org_comment() {
        assert_eq!(check_pragma("# snapper:off"), Some(false));
        assert_eq!(check_pragma("# snapper:on"), Some(true));
    }

    #[test]
    fn pragma_latex_comment() {
        assert_eq!(check_pragma("% snapper:off"), Some(false));
        assert_eq!(check_pragma("% snapper:on"), Some(true));
    }

    #[test]
    fn pragma_html_comment() {
        assert_eq!(check_pragma("<!-- snapper:off -->"), Some(false));
        assert_eq!(check_pragma("<!-- snapper:on -->"), Some(true));
    }

    #[test]
    fn slash_pragmas_are_not_global() {
        // Typst recognizes these in its own parser. Other formats must
        // treat the text as they did before that syntax existed.
        assert_eq!(check_pragma("// snapper:off"), None);
        assert_eq!(check_pragma("// snapper:on"), None);
        assert_eq!(check_pragma("/* snapper:off */"), None);
        assert_eq!(check_pragma("/* snapper:on */"), None);
        assert_eq!(check_pragma("// a comment"), None);
    }

    #[test]
    fn slash_pragma_text_does_not_freeze_markdown_or_latex() {
        use crate::format::Format;
        use crate::{FormatConfig, format_text};

        let md = concat!(
            "Hello world. Goodbye world.\n",
            "// snapper:off\n",
            "Keep this. And this.\n",
            "/* snapper:off */\n",
            "More here. And there.\n",
        );
        let md_cfg = FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        };
        let md_out = format_text(md, &md_cfg).unwrap();
        assert!(
            md_out.contains("Keep this.\nAnd this.\n"),
            "markdown treated // as a pragma:\n{md_out}"
        );
        assert!(
            md_out.contains("More here.\nAnd there.\n"),
            "markdown treated the block marker as a pragma:\n{md_out}"
        );

        let tex = concat!(
            "\\begin{document}\n",
            "Hello world. Goodbye world.\n",
            "// snapper:off\n",
            "Keep this. And this.\n",
            "/* snapper:off */\n",
            "More here. And there.\n",
            "\\end{document}\n",
        );
        let tex_cfg = FormatConfig {
            format: Format::Latex,
            ..Default::default()
        };
        let tex_out = format_text(tex, &tex_cfg).unwrap();
        assert!(
            tex_out.contains("Keep this.\nAnd this.\n"),
            "latex treated // as a pragma:\n{tex_out}"
        );
        assert!(
            tex_out.contains("More here.\nAnd there.\n"),
            "latex treated the block marker as a pragma:\n{tex_out}"
        );
    }

    #[test]
    fn pragma_bare() {
        assert_eq!(check_pragma("snapper:off"), Some(false));
        assert_eq!(check_pragma("snapper:on"), Some(true));
    }

    #[test]
    fn pragma_none() {
        assert_eq!(check_pragma("regular text"), None);
        assert_eq!(check_pragma("# a comment"), None);
        assert_eq!(check_pragma(""), None);
    }

    #[test]
    fn no_preamble_pragma_payload() {
        assert!(is_no_preamble_pragma("% snapper:no-preamble"));
        assert!(is_no_preamble_pragma("  % snapper:no-preamble  "));
        assert!(!is_no_preamble_pragma("% snapper:off"));
        assert!(!is_no_preamble_pragma("snapper:no-preamble extra"));
    }

    #[test]
    fn latex_fragment_skips_preamble_mode() {
        assert!(!latex_starts_in_preamble(
            "This sentence is a test. This sentence is also a test.\n"
        ));
        assert!(!latex_starts_in_preamble(
            "% snapper:no-preamble\n\\begin{document}\nBody.\n\\end{document}\n"
        ));
        assert!(latex_starts_in_preamble(
            "\\begin{document}\nBody.\n\\end{document}\n"
        ));
        assert!(latex_starts_in_preamble(
            "\\documentclass{article}\nThis sentence is a test. More.\n"
        ));
        assert!(latex_starts_in_preamble(
            "\\ProvidesPackage{foo}\n% comments only\n"
        ));
    }

    /// A continuation is indented by the characters of its marker. Parsing
    /// that indent again keeps the second sentence in the same footnote or
    /// item, and a second format leaves the text as it is.
    #[test]
    fn non_ascii_marker_columns_keep_the_second_sentence() {
        use crate::format::Format;
        use crate::format_text;

        let cases = [
            (Format::Org, "[fn:café] First sentence. Second sentence.\n"),
            (Format::Org, "[fn:你好] First sentence. Second sentence.\n"),
            (Format::Rst, ".. [#café] First sentence. Second sentence.\n"),
            (Format::Rst, ".. [#你好] First sentence. Second sentence.\n"),
            (
                Format::Markdown,
                "[^café]: First sentence. Second sentence.\n",
            ),
            (
                Format::Markdown,
                "[^你好]: First sentence. Second sentence.\n",
            ),
            (
                Format::AsciiDoc,
                "café:: First sentence. Second sentence.\n",
            ),
            (
                Format::AsciiDoc,
                "你好:: First sentence. Second sentence.\n",
            ),
            (Format::Typst, "/ café: First sentence. Second sentence.\n"),
            (Format::Typst, "/ 你好: First sentence. Second sentence.\n"),
            (
                Format::Typst,
                "  / café: First sentence. Second sentence.\n",
            ),
            (Format::AsciiDoc, "• First sentence. Second sentence.\n"),
            (Format::Org, "- café :: First sentence. Second sentence.\n"),
        ];
        for (format, input) in cases {
            let cfg = crate::FormatConfig {
                format,
                ..Default::default()
            }
            .without_safety_backstops();
            let out = format_text(input, &cfg).unwrap();
            let again = format_text(&out, &cfg).unwrap();
            assert_eq!(again, out, "{format:?} changed on the second run:\n{out}");
            let regions = parser_for_format(format).parse(&out);
            let holds_both = regions.iter().any(|region| {
                matches!(
                    region,
                    Region::Prose(text)
                        if text.contains("First sentence.") && text.contains("Second sentence.")
                )
            });
            assert!(
                holds_both,
                "{format:?} dropped the second sentence out of the item:\n{out}\n{regions:?}"
            );
            let second = out
                .lines()
                .find(|line| line.contains("Second sentence."))
                .unwrap_or("");
            let marker = out.lines().next().unwrap_or("");
            let marker_chars = marker
                .find("First")
                .map(|at| marker[..at].chars().count())
                .unwrap_or(0);
            let indent = second.chars().take_while(|c| *c == ' ').count();
            if format != Format::Markdown {
                assert_eq!(
                    indent, marker_chars,
                    "{format:?} indented the continuation by bytes or left it flush:\n{out}"
                );
            }
        }
    }
}
