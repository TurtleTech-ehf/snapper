//! MCP (Model Context Protocol) server for snapper.
//!
//! Exposes formatting tools to MCP clients via the standard MCP protocol
//! on stdin/stdout.

use std::path::Path;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Json, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};

use crate::FormatConfig;
use crate::check::{DiagnosticKind, collect_diagnostics, resolve_long_threshold, would_reformat};
use crate::format::Format;

// -- Tool parameter types --

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
pub struct LineRange {
    /// 1-indexed inclusive start line.
    pub start: usize,
    /// 1-indexed inclusive end line.
    pub end: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FormatTextParams {
    /// Text to format with semantic line breaks.
    pub text: String,
    /// Document format: "org", "latex", "markdown", "rst", "typst", "asciidoc", or "plaintext".
    #[serde(default = "default_format")]
    pub format: String,
    /// Maximum line width (0 = unlimited).
    #[serde(default)]
    pub max_width: usize,
    /// Extra abbreviations that should not trigger sentence breaks.
    #[serde(default)]
    pub extra_abbreviations: Vec<String>,
    /// Prefer soft breaks after independent-clause punctuation
    /// (same as CLI `--clause-breaks`).
    /// `max_width` 0 always breaks at whitespace after the punctuation;
    /// `max_width` greater than 0 is wrap-prefer.
    #[serde(default)]
    pub clause_breaks: bool,
    /// Open a sentence at a lowercase word after a terminator
    /// (same as CLI `--lowercase-starts`).
    #[serde(default)]
    pub lowercase_starts: bool,
    /// Optional 1-indexed inclusive line range. Same meaning as CLI `--range`.
    #[serde(default)]
    pub range: Option<LineRange>,
    /// File path. When set, `.snapperrc.toml` ignore rules skip the file
    /// the same way the CLI does, and the text is returned unchanged.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DetectFormatParams {
    /// Text to analyze for format detection.
    pub text: String,
    /// File path or name. A recognized extension wins over `text`.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CheckFormattingParams {
    /// Text to check for semantic line break violations.
    pub text: String,
    /// Document format: "org", "latex", "markdown", "rst", "typst", "asciidoc", or "plaintext".
    #[serde(default = "default_format")]
    pub format: String,
    /// Maximum line width (0 = unlimited). Used as the `long` threshold when set.
    #[serde(default)]
    pub max_width: usize,
    /// Prefer soft breaks after independent-clause punctuation
    /// (same as CLI `--clause-breaks`; default false).
    /// `max_width` 0 always breaks at whitespace after the punctuation;
    /// `max_width` greater than 0 is wrap-prefer.
    #[serde(default)]
    pub clause_breaks: bool,
    /// Open a sentence at a lowercase word after a terminator
    /// (same as CLI `--lowercase-starts`; default false).
    #[serde(default)]
    pub lowercase_starts: bool,
    /// File path. An ignored path passes the check without diagnostics.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SplitSentencesParams {
    /// Text to split into individual sentences.
    pub text: String,
}

fn default_format() -> String {
    "plaintext".to_string()
}

fn parse_format(s: &str) -> Result<Format, rmcp::ErrorData> {
    Format::from_config_key(s).ok_or_else(|| {
        rmcp::ErrorData::invalid_params(
            format!(
                "unknown format {s:?} (expected org, latex, markdown, rst, typst, asciidoc, or plaintext)"
            ),
            None,
        )
    })
}

/// Load `.snapperrc.toml` from `path`'s directory and apply the CLI skip.
///
/// A missing file is not an error. A file that does not parse is: swallowing
/// it would format the buffer with the defaults and hide the typo.
fn path_is_ignored(path: Option<&str>) -> Result<bool, rmcp::ErrorData> {
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        return Ok(false);
    };
    let path = Path::new(path);
    let start = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    match crate::config::ProjectConfig::find_and_load(start) {
        Ok(config) => Ok(config.file_skipped(path)),
        Err(err) => Err(rmcp::ErrorData::invalid_params(
            format!("failed to load .snapperrc.toml: {err:#}"),
            None,
        )),
    }
}

fn make_config(
    format: Format,
    max_width: usize,
    extra_abbreviations: Vec<String>,
    clause_breaks: bool,
    lowercase_starts: bool,
) -> FormatConfig {
    FormatConfig {
        format,
        max_width,
        extra_abbreviations,
        clause_breaks,
        lowercase_starts,
        ..Default::default()
    }
}

// -- Response types --

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct FormatTextResult {
    pub formatted: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DetectFormatResult {
    pub format: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct LineDiagnosticDto {
    /// 1-indexed source line.
    pub line: usize,
    /// `fused`, `wrap`, or `long`.
    pub kind: String,
    /// Source line excerpt.
    pub excerpt: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CheckFormattingResult {
    /// Line numbers (1-indexed) containing multiple sentences (fused).
    pub violations: Vec<usize>,
    /// Whether the text matches formatted output (same as CLI `--check` without `--strict-long`).
    pub passed: bool,
    /// True when `format_text` would change the input. Identical to CLI `--check`.
    pub would_reformat: bool,
    /// Line-level fused / wrap / long diagnostics.
    pub diagnostics: Vec<LineDiagnosticDto>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SplitSentencesResult {
    pub sentences: Vec<String>,
}

// -- Server --

pub struct SnapperMcpServer {
    /// Read by `#[tool_handler]` for `list_tools` / `call_tool`.
    /// Clippy does not see the macro use, so this is not dead.
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

impl SnapperMcpServer {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }
}

impl Default for SnapperMcpServer {
    fn default() -> Self {
        Self::new()
    }
}

#[tool_router]
impl SnapperMcpServer {
    #[tool(
        name = "format_text",
        description = "Format text with semantic line breaks. Each sentence is placed on its own line, producing minimal git diffs. Preserves math, tables, and other structure; source-block fences stay fixed while configured language comments reflow (optional external formatters are CLI-only via --format-code). Supports clause_breaks and an optional 1-indexed range (same as the CLI)."
    )]
    fn format_text(
        &self,
        Parameters(params): Parameters<FormatTextParams>,
    ) -> Result<Json<FormatTextResult>, rmcp::ErrorData> {
        if path_is_ignored(params.path.as_deref())? {
            return Ok(Json(FormatTextResult {
                formatted: params.text,
            }));
        }
        let format = parse_format(&params.format)?;
        let config = make_config(
            format,
            params.max_width,
            params.extra_abbreviations,
            params.clause_breaks,
            params.lowercase_starts,
        );
        let result = if let Some(range) = params.range {
            if range.start == 0 || range.end < range.start {
                return Err(rmcp::ErrorData::invalid_params(
                    format!(
                        "invalid line range {}..={}: lines are 1-indexed and start must be <= end",
                        range.start, range.end
                    ),
                    None,
                ));
            }
            crate::format_range(&params.text, &config, range.start, range.end)
        } else {
            crate::format_text(&params.text, &config)
        };
        match result {
            Ok(formatted) => Ok(Json(FormatTextResult { formatted })),
            Err(e) => Err(rmcp::ErrorData::internal_error(
                format!("formatting failed: {e}"),
                None,
            )),
        }
    }

    #[tool(
        name = "detect_format",
        description = "Detect the document format. A recognized path extension wins. Otherwise the whole text is scored outside closed fences. Org keywords, citations, and a headline with a following paragraph win over an embedded LaTeX command, as do Markdown headings and pandoc citations. A line that starts with a LaTeX document class always selects LaTeX. One that starts with a begin command does so unless the text has Org keywords or level-2 or TODO headlines. Returns one of: org, latex, markdown, rst, typst, asciidoc, plaintext."
    )]
    fn detect_format(
        &self,
        Parameters(params): Parameters<DetectFormatParams>,
    ) -> Json<DetectFormatResult> {
        let path = params.path.as_deref().filter(|path| !path.is_empty());
        let format = Format::detect(path.map(Path::new), &params.text);
        Json(DetectFormatResult {
            format: format_name(format),
        })
    }

    #[tool(
        name = "check_formatting",
        description = "Check text for semantic line break violations. Honors clause_breaks (same two-mode contract as format_text). Returns would_reformat (identical to CLI --check), line diagnostics (fused/wrap/long), and fused line numbers."
    )]
    fn check_formatting(
        &self,
        Parameters(params): Parameters<CheckFormattingParams>,
    ) -> Result<Json<CheckFormattingResult>, rmcp::ErrorData> {
        if path_is_ignored(params.path.as_deref())? {
            return Ok(Json(CheckFormattingResult {
                violations: vec![],
                passed: true,
                would_reformat: false,
                diagnostics: vec![],
            }));
        }
        let format = parse_format(&params.format)?;
        let config = make_config(
            format,
            params.max_width,
            vec![],
            params.clause_breaks,
            params.lowercase_starts,
        );
        let splitter = crate::build_splitter(&config).map_err(|e| {
            rmcp::ErrorData::internal_error(format!("failed to build sentence splitter: {e}"), None)
        })?;
        let would = would_reformat(&params.text, &config).map_err(|e| {
            rmcp::ErrorData::internal_error(format!("formatting check failed: {e}"), None)
        })?;
        let threshold = resolve_long_threshold(params.max_width, None);
        let diagnostics = collect_diagnostics(
            &params.text,
            format,
            splitter.as_ref(),
            threshold,
            Some(&config),
        );
        let violations: Vec<usize> = diagnostics
            .iter()
            .filter(|d| d.kind == DiagnosticKind::Fused)
            .map(|d| d.line)
            .collect();
        let dto = diagnostics
            .into_iter()
            .map(|d| LineDiagnosticDto {
                line: d.line,
                kind: d.kind.as_str().to_string(),
                excerpt: d.excerpt,
            })
            .collect();
        Ok(Json(CheckFormattingResult {
            violations,
            passed: !would,
            would_reformat: would,
            diagnostics: dto,
        }))
    }

    #[tool(
        name = "split_sentences",
        description = "Split text into individual sentences using Unicode-aware sentence boundary detection with abbreviation handling."
    )]
    fn split_sentences(
        &self,
        Parameters(params): Parameters<SplitSentencesParams>,
    ) -> Result<Json<SplitSentencesResult>, rmcp::ErrorData> {
        let config = FormatConfig::default();
        let splitter = crate::build_splitter(&config).map_err(|e| {
            rmcp::ErrorData::internal_error(format!("failed to build sentence splitter: {e}"), None)
        })?;
        let sentences = splitter.split(&params.text);
        Ok(Json(SplitSentencesResult { sentences }))
    }
}

#[tool_handler(
    name = "snapper",
    instructions = "Semantic line-break formatter. Tools: format_text, detect_format, check_formatting, split_sentences."
)]
impl ServerHandler for SnapperMcpServer {}

// -- Helpers --

fn format_name(f: Format) -> String {
    f.config_key().to_string()
}

/// Run the MCP server on stdin/stdout.
pub async fn run_mcp() -> anyhow::Result<()> {
    let server = SnapperMcpServer::new();
    let transport = rmcp::transport::io::stdio();
    let running = server
        .serve(transport)
        .await
        .map_err(|e| anyhow::anyhow!("MCP server failed to start: {e}"))?;
    running.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(params: FormatTextParams) -> String {
        let server = SnapperMcpServer::new();
        server
            .format_text(Parameters(params))
            .expect("format_text")
            .0
            .formatted
    }

    fn plaintext(text: &str) -> FormatTextParams {
        FormatTextParams {
            text: text.to_string(),
            format: "plaintext".to_string(),
            max_width: 0,
            extra_abbreviations: vec![],
            clause_breaks: false,
            lowercase_starts: false,
            range: None,
            path: None,
        }
    }

    fn check(text: &str) -> CheckFormattingResult {
        check_with(text, false)
    }

    fn check_with(text: &str, clause_breaks: bool) -> CheckFormattingResult {
        let server = SnapperMcpServer::new();
        server
            .check_formatting(Parameters(CheckFormattingParams {
                text: text.to_string(),
                format: "plaintext".to_string(),
                max_width: 0,
                clause_breaks,
                lowercase_starts: false,
                path: None,
            }))
            .expect("check_formatting")
            .0
    }

    #[test]
    fn server_info_advertises_tools_and_snapper_name() {
        let info = ServerHandler::get_info(&SnapperMcpServer::new());
        assert!(
            info.capabilities.tools.is_some(),
            "initialize must advertise tools, got {:?}",
            info.capabilities
        );
        assert_eq!(
            info.server_info.name, "snapper",
            "clients should see snapper, not the rmcp default"
        );
    }

    #[test]
    fn tool_router_lists_the_four_tools() {
        let names: Vec<String> = SnapperMcpServer::new()
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        for expected in [
            "format_text",
            "detect_format",
            "check_formatting",
            "split_sentences",
        ] {
            assert!(
                names.iter().any(|n| n == expected),
                "missing {expected} in {names:?}"
            );
        }
    }

    #[test]
    fn mcp_feature_enables_tokio() {
        let manifest = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let after = manifest
            .split("[features]")
            .nth(1)
            .expect("Cargo.toml [features]");
        let mcp_line = after
            .lines()
            .find(|l| l.starts_with("mcp ") || l.starts_with("mcp="))
            .expect("mcp = [...]");
        assert!(
            mcp_line.contains("\"dep:tokio\"") || mcp_line.contains("\"tokio\""),
            "mcp must enable tokio so `cargo build --no-default-features --features cli,mcp` resolves the runtime: {mcp_line}"
        );
    }

    #[test]
    fn default_features_include_mcp() {
        let manifest = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let after = manifest
            .split("[features]")
            .nth(1)
            .expect("Cargo.toml [features]");
        let default_line = after
            .lines()
            .find(|l| l.starts_with("default"))
            .expect("default = [...]");
        assert!(
            default_line.contains("\"mcp\""),
            "default features must include mcp so release binaries ship the server: {default_line}"
        );
    }

    #[test]
    fn dist_workspace_does_not_strip_mcp() {
        let dist = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/dist-workspace.toml"));
        assert!(
            !dist.contains("no-default-features")
                && !dist.contains("default-features")
                && !dist.lines().any(|l| l.contains("features")
                    && !l.contains("cargo-dist-version")
                    && !l.trim_start().starts_with('#')),
            "dist-workspace.toml must not override default features (mcp ships via Cargo.toml default)"
        );
    }

    #[test]
    fn format_text_params_max_width_defaults_to_zero() {
        let params: FormatTextParams = serde_json::from_str(r#"{"text":"Hi."}"#).unwrap();
        assert_eq!(params.max_width, 0);
        assert!(!params.clause_breaks);
        assert!(params.range.is_none());
    }

    #[test]
    fn format_text_params_accept_clause_breaks_range_and_max_width() {
        let params: FormatTextParams = serde_json::from_str(
            r#"{
                "text": "Hi.",
                "clause_breaks": true,
                "range": {"start": 2, "end": 3},
                "max_width": 80
            }"#,
        )
        .unwrap();
        assert!(params.clause_breaks);
        assert_eq!(params.range, Some(LineRange { start: 2, end: 3 }));
        assert_eq!(params.max_width, 80);
    }

    #[test]
    fn format_text_lowercase_starts_splits_a_tool_name() {
        let mut params = plaintext("There are two. setup-python moved to PyPy 8.0.0.");
        params.format = "markdown".to_string();
        params.lowercase_starts = true;
        let out = format(params);
        assert_eq!(out, "There are two.\nsetup-python moved to PyPy 8.0.0.");
    }

    #[test]
    fn format_text_leaves_an_ignored_path_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join(".snapperrc.toml"),
            "[[path]]\nglob = \"skip/*.md\"\nignore = true\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("skip")).unwrap();
        let path = root.join("skip/a.md");
        let input = "Two sentences. Here.\n";
        let mut params = plaintext(input);
        params.path = Some(path.display().to_string());
        let out = format(params);
        assert_eq!(out, input, "an ignored path must not be reformatted");
        let checked = SnapperMcpServer::new()
            .check_formatting(Parameters(CheckFormattingParams {
                text: input.to_string(),
                format: "plaintext".to_string(),
                max_width: 0,
                clause_breaks: false,
                lowercase_starts: false,
                path: Some(path.display().to_string()),
            }))
            .expect("check_formatting")
            .0;
        assert!(checked.passed);
        assert!(!checked.would_reformat);
        assert!(checked.diagnostics.is_empty());
    }

    #[test]
    fn format_text_reports_a_malformed_project_config() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".snapperrc.toml"), "max_wdith = 72\n").unwrap();
        let path = dir.path().join("a.md");
        let mut params = plaintext("Two sentences. Here.\n");
        params.path = Some(path.display().to_string());
        let result = SnapperMcpServer::new().format_text(Parameters(params));
        let err = result.err().unwrap_or_else(|| {
            panic!("a malformed .snapperrc.toml must be an error, not a reformatted document")
        });
        let msg = err.message.to_string();
        assert!(
            msg.contains("max_wdith") || msg.contains("unknown field"),
            "the error must name the bad key, got {msg}"
        );
        let checked = SnapperMcpServer::new().check_formatting(Parameters(CheckFormattingParams {
            text: "Two sentences. Here.\n".to_string(),
            format: "plaintext".to_string(),
            max_width: 0,
            clause_breaks: false,
            lowercase_starts: false,
            path: Some(path.display().to_string()),
        }));
        let checked_err = checked
            .err()
            .unwrap_or_else(|| panic!("check_formatting must surface a malformed .snapperrc.toml"));
        let checked_msg = checked_err.message.to_string();
        assert!(
            checked_msg.contains("max_wdith") || checked_msg.contains("unknown field"),
            "the check error must name the bad key, got {checked_msg}"
        );
    }

    #[test]
    fn format_text_clause_breaks_wraps_after_commas() {
        let sentence = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";
        let mut params = plaintext(sentence);
        params.max_width = 80;
        params.clause_breaks = true;
        let out = format(params);
        assert!(
            out.contains("orchestrated,\nalong with"),
            "clause_breaks must break after first comma: {out:?}"
        );
        assert!(
            out.contains("plan,\nwithout"),
            "clause_breaks must break after second comma: {out:?}"
        );
    }

    #[test]
    fn format_text_clause_breaks_unlimited_breaks_after_commas() {
        let sentence = "It contains rules which govern how the Objectives are orchestrated, along with rules which can automatically activate the Objectives in the plan, without additional human intervention.";
        let mut params = plaintext(sentence);
        params.clause_breaks = true;
        let out = format(params);
        assert!(
            out.contains("orchestrated,\nalong with"),
            "clause_breaks with max_width 0 must break after first comma: {out:?}"
        );
        assert!(
            out.contains("plan,\nwithout"),
            "clause_breaks with max_width 0 must break after second comma: {out:?}"
        );
    }

    #[test]
    fn format_text_range_formats_only_specified_lines() {
        let mut params = plaintext(
            "Line one. Stay same.\nLine two. Should split. Into two.\nLine three. Stay same.\n",
        );
        params.range = Some(LineRange { start: 2, end: 2 });
        let out = format(params);
        assert!(
            out.starts_with("Line one. Stay same.\n"),
            "lines before range stay: {out:?}"
        );
        assert!(
            out.contains("Line two.\nShould split.\nInto two.\n"),
            "range line must reflow: {out:?}"
        );
        assert!(
            out.ends_with("Line three. Stay same.\n"),
            "lines after range stay: {out:?}"
        );
    }

    #[test]
    fn check_formatting_would_reformat_matches_cli_check() {
        let fused = check("Hello world. This is a test.\n");
        assert!(
            fused.would_reformat,
            "fused input must match CLI --check dirty"
        );
        assert!(!fused.passed);
        assert_eq!(fused.violations, vec![1]);

        let ok = check("Hello world.\nThis is a test.\n");
        assert!(
            !ok.would_reformat,
            "already-formatted input must match CLI --check clean"
        );
        assert!(ok.passed);
        assert!(ok.violations.is_empty());
    }

    #[test]
    fn check_formatting_params_clause_breaks_defaults_false() {
        let params: CheckFormattingParams = serde_json::from_str(r#"{"text":"Hi."}"#).unwrap();
        assert!(!params.clause_breaks);
        assert_eq!(params.max_width, 0);
    }

    #[test]
    fn check_formatting_clause_breaks_matches_format_text() {
        let fused = check_with("Hello, world.\n", true);
        assert!(
            fused.would_reformat,
            "fused clause with clause_breaks must be would_reformat"
        );

        let broken = check_with("Hello,\nworld.\n", true);
        assert!(
            !broken.would_reformat,
            "already-broken clauses must be clean"
        );
    }

    #[test]
    fn detect_format_uses_path_then_text() {
        let server = SnapperMcpServer::new();
        let by_path = server.detect_format(Parameters(DetectFormatParams {
            text: "# Title\n".to_string(),
            path: Some("paper.typ".to_string()),
        }));
        assert_eq!(by_path.0.format, "typst");

        let by_text = server.detect_format(Parameters(DetectFormatParams {
            text: "#set text(size: 12pt)\n".to_string(),
            path: None,
        }));
        assert_eq!(by_text.0.format, "typst");

        let prose = server.detect_format(Parameters(DetectFormatParams {
            text: "#import-export is the tag.\n".to_string(),
            path: None,
        }));
        assert_eq!(prose.0.format, "plaintext");
    }

    #[test]
    fn format_text_and_check_reject_unknown_format() {
        let server = SnapperMcpServer::new();
        let mut params = plaintext("One. Two.\n");
        params.format = "markdwon".to_string();
        let err = server
            .format_text(Parameters(params))
            .err()
            .expect("unknown format must be rejected");
        assert!(err.message.contains("markdwon"), "got: {}", err.message);

        let check_err = server
            .check_formatting(Parameters(CheckFormattingParams {
                text: "One. Two.\n".to_string(),
                format: "bogus".to_string(),
                max_width: 0,
                clause_breaks: false,
                lowercase_starts: false,
                path: None,
            }))
            .err()
            .expect("unknown format in check_formatting must be rejected");
        assert!(
            check_err.message.contains("bogus"),
            "got: {}",
            check_err.message
        );
    }

    #[test]
    fn format_text_rejects_invalid_line_range() {
        let server = SnapperMcpServer::new();
        for bad in [
            LineRange { start: 0, end: 1 },
            LineRange { start: 3, end: 2 },
        ] {
            let mut params = plaintext("One. Two.\nThree.\nFour.\n");
            params.range = Some(bad);
            let err = server
                .format_text(Parameters(params))
                .err()
                .expect("invalid line range must be rejected");
            assert!(
                err.message.contains("invalid line range"),
                "got: {}",
                err.message
            );
        }
    }

    #[test]
    fn detect_format_description_mentions_asciidoc_and_detects_adoc() {
        let server = SnapperMcpServer::new();
        let tool = server
            .tool_router
            .list_all()
            .into_iter()
            .find(|t| t.name == "detect_format")
            .expect("detect_format tool");
        let desc = tool.description.as_deref().unwrap_or("");
        assert!(
            desc.contains("asciidoc"),
            "detect_format description must list asciidoc: {desc}"
        );

        let detected = server.detect_format(Parameters(DetectFormatParams {
            text: "= Title\n\nBody.\n".to_string(),
            path: Some("guide.adoc".to_string()),
        }));
        assert_eq!(detected.0.format, "asciidoc");
    }

    fn detect(text: &str) -> String {
        let server = SnapperMcpServer::new();
        server
            .detect_format(Parameters(DetectFormatParams {
                text: text.to_string(),
                path: None,
            }))
            .0
            .format
    }

    fn format_as(text: &str, format_name: &str) -> String {
        let mut params = plaintext(text);
        params.format = format_name.to_string();
        format(params)
    }

    fn check_as(text: &str, format_name: &str) -> CheckFormattingResult {
        let server = SnapperMcpServer::new();
        server
            .check_formatting(Parameters(CheckFormattingParams {
                text: text.to_string(),
                format: format_name.to_string(),
                max_width: 0,
                clause_breaks: false,
                lowercase_starts: false,
                path: None,
            }))
            .expect("check_formatting")
            .0
    }

    #[test]
    fn session_org_keeps_headline_when_a_section_command_is_mentioned() {
        let text = concat!(
            "* Methods\n",
            "Dr. Smith showed that the estimate holds for smooth data, e.g. when the mesh is refined. ",
            "The leading term is \\(x = 1.5\\). ",
            "Details are in [cite:@smith2020;@jones2021]. ",
            "A later sentence stays fused on this line.\n",
            "The export names \\section{Results. More title.} in the latex block.\n",
        );
        assert_eq!(detect(text), "org");
        let formatted = format_as(text, "org");
        assert!(
            formatted.starts_with("* Methods\nDr. Smith showed that the estimate holds"),
            "the headline was joined onto the next sentence: {formatted:?}"
        );
        assert!(
            formatted.contains("e.g. when the mesh is refined.\n"),
            "{formatted:?}"
        );
        assert!(
            formatted.contains("[cite:@smith2020;@jones2021].\n"),
            "{formatted:?}"
        );
        assert!(formatted.contains("\\(x = 1.5\\)."), "{formatted:?}");
        assert!(
            formatted.contains("\\section{Results. More title.}"),
            "{formatted:?}"
        );
        let again = format_as(&formatted, "org");
        assert_eq!(again, formatted, "format_text was not idempotent");
        let report = check_as(&formatted, "org");
        assert!(
            report.passed && !report.would_reformat && report.violations.is_empty(),
            "check_formatting rejected the formatted text: {report:?}"
        );
    }

    #[test]
    fn session_markdown_keeps_heading_when_a_section_command_is_mentioned() {
        let text = concat!(
            "### Methods. With two sentences.\n",
            "\n",
            "Dr. Smith showed that the estimate holds for smooth data, e.g. when the mesh is refined. ",
            "The leading term is $O(h^{2})$. ",
            "Details are in [@smith2020; @jones2021]. ",
            "A later sentence stays fused on this line.\n",
            "People write \\section{Results. More title.} in prose.\n",
        );
        assert_eq!(detect(text), "markdown");
        let formatted = format_as(text, "markdown");
        assert!(
            formatted.starts_with("### Methods. With two sentences.\n"),
            "the heading was rewritten: {formatted:?}"
        );
        assert!(
            formatted.contains("e.g. when the mesh is refined.\n"),
            "{formatted:?}"
        );
        assert!(
            formatted.contains("[@smith2020; @jones2021].\n"),
            "{formatted:?}"
        );
        assert!(formatted.contains("$O(h^{2})$."), "{formatted:?}");
        let again = format_as(&formatted, "markdown");
        assert_eq!(again, formatted);
        assert!(check_as(&formatted, "markdown").passed);
    }

    #[test]
    fn session_latex_cite_without_a_section_is_latex() {
        let text = "Dr. Smith showed the bound, e.g. for smooth data. See \\cite{smith2020}. The term is \\(x = 1.5\\).\n";
        assert_eq!(detect(text), "latex");
        let formatted = format_as(text, "latex");
        assert!(
            formatted.contains("e.g. for smooth data.\nSee \\cite{smith2020}.\n"),
            "citation or abbreviation moved: {formatted:?}"
        );
        assert!(formatted.contains("\\(x = 1.5\\)."), "{formatted:?}");
        assert!(check_as(&formatted, "latex").passed);
    }

    #[test]
    fn markdown_list_is_not_detected_as_an_org_headline() {
        let text = concat!(
            "* Dr. Smith showed the bound, e.g. for smooth data. Next sentence.\n",
            "* Another item stays. Fused too.\n",
        );
        let detected = detect(text);
        assert_ne!(detected, "org", "a star list must not freeze as headlines");
        let formatted = format_as(text, &detected);
        assert!(
            formatted.contains("e.g. for smooth data.\n"),
            "list item stayed fused: {formatted:?}"
        );
        assert!(
            formatted.contains("Another item stays.\n"),
            "second item stayed fused: {formatted:?}"
        );
        assert!(check_as(&formatted, &detected).passed);
    }

    #[test]
    fn range_rewrite_splits_one_latex_line_and_keeps_the_section() {
        let mut params = plaintext(concat!(
            "\\section{Keep. This.}\n",
            "Dr. Smith showed the bound, e.g. for smooth data. See \\cite{smith2020}. Next sentence stays on the line.\n",
            "Tail stays. Fused too.\n",
        ));
        params.format = "latex".to_string();
        params.range = Some(LineRange { start: 2, end: 2 });
        let out = format(params);
        assert!(
            out.starts_with("\\section{Keep. This.}\n"),
            "the section line moved: {out:?}"
        );
        assert!(
            out.contains("e.g. for smooth data.\nSee \\cite{smith2020}.\n"),
            "the ranged line stayed fused: {out:?}"
        );
        assert!(
            out.ends_with("Tail stays. Fused too.\n"),
            "the line after the range was rewritten: {out:?}"
        );
    }
}
