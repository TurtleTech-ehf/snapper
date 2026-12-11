//! Host wasm-bindgen API against the snapper CLI.
//!
//! Compiled only with `--features wasm` (and `cli`, for the binary).
//! The browser package is checked separately in `web/`, against this same CLI.

use std::io::Write;
use std::process::{Command, Stdio};

use pretty_assertions::assert_eq;
use snapper_fmt::wasm::{WasmConfig, WasmFormat, format_range, format_text};

struct Case {
    name: &'static str,
    input: &'static str,
    format: WasmFormat,
    cli_format: &'static str,
    max_width: usize,
    clause_breaks: bool,
    lowercase_starts: bool,
    lang: Option<&'static str>,
    abbrevs: &'static [&'static str],
    range: Option<(usize, usize)>,
}

fn case(
    name: &'static str,
    input: &'static str,
    format: WasmFormat,
    cli_format: &'static str,
) -> Case {
    Case {
        name,
        input,
        format,
        cli_format,
        max_width: 0,
        clause_breaks: false,
        lowercase_starts: false,
        lang: None,
        abbrevs: &[],
        range: None,
    }
}

fn cases() -> Vec<Case> {
    let mut width = case(
        "max-width",
        "This sentence is long enough to wrap when the width is small.\n",
        WasmFormat::Plaintext,
        "plaintext",
    );
    width.max_width = 24;

    let mut clause = case(
        "clause-breaks",
        "Alpha, beta, and gamma.\n",
        WasmFormat::Plaintext,
        "plaintext",
    );
    clause.clause_breaks = true;

    let mut lower = case(
        "lowercase-starts",
        "pass. pytest starts here.\n",
        WasmFormat::Plaintext,
        "plaintext",
    );
    lower.lowercase_starts = true;

    let mut abbrev = case(
        "extra-abbreviation",
        "Run GROMACS. Then analyse the output.\n",
        WasmFormat::Plaintext,
        "plaintext",
    );
    abbrev.abbrevs = &["GROMACS"];

    let mut lang = case(
        "lang-de",
        "Dr. Schmidt ging nach Hause. Er war müde.\n",
        WasmFormat::Plaintext,
        "plaintext",
    );
    lang.lang = Some("de");

    let mut range = case(
        "range",
        "One. Two.\nThree. Four.\n",
        WasmFormat::Plaintext,
        "plaintext",
    );
    range.range = Some((2, 2));

    vec![
        case(
            "sample.md",
            include_str!("fixtures/sample.md"),
            WasmFormat::Markdown,
            "markdown",
        ),
        case(
            "md_fences.md",
            include_str!("fixtures/md_fences.md"),
            WasmFormat::Markdown,
            "markdown",
        ),
        case(
            "mixed_list.md",
            include_str!("fixtures/mixed_list.md"),
            WasmFormat::Markdown,
            "markdown",
        ),
        case(
            "edge_cases.txt",
            include_str!("fixtures/edge_cases.txt"),
            WasmFormat::Plaintext,
            "plaintext",
        ),
        case(
            "abbreviations.txt",
            include_str!("fixtures/abbreviations.txt"),
            WasmFormat::Plaintext,
            "plaintext",
        ),
        case(
            "edge_cases.org",
            include_str!("fixtures/edge_cases.org"),
            WasmFormat::Org,
            "org",
        ),
        case(
            "comment.tex",
            include_str!("fixtures/comment.tex"),
            WasmFormat::Latex,
            "latex",
        ),
        case(
            "math.tex",
            include_str!("fixtures/math.tex"),
            WasmFormat::Latex,
            "latex",
        ),
        case(
            "rst",
            "Hello world.\n\nAnother sentence.\n",
            WasmFormat::Rst,
            "rst",
        ),
        case(
            "typst",
            "Hello world. Another sentence.\n",
            WasmFormat::Typst,
            "typst",
        ),
        case(
            "asciidoc",
            "Hello world. Another sentence.\n",
            WasmFormat::AsciiDoc,
            "asciidoc",
        ),
        width,
        clause,
        lower,
        abbrev,
        lang,
        range,
    ]
}

fn cli_output(case: &Case) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut toml = String::new();
    if !case.abbrevs.is_empty() {
        toml.push_str("extra_abbreviations = [");
        for (i, abbrev) in case.abbrevs.iter().enumerate() {
            if i > 0 {
                toml.push_str(", ");
            }
            toml.push('"');
            toml.push_str(abbrev);
            toml.push('"');
        }
        toml.push_str("]\n");
    }
    let cfg_path = dir.path().join("snapperrc.toml");
    std::fs::write(&cfg_path, toml).expect("config");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_snapper"));
    cmd.arg("--native")
        .arg("--config")
        .arg(&cfg_path)
        .arg("--format")
        .arg(case.cli_format)
        .arg("--max-width")
        .arg(case.max_width.to_string());
    if case.clause_breaks {
        cmd.arg("--clause-breaks");
    }
    if case.lowercase_starts {
        cmd.arg("--lowercase-starts");
    }
    if let Some(lang) = case.lang {
        cmd.arg("--lang").arg(lang);
    }
    if let Some((start, end)) = case.range {
        cmd.arg("--range").arg(format!("{start}:{end}"));
    }
    cmd.current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn snapper");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(case.input.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait");
    assert!(
        output.status.success(),
        "{}: {}",
        case.name,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8")
}

fn wasm_output(case: &Case) -> String {
    let mut config = WasmConfig::new();
    config.set_format(case.format);
    config.set_max_width(case.max_width);
    config.set_clause_breaks(case.clause_breaks);
    config.set_lowercase_starts(case.lowercase_starts);
    if let Some(lang) = case.lang {
        config.set_lang(lang);
    }
    for abbrev in case.abbrevs {
        config.add_abbreviation(abbrev);
    }
    let result = if let Some((start, end)) = case.range {
        format_range(case.input, &config, start, end)
    } else {
        format_text(case.input, &config)
    };
    result.unwrap_or_else(|err| panic!("{}: {err:?}", case.name))
}

#[test]
fn wasm_bindings_match_cli_on_fixtures() {
    for case in cases() {
        assert_eq!(wasm_output(&case), cli_output(&case), "{}", case.name);
    }
}
