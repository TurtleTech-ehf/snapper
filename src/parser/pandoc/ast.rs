//! Apply snapper to a document **after** pandoc has parsed it.
//!
//! Pipeline for the pandoc path:
//! 1. Pandoc reads the source (CLI `pandoc -t json` or in-process FFI) → AST.
//! 2. This module walks **pandoc block/inline node kinds** and marks which
//!    pieces snapper may reflow vs must leave alone.
//! 3. Snapper’s reflow runs only on prose regions.
//!
//! Math and code are never reflowed as prose:
//! - `CodeBlock` → [`Region::Code`]
//! - `Para`/`Plain` that are **only** display/inline math → structure
//! - Mixed paragraphs: prose runs, plus a structure island for each link,
//!   image, citation, raw inline, inline code span and inline math, so a
//!   later reflow cannot cut them.
//!
//! The text of the regions is pandoc's Markdown. What that text does not
//! carry is documented on [`crate::parser::pandoc`].
//!
//! Structure truth is the node kind, not source regex after a successful parse.

use pandoc_ast::{Inline, MathType, Pandoc};

use crate::parser::Region;

/// Map a pandoc document to snapper regions.
///
/// The text of the regions is pandoc's Markdown: a link is
/// `[label](target)`, an image is `![alt](target)`, and a footnote is
/// `[^1]` with the definition at the end of the document. Marks stay on
/// the words they belong to. What this Markdown does not carry is
/// documented on [`crate::parser::pandoc`].
///
/// | Pandoc node | Snapper treatment |
/// |-------------|-------------------|
/// | `Para` / `Plain` of ordinary text | [`Region::Prose`] (reflow) |
/// | `Para` / `Plain` with a link, image, citation, raw inline, code or math | structure island, not split by reflow |
/// | display-math-only `Para` | [`Region::Structure`] |
/// | `Header` | [`Region::Structure`] |
/// | `CodeBlock` | [`Region::Code`] (fenced from Attr) |
/// | `Table` | [`Region::Structure`] (pipe table from cells) |
/// | `BulletList` / `OrderedList` | marker structure + item blocks |
/// | `BlockQuote` | `>` markers + nested blocks |
pub fn regions_from_pandoc(doc: &Pandoc) -> Vec<Region> {
    super::render::regions(doc)
}

/// Deserialize pandoc JSON AST, then [`regions_from_pandoc`].
pub fn regions_from_pandoc_json(json: &str) -> Result<Vec<Region>, String> {
    let doc: Pandoc = serde_json::from_str(json)
        .map_err(|e| format!("failed to deserialize pandoc AST JSON: {e}"))?;
    Ok(regions_from_pandoc(&doc))
}

/// True when the para is only math (and ignorable space/breaks) — display or
/// bare math blocks that must not go through the sentence reflower.
pub(super) fn is_math_only_para(inlines: &[Inline]) -> bool {
    let mut saw_math = false;
    for inline in inlines {
        match inline {
            Inline::Math(..) => saw_math = true,
            Inline::Space | Inline::SoftBreak | Inline::LineBreak => {}
            _ => return false,
        }
    }
    saw_math
}

pub(super) fn format_math(ty: &MathType, body: &str) -> String {
    match ty {
        MathType::DisplayMath => {
            // Keep payload as structure; delimiters are not source-faithful, only non-prose.
            let b = body.trim();
            if b.is_empty() {
                "$$\n".to_string()
            } else if b.contains('\n') {
                format!("$$\n{b}\n$$\n")
            } else {
                format!("$${b}$$\n")
            }
        }
        MathType::InlineMath => format!("${body}$"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real pandoc-generated JSON (Header, Para, CodeBlock, Table, Para).
    fn mixed_doc_json() -> &'static str {
        include_str!("../../../tests/fixtures/pandoc_ast/mixed_minimal.json")
    }

    #[test]
    fn ast_classifies_prose_heading_code_table_from_node_kinds() {
        let regions = regions_from_pandoc_json(mixed_doc_json()).expect("valid fixture JSON");

        let prose: Vec<_> = regions
            .iter()
            .filter(|r| matches!(r, Region::Prose(_)))
            .collect();
        assert!(
            !prose.is_empty(),
            "expected ≥1 prose region from Para nodes, got {regions:?}"
        );
        assert!(
            prose
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("Hello"))),
            "expected paragraph prose, got {prose:?}"
        );

        let has_heading_structure = regions
            .iter()
            .any(|r| matches!(r, Region::Structure(s) if s.contains("Title")));
        assert!(
            has_heading_structure,
            "Header node must be Structure (not Prose): {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(s) if s.contains("Title"))),
            "Header title must not be Prose: {regions:?}"
        );

        let code = regions.iter().find_map(|r| match r {
            Region::Code {
                lang,
                header,
                body,
                footer,
            } => Some((lang.clone(), header.clone(), body.clone(), footer.clone())),
            _ => None,
        });
        let (lang, header, body, footer) = code.expect("CodeBlock must become Region::Code");
        assert_eq!(lang.as_deref(), Some("python"));
        assert!(
            header.starts_with("```") && header.contains("python"),
            "fence header from Attr lang: {header:?}"
        );
        assert!(footer.starts_with("```"), "fence footer: {footer:?}");
        assert!(body.contains("print(1)"), "code body: {body}");

        let has_table = regions.iter().any(|r| {
            matches!(r, Region::Structure(s) if s.contains('|') && (s.contains('a') || s.contains("---")))
        });
        assert!(
            has_table,
            "Table must be pipe Structure from cells: {regions:?}"
        );

        for r in &regions {
            if let Region::Prose(s) = r {
                assert!(
                    !s.contains("print(1)") && !s.lines().any(|l| l.trim().starts_with('|')),
                    "structure leaked into prose: {s}"
                );
            }
        }
    }

    #[test]
    fn ast_table_list_quote_from_structure_fixture() {
        let json = include_str!("../../../tests/fixtures/pandoc_ast/structure_blocks.json");
        let regions = regions_from_pandoc_json(json).expect("structure_blocks.json");

        let table = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains('|') && s.contains("---") => Some(s.as_str()),
            _ => None,
        });
        let table = table.unwrap_or_else(|| panic!("pipe table structure: {regions:?}"));
        assert!(table.contains('a') && table.contains('b') && table.contains('1'));
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains('|') && p.contains("---"))),
            "table not Prose: {regions:?}"
        );

        assert!(
            regions.iter().any(
                |r| matches!(r, Region::Structure(s) if s.trim() == "-" || s.starts_with("- "))
            ),
            "bullet marker: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.starts_with("> "))),
            "blockquote marker: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Intro") || p.contains("End"))),
            "body prose: {regions:?}"
        );
    }

    #[test]
    fn ast_rejects_invalid_json_explicitly() {
        let err = regions_from_pandoc_json("not-json").unwrap_err();
        assert!(
            err.contains("deserialize") || err.contains("failed"),
            "unexpected error: {err}"
        );
    }

    /// After pandoc parse, a Header whose title looks like "1. code …" must
    /// not be Prose — snapper would reflow it. We do not invent ATX markup.
    #[test]
    fn ast_numbered_header_is_structure_not_prose() {
        let json = include_str!("../../../tests/fixtures/pandoc_ast/numbered_heading.json");
        let regions = regions_from_pandoc_json(json).expect("numbered_heading.json");

        let heading = regions.iter().find_map(|r| match r {
            Region::Structure(s) if s.contains("cargo binstall") => Some(s.as_str()),
            _ => None,
        });
        let heading = heading
            .unwrap_or_else(|| panic!("expected Structure from Header node, got {regions:?}"));
        assert!(
            heading.contains("1.") && heading.contains("cargo binstall"),
            "Header title text preserved as structure payload: {heading:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("cargo binstall"))),
            "Header title must not be Prose (would be sentence-reflowed): {regions:?}"
        );
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Hello"))),
            "Para nodes remain Prose: {regions:?}"
        );
    }

    #[test]
    fn ast_codeblock_and_display_math_not_prose() {
        let json = include_str!("../../../tests/fixtures/pandoc_ast/math_code_md.json");
        let regions = regions_from_pandoc_json(json).expect("math_code_md.json");

        let code = regions
            .iter()
            .find(|r| matches!(r, Region::Code { body, .. } if body.contains("print")));
        match code {
            Some(Region::Code {
                lang,
                header,
                body,
                footer,
            }) => {
                assert_eq!(lang.as_deref(), Some("python"));
                assert!(
                    header.contains("```") && header.contains("python"),
                    "{header}"
                );
                assert!(footer.contains("```"), "{footer}");
                assert!(body.contains("print(1.0)") && body.contains("x = 2."));
            }
            other => panic!("CodeBlock → Region::Code with fence: {other:?} / {regions:?}"),
        }
        // Display-math-only Para → Structure containing math body, not Prose.
        assert!(
            regions.iter().any(|r| {
                matches!(r, Region::Structure(s) if s.contains("1.5") || s.contains("x = 1"))
            }),
            "display math must be Structure: {regions:?}"
        );
        assert!(
            !regions.iter().any(|r| {
                matches!(r, Region::Prose(p) if p.contains("1.5") && p.contains("y = 2"))
            }),
            "display math body must not be Prose: {regions:?}"
        );
        // Inline math island: mc^2. period not in Prose.
        assert!(
            regions.iter().any(|r| {
                matches!(r, Region::Structure(s) if s.contains("mc^2") || s.contains("E = mc"))
            }),
            "inline math → Structure island: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("mc^2"))),
            "inline math payload must not sit in Prose: {regions:?}"
        );
        // Ordinary multi-sentence prose still Prose.
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("First sentence"))),
            "plain prose Para: {regions:?}"
        );
    }

    #[test]
    fn ast_latex_equation_and_minted_not_prose() {
        let json = include_str!("../../../tests/fixtures/pandoc_ast/math_code_tex.json");
        let regions = regions_from_pandoc_json(json).expect("math_code_tex.json");

        assert!(
            regions.iter().any(
                |r| matches!(r, Region::Structure(s) if s.contains("mc^2") || s.contains("E = mc"))
            ),
            "equation DisplayMath → Structure: {regions:?}"
        );
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("mc^2"))),
            "equation not Prose: {regions:?}"
        );
        assert!(
            regions
                .iter()
                .filter(|r| matches!(r, Region::Code { .. }))
                .count()
                >= 1,
            "minted/lstlisting/verbatim as CodeBlock: {regions:?}"
        );
        for r in &regions {
            if let Region::Code { body, .. } = r {
                // Code bodies must not be reflowed as prose regions.
                assert!(!matches!(r, Region::Prose(_)), "code body present: {body}");
            }
        }
        assert!(
            regions
                .iter()
                .any(|r| matches!(r, Region::Prose(p) if p.contains("Hello") || p.contains("End"))),
            "body prose remains: {regions:?}"
        );
    }
}
