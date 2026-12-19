use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

use crate::diff::ColorMode;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum FormatArg {
    Org,
    Latex,
    Markdown,
    Rst,
    Plaintext,
    Typst,
    #[value(alias = "adoc")]
    Asciidoc,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
    Sarif,
}

/// Control when colored output is used (ruff-style).
#[derive(Debug, Clone, Copy, ValueEnum, Default, PartialEq, Eq)]
pub enum ColorWhen {
    /// Display colors if the output goes to an interactive terminal.
    #[default]
    Auto,
    /// Always display colors.
    Always,
    /// Never display colors.
    Never,
}

impl From<ColorWhen> for ColorMode {
    fn from(value: ColorWhen) -> Self {
        match value {
            ColorWhen::Auto => ColorMode::Auto,
            ColorWhen::Always => ColorMode::Always,
            ColorWhen::Never => ColorMode::Never,
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "snapper", version, about = "Semantic line break formatter")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Input files. Reads stdin if omitted.
    #[arg()]
    pub files: Vec<PathBuf>,

    /// Input format (auto-detected from extension if omitted).
    #[arg(short, long)]
    pub format: Option<FormatArg>,

    /// Assume this filename when reading stdin (for format auto-detection).
    #[arg(long)]
    pub stdin_filepath: Option<PathBuf>,

    /// Output file (stdout if omitted).
    ///
    /// Several inputs are written in order, the same bytes stdout would print.
    #[arg(short, long, conflicts_with = "in_place")]
    pub output: Option<PathBuf>,

    /// Modify files in place.
    #[arg(short, long)]
    pub in_place: bool,

    /// Replace one name of a hard-linked file, instead of refusing it.
    ///
    /// Without this flag, `--in-place` leaves a hard-linked file unchanged
    /// and exits non-zero. The error names that file.
    /// With this flag, the new text is synced to a temporary file in the
    /// same directory and renamed onto this path. The other names keep
    /// the previous text. On Unix the parent directory is opened once and
    /// the replacement uses that directory descriptor. Snapper protects
    /// against races on the target's own name and its parent directory
    /// entry. It does not defend against an attacker who controls ancestor
    /// directories above the parent. On Windows the replacement is
    /// best-effort and does not hold the parent directory open. A
    /// hard-link count that cannot be read is refused unless this flag is
    /// set.
    #[arg(long)]
    pub break_hardlinks: bool,

    /// Maximum line width (0 = unlimited).
    #[arg(short = 'w', long, default_value_t = 0)]
    pub max_width: usize,

    /// Prefer soft breaks after independent-clause punctuation (comma,
    /// semicolon, colon, em dash). With `--max-width 0` (the default),
    /// insert a newline after every such mark that is already followed
    /// by whitespace. With `--max-width` set, prefer those marks when
    /// wrapping an overflowing sentence.
    #[arg(long, default_value_t = false)]
    pub clause_breaks: bool,

    /// Open a sentence at a lowercase word after a terminator and a space.
    /// Abbreviations such as `e.g.` and `vs.` still join.
    /// Off by default (UAX #29 SB8).
    /// Also set with `lowercase_starts` in `.snapperrc.toml`
    /// (top level, or per format).
    #[arg(long, default_value_t = false)]
    pub lowercase_starts: bool,

    /// Use neural sentence detection (nnsplit LSTM model).
    #[arg(long)]
    pub neural: bool,

    /// Language for neural sentence detection (default: en).
    /// Available: en, de, fr, no, sv, zh, tr, ru, uk.
    #[arg(long)]
    pub lang: Option<String>,

    /// Path to custom ONNX model file for neural detection.
    #[arg(long)]
    pub model_path: Option<PathBuf>,

    /// Force the pandoc path (auto FFI then CLI).
    /// Errors if FFI and `pandoc` on PATH are both missing (no silent
    /// all-prose). The default is the native line parsers.
    /// This flag, or `use_pandoc = true` in `.snapperrc.toml`, opts into pandoc.
    /// Markdown is read and written as `gfm`.
    /// A render mismatch leaves the input unchanged and warns on stderr.
    /// A list item or blockquote at the end of the file still splits when
    /// the final newline is missing.
    /// RST `..` comments and `snapper:off` / `snapper:on` are written
    /// through so the output still contains that text.
    /// Parse may use in-process FFI; the writer still needs `pandoc` on PATH
    /// (`libsnapper_pandoc` is reader-only) unless that library exports a
    /// writer.
    #[arg(long, conflicts_with = "native")]
    pub use_pandoc: bool,

    /// Accepted for compatibility.
    /// The default is already the native line parsers
    /// (markdown/org/rst/latex/typst/asciidoc/plaintext).
    /// Editors, wasm, and LSP stay native.
    /// Conflicts with `--use-pandoc`.
    #[arg(long, conflicts_with = "use_pandoc")]
    pub native: bool,

    /// Do not print render-check warnings on stderr.
    /// Without this flag, a failed render check warns in one line and
    /// names the lines it left unchanged.
    /// Stdout, the files written, and the exit code stay the same.
    #[arg(short, long)]
    pub quiet: bool,

    /// Check every region against the whole file when the render check
    /// fails.
    /// By default an isolated paragraph outside a block is checked on a
    /// window around it, which is faster on large files.
    /// The output is meant to be the same either way.
    #[arg(long)]
    pub no_salvage_window: bool,

    /// Pandoc AST source when the pandoc path is used:
    /// `auto` (prefer in-process FFI, else CLI), `ffi` (`libsnapper_pandoc`),
    /// or `cli` (`pandoc` subprocess). Default: `auto`.
    /// `ffi` fails explicitly if the library is missing.
    /// The writer still needs `pandoc` on PATH (no silent spawn surprise).
    #[arg(long, default_value = "auto", value_name = "BACKEND")]
    pub pandoc_backend: String,

    /// Exit with code 1 if any file would change.
    #[arg(long)]
    pub check: bool,

    /// Limit `--check`, `--diff`, and reflow to paragraphs that contain a
    /// line added or modified since the `--changed-from` ref.
    ///
    /// With no file arguments, the paths come from `git diff` and from
    /// untracked prose files. A file that does not exist at the base ref
    /// is checked in full. Paragraphs with no added or modified line stay
    /// as they are, including ones that would fail a whole-file check.
    #[arg(long, conflicts_with = "range")]
    pub changed: bool,

    /// Git ref `--changed` compares against. Defaults to `HEAD`.
    ///
    /// The diff is taken against the merge base of this ref and `HEAD`,
    /// so a commit that exists only on the ref is not a local edit.
    /// Ignored unless `--changed` is set.
    #[arg(long, value_name = "REV", default_value = "HEAD")]
    pub changed_from: String,

    /// Show a unified diff of what would change.
    #[arg(long)]
    pub diff: bool,

    /// Control when colored output is used.
    ///
    /// Possible values:
    /// - auto:   Display colors if the output goes to an interactive terminal
    ///   and the `NO_COLOR` environment variable is unset
    /// - always: Always display colors
    /// - never:  Never display colors
    #[arg(long, value_enum, default_value_t = ColorWhen::Auto, global = true, value_name = "WHEN")]
    pub color: ColorWhen,

    /// Path to config file (default: .snapperrc.toml in current or parent dirs).
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Only format lines in this range (1-indexed, inclusive). Format: START:END.
    #[arg(long)]
    pub range: Option<String>,

    /// Output format for --check mode.
    #[arg(long, default_value = "text")]
    pub output_format: OutputFormat,

    /// Treat advisory `long` diagnostics as `--check` failures.
    ///
    /// `long` never fails the check on its own unless this flag is set.
    #[arg(long, default_value_t = false)]
    pub strict_long: bool,

    /// Pipe each code block's body through the per-language formatter
    /// configured under `[code.<lang>.formatter]` in `.snapperrc.toml`.
    /// The formatter runs after the in-block comment reflow. Missing
    /// binaries, non-zero exits, and timeouts surface as stderr
    /// diagnostics; snapper still exits 0.
    #[arg(long, default_value_t = false)]
    pub format_code: bool,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Initialize snapper for a project (generate config, pre-commit, gitattributes).
    Init {
        /// Preview what would be generated without writing files.
        #[arg(long)]
        dry_run: bool,
    },
    /// Sentence-level diff between two files.
    Sdiff {
        /// Original file.
        old: PathBuf,
        /// Modified file.
        new: PathBuf,
        /// Input format (auto-detected from extension if omitted).
        #[arg(short, long)]
        format: Option<FormatArg>,
        /// Disable colored output (alias for `--color never`).
        #[arg(long)]
        no_color: bool,
    },
    /// Sentence-level diff against a git ref.
    GitDiff {
        /// Git ref to compare against (default: HEAD).
        #[arg(default_value = "HEAD")]
        git_ref: String,
        /// Files to diff. If omitted, diffs all changed prose files.
        #[arg()]
        files: Vec<PathBuf>,
        /// Input format (auto-detected from extension if omitted).
        #[arg(short, long)]
        format: Option<FormatArg>,
        /// Disable colored output (alias for `--color never`).
        #[arg(long)]
        no_color: bool,
    },
    /// Start the LSP server (stdin/stdout).
    Lsp,
    /// Start the MCP server (stdin/stdout).
    Mcp,
    /// Watch files and reformat on change.
    Watch {
        /// Files or glob patterns to watch.
        #[arg(required = true)]
        patterns: Vec<String>,
        /// Input format (auto-detected from extension if omitted).
        #[arg(short, long)]
        format: Option<FormatArg>,
    },
}

impl Cli {
    /// Whether the flags alone select the pandoc write path.
    ///
    /// `--use-pandoc` is true. `--native` is accepted and stays false,
    /// the same as omitting both flags. `.snapperrc.toml` `use_pandoc`
    /// is applied by the caller when neither flag is set.
    pub fn resolve_use_pandoc(&self) -> bool {
        self.use_pandoc
    }

    /// CLI default (no `--native` / `--use-pandoc` and no config opt-in):
    /// native parsers for every format. Library/wasm/LSP stay
    /// `FormatConfig::default().use_pandoc == false`.
    pub fn default_use_pandoc() -> bool {
        false
    }

    /// `--native` forces native parsers. `--use-pandoc` forces pandoc.
    /// With neither flag, `configured` (`use_pandoc` in `.snapperrc.toml`)
    /// opts in. Missing config stays native.
    pub fn resolve_use_pandoc_config(&self, configured: Option<bool>) -> bool {
        if self.native {
            false
        } else if self.use_pandoc {
            true
        } else {
            configured.unwrap_or(false)
        }
    }
}

/// Parse a range string "START:END" into (start, end) 1-indexed inclusive.
pub fn parse_range(s: &str) -> Option<(usize, usize)> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    let start = parts[0].parse::<usize>().ok()?;
    let end = parts[1].parse::<usize>().ok()?;
    if start == 0 || end == 0 || start > end {
        return None;
    }
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parse_range_valid() {
        assert_eq!(parse_range("1:10"), Some((1, 10)));
        assert_eq!(parse_range("5:5"), Some((5, 5)));
        assert_eq!(parse_range("1:1"), Some((1, 1)));
    }

    #[test]
    fn parse_range_zero_rejected() {
        assert_eq!(parse_range("0:5"), None);
        assert_eq!(parse_range("5:0"), None);
        assert_eq!(parse_range("0:0"), None);
    }

    #[test]
    fn parse_range_reversed_rejected() {
        assert_eq!(parse_range("10:5"), None);
    }

    #[test]
    fn parse_range_bad_format() {
        assert_eq!(parse_range("abc"), None);
        assert_eq!(parse_range("1:2:3"), None);
        assert_eq!(parse_range(""), None);
        assert_eq!(parse_range("a:b"), None);
        assert_eq!(parse_range(":5"), None);
        assert_eq!(parse_range("5:"), None);
    }

    #[test]
    fn resolve_use_pandoc_native_wins() {
        let cli = Cli::parse_from(["snapper", "--native"]);
        assert!(cli.native);
        assert!(!cli.use_pandoc);
        assert!(!cli.resolve_use_pandoc());
    }

    #[test]
    fn resolve_use_pandoc_explicit_flag() {
        let cli = Cli::parse_from(["snapper", "--use-pandoc"]);
        assert!(cli.use_pandoc);
        assert!(!cli.native);
        assert!(cli.resolve_use_pandoc());
    }

    #[test]
    fn resolve_use_pandoc_default_matches_runtime() {
        let cli = Cli::parse_from(["snapper"]);
        assert!(!cli.native);
        assert!(!cli.use_pandoc);
        assert!(!Cli::default_use_pandoc());
        assert!(!cli.resolve_use_pandoc());
        assert!(!cli.resolve_use_pandoc_config(None));
        assert!(!cli.resolve_use_pandoc_config(Some(false)));
        assert!(cli.resolve_use_pandoc_config(Some(true)));
        let native = Cli::parse_from(["snapper", "--native"]);
        assert!(!native.resolve_use_pandoc_config(Some(true)));
    }

    #[test]
    fn help_documents_break_hardlinks() {
        let err = Cli::try_parse_from(["snapper", "--help"]).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("--break-hardlinks"),
            "help must document the flag, got {text}"
        );
        assert!(
            text.contains("hard-linked"),
            "help must say the file is hard-linked, got {text}"
        );
    }

    #[test]
    fn native_conflicts_with_use_pandoc() {
        let err = Cli::try_parse_from(["snapper", "--native", "--use-pandoc"]).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("cannot be used with") || text.contains("conflict"),
            "expected clap conflict, got: {text}"
        );
    }

    #[test]
    fn output_conflicts_with_in_place() {
        let err =
            Cli::try_parse_from(["snapper", "--in-place", "-o", "out.md", "in.md"]).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("cannot be used with") || text.contains("conflict"),
            "expected clap conflict, got: {text}"
        );
    }
}
