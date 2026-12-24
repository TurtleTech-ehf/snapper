//! Pandoc parses first; snapper reflows second; pandoc writes third.
//!
//! For any format pandoc can read:
//! 1. **Parse** the source with pandoc → document AST (JSON via CLI, or
//!    in-process FFI).
//! 2. **Apply** snapper only to prose-bearing nodes (`Para` / `Plain`); leave
//!    `Header`, `CodeBlock`, `Table`, etc. alone because the AST says they are
//!    not prose.
//! 3. **Write** the mutated AST through an in-process FFI writer when the
//!    loaded library exports one, otherwise `pandoc -f json --wrap=preserve`.
//!    Do not splice original source bytes. A missing CLI writer is an
//!    explicit PATH error (no silent spawn).
//!
//! That is the opposite of the native path (guess structure from source lines,
//! then splice). Here pandoc owns structure; snapper owns sentence line breaks
//! on the prose leaves.
//!
//! Backends that produce the same AST for [`ast::regions_from_pandoc`]:
//! - **CLI** ([`PandocBackend::Cli`]): `pandoc -t json` (full installed readers).
//! - **FFI** ([`PandocBackend::Ffi`]): `libsnapper_pandoc` (linked library readers).
//!
//! The shipped library is reader-only. Write stays in-process only when
//! `snapper_pandoc_write` is exported; otherwise help/error say the writer
//! still needs `pandoc` on PATH.
//!
//! [`ast::regions_from_pandoc`] writes each region as pandoc's Markdown.
//! Joining the regions and reading that Markdown with pandoc rebuilds the
//! document. The text does not carry:
//!
//! - The spelling of the original file. Org, LaTeX, reStructuredText and
//!   whatever Markdown the file used are all written as pandoc Markdown.
//! - A distinction between a space and a soft line break, or a heading
//!   identifier pandoc would have generated from the heading text.
//! - Table column widths, a cell that spans more than one row or column,
//!   and a table with several bodies, a row-head column or a footer. Those
//!   become one pipe table. A table identifier and its attributes are
//!   dropped, and so is a short caption when a long caption is present.
//!   A key named `class` is read back as a class. A key named `id` becomes
//!   the identifier, and a second `id` key is dropped.
//! - Whether a block was `Plain` or `Para`. A list item of one paragraph
//!   comes back as `Plain`. An empty paragraph is a space.
//! - Two adjacent lists of the same kind, or two adjacent code spans.
//!   Markdown would join them, so a raw HTML comment is placed between them.
//! - The number style and delimiter of an ordered list that had none. It
//!   comes back as decimal numbers with a period. An example list does not
//!   keep a start other than 1, and a lettered list does not keep a start
//!   past `z`.
//! - A space inside superscript or subscript. It is written with a
//!   backslash and read back as a no-break space.
//! - A paragraph that holds only an image. It is read back as a figure. A
//!   figure whose caption and alt text differ keeps the caption in both
//!   places. A figure with no image is a div.
//! - A leading ordinary space on a line of a line block. It is read back
//!   as a no-break space.
//! - A non-empty metadata string. It is read back as inline text. An empty
//!   one is `null`.
//! - A citation's note number, hash and fallback inlines. The prefix of an
//!   author-in-text citation is written in front of `@` and is not part of
//!   the citation. A suffix that does not open with a comma, a semicolon
//!   or a space gains one space.
//! - A newline inside inline code, inline math or raw inline HTML. It
//!   becomes a space. Empty inline math is the characters `$$`.
//! - A space in a link or image target. It comes back percent-encoded.
//! - The capitalisation of a code language, unless it is written as
//!   `{.LaTeX}`.
//! - An ordinary space after an abbreviation such as `e.g.` or `fig.`.
//!   The period is escaped so the space stays an ordinary space.

pub mod ast;
pub mod cache;
pub mod cli;
pub mod ffi;
pub mod reflow;
mod render;
mod shield;
pub mod write;

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;

use thiserror::Error;

use crate::parser::{FormatParser, Region};

pub use ast::{regions_from_pandoc, regions_from_pandoc_json};
pub use cli::pandoc_cli_available as pandoc_available;
pub use ffi::{ffi_available, ffi_write_available};
pub use reflow::reflow_pandoc;
pub use write::{WRITER_NEEDS_PATH, write_ast, write_via_cli};

/// How to obtain the pandoc AST.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PandocBackend {
    /// Prefer in-process FFI when `libsnapper_pandoc` loads; else CLI.
    /// Parse amortizes the RTS. Write stays in-process only when the
    /// library exports a writer; otherwise the CLI writer is explicit.
    #[default]
    Auto,
    /// In-process Haskell FFI (`libsnapper_pandoc`). Explicit error if unavailable.
    Ffi,
    /// Subprocess `pandoc -t json`. Explicit error if pandoc fails.
    Cli,
}

impl FromStr for PandocBackend {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "auto" | "default" => Ok(Self::Auto),
            "ffi" | "lib" | "inprocess" | "in-process" => Ok(Self::Ffi),
            "cli" | "subprocess" | "command" => Ok(Self::Cli),
            other => Err(format!(
                "unknown pandoc backend '{other}' (expected 'auto', 'ffi', or 'cli')"
            )),
        }
    }
}

impl PandocBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ffi => "ffi",
            Self::Cli => "cli",
        }
    }

    /// Resolve Auto → Ffi if the library loads, else Cli.
    pub fn resolve(self) -> Self {
        match self {
            Self::Auto => {
                if ffi_available() {
                    Self::Ffi
                } else {
                    Self::Cli
                }
            }
            other => other,
        }
    }
}

/// Errors from either pandoc backend when explicitly selected.
#[derive(Debug, Error)]
pub enum PandocError {
    #[error(transparent)]
    Ffi(#[from] ffi::FfiError),
    #[error(transparent)]
    Cli(#[from] cli::CliError),
    #[error("pandoc AST cache/classify: {0}")]
    Ast(String),
    /// Backstop: write-through deleted an RST `..` comment or a
    /// `snapper:off` / `snapper:on` that the shield failed to restore.
    #[error("pandoc path would drop {0}; pass --native to keep comments and snapper pragmas")]
    DropsComments(String),
    /// Backstop: write-through deleted an org file keyword the shield failed
    /// to restore.
    #[error("pandoc path would drop an org keyword ({0}); pass --native to keep it")]
    DropsOrgKeyword(String),
    /// Pandoc does not follow an include in its sandbox. It drops the command.
    #[error("pandoc path would drop an include command ({0}); pass --native to keep it")]
    DropsInclude(String),
}

/// Whether a pandoc write can finish without erroring.
///
/// True when an in-process FFI writer is loaded or `pandoc` is on PATH.
/// Reader-only FFI without PATH is not enough (write would fail).
/// The CLI default does not use this; `--use-pandoc` or `use_pandoc` does.
pub fn pandoc_default_available() -> bool {
    ffi_write_available() || pandoc_available()
}

/// Parse input with the selected backend and classify via the pandoc AST.
///
/// Uses a content-addressed AST JSON cache (memory + disk) so repeated formats
/// of the same source skip pandoc entirely after the first successful parse.
pub fn parse_with_backend(
    input: &str,
    format: &str,
    backend: PandocBackend,
) -> Result<Vec<Region>, PandocError> {
    cli::ensure_builtin_pandoc_format(format)?;
    if let Some(json) = cache::get_json_from(backend, format, input) {
        return regions_from_pandoc_json(json.as_ref()).map_err(PandocError::Ast);
    }
    let (regions, json_opt) = match backend.resolve() {
        PandocBackend::Auto => unreachable!("resolve collapses Auto"),
        PandocBackend::Ffi => {
            let (regs, json) = ffi::parse_via_ffi_with_json(input, format)?;
            (regs, Some(json))
        }
        PandocBackend::Cli => {
            let (regs, json) = cli::parse_via_cli_with_json(input, format)?;
            (regs, Some(json))
        }
    };
    if let Some(json) = json_opt {
        cache::put_json_from(backend, format, input, &json);
    }
    Ok(regions)
}

/// Obtain pandoc JSON for `(format, input)` (cache, then FFI or CLI).
pub fn json_with_backend(
    input: &str,
    format: &str,
    backend: PandocBackend,
) -> Result<String, PandocError> {
    cli::ensure_builtin_pandoc_format(format)?;
    if let Some(json) = cache::get_json_from(backend, format, input) {
        return Ok(json.as_ref().to_string());
    }
    let json = match backend.resolve() {
        PandocBackend::Auto => unreachable!("resolve collapses Auto"),
        PandocBackend::Ffi => {
            let (_regs, json) = ffi::parse_via_ffi_with_json(input, format)?;
            json
        }
        PandocBackend::Cli => {
            let (_regs, json) = cli::parse_via_cli_with_json(input, format)?;
            json
        }
    };
    cache::put_json_from(backend, format, input, &json);
    Ok(json)
}

/// Why write-through would delete comments or pragmas. `None` if the
/// source has none of those constructs. Does not invoke pandoc.
pub fn dropped_comment_kind(input: &str, format: &str) -> Option<&'static str> {
    if input
        .lines()
        .any(|line| crate::parser::check_pragma(line).is_some())
    {
        return Some("snapper:off/on");
    }
    if shield::is_rst_pandoc_format(format)
        && crate::parser::rst::source_has_dropped_rst_comments(input)
    {
        return Some("RST comment");
    }
    None
}

/// Writer-side backstop: a detector miss must still not exit 0 after a drop.
///
/// Every pragma and every comment line needs a line of its own in the output.
/// The same words somewhere in the prose do not make up for a lost one.
fn refuse_if_comments_missing(input: &str, format: &str, output: &str) -> Result<(), PandocError> {
    let count = |text: &str, on: bool| {
        text.lines()
            .filter(|line| crate::parser::check_pragma(line) == Some(on))
            .count()
    };
    if [false, true]
        .iter()
        .any(|on| count(output, *on) < count(input, *on))
    {
        return Err(PandocError::DropsComments("snapper:off/on".into()));
    }
    for token in ["snapper:off", "snapper:on"] {
        if input.contains(token) && !output.contains(token) {
            return Err(PandocError::DropsComments("snapper:off/on".into()));
        }
    }
    if shield::is_rst_pandoc_format(format) {
        let mut kept: HashMap<&str, usize> = HashMap::new();
        for line in output.lines() {
            *kept.entry(line.trim()).or_default() += 1;
        }
        let mut take = |line: &str| match kept.get_mut(line) {
            _ if line.is_empty() => true,
            Some(left) if *left > 0 => {
                *left -= 1;
                true
            }
            _ => false,
        };
        let lines: Vec<&str> = input.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let trimmed = lines[i].trim_start();
            if !crate::parser::rst::is_rst_dropped_comment_opener(trimmed) {
                i += 1;
                continue;
            }
            if !take(trimmed.trim()) {
                return Err(PandocError::DropsComments("RST comment".into()));
            }
            let leading = lines[i].len() - trimmed.len();
            let comment_indent = leading + 1;
            i += 1;
            while i < lines.len() {
                let body = lines[i];
                let lead = body.len() - body.trim_start().len();
                if body.trim().is_empty() || lead >= comment_indent {
                    if !take(body.trim()) {
                        return Err(PandocError::DropsComments("RST comment".into()));
                    }
                    i += 1;
                    continue;
                }
                break;
            }
        }
    }
    Ok(())
}

/// An include that shares its line with text is not shielded, and in-process
/// pandoc has no warning for it. Losing one is an error.
fn refuse_if_includes_missing(input: &str, format: &str, output: &str) -> Result<(), PandocError> {
    let mut kept = shield::includes(output, format);
    for include in shield::includes(input, format) {
        match kept.iter().position(|other| other == &include) {
            Some(at) => {
                kept.swap_remove(at);
            }
            None => {
                return Err(PandocError::DropsInclude(
                    shield::include_kind(&include).to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// Parse → reflow Para/Plain → write through pandoc's writer.
///
/// Not a splice of the original bytes. If the FFI library has no writer,
/// this still needs `pandoc` on PATH and says so (`WRITER_NEEDS_PATH`).
///
/// RST `..` comments and `snapper:off` / `snapper:on` are shielded
/// across the reader so the written output still contains that text.
/// A restore miss is still `DropsComments` (fail-closed backstop).
pub fn format_via_pandoc(
    input: &str,
    format: &str,
    backend: PandocBackend,
    splitter: &dyn crate::sentence::SentenceSplitter,
    reflow_config: &crate::reflow::ReflowConfig,
) -> Result<String, PandocError> {
    let shield = shield::Shield::apply(input, format);
    let json = json_with_backend(&shield.source, format, backend)?;
    let mut doc: pandoc_ast::Pandoc =
        serde_json::from_str(&json).map_err(|e| PandocError::Ast(e.to_string()))?;
    if shield::is_org_pandoc_format(format) {
        drop_generated_org_ids(&mut doc.blocks, &authored_org_ids(input));
    }
    reflow_pandoc(&mut doc, splitter, reflow_config);
    let out_json =
        serde_json::to_string(&doc).map_err(|e| PandocError::Ast(format!("serialize AST: {e}")))?;
    let written = write_ast(&out_json, format).map_err(PandocError::from)?;
    let written = shield.restore(&written);
    refuse_if_comments_missing(input, format, &written)?;
    refuse_if_includes_missing(input, format, &written)?;
    if shield::is_org_pandoc_format(format)
        && let Some(keyword) = shield::missing_org_keyword(input, &written)
    {
        return Err(PandocError::DropsOrgKeyword(keyword.to_string()));
    }
    Ok(written)
}

/// The `CUSTOM_ID` of every headline in the org source, in order.
fn authored_org_ids(input: &str) -> Vec<Option<String>> {
    let mut ids: Vec<Option<String>> = Vec::new();
    for line in input.lines() {
        let stars = line.bytes().take_while(|byte| *byte == b'*').count();
        if stars > 0 && line[stars..].starts_with([' ', '\t']) {
            ids.push(None);
        } else if let Some(id) = line.trim().strip_prefix(":CUSTOM_ID:")
            && let Some(last) = ids.last_mut()
            && !id.trim().is_empty()
        {
            *last = Some(id.trim().to_string());
        }
    }
    ids
}

/// The org reader gives every heading an identifier, and the org writer
/// prints each one as a `:PROPERTIES:` drawer. Keep only the identifiers the
/// source set itself, so a reflow never adds drawers the author did not write.
fn drop_generated_org_ids(blocks: &mut [pandoc_ast::Block], authored: &[Option<String>]) {
    let mut headings = Vec::new();
    collect_heading_ids(blocks, &mut headings);
    if headings.len() == authored.len() {
        for (id, authored) in headings.into_iter().zip(authored) {
            if Some(&*id) != authored.as_ref() {
                id.clear();
            }
        }
        return;
    }
    // The reader leaves some headlines out (`COMMENT`, `:noexport:`), so they
    // do not line up. Each written id then stays on one heading.
    let mut left: Vec<&String> = authored.iter().flatten().collect();
    for id in headings {
        match left.iter().position(|other| **other == *id) {
            Some(at) => {
                left.swap_remove(at);
            }
            None => id.clear(),
        }
    }
}

fn collect_heading_ids<'a>(blocks: &'a mut [pandoc_ast::Block], out: &mut Vec<&'a mut String>) {
    use pandoc_ast::Block;
    for block in blocks {
        match block {
            Block::Header(_, attr, _) => out.push(&mut attr.0),
            Block::BlockQuote(inner) | Block::Div(_, inner) | Block::Figure(_, _, inner) => {
                collect_heading_ids(inner, out);
            }
            Block::BulletList(items) | Block::OrderedList(_, items) => {
                for item in items {
                    collect_heading_ids(item, out);
                }
            }
            Block::DefinitionList(entries) => {
                for (_, definitions) in entries {
                    for definition in definitions {
                        collect_heading_ids(definition, out);
                    }
                }
            }
            Block::Table(_, _, _, head, bodies, foot) => {
                let rows = head
                    .1
                    .iter_mut()
                    .chain(
                        bodies
                            .iter_mut()
                            .flat_map(|body| body.2.iter_mut().chain(body.3.iter_mut())),
                    )
                    .chain(foot.1.iter_mut());
                for row in rows {
                    for cell in &mut row.1 {
                        collect_heading_ids(&mut cell.4, out);
                    }
                }
            }
            Block::Plain(_)
            | Block::Para(_)
            | Block::LineBlock(_)
            | Block::CodeBlock(..)
            | Block::RawBlock(..)
            | Block::HorizontalRule
            | Block::Null => {}
        }
    }
}

/// Parser that uses pandoc for universal format support.
pub struct PandocParser {
    /// Pandoc input format (e.g. "latex", "markdown", "org", "rst", "typst")
    input_format: String,
    backend: PandocBackend,
}

impl PandocParser {
    pub fn new(format: &str) -> Self {
        Self {
            input_format: format.to_string(),
            backend: PandocBackend::default(),
        }
    }

    pub fn with_backend(format: &str, backend: PandocBackend) -> Self {
        Self {
            input_format: format.to_string(),
            backend,
        }
    }

    pub fn backend(&self) -> PandocBackend {
        self.backend
    }

    /// Fallible parse used by the library entry path (preferred).
    pub fn try_parse(&self, input: &str) -> Result<Vec<Region>, PandocError> {
        parse_with_backend(input, &self.input_format, self.backend)
    }

    /// Detect pandoc input format from file extension.
    pub fn format_for_path(path: &Path) -> Option<String> {
        match path.extension().and_then(|e| e.to_str()) {
            Some("org") => Some("org".to_string()),
            Some("tex" | "latex" | "ltx") => Some("latex".to_string()),
            Some("md" | "markdown" | "mkd" | "mdx") => Some("markdown".to_string()),
            Some("rst" | "rest") => Some("rst".to_string()),
            Some("typ") => Some("typst".to_string()),
            Some("adoc" | "asciidoc") => Some("asciidoc".to_string()),
            Some("html" | "htm") => Some("html".to_string()),
            Some("docx") => Some("docx".to_string()),
            Some("txt") => Some("markdown".to_string()),
            _ => None,
        }
    }
}

impl FormatParser for PandocParser {
    /// Prefer [`PandocParser::try_parse`] / `format_text`: they return the
    /// error. This signature has no place for one, so a failed parse is
    /// reported on stderr and the whole input comes back as one structure
    /// region. No region at all would read as an empty document, and prose
    /// would be reflowed without anyone having parsed it.
    ///
    /// Pandoc rebuilds regions from an AST, so origins are unset and reflow
    /// falls back to concatenating region strings.
    fn parse_full(&self, input: &str) -> Vec<crate::parser::SpannedRegion> {
        let regions = self.try_parse(input).unwrap_or_else(|err| {
            eprintln!("snapper: {err}; the text is kept as it is");
            vec![Region::Structure(input.to_string())]
        });
        regions
            .into_iter()
            .map(crate::parser::SpannedRegion::unspanned)
            .collect()
    }
}

#[cfg(test)]
thread_local! {
    static PANDOC_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// An external pandoc parse, not a cache hit.
pub(crate) fn note_pandoc_call() {
    #[cfg(test)]
    PANDOC_CALLS.with(|cell| cell.set(cell.get().saturating_add(1)));
}

#[cfg(test)]
pub(crate) fn take_pandoc_calls() -> u64 {
    PANDOC_CALLS.with(|cell| cell.replace(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Region;

    #[test]
    fn backend_from_str() {
        assert_eq!(
            "auto".parse::<PandocBackend>().unwrap(),
            PandocBackend::Auto
        );
        assert_eq!("ffi".parse::<PandocBackend>().unwrap(), PandocBackend::Ffi);
        assert_eq!("cli".parse::<PandocBackend>().unwrap(), PandocBackend::Cli);
        assert_eq!(PandocBackend::default(), PandocBackend::Auto);
        assert!("bogus".parse::<PandocBackend>().is_err());
    }

    #[test]
    fn backend_auto_resolves_to_ffi_or_cli() {
        let r = PandocBackend::Auto.resolve();
        assert!(matches!(r, PandocBackend::Ffi | PandocBackend::Cli));
        if ffi_available() {
            assert_eq!(r, PandocBackend::Ffi);
        } else {
            assert_eq!(r, PandocBackend::Cli);
        }
    }

    #[test]
    fn pandoc_format_detection() {
        assert_eq!(
            PandocParser::format_for_path(Path::new("paper.typ")),
            Some("typst".to_string())
        );
        assert_eq!(
            PandocParser::format_for_path(Path::new("doc.adoc")),
            Some("asciidoc".to_string())
        );
        assert_eq!(PandocParser::format_for_path(Path::new("file.xyz")), None);
    }

    #[test]
    fn try_parse_ffi_without_lib_is_err_not_all_prose() {
        // When the library is missing, FFI mode must error.
        if ffi_available() {
            // Environment has the lib; still verify parse returns regions of mixed kinds
            // if we can (optional live check).
            return;
        }
        let parser = PandocParser::with_backend("markdown", PandocBackend::Ffi);
        let err = parser.try_parse("Hello world.\n\n# Title\n").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("unavailable") || msg.contains("FFI") || msg.contains("library"),
            "expected explicit FFI unavailability, got: {msg}"
        );
    }

    #[test]
    fn a_failed_parse_is_not_an_empty_document() {
        let input = "Hello world. Second.\n";
        let parser = PandocParser::with_backend("no-such-format", PandocBackend::Cli);
        assert!(parser.try_parse(input).is_err());
        assert_eq!(
            parser.parse(input),
            vec![Region::Structure(input.to_string())]
        );
    }

    #[test]
    fn dropped_comment_kind_rst_bare_dotdot() {
        assert_eq!(
            dropped_comment_kind("..\n   Secret.\n", "rst"),
            Some("RST comment")
        );
        assert_eq!(
            dropped_comment_kind(".. This is a comment.\n", "rst"),
            Some("RST comment")
        );
        assert_eq!(dropped_comment_kind("Hello world.\n", "rst"), None);
        assert_eq!(dropped_comment_kind(".. note::\n   Body.\n", "rst"), None);
        assert_eq!(dropped_comment_kind(".. _label:\n", "rst"), None);
    }

    #[test]
    fn dropped_comment_kind_pragmas_any_format() {
        assert_eq!(
            dropped_comment_kind("Hello.\n<!-- snapper:off -->\nKeep.\n", "markdown"),
            Some("snapper:off/on")
        );
        assert_eq!(
            dropped_comment_kind("Hello.\nsnapper:off\nKeep.\n", "rst"),
            Some("snapper:off/on")
        );
        assert_eq!(
            dropped_comment_kind("# snapper:off\nKeep.\n", "org"),
            Some("snapper:off/on")
        );
        assert_eq!(dropped_comment_kind("Hello world.\n", "markdown"), None);
    }

    #[test]
    fn format_via_pandoc_rst_comment_is_preserved() {
        if !pandoc_available() && !ffi_write_available() {
            return;
        }
        let input = "..\n   First sentence.\n   Second sentence.\n";
        let out = format_via_pandoc(
            input,
            "rst",
            PandocBackend::Cli,
            &crate::sentence::unicode::UnicodeSentenceSplitter::new(),
            &crate::reflow::ReflowConfig::default(),
        )
        .expect("pandoc path must keep RST comments");
        assert!(
            out.contains("First sentence.") && out.contains("Second sentence."),
            "RST comment body must survive:\n{out}"
        );
    }

    #[test]
    fn default_use_pandoc_is_false() {
        assert!(
            !crate::FormatConfig::default().use_pandoc,
            "library/wasm/LSP stay native; CLI default is snapper-32ps"
        );
    }

    fn assert_no_use_pandoc_knob(label: &str, src: &str) {
        let lower = src.to_ascii_lowercase();
        assert!(
            !lower.contains("set_use_pandoc"),
            "{label} must not expose set_use_pandoc"
        );
        assert!(
            !lower.contains("usepandoc"),
            "{label} must not expose usePandoc"
        );
        assert!(
            !src.contains("use_pandoc"),
            "{label} must not set or forward use_pandoc"
        );
        assert!(
            !src.contains("--use-pandoc"),
            "{label} must not pass --use-pandoc"
        );
    }

    fn repo_src(rel: &str) -> Option<String> {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).ok()
    }

    #[test]
    fn wasm_and_editor_config_cannot_set_use_pandoc() {
        let wasm = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/wasm.rs"));
        assert!(
            wasm.contains("use_pandoc: false"),
            "wasm must hardcode use_pandoc false (snapper-ekc0)"
        );
        assert_eq!(
            wasm.matches("use_pandoc").count(),
            1,
            "wasm must have exactly one use_pandoc (hardcoded false, no setter)"
        );
        assert!(
            !wasm.contains("set_use_pandoc"),
            "WasmConfig must not grow a use_pandoc setter"
        );

        let lsp = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lsp.rs"));
        assert!(
            lsp.contains("use_pandoc: false"),
            "VS Code LSP must force native parsers"
        );
        assert!(!lsp.contains("use_pandoc: true"));
        assert!(!lsp.contains("set_use_pandoc"));
        assert!(!lsp.contains("--use-pandoc"));

        // Editor / JS wrappers live in the git tree, not the crates.io tarball.
        let extras = [
            "packages/snapper-wasm/src/types.ts",
            "packages/snapper-wasm/src/index.ts",
            "editors/obsidian/src/formatter.ts",
            "editors/obsidian/src/settings.ts",
            "editors/word/src/shared/formatter.ts",
            "editors/vscode/src/extension.ts",
        ];
        let mut seen = 0;
        for rel in extras {
            if let Some(src) = repo_src(rel) {
                seen += 1;
                assert_no_use_pandoc_knob(rel, &src);
            }
        }
        if repo_src("editors/vscode/src/extension.ts").is_some() {
            assert_eq!(
                seen,
                extras.len(),
                "all editor sources readable in checkout"
            );
        }
    }

    #[test]
    fn cargo_dist_default_features_stay_ghc_free() {
        let cargo = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let default_line = cargo
            .lines()
            .find(|l| l.starts_with("default ="))
            .expect("default features line");
        assert!(
            !default_line.contains("pandoc-colink"),
            "cargo-dist default builds must stay GHC-free: {default_line}"
        );
        let dist = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/dist-workspace.toml"));
        assert!(
            !dist.contains("pandoc-colink"),
            "dist-workspace.toml must not enable pandoc-colink"
        );
    }

    #[test]
    fn format_via_pandoc_pragma_is_preserved() {
        if !pandoc_available() && !ffi_write_available() {
            return;
        }
        let input = "Hello world. Second.\n<!-- snapper:off -->\nKeep this.\n<!-- snapper:on -->\n";
        let out = format_via_pandoc(
            input,
            "markdown",
            PandocBackend::Cli,
            &crate::sentence::unicode::UnicodeSentenceSplitter::new(),
            &crate::reflow::ReflowConfig::default(),
        )
        .expect("pandoc path must keep snapper:off/on");
        assert!(
            out.contains("<!-- snapper:off -->") && out.contains("<!-- snapper:on -->"),
            "pragma markers must survive:\n{out}"
        );
        assert!(
            out.contains("Keep this."),
            "off-region body must survive:\n{out}"
        );
    }

    #[test]
    fn format_via_pandoc_org_pragma_is_preserved() {
        if !pandoc_available() && !ffi_write_available() {
            return;
        }
        let input = "Hello world. Second.\n# snapper:off\nKeep this. Exactly here.\n# snapper:on\nAfter. Two.\n";
        let out = format_via_pandoc(
            input,
            "org",
            PandocBackend::Cli,
            &crate::sentence::unicode::UnicodeSentenceSplitter::new(),
            &crate::reflow::ReflowConfig::default(),
        )
        .expect("pandoc path must keep org snapper:off/on");
        assert!(
            out.contains("snapper:off") && out.contains("snapper:on"),
            "org pragmas must survive:\n{out}"
        );
        assert!(
            out.contains("Keep this. Exactly here."),
            "org off-region body must survive:\n{out}"
        );
    }

    #[test]
    fn format_via_pandoc_org_keeps_keywords_and_adds_no_drawers() {
        if !pandoc_default_available() {
            return;
        }
        let src = "#+TITLE: t\n#+DATE: 2026\n#+DESCRIPTION: d\n#+FILETAGS: :x:\n\n* A\n:PROPERTIES:\n:CUSTOM_ID: keep-me\n:END:\n\nOne. Two.\n\n* B\n\nThree. Four.\n";
        let splitter = crate::sentence::unicode::UnicodeSentenceSplitter::new();
        let out = format_via_pandoc(
            src,
            "org",
            PandocBackend::Auto,
            &splitter,
            &crate::reflow::ReflowConfig::default(),
        )
        .unwrap();
        assert!(
            out.starts_with("#+TITLE: t\n#+DATE: 2026\n#+DESCRIPTION: d\n#+FILETAGS: :x:\n"),
            "{out}"
        );
        assert!(out.contains(":CUSTOM_ID: keep-me"), "{out}");
        assert_eq!(out.matches(":CUSTOM_ID:").count(), 1, "{out}");
        assert!(out.contains("Three.\nFour."), "{out}");
    }

    #[test]
    fn a_dropped_include_is_an_error() {
        let input = "See \\input{a} and \\input{b}.\n";
        assert!(refuse_if_includes_missing(input, "latex", input).is_ok());
        let err = refuse_if_includes_missing(input, "latex", "See \\input{a} and .\n");
        assert!(
            matches!(&err, Err(PandocError::DropsInclude(name)) if name == "\\input"),
            "{err:?}"
        );
    }

    /// `\include{secret.tex}` and `\include{other.tex}` are different commands.
    #[test]
    fn a_changed_include_path_is_an_error() {
        let input = "\\include{secret.tex}\n";
        let err = refuse_if_includes_missing(input, "latex", "\\include{other.tex}\n").unwrap_err();
        let PandocError::DropsInclude(name) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(name, "\\include");
    }

    /// `.. include::` in the middle of a line is an include. Losing it is an error.
    #[test]
    fn a_mid_line_rst_include_is_an_error_when_it_is_gone() {
        let input = "See .. include:: chap.rst and more.\n";
        assert!(refuse_if_includes_missing(input, "rst", input).is_ok());
        let err = refuse_if_includes_missing(input, "rst", "See  and more.\n").unwrap_err();
        let PandocError::DropsInclude(name) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(name, ".. include::");
    }

    /// A lost org file keyword is an error. The same words in the prose are
    /// not that keyword.
    #[test]
    fn a_lost_org_keyword_is_an_error() {
        let input = "#+TITLE: My Document\n\nHello world.\n";
        assert!(shield::missing_org_keyword(input, input).is_none());
        assert_eq!(
            shield::missing_org_keyword(input, "Hello world.\n#+TITLE: My Document is a phrase.\n"),
            Some("#+TITLE: My Document")
        );
        assert_eq!(
            shield::missing_org_keyword(input, "Hello world.\n"),
            Some("#+TITLE: My Document")
        );
    }

    #[test]
    fn a_heading_does_not_take_the_id_another_one_was_given() {
        if !pandoc_default_available() {
            return;
        }
        let src =
            "* Setup\n\nOne. Two.\n\n* Other\n:PROPERTIES:\n:CUSTOM_ID: setup\n:END:\n\nText.\n";
        let out = format_via_pandoc(
            src,
            "org",
            PandocBackend::Auto,
            &crate::sentence::unicode::UnicodeSentenceSplitter::new(),
            &crate::reflow::ReflowConfig::default(),
        )
        .unwrap();
        assert_eq!(out.matches(":CUSTOM_ID:").count(), 1, "{out}");
        let first = out.split("* Other").next().unwrap_or_default();
        assert!(
            first.contains("One.\nTwo.") && !first.contains(":CUSTOM_ID:"),
            "{out}"
        );
    }

    #[test]
    fn words_in_the_prose_do_not_stand_in_for_a_lost_comment() {
        let off = "<!-- snapper:off -->";
        let input = format!("Use snapper:off here.\n\n{off}\nKeep.\n\n{off}\nKeep.\n");
        for output in [
            "Use snapper:off here.\n\nKeep.\n\nKeep.\n".to_string(),
            format!("Use snapper:off here.\n\n{off}\nKeep.\n\nKeep.\n"),
        ] {
            assert!(
                refuse_if_comments_missing(&input, "gfm", &output).is_err(),
                "{output:?}"
            );
        }
        assert!(refuse_if_comments_missing(&input, "gfm", &input).is_ok());

        let input = "The note is long.\n\n.. note\n   is\n";
        assert!(refuse_if_comments_missing(input, "rst", "The note is long.\n").is_err());
        assert!(refuse_if_comments_missing(input, "rst", input).is_ok());
    }

    #[test]
    fn refuse_if_comments_missing_catches_restore_miss() {
        let err = refuse_if_comments_missing(
            "Hello.\n<!-- snapper:off -->\nKeep.\n",
            "markdown",
            "Hello.\nKeep.\n",
        )
        .unwrap_err();
        match err {
            PandocError::DropsComments(kind) => assert!(kind.contains("snapper")),
            other => panic!("expected DropsComments, got {other}"),
        }
        let err = refuse_if_comments_missing(
            "..\n   This comment must not vanish.\n",
            "rst",
            "Hello world.\n",
        )
        .unwrap_err();
        match err {
            PandocError::DropsComments(kind) => assert!(kind.contains("RST")),
            other => panic!("expected DropsComments, got {other}"),
        }
    }

    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
    }

    /// One paragraph of `n` inlines. Doubling the blocks would copy the
    /// paragraph, and a walk of each paragraph's tail would still look
    /// linear in the file.
    fn paragraph_inlines(n: usize) -> String {
        let mut inlines = Vec::with_capacity(n * 2);
        for _ in 0..n {
            inlines.push(serde_json::json!({"t": "Str", "c": "word"}));
            inlines.push(serde_json::json!({"t": "Space"}));
        }
        serde_json::json!({
            "pandoc-api-version": [1, 23, 1],
            "meta": {},
            "blocks": [{"t": "Para", "c": inlines}]
        })
        .to_string()
    }

    fn walk_only(json: &str) -> u64 {
        super::render::take_walk_bytes();
        let _ = regions_from_pandoc_json(json).expect("walk json");
        super::render::take_walk_bytes()
    }

    /// The walker used to be bounded by five milliseconds. Twice the
    /// inlines of one paragraph may cost up to three times the bytes.
    /// Walking the tail again for every inline is four times the work.
    #[test]
    fn walker_cost_negligible_vs_full_pipeline() {
        let json = fixture("pandoc_ast/math_code_md.json");
        let regions = regions_from_pandoc_json(&json).expect("walk fixture");
        assert!(
            regions
                .iter()
                .any(|region| matches!(region, Region::Code { .. })),
            "the fixture keeps its code block"
        );
        let small = walk_only(&paragraph_inlines(80));
        let large = walk_only(&paragraph_inlines(160));
        assert!(small > 0, "the walker looked at nothing");
        assert!(
            large < small.saturating_mul(3),
            "small {small} large {large}"
        );
        let walked = walk_only(&json);
        assert!(
            walked > 0 && walked < json.len() as u64 * 8,
            "one walk looked at {walked} bytes of a {} byte document",
            json.len()
        );
    }

    /// A cached parse does not call pandoc again. The clock used to require
    /// the second parse to finish within five milliseconds. The nonce only
    /// keeps this input off another test's cache key.
    #[test]
    fn ast_cache_makes_second_parse_fast() {
        use std::sync::Mutex;
        static GATE: Mutex<()> = Mutex::new(());
        let _gate = GATE.lock().unwrap_or_else(|poison| poison.into_inner());
        let nonce = format!(
            "cache-test-{}-{}\n\nSecond sentence here.\n",
            std::process::id(),
            std::time::Instant::now().elapsed().as_nanos()
        );
        let dir = tempfile::tempdir().expect("tempdir");
        unsafe {
            std::env::set_var("SNAPPER_PANDOC_CACHE_DIR", dir.path());
            std::env::set_var("SNAPPER_PANDOC_CACHE", "1");
        }
        cache::clear_memory();
        let backend = if ffi_available() {
            PandocBackend::Ffi
        } else if pandoc_available() {
            PandocBackend::Cli
        } else {
            eprintln!("skip cache speed: no backend");
            unsafe {
                std::env::remove_var("SNAPPER_PANDOC_CACHE_DIR");
                std::env::remove_var("SNAPPER_PANDOC_CACHE");
            }
            return;
        };
        assert!(
            cache::get_json("markdown", &nonce).is_none(),
            "unique input must miss cache first"
        );
        take_pandoc_calls();
        let first = parse_with_backend(&nonce, "markdown", backend).expect("first");
        let calls = take_pandoc_calls();
        assert!(calls >= 1, "the first parse must reach pandoc");
        assert!(
            cache::get_json("markdown", &nonce).is_some(),
            "after first parse, memory/disk cache must hold JSON"
        );
        let second = parse_with_backend(&nonce, "markdown", backend).expect("second");
        assert_eq!(take_pandoc_calls(), 0, "a cache hit must not call pandoc");
        assert_eq!(first, second);
        let small = walk_only(&paragraph_inlines(80));
        let large = walk_only(&paragraph_inlines(160));
        assert!(small > 0, "the cached document looked at nothing");
        assert!(
            large < small.saturating_mul(3),
            "small {small} large {large}"
        );
        cache::clear_memory();
        unsafe {
            std::env::remove_var("SNAPPER_PANDOC_CACHE_DIR");
            std::env::remove_var("SNAPPER_PANDOC_CACHE");
        }
    }

    /// Native and pandoc formatting, counted in bytes instead of the clock.
    /// Twice the input may cost up to three times the bytes.
    #[test]
    fn speed_library_native_vs_pandoc_report() {
        use std::sync::Mutex;
        static GATE: Mutex<()> = Mutex::new(());
        let _gate = GATE.lock().unwrap_or_else(|poison| poison.into_inner());
        unsafe {
            std::env::set_var("SNAPPER_PANDOC_CACHE", "0");
        }
        cache::clear_memory();

        // One paragraph, so a search that rereads it for every sentence is
        // four times the work when the paragraph doubles. Two copies of a
        // short file would hide that search.
        let prose = "foo bar. ";
        let native = |input: &str, format| {
            let cfg = crate::FormatConfig {
                format,
                use_pandoc: false,
                ..Default::default()
            }
            .without_safety_backstops();
            crate::sentence::unicode::take_split_bytes();
            let _ = crate::format_text(input, &cfg).expect("native");
            crate::sentence::unicode::take_split_bytes()
        };
        let md_small = native(&prose.repeat(2_000), crate::format::Format::Markdown);
        let md_large = native(&prose.repeat(4_000), crate::format::Format::Markdown);
        let org_small = native(&prose.repeat(2_000), crate::format::Format::Org);
        let org_large = native(&prose.repeat(4_000), crate::format::Format::Org);
        assert!(
            md_small > 0 && org_small > 0,
            "a native pass looked at nothing"
        );
        assert!(
            md_large < md_small.saturating_mul(3),
            "markdown small {md_small} large {md_large}"
        );
        assert!(
            org_large < org_small.saturating_mul(3),
            "org small {org_small} large {org_large}"
        );
        eprintln!(
            "md_native_bytes={md_small} md_native_twice={md_large} org_native_bytes={org_small} org_native_twice={org_large}"
        );

        if pandoc_available() {
            let tex = fixture("pandoc_ast/math_code.tex");
            let out = crate::format_text(
                &tex,
                &crate::FormatConfig {
                    format: crate::format::Format::Latex,
                    use_pandoc: true,
                    pandoc_backend: PandocBackend::Cli,
                    pandoc_format: Some("latex".into()),
                    ..Default::default()
                },
            )
            .expect("latex write");
            assert!(
                out.contains("Hello world.") && out.contains("Second sentence"),
                "latex write:\n{out}"
            );
        }

        unsafe {
            std::env::remove_var("SNAPPER_PANDOC_CACHE");
            std::env::remove_var("SNAPPER_PANDOC_CACHE_DIR");
        }
        cache::clear_memory();
    }
}
