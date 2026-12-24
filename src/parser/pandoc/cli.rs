//! Subprocess pandoc backend (`pandoc --sandbox -t json`).
//!
//! Still uses [`super::ast::regions_from_pandoc_json`] for classification so
//! structure truth is the AST, not a second heuristic pass. Failures are
//! explicit errors (no silent all-prose fallback).
//!
//! `-f` / `-t` accept only built-in format names. Paths and Lua readers or
//! writers are refused before pandoc is spawned, and no filter is ever passed.
//! `--sandbox` disables include directives and other reader IO. A pandoc that
//! is too old to have it is not used at all.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use thiserror::Error;

use super::ast::regions_from_pandoc_json;
use crate::parser::Region;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("pandoc CLI unavailable or failed to start: {0}")]
    Spawn(String),
    #[error("pandoc CLI exited with failure: {0}")]
    Exit(String),
    #[error("pandoc CLI returned invalid AST: {0}")]
    InvalidAst(String),
    #[error("refusing pandoc format `{0}`")]
    Format(String),
    #[error(
        "{0} cannot run in a sandbox, so a document could make it read other files; \
         install pandoc 2.15 or newer, or pass --native"
    )]
    NoSandbox(String),
}

/// Check if a `pandoc` executable is on PATH.
pub fn pandoc_cli_available() -> bool {
    pandoc_version().is_some()
}

/// First line of `pandoc --version` (`pandoc 3.8.2`), asked once per process.
pub(crate) fn pandoc_version() -> Option<&'static str> {
    static VERSION: OnceLock<Option<String>> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            let output = Command::new("pandoc").arg("--version").output().ok()?;
            let text = String::from_utf8_lossy(&output.stdout);
            let line = text.lines().next().unwrap_or("pandoc").trim();
            output.status.success().then(|| line.to_string())
        })
        .as_deref()
}

/// `--sandbox` came with pandoc 2.15. A version line that cannot be read is
/// left for pandoc itself to judge.
fn version_has_sandbox(version: &str) -> bool {
    let number = version.rsplit(' ').next().unwrap_or("");
    let mut parts = number.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= (2, 15),
        _ => true,
    }
}

/// Run pandoc with `args`, give it `input`, and return what it printed.
///
/// `missing` is the message for a pandoc that cannot be started.
pub(crate) fn run_pandoc(args: &[&str], input: &str, missing: &str) -> Result<String, CliError> {
    if let Some(version) = pandoc_version()
        && !version_has_sandbox(version)
    {
        return Err(CliError::NoSandbox(version.to_string()));
    }
    let mut child = Command::new("pandoc")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CliError::Spawn(format!("{missing}: {e}")))?;
    let stdin = child.stdin.take();
    // The input goes in from its own thread. A pandoc that stops early closes
    // the pipe, and its message on stderr says more than the broken pipe.
    let (written, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || match stdin {
            Some(mut stdin) => stdin.write_all(input.as_bytes()),
            None => Ok(()),
        });
        let output = child.wait_with_output();
        let written = writer
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the writing thread stopped")));
        (written, output)
    });
    let output = output.map_err(|e| CliError::Spawn(e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::Exit(format!(
            "status {}: {}",
            output.status,
            stderr.trim_end()
        )));
    }
    written.map_err(|e| CliError::Spawn(format!("write stdin: {e}")))?;
    String::from_utf8(output.stdout)
        .map_err(|e| CliError::InvalidAst(format!("stdout not UTF-8: {e}")))
}

/// Run `pandoc --sandbox -f <format> -t json` and classify the AST into regions.
pub fn parse_via_cli(input: &str, format: &str) -> Result<Vec<Region>, CliError> {
    let (regions, _) = parse_via_cli_with_json(input, format)?;
    Ok(regions)
}

/// Like [`parse_via_cli`], also returns JSON for the content-addressed cache.
pub fn parse_via_cli_with_json(
    input: &str,
    format: &str,
) -> Result<(Vec<Region>, String), CliError> {
    super::note_pandoc_call();
    let args = pandoc_reader_args(format)?;
    let json = run_pandoc(
        &args,
        input,
        "need pandoc on PATH (CLI backend is explicit)",
    )?;
    let regions = regions_from_pandoc_json(&json).map_err(CliError::InvalidAst)?;
    Ok((regions, json))
}

/// Built-in reader arguments. `format` is not interpolated into a shell.
pub(crate) fn pandoc_reader_args(format: &str) -> Result<[&str; 5], CliError> {
    ensure_builtin_pandoc_format(format)?;
    Ok(["--sandbox", "-f", format, "-t", "json"])
}

/// Refuse paths, Lua custom readers/writers, and unknown base names.
pub(crate) fn ensure_builtin_pandoc_format(format: &str) -> Result<(), CliError> {
    if pandoc_format_is_builtin(format) {
        Ok(())
    } else {
        Err(CliError::Format(format.to_string()))
    }
}

fn pandoc_format_is_builtin(format: &str) -> bool {
    if format.is_empty() {
        return false;
    }
    let mut parts = format.split(['+', '-']);
    let Some(base) = parts.next() else {
        return false;
    };
    if !is_builtin_base(base) {
        return false;
    }
    parts.all(is_extension_token)
}

fn is_extension_token(ext: &str) -> bool {
    !ext.is_empty()
        && ext
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_builtin_base(base: &str) -> bool {
    matches!(
        base,
        "adoc"
            | "asciidoc"
            | "asciidoctor"
            | "cls"
            | "commonmark"
            | "commonmark_x"
            | "docx"
            | "gfm"
            | "html"
            | "html4"
            | "html5"
            | "json"
            | "latex"
            | "ltx"
            | "markdown"
            | "markdown_github"
            | "markdown_mmd"
            | "markdown_phpextra"
            | "markdown_strict"
            | "md"
            | "mdx"
            | "mkd"
            | "org"
            | "plain"
            | "plaintext"
            | "rest"
            | "rst"
            | "sty"
            | "tex"
            | "text"
            | "txt"
            | "typ"
            | "typst"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_availability_check_does_not_panic() {
        let _ = pandoc_cli_available();
    }

    #[test]
    fn the_sandbox_needs_pandoc_2_15() {
        for old in ["pandoc 1.19.2.4", "pandoc 2.9.2.1", "pandoc 2.14.2"] {
            assert!(!version_has_sandbox(old), "{old}");
        }
        for new in ["pandoc 2.15", "pandoc 3.1.3", "pandoc.exe 3.8", "pandoc"] {
            assert!(version_has_sandbox(new), "{new}");
        }
    }

    #[test]
    fn cli_unknown_format_is_explicit_error() {
        let err = parse_via_cli("Hello.", "not-a-real-pandoc-format-xyz").unwrap_err();
        assert!(
            matches!(err, CliError::Format(_)),
            "unknown format must be refused before spawn, got {err}"
        );
    }

    #[test]
    fn lua_and_path_formats_are_refused_before_spawn() {
        let samples = [
            "evil.lua",
            "dir/evil.lua",
            "dir\\evil.lua",
            "markdown.lua",
            "../x",
            "/tmp/reader.lua",
            "markdown+../../x",
            "markdown+foo.lua",
            "markdown+",
            "+markdown",
            "Markdown",
            "markdown+Smart",
            "",
        ];
        for format in samples {
            let err = parse_via_cli("Hello.", format).unwrap_err();
            assert!(
                matches!(err, CliError::Format(_)),
                "{format:?} must not spawn pandoc, got {err}"
            );
        }
        let with_nul = "mark\0down";
        let err = parse_via_cli("Hello.", with_nul).unwrap_err();
        assert!(matches!(err, CliError::Format(_)), "{err}");
    }

    #[test]
    fn sandboxed_reader_keeps_builtin_names() {
        for format in [
            "gfm",
            "markdown",
            "org",
            "latex",
            "rst",
            "typst",
            "asciidoc",
            "plain",
            "html",
            "docx",
            "md",
            "txt",
            "markdown+smart",
            "gfm-raw_html",
            "org+citations",
        ] {
            let args = pandoc_reader_args(format).unwrap_or_else(|err| panic!("{format}: {err}"));
            assert_eq!(args[0], "--sandbox", "{format}");
            assert_eq!(args, ["--sandbox", "-f", format, "-t", "json"]);
        }
    }
}
