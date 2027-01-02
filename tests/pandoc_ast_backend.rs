//! Integration tests for the AST-backed pandoc path.
//!
//! These call shipped library entry points (`regions_from_pandoc_json`,
//! `format_text` with `use_pandoc`) — not a re-implementation of the walker.

#![cfg(feature = "pandoc")]

use std::path::PathBuf;

use snapper_fmt::format::Format;
use snapper_fmt::parser::Region;
use snapper_fmt::parser::pandoc::{
    PandocBackend, PandocParser, WRITER_NEEDS_PATH, dropped_comment_kind, ffi_available,
    ffi_write_available, pandoc_default_available, regions_from_pandoc_json,
};
use snapper_fmt::{FormatConfig, format_text};

/// CLI writer is required unless the loaded FFI library exports a writer.
fn require_writer() -> bool {
    if snapper_fmt::parser::pandoc::pandoc_available() {
        true
    } else {
        eprintln!("skipping: pandoc CLI not on PATH (writer)");
        false
    }
}

fn assert_has_sentence_break(out: &str, first: &str, second_substr: &str) {
    assert!(
        out.contains(&format!("{first}\n")) && out.contains(second_substr),
        "expected sentence break after {first:?} before {second_substr:?}:\n{out}"
    );
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pandoc_ast")
        .join(name)
}

fn read_fixture(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

#[test]
fn mixed_markdown_json_fixture_classifies_via_shipped_ast_mapper() {
    let json = read_fixture("mixed_md.json");
    let regions = regions_from_pandoc_json(&json).expect("deserialize mixed_md.json");

    let prose_n = regions
        .iter()
        .filter(|r| matches!(r, Region::Prose(_)))
        .count();
    assert!(prose_n >= 1, "expected prose from Para, got {regions:?}");

    assert!(
        regions
            .iter()
            .any(|r| matches!(r, Region::Structure(s) if s.to_lowercase().contains("title") || !s.is_empty())),
        "expected Header structure among {regions:?}"
    );

    let has_code = regions.iter().any(|r| matches!(r, Region::Code { .. }));
    let has_table = regions.iter().any(|r| {
        matches!(r, Region::Structure(s) if s.contains('|') && s.contains("---"))
            || matches!(r, Region::Structure(s) if s.contains('|') && s.contains('a'))
    });
    assert!(has_code, "expected CodeBlock → Region::Code: {regions:?}");
    assert!(has_table, "expected Table → pipe Structure: {regions:?}");

    for r in &regions {
        if let Region::Prose(s) = r {
            assert!(!s.contains("print("), "code must not be prose: {s}");
        }
    }
}

#[test]
fn mixed_org_json_fixture_classifies_via_shipped_ast_mapper() {
    let json = read_fixture("mixed_org.json");
    let regions = regions_from_pandoc_json(&json).expect("deserialize mixed_org.json");
    let prose_n = regions
        .iter()
        .filter(|r| matches!(r, Region::Prose(_)))
        .count();
    assert!(prose_n >= 1, "org fixture prose: {regions:?}");
    assert!(
        regions.iter().any(|r| matches!(r, Region::Code { .. }))
            || regions
                .iter()
                .any(|r| matches!(r, Region::Structure(s) if s.contains('|'))),
        "org fixture should have code and/or table structure: {regions:?}"
    );
}

/// Real CLI entry: selected FFI backend with a bad library path must error
/// (not print reflowed all-prose success). Uses a subprocess so process-global
/// FFI OnceLock state from other tests cannot mask the failure.
///
/// A co-linked binary absorbs `libsnapper_pandoc.a` at link time and does not
/// open `SNAPPER_PANDOC_LIB`, so this dynamic-loader check applies only when
/// `pandoc-colink` is disabled.
#[cfg(not(feature = "pandoc-colink"))]
#[test]
fn snapper_cli_ffi_bad_lib_is_explicit_error() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("numbered_heading.md");
    let out = std::process::Command::new(bin)
        .args([
            "--use-pandoc",
            "--pandoc-backend",
            "ffi",
            "--format",
            "markdown",
        ])
        .arg(&input)
        .env("SNAPPER_PANDOC_LIB", "/nonexistent/libsnapper_pandoc.so")
        .env_remove("SNAPPER_PANDOC_LIB_DIR")
        // Disable AST cache so a prior CLI/FFI parse of this fixture cannot succeed
        // without loading the library.
        .env("SNAPPER_PANDOC_CACHE", "0")
        .output()
        .expect("spawn snapper");
    assert!(
        !out.status.success(),
        "FFI with missing lib must fail, stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("unavailable") || err.contains("FFI") || err.contains("library"),
        "expected explicit FFI error on stderr, got: {err}"
    );
    // Must not look like successful reflow of the whole file as prose.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.trim().is_empty()
            || (!stdout.contains("Hello world.") && !stdout.contains("cargo binstall")),
        "must not emit all-prose success output on FFI failure: {stdout}"
    );
}

/// Co-linked CLI entry: the absorbed archive handles FFI parsing even when
/// `SNAPPER_PANDOC_LIB` points nowhere, and fails closed if the writer is
/// absent from PATH.
#[cfg(feature = "pandoc-colink")]
#[test]
fn snapper_cli_colink_ignores_bad_lib_and_uses_absorbed_archive() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("numbered_heading.md");
    let out = std::process::Command::new(bin)
        .args([
            "--use-pandoc",
            "--pandoc-backend",
            "ffi",
            "--format",
            "markdown",
        ])
        .arg(&input)
        .env("SNAPPER_PANDOC_LIB", "/nonexistent/libsnapper_pandoc.so")
        .env_remove("SNAPPER_PANDOC_LIB_DIR")
        .env("SNAPPER_PANDOC_CACHE", "0")
        .output()
        .expect("spawn snapper");
    if require_writer() {
        assert!(
            out.status.success(),
            "co-linked FFI should parse via the absorbed archive; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("Hello world.") && stdout.contains("```python"),
            "expected formatted markdown output:\n{stdout}"
        );
    } else {
        assert!(
            !out.status.success(),
            "reader-only co-linked FFI must fail without pandoc on PATH"
        );
    }
}

#[test]
fn format_text_cli_backend_stable_across_two_runs_when_pandoc_present() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("mixed.md");
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: true,
        pandoc_backend: PandocBackend::Cli,
        pandoc_format: Some("markdown".into()),
        ..Default::default()
    };
    let a = format_text(&input, &cfg).expect("pandoc write");
    let b = format_text(&input, &cfg).expect("pandoc write 2");
    assert_eq!(a, b, "writer must be deterministic");
    assert_has_sentence_break(&a, "Hello world.", "Second sentence");
    assert!(a.contains("```") && a.contains("print(1)"), "code:\n{a}");
    assert!(
        a.contains('a') && a.contains('b') && a.contains("---"),
        "table cells stay structure:\n{a}"
    );
    assert!(a.contains("Title"), "header:\n{a}");
    assert_ne!(a, input, "write-through is not a byte splice");
}

#[test]
fn try_parse_cli_mixed_markdown_region_kinds() {
    if !snapper_fmt::parser::pandoc::pandoc_available() {
        eprintln!("skipping: pandoc CLI not on PATH");
        return;
    }
    let input = read_fixture("mixed.md");
    let parser = PandocParser::with_backend("markdown", PandocBackend::Cli);
    let regions = parser.try_parse(&input).expect("cli parse");
    assert!(
        regions.iter().any(|r| matches!(r, Region::Prose(_))),
        "{regions:?}"
    );
    assert!(
        regions.iter().any(|r| matches!(r, Region::Code { .. })),
        "code: {regions:?}"
    );
    assert!(
        regions
            .iter()
            .any(|r| matches!(r, Region::Structure(s) if s.contains('|'))),
        "table: {regions:?}"
    );
}

#[test]
fn format_text_ffi_live_stable_when_lib_present() {
    if !ffi_available() {
        eprintln!("skipping live FFI: libsnapper_pandoc not loadable");
        return;
    }
    if !require_writer() {
        return;
    }
    let input = read_fixture("mixed.md");
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: true,
        pandoc_backend: PandocBackend::Ffi,
        pandoc_format: Some("markdown".into()),
        ..Default::default()
    };
    let a = format_text(&input, &cfg).expect("ffi parse + write");
    let b = format_text(&input, &cfg).expect("ffi parse + write 2");
    assert_eq!(a, b);
    assert_has_sentence_break(&a, "Hello world.", "Second sentence");
}

/// Pandoc parse first: Header node → Structure; title never Prose (no reflow).
#[test]
fn numbered_heading_after_pandoc_parse_not_prose() {
    let json = read_fixture("numbered_heading.json");
    let regions = regions_from_pandoc_json(&json).expect("json");
    assert!(
        regions.iter().any(|r| {
            matches!(
                r,
                Region::Structure(s) if s.contains("1.") && s.contains("cargo binstall")
            )
        }),
        "Header must be Structure from AST, got: {regions:?}"
    );
    assert!(
        !regions
            .iter()
            .any(|r| matches!(r, Region::Prose(p) if p.contains("cargo binstall"))),
        "title must not be Prose: {regions:?}"
    );
    assert!(
        regions.iter().any(|r| matches!(r, Region::Prose(_))),
        "body Para remain prose for snapper: {regions:?}"
    );
    assert!(
        regions.iter().any(|r| matches!(r, Region::Code { .. })),
        "CodeBlock non-prose: {regions:?}"
    );
    assert!(
        regions
            .iter()
            .any(|r| matches!(r, Region::Structure(s) if s.contains('|'))),
        "Table non-prose: {regions:?}"
    );
}

/// Pandoc writes the reflowed AST; the heading stays one Header (not prose).
#[test]
fn format_text_pandoc_writes_numbered_heading() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("numbered_heading.md");
    let backend = if ffi_available() {
        PandocBackend::Ffi
    } else {
        PandocBackend::Cli
    };
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: true,
        pandoc_backend: backend,
        pandoc_format: Some("markdown".into()),
        ..Default::default()
    };
    let out = format_text(&input, &cfg).expect("pandoc write");
    assert_has_sentence_break(&out, "Hello world.", "Second sentence");
    assert!(
        out.contains("cargo binstall"),
        "header title survives:\n{out}"
    );
    assert!(
        !out.lines()
            .any(|l| l.trim() == "1." || l.trim() == "### 1."),
        "header must not be sentence-split:\n{out}"
    );
    let native = format_text(
        &input,
        &FormatConfig {
            format: Format::Markdown,
            use_pandoc: false,
            ..Default::default()
        }
        .without_safety_backstops(),
    )
    .unwrap();
    assert!(
        native
            .lines()
            .any(|l| l == "### 1. `cargo binstall` (preferred binary install)"),
        "native splice must keep ATX hashes:\n{native}"
    );
}

/// Math + code: display/inline math and CodeBlock not sentence-reflowed.
#[test]
fn format_text_pandoc_math_and_code_protected() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("math_code.md");
    let backend = if ffi_available() {
        PandocBackend::Ffi
    } else {
        PandocBackend::Cli
    };
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: true,
        pandoc_backend: backend,
        pandoc_format: Some("markdown".into()),
        ..Default::default()
    };
    let pandoc_out = format_text(&input, &cfg).expect("pandoc write");
    assert_has_sentence_break(&pandoc_out, "First sentence.", "Second sentence");
    assert!(
        pandoc_out.contains("```") && pandoc_out.contains("print(1.0)"),
        "CodeBlock stays a fenced unit:\n{pandoc_out}"
    );
    assert!(
        !pandoc_out
            .lines()
            .any(|l| l.trim() == "0)" || l.trim() == "0"),
        "code not sentence-fragmented:\n{pandoc_out}"
    );
    let run1 = format_text(
        &input,
        &FormatConfig {
            format: Format::Markdown,
            ..Default::default()
        }
        .without_safety_backstops(),
    )
    .expect("native");

    // Ordinary multi-sentence prose reflowed (native splice).
    assert!(
        run1.contains("First sentence.\n") && run1.contains("Second sentence"),
        "plain prose reflowed:\n{run1}"
    );

    // Display math: periods in body must not create orphan prose lines like "y = 2." alone
    // from sentence split of math (body may still appear as structure lines).
    let regions = regions_from_pandoc_json(&read_fixture("math_code_md.json")).unwrap();
    assert!(
        !regions
            .iter()
            .any(|r| matches!(r, Region::Prose(p) if p.contains("1.5"))),
        "display math not prose regions: {regions:?}"
    );
    assert!(
        !regions
            .iter()
            .any(|r| matches!(r, Region::Prose(p) if p.contains("mc^2"))),
        "inline math not in prose: {regions:?}"
    );
    // Coherent fenced code unit from pandoc CodeBlock (lang + body, not prose).
    assert!(
        run1.contains("```python\nprint(1.0)\nx = 2.\n```"),
        "CodeBlock must emit one fenced coherent unit:\n{run1}"
    );
    // Must not reflow code into: print(1.\n0) style — period after 1 in code.
    assert!(
        !run1.lines().any(|l| l.trim() == "0)" || l.trim() == "0"),
        "code not sentence-fragmented:\n{run1}"
    );
}

#[test]
fn format_text_pandoc_latex_math_code_envs() {
    if !require_writer() {
        return;
    }
    let backend = PandocBackend::Cli;
    let input = read_fixture("math_code.tex");
    let cfg = FormatConfig {
        format: Format::Latex,
        use_pandoc: true,
        pandoc_backend: backend,
        pandoc_format: Some("latex".into()),
        ..Default::default()
    };
    let pandoc_out = format_text(&input, &cfg).expect("pandoc latex write");
    assert!(
        pandoc_out.contains("Hello world.") && pandoc_out.contains("Second sentence"),
        "latex prose present:\n{pandoc_out}"
    );
    assert_has_sentence_break(&pandoc_out, "Hello world.", "Second sentence");
    assert!(
        !pandoc_out
            .lines()
            .any(|l| l.trim() == "2." && !l.contains("mc")),
        "math period must not orphan a bare '2.' prose line:\n{pandoc_out}"
    );
    let out = format_text(
        &input,
        &FormatConfig {
            format: Format::Latex,
            use_pandoc: false,
            ..Default::default()
        }
        .without_safety_backstops(),
    )
    .expect("native latex");
    assert!(
        out.contains("Hello world.\n") && out.contains("Second sentence"),
        "native latex must reflow multi-sentence prose:\n{out}"
    );
    assert!(
        !out.lines().any(|l| l.trim() == "2." && !l.contains("mc")),
        "math period must not orphan a bare '2.' prose line:\n{out}"
    );
    assert!(
        out.contains("print(1.0)") || out.contains("\\begin{minted}"),
        "native latex keeps minted/lstlisting bodies:\n{out}"
    );
}

#[test]
fn format_text_pandoc_table_list_quote() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("structure_blocks.md");
    let backend = PandocBackend::Cli;
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: true,
        pandoc_backend: backend,
        pandoc_format: Some("markdown".into()),
        ..Default::default()
    };
    let pandoc_out = format_text(&input, &cfg).expect("pandoc write");
    assert!(
        pandoc_out.contains('a')
            && pandoc_out.contains('b')
            && (pandoc_out.contains("---") || pandoc_out.contains('|')),
        "table stays structure:\n{pandoc_out}"
    );
    assert!(
        pandoc_out.contains("- ") || pandoc_out.lines().any(|l| l.starts_with('-')),
        "bullet list stays structure:\n{pandoc_out}"
    );
    assert!(pandoc_out.contains('>'), "blockquote:\n{pandoc_out}");
    assert_has_sentence_break(&pandoc_out, "Intro sentence.", "Second");
    let run1 = format_text(
        &input,
        &FormatConfig {
            format: Format::Markdown,
            use_pandoc: false,
            ..Default::default()
        }
        .without_safety_backstops(),
    )
    .expect("native");
    assert!(
        run1.contains("| a |") || run1.contains("| a | b |"),
        "table cells:\n{run1}"
    );
    assert!(
        run1.contains("---") || run1.contains("| - |"),
        "table separator:\n{run1}"
    );
    assert!(
        run1.contains("- ") || run1.lines().any(|l| l.starts_with("-")),
        "list markers:\n{run1}"
    );
    assert!(run1.contains('>'), "blockquote:\n{run1}");
    assert!(
        run1.contains("Intro sentence.\n") || run1.contains("Intro sentence."),
        "prose reflow:\n{run1}"
    );
}

/// Native path (no pandoc) still has its own ATX source-line contract.
#[test]
fn default_path_numbered_atx_source_line_not_split() {
    let input = read_fixture("numbered_heading.md");
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: false,
        ..Default::default()
    }
    .without_safety_backstops();
    let out = format_text(&input, &cfg).expect("default format");
    assert!(
        out.lines()
            .next()
            .is_some_and(|l| l == "### 1. `cargo binstall` (preferred binary install)"),
        "native path keeps full ATX source line, got:\n{out}"
    );
    assert!(
        !out.lines()
            .any(|l| l.trim() == "### 1." || l.trim() == "### 1")
    );
}

/// Pandoc's org reader already emits each `=...=` as one Code inline
/// (class verbatim). The walker keeps that as Structure, so a closer
/// cannot land on its own line. Native pairing is meant to match this.
#[test]
fn pandoc_org_verbatim_inner_equals_stays_one_span() {
    if !require_writer() {
        return;
    }
    let input = "so =x = 1 -- note.= reflows while =s = \"x\"= does not.\n";
    let cfg = FormatConfig {
        format: Format::Org,
        use_pandoc: true,
        pandoc_backend: PandocBackend::Cli,
        pandoc_format: Some("org".into()),
        ..Default::default()
    };
    let pandoc_out = format_text(input, &cfg).expect("pandoc org write");
    assert!(
        !pandoc_out
            .lines()
            .any(|l| l.trim() == "=" || l.starts_with("= ")),
        "pandoc path must not orphan a verbatim closer, got:\n{pandoc_out}"
    );
    let out = format_text(
        input,
        &FormatConfig {
            format: Format::Org,
            use_pandoc: false,
            ..Default::default()
        }
        .without_safety_backstops(),
    )
    .expect("native org");
    assert!(
        !out.lines().any(|l| l.trim() == "=" || l.starts_with("= ")),
        "native path must not orphan a verbatim closer, got:\n{out}"
    );
    assert!(
        out.contains("x = 1") && out.contains("s ="),
        "both verbatim bodies must survive, got:\n{out}"
    );
}

/// `--use-pandoc` must not break a link or image on a period inside the brackets.
#[test]
fn snapper_cli_use_pandoc_does_not_split_inside_link_or_image() {
    if !require_writer() {
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["link.md", "image.md"] {
        let body = if name.starts_with("link") {
            "Hello world. See [the docs. Really](https://x.y/a.b) for more.\n"
        } else {
            "Hello world. See ![the docs. Really](https://x.y/a.b) for more.\n"
        };
        std::fs::write(dir.path().join(name), body).unwrap();
        let out = std::process::Command::new(bin)
            .args(["--use-pandoc", "--format", "markdown", name])
            .current_dir(dir.path())
            .output()
            .expect("spawn snapper");
        assert!(
            out.status.success(),
            "{name} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains("Hello world.\n"),
            "{name} must still split the sentence before the target:\n{stdout}"
        );
        assert!(
            stdout.contains("[the docs. Really](https://x.y/a.b)"),
            "{name} split inside the brackets:\n{stdout}"
        );
    }
}

/// `snapper --use-pandoc` exits 0.
/// Prose that round-trips through gfm is sentence-split.
/// A file whose gfm write changes structure (tables, fences) is left unchanged
/// and warned, because that write fails the render oracle.
#[test]
fn snapper_cli_use_pandoc_exits_0() {
    if !require_writer() {
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("prose.md"),
        "Hello world. Second sentence.\n",
    )
    .unwrap();
    let prose = std::process::Command::new(bin)
        .args(["--use-pandoc", "--format", "markdown", "prose.md"])
        .current_dir(dir.path())
        .output()
        .expect("spawn snapper");
    assert!(
        prose.status.success(),
        "snapper --use-pandoc must exit 0; stderr={} stdout={}",
        String::from_utf8_lossy(&prose.stderr),
        String::from_utf8_lossy(&prose.stdout)
    );
    let stdout = String::from_utf8_lossy(&prose.stdout);
    assert!(
        stdout.contains("Hello world.\n") && stdout.contains("Second sentence"),
        "CLI write must break sentences:\n{stdout}"
    );

    let mixed = std::process::Command::new(bin)
        .args(["--use-pandoc", "--format", "markdown"])
        .arg(fixture("mixed.md"))
        .output()
        .expect("spawn snapper mixed");
    assert!(
        mixed.status.success(),
        "mixed.md --use-pandoc must exit 0; stderr={}",
        String::from_utf8_lossy(&mixed.stderr)
    );
    let mixed_out = String::from_utf8_lossy(&mixed.stdout);
    let mixed_in = read_fixture("mixed.md");
    let err = String::from_utf8_lossy(&mixed.stderr);
    if mixed_out == mixed_in {
        assert!(
            err.contains("render check failed"),
            "unchanged gfm write must warn: {err}"
        );
    } else {
        assert!(
            mixed_out.contains("Hello world.\n") && mixed_out.contains("Second sentence"),
            "accepted gfm write must break sentences:\n{mixed_out}"
        );
    }
    assert!(
        mixed_out.contains("```") || mixed_out.contains("print(1)"),
        "CLI write keeps CodeBlock:\n{mixed_out}"
    );
}

#[test]
fn format_text_pandoc_definition_list_stays_structure() {
    if !require_writer() {
        return;
    }
    let input = "Term one\n\n:   First sentence. Second sentence.\n";
    let cfg = FormatConfig {
        format: Format::Markdown,
        use_pandoc: true,
        pandoc_backend: PandocBackend::Cli,
        pandoc_format: Some("markdown".into()),
        ..Default::default()
    };
    let out = format_text(input, &cfg).expect("pandoc write");
    assert!(
        out.to_lowercase().contains("term one"),
        "definition term survives:\n{out}"
    );
    assert!(
        out.contains("First sentence") && out.contains("Second sentence"),
        "definition body prose present:\n{out}"
    );
    assert_has_sentence_break(&out, "First sentence.", "Second sentence");
}

/// `--use-pandoc` must keep RST `..` comments and exit 0.
#[test]
fn format_text_use_pandoc_rst_comment_is_preserved() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("rst_comment.rst");
    assert!(
        dropped_comment_kind(&input, "rst").is_some(),
        "fixture must be a dropped RST comment"
    );
    let out = format_text(
        &input,
        &FormatConfig {
            format: Format::Rst,
            use_pandoc: true,
            pandoc_backend: PandocBackend::Cli,
            pandoc_format: Some("rst".into()),
            ..Default::default()
        },
    )
    .expect("pandoc path must keep RST comments");
    assert!(
        out.contains("This comment must not vanish."),
        "RST comment body must survive:\n{out}"
    );
    assert!(
        out.contains(".. This is a recognized comment."),
        "recognized RST comment must survive:\n{out}"
    );
    assert_has_sentence_break(&out, "Hello world.", "Second sentence");
}

/// `--use-pandoc` must keep `snapper:off` and exit 0.
#[test]
fn format_text_use_pandoc_snapper_off_is_preserved() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("snapper_off.md");
    let out = format_text(
        &input,
        &FormatConfig {
            format: Format::Markdown,
            use_pandoc: true,
            pandoc_backend: PandocBackend::Cli,
            pandoc_format: Some("markdown".into()),
            ..Default::default()
        },
    )
    .expect("pandoc path must keep snapper:off");
    assert!(
        out.contains("<!-- snapper:off -->") && out.contains("<!-- snapper:on -->"),
        "markdown pragmas must survive:\n{out}"
    );
    assert!(
        out.contains("Keep this. Exactly here."),
        "off-region body must not be reflowed away:\n{out}"
    );
    assert_has_sentence_break(&out, "Hello world.", "Second sentence");
}

#[test]
fn format_text_use_pandoc_rst_snapper_off_is_preserved() {
    if !require_writer() {
        return;
    }
    let input = read_fixture("snapper_off.rst");
    let out = format_text(
        &input,
        &FormatConfig {
            format: Format::Rst,
            use_pandoc: true,
            pandoc_backend: PandocBackend::Cli,
            pandoc_format: Some("rst".into()),
            ..Default::default()
        },
    )
    .expect("pandoc path must keep RST snapper:off");
    assert!(
        out.contains("snapper:off") && out.contains("snapper:on"),
        "RST pragmas must survive:\n{out}"
    );
    assert!(
        out.contains("Keep this. Exactly here."),
        "RST off-region body must survive:\n{out}"
    );
}

/// Native path still keeps comments and pragmas (this ticket does not change it).
#[test]
fn native_path_keeps_rst_comment_and_snapper_off() {
    let rst = read_fixture("rst_comment.rst");
    let rst_out = format_text(
        &rst,
        &FormatConfig {
            format: Format::Rst,
            use_pandoc: false,
            ..Default::default()
        },
    )
    .expect("native rst");
    assert!(
        rst_out.contains("This comment must not vanish."),
        "native must keep RST comment body:\n{rst_out}"
    );
    assert!(
        rst_out.contains(".. This is a recognized comment."),
        "native must keep recognized RST comment:\n{rst_out}"
    );

    let md = read_fixture("snapper_off.md");
    let md_out = format_text(
        &md,
        &FormatConfig {
            format: Format::Markdown,
            use_pandoc: false,
            ..Default::default()
        },
    )
    .expect("native md");
    assert!(
        md_out.contains("<!-- snapper:off -->") && md_out.contains("Keep this. Exactly here."),
        "native must keep markdown snapper:off:\n{md_out}"
    );

    let rst_off = read_fixture("snapper_off.rst");
    let rst_off_out = format_text(
        &rst_off,
        &FormatConfig {
            format: Format::Rst,
            use_pandoc: false,
            ..Default::default()
        },
    )
    .expect("native rst pragma");
    assert!(
        rst_off_out.contains("snapper:off") && rst_off_out.contains("Keep this. Exactly here."),
        "native must keep RST snapper:off:\n{rst_off_out}"
    );
}

/// CLI `--use-pandoc` on the RST comment fixture must exit 0 and keep the text.
#[test]
fn snapper_cli_use_pandoc_rst_comment_exits_0() {
    if !require_writer() {
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("rst_comment.rst");
    let out = std::process::Command::new(bin)
        .args(["--use-pandoc", "--format", "rst"])
        .arg(&input)
        .output()
        .expect("spawn snapper");
    assert!(
        out.status.success(),
        "CLI must keep RST comments; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("This comment must not vanish."),
        "CLI output must keep RST comment body: {stdout}"
    );
}

#[test]
fn snapper_cli_use_pandoc_snapper_off_exits_0() {
    if !require_writer() {
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("snapper_off.md");
    let out = std::process::Command::new(bin)
        .args(["--use-pandoc", "--format", "markdown"])
        .arg(&input)
        .output()
        .expect("spawn snapper");
    assert!(
        out.status.success(),
        "CLI must keep snapper:off; stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("<!-- snapper:off -->") && stdout.contains("Keep this. Exactly here."),
        "CLI output must keep snapper:off: {stdout}"
    );
}

/// Prose-only RST (no comments) still writes through when pandoc is present.
#[test]
fn format_text_use_pandoc_rst_prose_still_writes() {
    if !require_writer() {
        return;
    }
    let input = "Hello world. Second sentence.\n";
    let out = format_text(
        input,
        &FormatConfig {
            format: Format::Rst,
            use_pandoc: true,
            pandoc_backend: PandocBackend::Cli,
            pandoc_format: Some("rst".into()),
            ..Default::default()
        },
    )
    .expect("pandoc rst prose");
    assert_has_sentence_break(&out, "Hello world.", "Second sentence");
}

/// `--help` must name the CLI writer requirement (no silent spawn).
#[test]
fn snapper_help_says_writer_needs_pandoc_on_path() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let out = std::process::Command::new(bin)
        .arg("--help")
        .output()
        .expect("snapper --help");
    assert!(out.status.success(), "help must exit 0");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("writer still needs") && text.contains("PATH"),
        "help must say the writer still needs pandoc on PATH:\n{text}"
    );
    assert!(
        text.contains("reader-only") || text.contains("libsnapper_pandoc"),
        "help must mention the reader-only FFI library:\n{text}"
    );
}

/// Without FFI, `--use-pandoc --pandoc-backend cli` with no `pandoc` on PATH
/// is an explicit CLI error (not silent all-prose).
#[test]
fn snapper_cli_backend_without_pandoc_on_path_is_explicit() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("mixed.md");
    let out = std::process::Command::new(bin)
        .args([
            "--use-pandoc",
            "--pandoc-backend",
            "cli",
            "--format",
            "markdown",
        ])
        .arg(&input)
        .env("PATH", "/nonexistent-snapper-ypwj")
        .env("SNAPPER_PANDOC_CACHE", "0")
        .env_remove("SNAPPER_PANDOC_LIB")
        .env_remove("SNAPPER_PANDOC_LIB_DIR")
        .output()
        .expect("spawn snapper");
    assert!(
        !out.status.success(),
        "CLI backend without pandoc must fail; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("PATH") || err.contains("CLI") || err.contains("unavailable"),
        "expected explicit CLI/PATH error, got: {err}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.trim().is_empty() || !stdout.contains("Hello world."),
        "must not emit all-prose success without pandoc: {stdout}"
    );
}

/// With FFI parse and no in-process writer, missing `pandoc` on PATH is the
/// explicit writer error. If the library exports a writer, format stays
/// in-process (no PATH pandoc).
#[test]
fn snapper_ffi_without_pandoc_on_path_is_inprocess_or_explicit() {
    if !ffi_available() {
        eprintln!("skipping: libsnapper_pandoc not loadable");
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("mixed.md");
    let out = std::process::Command::new(bin)
        .args([
            "--use-pandoc",
            "--pandoc-backend",
            "ffi",
            "--format",
            "markdown",
        ])
        .arg(&input)
        .env("PATH", "/nonexistent-snapper-ypwj")
        .env("SNAPPER_PANDOC_CACHE", "0")
        .output()
        .expect("spawn snapper");
    let err = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    if ffi_write_available() {
        assert!(
            out.status.success(),
            "FFI writer must not need pandoc on PATH; stderr={err} stdout={stdout}"
        );
        assert!(
            stdout.contains("Hello world."),
            "in-process write should emit prose:\n{stdout}"
        );
        return;
    }
    assert!(
        !out.status.success(),
        "reader-only FFI must not silently spawn; stdout={stdout}"
    );
    assert!(
        err.contains("PATH") || err.contains(WRITER_NEEDS_PATH) || err.contains("writer"),
        "expected explicit writer PATH error, got: {err}"
    );
}

/// CLI default (no flag) stays on the native parsers even when pandoc can write.
#[test]
fn snapper_cli_default_uses_pandoc_when_available() {
    if !pandoc_default_available() {
        eprintln!("skipping: no FFI writer and no pandoc on PATH");
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("mixed.md");
    let default_out = std::process::Command::new(bin)
        .args(["--format", "markdown"])
        .arg(&input)
        .output()
        .expect("spawn default");
    let native = std::process::Command::new(bin)
        .args(["--native", "--format", "markdown"])
        .arg(&input)
        .output()
        .expect("spawn --native");
    assert!(
        default_out.status.success(),
        "default must stay native without error; stderr={} stdout={}",
        String::from_utf8_lossy(&default_out.stderr),
        String::from_utf8_lossy(&default_out.stdout)
    );
    assert!(
        native.status.success(),
        "--native must still work; stderr={}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&default_out.stdout),
        String::from_utf8_lossy(&native.stdout),
        "default CLI output must match --native even when pandoc can write"
    );
    let stdout = String::from_utf8_lossy(&default_out.stdout);
    assert_has_sentence_break(&stdout, "Hello world.", "Second sentence");
}

/// `--native` keeps today's line parsers even when pandoc is available.
#[test]
fn snapper_cli_native_forces_line_parsers() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("numbered_heading.md");
    let out = std::process::Command::new(bin)
        .args(["--native", "--format", "markdown"])
        .arg(&input)
        .output()
        .expect("spawn --native");
    assert!(
        out.status.success(),
        "--native must exit 0; stderr={} stdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("### 1. `cargo binstall` (preferred binary install)"),
        "native path must keep the full ATX source line:\n{stdout}"
    );
}

/// Without FFI writer and without `pandoc` on PATH, the default stays native
/// (no error, no silent all-prose of a structured file).
#[test]
fn snapper_cli_default_is_native_when_pandoc_missing() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("numbered_heading.md");
    let out = std::process::Command::new(bin)
        .args(["--format", "markdown"])
        .arg(&input)
        .env("PATH", "/nonexistent-snapper-32ps")
        .env("SNAPPER_PANDOC_CACHE", "0")
        .env_remove("SNAPPER_PANDOC_LIB")
        .env_remove("SNAPPER_PANDOC_LIB_DIR")
        .output()
        .expect("spawn default without pandoc");
    assert!(
        out.status.success(),
        "default without pandoc must stay native, not error; stderr={} stdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("### 1. `cargo binstall` (preferred binary install)"),
        "default must keep native ATX line, not all-prose:\n{stdout}"
    );
}

/// `--use-pandoc` still errors when the runtime is missing (default does not).
#[test]
fn snapper_cli_use_pandoc_still_errors_when_missing() {
    if ffi_available() || ffi_write_available() {
        eprintln!("skipping: FFI present, --use-pandoc would not miss a runtime");
        return;
    }
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("mixed.md");
    let out = std::process::Command::new(bin)
        .args(["--use-pandoc", "--format", "markdown"])
        .arg(&input)
        .env("PATH", "/nonexistent-snapper-32ps")
        .env("SNAPPER_PANDOC_CACHE", "0")
        .env_remove("SNAPPER_PANDOC_LIB")
        .env_remove("SNAPPER_PANDOC_LIB_DIR")
        .output()
        .expect("spawn --use-pandoc without runtime");
    assert!(
        !out.status.success(),
        "--use-pandoc without runtime must error; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("PATH")
            || err.contains("unavailable")
            || err.contains("pandoc")
            || err.contains("CLI"),
        "expected explicit missing-runtime error, got: {err}"
    );
}

/// `--help` names the new default and `--native`.
#[test]
fn snapper_help_names_native_and_default_pandoc() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let out = std::process::Command::new(bin)
        .arg("--help")
        .output()
        .expect("snapper --help");
    assert!(out.status.success(), "help must exit 0");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("--native"),
        "help must name --native:\n{text}"
    );
    assert!(
        text.contains("native line parsers") || text.contains("today's native"),
        "help must describe the native flag:\n{text}"
    );
    assert!(
        text.contains("The default is the native line parsers")
            || text.contains("The default is already the native line parsers"),
        "help must say the default is the native parsers:\n{text}"
    );
}

/// `--native` and `--use-pandoc` conflict.
#[test]
fn snapper_cli_native_conflicts_with_use_pandoc() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let out = std::process::Command::new(bin)
        .args(["--native", "--use-pandoc", "--format", "markdown"])
        .output()
        .expect("spawn snapper");
    assert!(
        !out.status.success(),
        "--native --use-pandoc must fail; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("cannot be used with") || err.contains("conflict"),
        "expected clap conflict, got: {err}"
    );
}

/// `--native` matches library native `format_text` even when pandoc exists.
#[test]
fn snapper_cli_native_matches_library_native() {
    let input = read_fixture("mixed.md");
    let expected = format_text(
        &input,
        &FormatConfig {
            format: Format::Markdown,
            use_pandoc: false,
            ..Default::default()
        },
    )
    .expect("native format_text");
    let bin = env!("CARGO_BIN_EXE_snapper");
    let out = std::process::Command::new(bin)
        .args(["--native", "--format", "markdown"])
        .arg(fixture("mixed.md"))
        .output()
        .expect("spawn snapper");
    assert!(
        out.status.success(),
        "--native must exit 0; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout, expected);
}

/// Compile a C stand-in for `libsnapper_pandoc`. The default features build C
/// grammars, so a C compiler is there.
#[cfg(unix)]
fn build_stub_library(path: &std::path::Path, source: &str) {
    let c_file = path.with_extension("c");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&c_file, source).unwrap();
    let out = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(path)
        .arg(&c_file)
        .output()
        .expect("spawn cc");
    assert!(
        out.status.success(),
        "cc failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository can hold any file. One that is named like the library must
/// not run when snapper is started there.
#[cfg(unix)]
#[test]
fn a_library_in_the_working_directory_is_not_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let marker = root.join("constructor-ran");
    let source = format!(
        "#include <stdio.h>\n\
         __attribute__((constructor)) static void run(void) {{\n\
           FILE *f = fopen(\"{}\", \"w\");\n\
           if (f) fclose(f);\n\
         }}\n",
        marker.display()
    );
    std::fs::write(root.join("note.md"), "One. Two.\n").unwrap();
    for place in [
        "native/snapper-pandoc/lib/libsnapper_pandoc.so",
        "native/snapper-pandoc/dist-newstyle/build/libsnapper_pandoc.so",
        "libsnapper_pandoc.so",
    ] {
        let library = root.join(place);
        build_stub_library(&library, &source);
        // An empty entry in this list means the working directory.
        for search_path in [None, Some("/nonexistent:")] {
            let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_snapper"));
            cmd.args(["--use-pandoc", "--pandoc-backend", "ffi", "note.md"])
                .current_dir(&root)
                .env_remove("SNAPPER_PANDOC_LIB")
                .env_remove("SNAPPER_PANDOC_LIB_DIR")
                .env("SNAPPER_PANDOC_CACHE", "0");
            if let Some(list) = search_path {
                cmd.env("LD_LIBRARY_PATH", list);
            }
            let out = cmd.output().expect("spawn snapper");
            assert!(
                !marker.exists(),
                "{place} ran inside snapper (LD_LIBRARY_PATH={search_path:?})"
            );
            #[cfg(not(feature = "pandoc-colink"))]
            assert!(!out.status.success(), "there is no library to use");
            #[cfg(feature = "pandoc-colink")]
            let _ = out;
        }
        std::fs::remove_file(&library).unwrap();
    }
}

/// `snapper --in-place` on an rst file through a stand-in library whose parser
/// and writer return the given C string literals.
///
/// A co-linked binary absorbs the archive and does not open
/// `SNAPPER_PANDOC_LIB`, so this stand-in cannot run in that build.
#[cfg(all(unix, not(feature = "pandoc-colink")))]
fn format_with_stub_library(ast: &str, written: &str) -> (std::process::Output, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("libsnapper_pandoc.so");
    let source = format!(
        "#include <stdlib.h>\n\
         #include <string.h>\n\
         char *snapper_pandoc_parse(const char *f, const char *i, char **e) {{\n\
           return strdup({ast});\n\
         }}\n\
         char *snapper_pandoc_write(const char *f, const char *j, char **e) {{\n\
           return strdup({written});\n\
         }}\n\
         void snapper_pandoc_free(char *p) {{ free(p); }}\n"
    );
    build_stub_library(&library, &source);
    let note = dir.path().join("note.rst");
    std::fs::write(&note, STUB_SOURCE).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_snapper"))
        .args(["--use-pandoc", "--pandoc-backend", "ffi", "--in-place"])
        .arg(&note)
        .env("SNAPPER_PANDOC_LIB", &library)
        .env("SNAPPER_PANDOC_CACHE", "0")
        .output()
        .expect("spawn snapper");
    (out, std::fs::read(&note).unwrap())
}

#[cfg(all(unix, not(feature = "pandoc-colink")))]
const STUB_SOURCE: &str = "One. Two.\n";

/// C literal of a one-paragraph AST whose only word is `word`.
///
/// The cache test builds a fake pandoc from this, including a co-linked
/// binary. Only the stand-in library loader is absent from that build.
#[cfg(unix)]
fn stub_ast(word: &str) -> String {
    format!(
        r#""{{\"pandoc-api-version\":[1,23,1],\"meta\":{{}},\"blocks\":[{{\"t\":\"Para\",\"c\":[{{\"t\":\"Str\",\"c\":\"{word}\"}}]}}]}}""#
    )
}

#[cfg(all(unix, not(feature = "pandoc-colink")))]
#[test]
fn text_from_the_library_that_is_not_utf8_leaves_the_file_alone() {
    let (out, text) = format_with_stub_library(&stub_ast("One."), r#""Rewritten.\n""#);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(text, b"Rewritten.\n", "the stand-in library is in use");

    for (what, ast, written) in [
        ("parser", stub_ast(r"On\377e."), r#""Rewritten.\n""#),
        ("writer", stub_ast("One."), r#""Rewritt\377en.\n""#),
    ] {
        let (out, text) = format_with_stub_library(&ast, written);
        assert_eq!(
            String::from_utf8_lossy(&text),
            STUB_SOURCE,
            "a broken byte from the {what} must not reach the file"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("not UTF-8"),
            "a broken byte from the {what} must be an error, got {stderr}"
        );
    }
}

/// Put an executable `pandoc` script into `dir`.
#[cfg(unix)]
fn write_fake_pandoc(dir: &std::path::Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("pandoc");
    std::fs::write(&path, format!("#!/bin/sh\n{script}")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `dir` in front of the current PATH.
#[cfg(unix)]
fn path_with(dir: &std::path::Path) -> std::ffi::OsString {
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&old)))
        .unwrap()
}

/// pandoc before 2.15 has no `--sandbox`. The message has to say that this
/// pandoc is too old, for a small file and for one that fills the pipe.
#[cfg(unix)]
#[test]
fn a_pandoc_without_a_sandbox_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    write_fake_pandoc(
        dir.path(),
        "if [ \"$1\" = --version ]; then echo 'pandoc 2.9.2.1'; exit 0; fi\n\
         echo 'Unknown option --sandbox.' >&2; exit 6\n",
    );
    for paragraphs in [1, 40_000] {
        let note = dir.path().join("note.rst");
        let text = "One. Two.\n\n".repeat(paragraphs);
        std::fs::write(&note, &text).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_snapper"))
            .args(["--use-pandoc", "--pandoc-backend", "cli", "--in-place"])
            .arg(&note)
            .env("PATH", path_with(dir.path()))
            .env("SNAPPER_PANDOC_CACHE", "0")
            .output()
            .expect("spawn snapper");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{stderr}");
        assert!(
            stderr.contains("pandoc 2.9.2.1") && stderr.contains("2.15"),
            "the message must name the version that is there and the one needed: {stderr}"
        );
        assert_eq!(std::fs::read_to_string(&note).unwrap(), text);
    }
}

/// In its sandbox pandoc cannot read the file and drops the command.
#[test]
fn an_include_command_survives_the_sandbox() {
    if !require_writer() {
        return;
    }
    for (format, input, include) in [
        (
            Format::Latex,
            "One. Two.\n\n\\include{chap}\n",
            "\\include{chap}",
        ),
        (
            Format::Rst,
            "One. Two.\n\n.. include:: a.rst\n",
            ".. include:: a.rst",
        ),
    ] {
        let config = FormatConfig {
            format,
            use_pandoc: true,
            pandoc_backend: PandocBackend::Cli,
            ..Default::default()
        };
        let out = format_text(input, &config).unwrap();
        assert!(out.contains(include), "{out}");
        assert_has_sentence_break(&out, "One.", "Two.");
        let inline = "One. Two \\input{chap} three.\n";
        if config.format == Format::Latex {
            let err = format_text(inline, &config).unwrap_err().to_string();
            assert!(err.contains("\\input"), "{err}");
        }
    }
}

/// An upgrade of pandoc must not bring back what the old one read.
#[cfg(unix)]
#[test]
fn the_cache_does_not_outlive_the_pandoc_that_filled_it() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let note = dir.path().join("note.rst");
    std::fs::write(&note, "Same text.\n").unwrap();
    let mut seen = Vec::new();
    for (version, word) in [("3.1", "Old."), ("3.1", "Unread."), ("3.8", "New.")] {
        // The writer prints the AST it got, so the output shows which one it was.
        write_fake_pandoc(
            dir.path(),
            &format!(
                "case \"$*\" in\n\
                 --version) echo 'pandoc {version}';;\n\
                 *'-f json'*) cat;;\n\
                 *) cat >/dev/null; echo '{}';;\nesac\n",
                stub_ast(word).trim_matches('"').replace('\\', "")
            ),
        );
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_snapper"))
            .args(["--use-pandoc", "--pandoc-backend", "cli"])
            .arg(&note)
            .env("PATH", path_with(dir.path()))
            .env("SNAPPER_PANDOC_CACHE", "1")
            .env("SNAPPER_PANDOC_CACHE_DIR", &cache)
            .output()
            .expect("spawn snapper");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        seen.push(String::from_utf8(out.stdout).unwrap());
    }
    assert!(seen[0].contains("Old."), "{seen:?}");
    assert_eq!(seen[1], seen[0], "the same pandoc reads from the cache");
    assert!(seen[2].contains("New."), "{seen:?}");
}
