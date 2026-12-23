//! The text of a pandoc region is pandoc's Markdown.
//!
//! `rich.json`, `rich_org.json`, `rich_tex.json` and `rich_rst.json` were
//! produced by pandoc 3.1.3 from the sources beside them. A link used to keep
//! its label and drop its target. An image did the same. A footnote was
//! dropped. Emphasis, strong, strikeout, superscript, subscript, underline,
//! small caps, quotes and spans kept the words and lost the marks. Headings
//! lost their level, tables their caption, lists their start and style.

#![cfg(feature = "pandoc")]

use std::path::PathBuf;

use snapper_fmt::format::Format;
use snapper_fmt::parser::Region;
use snapper_fmt::parser::pandoc::regions_from_pandoc_json;
use snapper_fmt::reflow::{ReflowConfig, reflow};
use snapper_fmt::sentence::unicode::UnicodeSentenceSplitter;

fn read_fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pandoc_ast")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {name}: {e}"))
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

fn joined(name: &str) -> (Vec<Region>, String) {
    let json = read_fixture(name);
    let regions = regions_from_pandoc_json(&json).unwrap_or_else(|e| panic!("{name}: {e}"));
    let text = join_regions(&regions);
    (regions, text)
}

fn require_all(text: &str, needles: &[&str]) {
    let missing: Vec<_> = needles
        .iter()
        .copied()
        .filter(|needle| !text.contains(needle))
        .collect();
    assert!(
        missing.is_empty(),
        "region markdown is missing {missing:?}\n----\n{text}"
    );
}

/// A narrow reflow may break prose. It must leave these spans on one line.
fn require_unbroken(text: &str, atoms: &[&str]) {
    for atom in atoms {
        assert!(
            text.contains(atom),
            "reflow broke or dropped {atom:?}\n----\n{text}"
        );
    }
}

#[test]
fn markdown_regions_keep_targets_notes_marks_and_block_shape() {
    let (regions, text) = joined("rich.json");
    require_all(
        &text,
        &[
            "https://example.com/a(b)",
            "A title",
            "img.png",
            "fig.png",
            "[^1]",
            "first note",
            "next para",
            "*em*",
            "**strong**",
            "~~strike~~",
            "^sup^",
            "H~2~O",
            "[under]{.underline}",
            "[caps]{.smallcaps}",
            "{#sid",
            "@doe",
            "[-@doe]",
            "[see @doe",
            "`code`",
            "`a b`",
            "$E = mc^2.$",
            "{=html}",
            "<div>raw block</div>",
            "# Keep",
            "## Second",
            "{#keep",
            "caption *x*",
            ":   def one",
            "| one",
            "|  two",
            "3. ",
            "(@)",
            "a. ",
            "::: {#did",
            "Inside div.",
            "> quote one",
            "> quote two",
            "print(1)",
            "title:",
            "Hello *world*",
            "flag: true",
            "\\*",
            "\\# at the start.",
            "1\\. at the start.",
        ],
    );

    let cfg = ReflowConfig {
        max_width: 8,
        format: Format::Markdown,
        ..ReflowConfig::default()
    };
    let wrapped = reflow(&regions, &UnicodeSentenceSplitter::new(), &cfg);
    require_unbroken(
        &wrapped,
        &[
            "[the docs](https://example.com/a(b) \"A title\")",
            "![alt](img.png \"pic\")",
            "[^1]",
            "`a b`",
            "$E = mc^2.$",
        ],
    );
}

#[test]
fn org_latex_and_rst_regions_keep_links_notes_and_images() {
    let (_regions, org) = joined("rich_org.json");
    require_all(
        &org,
        &[
            "https://example.com/a",
            "Note body",
            "*em*",
            "**strong**",
            "$E = mc^2$",
            "print(1)",
            "<div>raw</div>",
        ],
    );

    let (_regions, tex) = joined("rich_tex.json");
    require_all(
        &tex,
        &[
            "https://example.com/a",
            "Note text",
            "*em*",
            "**strong**",
            "img.png",
            "Cap text",
            "author:",
        ],
    );

    let (_regions, rst) = joined("rich_rst.json");
    require_all(
        &rst,
        &[
            "https://example.com/a",
            "Note text",
            "*em*",
            "img.png",
            "Cap text",
            "print(1)",
            "# Title",
        ],
    );
}
