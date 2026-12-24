//! Format-local render oracle used as a fail-closed backstop.
//!
//! After a fixpoint, `format_text` compares input and output under a
//! format-specific check. A mismatch returns the original document.
//! Tests disable the backstop and assert the oracle themselves.
//!
//! The oracle is a native region-kind + slice tree for every format:
//! Structure and blank lines must be byte-identical, except one trailing
//! `Structure("\n")` line terminator. That terminator is the end of the
//! document. A list item or blockquote stores it apart from the item
//! text, and a file may omit the final newline. The check drops one
//! trailing terminator from each tree before it compares. A newline
//! inside another structure token (a heading, a section) is not a
//! terminator, and neither is a blank line. Code headers and footers
//! must be identical. A code body may change only in where the words of a
//! line comment break, and only for a language whose `[code.<lang>]` entry
//! names the comment marker.
//! Prose may only move the blanks, tabs and line ends between words. A
//! no-break space is part of its word. A line-start construct on
//! an output token must be the construct that token opened in the source.
//! Markdown also compares
//! pulldown-cmark HTML (including `<pre>` contents unless the only
//! delta is a comment reflow already allowed by the code-byte check).
//! LaTeX also compares what TeX reads from both texts, so a blank that
//! comes or goes at a comment or behind a command name is a mismatch.

use crate::config::CodeLang;
use crate::format::Format;
use crate::parser::span::is_break_space;
use crate::parser::{
    Region, SpannedRegion, parser_for_format, parser_for_format_config, tex_reading,
};

/// True when `output` is a render-safe reflow of `original`.
///
/// No configuration means no comment markers, so every code body has to come
/// back byte for byte.
pub fn matches(format: Format, original: &str, output: &str) -> bool {
    matches_ex(format, original, output, false, None)
}

/// `allow_code_body_rewrite` is set when an opt-in external formatter may
/// replace a code body. Comment-only reflow does not need it.
///
/// `config` supplies `[latex]` extras so the oracle parses with the same
/// region kinds as `format_once`, and the `[code.<lang>]` comment markers.
/// `None` keeps the built-in lists and accepts no change to a code body.
pub fn matches_ex(
    format: Format,
    original: &str,
    output: &str,
    allow_code_body_rewrite: bool,
    config: Option<&crate::FormatConfig>,
) -> bool {
    if original == output {
        return true;
    }
    // A line-start miss is the usual reason a LaTeX candidate fails, and
    // that parse is the expensive part. Other formats fail the structure
    // tree more often, so they wait to split the words until the tree matches.
    if format == Format::Latex
        && !crate::line_start::line_starts_preserved(format, original, output)
    {
        return false;
    }
    let parser = parser_for_format_config(format, config);
    let before = parser.parse_full(original);
    let after = parser.parse_full(output);
    if format == Format::Latex {
        let commands = config
            .map(|c| c.latex_verbatim_commands.as_slice())
            .unwrap_or_default();
        if tex_reading(original, &before, commands) != tex_reading(output, &after, commands) {
            return false;
        }
    }
    let same_code = code_bodies(&before).eq(code_bodies(&after));
    if !structure_tree_ok(format, before, after, allow_code_body_rewrite, config) {
        return false;
    }
    if format != Format::Latex
        && !crate::line_start::line_starts_preserved(format, original, output)
    {
        return false;
    }
    if format == Format::Markdown {
        return md_html_ok(original, output, same_code);
    }
    true
}

fn code_bodies(regions: &[SpannedRegion]) -> impl Iterator<Item = &str> {
    regions.iter().filter_map(|spanned| match &spanned.region {
        Region::Code { body, .. } => Some(body.as_str()),
        _ => None,
    })
}

fn structure_tree_ok(
    format: Format,
    before: Vec<SpannedRegion>,
    after: Vec<SpannedRegion>,
    allow_code_body_rewrite: bool,
    config: Option<&crate::FormatConfig>,
) -> bool {
    // Hang list/quote continuations (`> One.` / `> Two.`) reparse as more
    // regions than the source. Coalesce adjacent same-marker items so the
    // tree compares as one item with the same prose words.
    let regions = |spanned: Vec<SpannedRegion>| -> Vec<Region> {
        spanned.into_iter().map(|s| s.region).collect()
    };
    let a_all = coalesce_hang_items(&regions(before));
    let b_all = coalesce_hang_items(&regions(after));
    // A list item or blockquote keeps its line terminator as its own
    // structure region. The source may omit that newline at end of file,
    // while a rewrite of the item text still ends with one. Drop that
    // one terminator so the check compares the document, not the file's
    // final-newline convention. Interior terminators stay in the tree.
    let a = without_eof_terminator(&a_all);
    let b = without_eof_terminator(&b_all);
    if a.len() != b.len() {
        return false;
    }
    for (ra, rb) in a.iter().zip(b.iter()) {
        match (ra, rb) {
            (Region::Prose(x), Region::Prose(y)) => {
                if prose_tokens(format, x) != prose_tokens(format, y) {
                    return false;
                }
            }
            (Region::Structure(x), Region::Structure(y))
            | (Region::BlankLines(x), Region::BlankLines(y)) => {
                if x != y {
                    return false;
                }
            }
            (
                Region::Code {
                    lang: la,
                    header: ha,
                    body: ba,
                    footer: fa,
                },
                Region::Code {
                    lang: lb,
                    header: hb,
                    body: bb,
                    footer: fb,
                },
            ) => {
                if la != lb || ha != hb || fa != fb {
                    return false;
                }
                let markers = la
                    .as_deref()
                    .and_then(|lang| config.and_then(|c| c.code.get(lang)));
                if !allow_code_body_rewrite && !code_body_ok(ba, bb, markers) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// One trailing line terminator, or the tree unchanged.
///
/// Only an exact `"\n"` structure region at the end of the tree counts.
/// `"## Title"` versus `"## Title\n"` keeps the newline inside the token,
/// and a blank line is `BlankLines`, so both still fail the check.
fn without_eof_terminator(regions: &[Region]) -> &[Region] {
    match regions.last() {
        Some(Region::Structure(s)) if s == "\n" => &regions[..regions.len() - 1],
        _ => regions,
    }
}

fn prose_tokens(format: Format, s: &str) -> Vec<String> {
    s.split(is_break_space)
        .filter(|w| !w.is_empty())
        .map(|w| {
            if format == Format::Markdown {
                md_unescape_ascii_punct(w)
            } else {
                w.to_string()
            }
        })
        .collect()
}

/// CommonMark: a backslash before ASCII punctuation is an escape.
/// Wrap-created `\-` / `1\.` must compare equal to the source `-` / `1.`.
pub fn md_unescape_ascii_punct(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let bytes = word.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            out.push(bytes[i + 1] as char);
            i += 2;
        } else {
            let Some(ch) = word[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Join adjacent list/quote items that share a marker.
///
/// `> One.\n> Two.` parses as two Structure+Prose pairs; hanging indent
/// emitted that from one source item. Folding them keeps the oracle from
/// vetoing a render-preserving hang.
fn coalesce_hang_items(regions: &[Region]) -> Vec<Region> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < regions.len() {
        let Region::Structure(marker) = &regions[i] else {
            out.push(regions[i].clone());
            i += 1;
            continue;
        };
        if !crate::reflow::is_hanging_marker(marker) {
            out.push(regions[i].clone());
            i += 1;
            continue;
        }
        let marker = marker.clone();
        let mut prose = String::new();
        i += 1;
        loop {
            match regions.get(i) {
                Some(Region::Prose(p)) => {
                    if !prose.is_empty() {
                        prose.push(' ');
                    }
                    prose.push_str(p);
                    i += 1;
                }
                Some(Region::Structure(nl)) if nl == "\n" => {
                    let same_marker = matches!(
                        regions.get(i + 1),
                        Some(Region::Structure(m2)) if *m2 == marker
                    );
                    if same_marker {
                        i += 2;
                        continue;
                    }
                    out.push(Region::Structure(marker));
                    if !prose.is_empty() {
                        out.push(Region::Prose(prose));
                    }
                    out.push(Region::Structure(nl.clone()));
                    i += 1;
                    break;
                }
                _ => {
                    out.push(Region::Structure(marker));
                    if !prose.is_empty() {
                        out.push(Region::Prose(prose));
                    }
                    break;
                }
            }
        }
    }
    out
}

/// Code bodies stay slices except for the breaks inside line comments.
///
/// `#`, `;`, `--` and `*` open a comment in one language and an attribute, a
/// statement, an operator or a pointer write in the next, so only the marker
/// configured for this block's language counts.
fn code_body_ok(original: &str, output: &str, markers: Option<&CodeLang>) -> bool {
    original == output
        || markers
            .is_some_and(|cfg| crate::code_block::only_comment_breaks_moved(original, output, cfg))
}

/// `same_code`: every code body the parser found came back as it was. A `<pre>`
/// that differs all the same is one the parser took for text.
fn md_html_ok(original: &str, output: &str, same_code: bool) -> bool {
    let (ha, hb) = (md_html(original, true), md_html(output, true));
    if ha != hb {
        if same_code && !pre_inners(&ha).eq(pre_inners(&hb)) {
            return false;
        }
        // The rest of the document has to match. The code-byte check in the
        // structure tree has judged the code itself.
        if !same_outside_pre(&ha, &hb) {
            return false;
        }
    }
    // Most renderers have no definition lists. For them `: > a` below text is
    // text, and a `> b` on a line of its own is a quote.
    !original.lines().any(may_define)
        || same_outside_pre(&md_html(original, false), &md_html(output, false))
}

fn same_outside_pre(a: &str, b: &str) -> bool {
    normalize_ws(&html_without_pre_inner(a)) == normalize_ws(&html_without_pre_inner(b))
}

/// Whether `line` has the marker of a definition behind those of other blocks.
fn may_define(line: &str) -> bool {
    line.trim_start_matches(|c: char| {
        c.is_ascii_digit() || matches!(c, ' ' | '\t' | '>' | '-' | '*' | '+' | '.' | ')')
    })
    .starts_with([':', '~'])
}

/// True when every inline code span in `original` comes back with the same
/// contents, in the same order, in `output` (CommonMark code span rules).
/// The pandoc writer may normalize other markup; it must not touch code.
pub fn inline_code_kept(original: &str, output: &str) -> bool {
    md_inline_code(original) == md_inline_code(output)
}

fn md_inline_code(src: &str) -> Vec<String> {
    use pulldown_cmark::{Event, Options, Parser};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_FOOTNOTES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_DEFINITION_LIST);
    Parser::new_ext(src, opts)
        .filter_map(|ev| match ev {
            Event::Code(code) => Some(code.to_string()),
            _ => None,
        })
        .collect()
}

fn md_html(src: &str, definitions: bool) -> String {
    use pulldown_cmark::{Options, Parser, html};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_FOOTNOTES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.set(Options::ENABLE_DEFINITION_LIST, definitions);
    let parser = Parser::new_ext(src, opts);
    let mut html_output = String::new();
    html::push_html(&mut html_output, parser);
    html_output
}

/// The text of every `<pre>`, with its blanks. An end tag in raw HTML may have
/// blanks in front of its `>`.
fn pre_inners(html: &str) -> impl Iterator<Item = &str> {
    html.split("<pre").skip(1).filter_map(|rest| {
        let (attributes, inner) = rest.split_once('>')?;
        if !(attributes.is_empty() || attributes.starts_with(char::is_whitespace)) {
            return None;
        }
        inner.split_once("</pre").map(|(text, _)| text)
    })
}

/// Keep `<pre></pre>` tags so a missing/extra fence still fails, but drop
/// inner text that the code-byte check already judged.
fn html_without_pre_inner(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<pre") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(gt) = after.find('>') {
            out.push_str(&after[..=gt]);
            let inner = &after[gt + 1..];
            if let Some(end) = inner.find("</pre>") {
                out.push_str("</pre>");
                rest = &inner[end + 6..];
                continue;
            }
        }
        out.push_str(after);
        rest = "";
        break;
    }
    out.push_str(rest);
    out
}

fn normalize_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if is_break_space(c) {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out.trim_matches(is_break_space).to_string()
}

/// Word sequence of prose regions only.
pub fn prose_words(format: Format, text: &str) -> Vec<String> {
    let regions = parser_for_format(format).parse(text);
    let mut words = Vec::new();
    for r in regions {
        if let Region::Prose(p) = r {
            words.extend(
                p.split(is_break_space)
                    .filter(|w| !w.is_empty())
                    .map(str::to_string),
            );
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_html_ignores_soft_breaks() {
        let a = "Hello world. Next sentence.";
        let b = "Hello world.\nNext sentence.";
        assert!(matches(Format::Markdown, a, b));
    }

    #[test]
    fn md_html_sees_a_break_in_code_that_was_read_as_text() {
        let input = "Text.\n\n    code one. Two.\n";
        for output in [
            "Text.\n\n    code one.\n    Two.\n",
            "Text.\n\n    code one.  Two.\n",
            "Text.\n\n    code one. \\Two.\n",
        ] {
            assert!(!md_html_ok(input, output, true), "{output}");
            assert!(md_html_ok(input, output, false), "{output}");
        }
        assert!(md_html_ok("One. Two.\n", "One.\nTwo.\n", true));
        let html = "<table><tr><td><pre\n>a. B</pre\n></td></tr></table>\n\n";
        assert!(md_html_ok(
            &format!("{html}One. Two.\n"),
            &format!("{html}One.\nTwo.\n"),
            true
        ));
    }

    #[test]
    fn prose_words_stable_across_reflow() {
        let a = "Hello world. Next sentence.";
        let b = "Hello world.\nNext sentence.\n";
        assert_eq!(
            prose_words(Format::Plaintext, a),
            prose_words(Format::Plaintext, b)
        );
    }

    #[test]
    fn structure_tree_sees_invented_newline() {
        assert!(!matches(Format::Markdown, "## Title", "## Title\n"));
        assert!(!matches(Format::Org, "* TODO a", "* TODO a\n"));
    }

    #[test]
    fn hung_quote_matches_source_item() {
        assert!(matches(
            Format::Markdown,
            "> One. Two.\n",
            "> One.\n> Two.\n"
        ));
        assert!(matches(Format::Markdown, ">One. Two.\n", ">One.\n>Two.\n"));
        assert!(matches(
            Format::Markdown,
            "> Three. Four.\nfive. six\n",
            "> Three.\n> Four.\n> five. six\n"
        ));
        assert!(matches(
            Format::Markdown,
            "> Quoted one. Quoted two.\n> > Nested one. Nested two.\n",
            "> Quoted one.\n> Quoted two.\n> > Nested one.\n> > Nested two.\n"
        ));
    }

    #[test]
    fn hung_list_matches_source_item() {
        assert!(matches(
            Format::Markdown,
            "- One. Two.\n",
            "- One.\n  Two.\n"
        ));
        assert!(matches(Format::Org, "- One. Two.\n", "- One.\n  Two.\n"));
        assert!(matches(Format::Rst, "- One. Two.\n", "- One.\n  Two.\n"));
        assert!(matches(Format::Rst, "* One. Two.\n", "* One.\n  Two.\n"));
        assert!(matches(Format::Rst, "* a*'*'. A.", "* a*'*'.\n  A."));
        assert!(
            !matches(Format::Rst, "* One. Two.\n", "* One.\n\n  Two.\n"),
            "a blank is a new paragraph, not a hang"
        );
        // snapper-9dc1: pulldown reads `* 0. A.` as a nested ordered list.
        assert!(
            !matches(Format::Markdown, "* 0. A.", "* 0.\n  A."),
            "nested 0. vs hung continuation must stay a leftover"
        );
    }

    #[test]
    fn hung_md_definition_list_matches_source_item() {
        // pulldown lazy-continues an unindented second sentence inside the
        // <dd>, so both the hung form and a column-0 split are render-safe.
        // The formatter still hangs; this only checks the hung form.
        assert!(matches(
            Format::Markdown,
            "Term\n: This is a long definition sentence that must hang. Second sentence.\n",
            "Term\n: This is a long definition sentence that must hang.\n  Second sentence.\n"
        ));
    }

    #[test]
    fn md_ol_opener_hang_is_oracle_veto() {
        // pulldown: `* 0. A.` is a nested ordered list; `* 0.\n  A.` is
        // a continuation paragraph. The hung form is not render-safe.
        assert!(
            !matches(Format::Markdown, "* 0. A.", "* 0.\n  A."),
            "sembr hang after 0. must remain an oracle veto"
        );
        assert!(
            !matches(Format::Markdown, "* 0. A.\n", "* 0.\n  A.\n"),
            "sembr hang after 0. must remain an oracle veto"
        );
    }

    #[test]
    fn fancyvrb_verb_percent_tree_matches_across_split() {
        let original = "\\begin{document}\nCode \\Verb!%! here. Next sentence.\n\\end{document}\n";
        let output = "\\begin{document}\nCode \\Verb!%! here.\nNext sentence.\n\\end{document}\n";
        assert!(
            matches(Format::Latex, original, output),
            "built-in Verb inner % must parse the same region tree as format_once"
        );
    }

    #[test]
    fn configured_verb_percent_tree_matches_across_split() {
        let original =
            "\\begin{document}\nCode \\MyVerb!%! here. Next sentence.\n\\end{document}\n";
        let output = "\\begin{document}\nCode \\MyVerb!%! here.\nNext sentence.\n\\end{document}\n";
        let cfg = crate::FormatConfig {
            format: Format::Latex,
            latex_verbatim_commands: vec!["MyVerb".into()],
            ..Default::default()
        };
        assert!(
            !matches(Format::Latex, original, output),
            "built-in lists treat unlisted MyVerb inner % as a comment, so the trees diverge"
        );
        assert!(
            matches_ex(Format::Latex, original, output, false, Some(&cfg)),
            "extras must parse the same region tree as format_once"
        );
    }

    /// GitHub #538: a hang whose only extra region is the final line
    /// terminator is the same document as a file with no final newline.
    #[test]
    fn eof_terminator_does_not_veto_a_hang() {
        assert!(matches(Format::Markdown, "- One. Two.", "- One.\n  Two.\n"));
        assert!(matches(
            Format::Markdown,
            "- outer\n  - One. Two.",
            "- outer\n  - One.\n    Two.\n"
        ));
        assert!(matches(Format::Markdown, "> One. Two.", "> One.\n> Two.\n"));
        assert!(matches(
            Format::Markdown,
            "- One. Two.\n",
            "- One.\n  Two.\n"
        ));
        assert!(matches(
            Format::Markdown,
            "> One. Two.\n",
            "> One.\n> Two.\n"
        ));
    }

    /// The end-of-file trim must not hide a real render change, including
    /// one that also differs by that final newline.
    #[test]
    fn eof_terminator_still_rejects_a_render_change() {
        assert!(
            !matches(Format::Markdown, "* 0. A.", "* 0.\n  A.\n"),
            "nested 0. versus a hung continuation is still a veto"
        );
        assert!(
            !matches(Format::Markdown, "- One. Two.", "- One.\n\n  Two.\n"),
            "a blank line is a new paragraph, not an end-of-file terminator"
        );
        assert!(
            !matches(Format::Markdown, "- One. Two.", "- One.\n  Three.\n"),
            "a different word is still a mismatch"
        );
        assert!(
            !matches(Format::Markdown, "## Title", "## Title\n"),
            "a newline inside a heading token is not the document terminator"
        );
        assert!(
            !matches(Format::Markdown, "Hello.", "Hello.\n\n"),
            "a trailing blank line is not the document terminator"
        );
        assert!(
            !matches(Format::Markdown, "", "\n"),
            "an empty file and a blank line are not the same document"
        );
    }

    #[test]
    fn code_body_changes_only_where_a_configured_comment_breaks() {
        let cfg = crate::FormatConfig {
            format: Format::Markdown,
            code: std::collections::HashMap::from([(
                "c".to_string(),
                CodeLang {
                    line_comment: Some("//".to_string()),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let block = |body: &str| format!("```c\n{body}\n```\n");
        let source = block("// One. Two.\nint x;");
        let split = block("// One.\n// Two.\nint x;");
        let accepts = |a: &str, b: &str| matches_ex(Format::Markdown, a, b, false, Some(&cfg));
        assert!(accepts(&source, &split));
        assert!(
            !matches(Format::Markdown, &source, &split),
            "no entry names a comment marker, so the body is all code"
        );
        for (a, b) in [
            ("#include <stdio.h>", "#include <stdlib.h>"),
            ("*ptr = 1;", "*ptr = 2;"),
            ("--i;", "--j;"),
            (";stmt();", ";other();"),
        ] {
            assert!(!accepts(&block(a), &block(b)), "{a} -> {b}");
            assert!(!accepts(&block(&format!("{a}\nint x;")), &block("int x;")));
        }
    }

    #[test]
    fn wrap_created_md_escape_matches_source_words() {
        assert!(matches(
            Format::Markdown,
            "The options are apples - oranges extra.",
            "The options are apples\n\\- oranges extra."
        ));
        assert!(matches(
            Format::Markdown,
            "The options are apples 1. oranges extra.",
            "The options are apples\n1\\. oranges extra."
        ));
    }
}
