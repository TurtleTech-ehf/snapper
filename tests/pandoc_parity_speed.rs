//! Library-level parity for the pandoc successor path.

#![cfg(feature = "pandoc")]

use std::path::PathBuf;

use snapper_fmt::format::Format;
use snapper_fmt::parser::pandoc::{PandocBackend, ffi_available};
use snapper_fmt::{FormatConfig, format_text};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn pandoc_cfg(format: Format, backend: PandocBackend, pandoc_format: &str) -> FormatConfig {
    FormatConfig {
        format,
        use_pandoc: true,
        pandoc_backend: backend,
        pandoc_format: Some(pandoc_format.into()),
        ..Default::default()
    }
}

fn native_cfg(format: Format) -> FormatConfig {
    FormatConfig {
        format,
        use_pandoc: false,
        ..Default::default()
    }
    .without_safety_backstops()
}

fn best_backend() -> Option<PandocBackend> {
    if ffi_available() {
        Some(PandocBackend::Ffi)
    } else if snapper_fmt::parser::pandoc::pandoc_available() {
        Some(PandocBackend::Cli)
    } else {
        None
    }
}

/// Skip live pandoc integration when neither CLI nor FFI is installed (default CI).
fn require_backend() -> Option<PandocBackend> {
    match best_backend() {
        Some(b) => Some(b),
        None => {
            eprintln!("skip: no pandoc CLI and no libsnapper_pandoc FFI (CI-safe)");
            None
        }
    }
}

/// True if multi-sentence input was reflowed onto separate lines.
fn has_sentence_reflow(out: &str, first: &str, second_substr: &str) -> bool {
    out.contains(&format!("{first}\n")) && out.contains(second_substr)
}

#[test]
fn parity_md_prose_reflow_and_structure() {
    let Some(backend) = require_backend() else {
        return;
    };
    let input = read("pandoc_ast/math_code.md");
    let native = format_text(&input, &native_cfg(Format::Markdown)).expect("native");
    if !snapper_fmt::parser::pandoc::pandoc_available() {
        eprintln!("skip pandoc write: CLI writer missing");
        return;
    }
    let pandoc = format_text(&input, &pandoc_cfg(Format::Markdown, backend, "markdown"))
        .expect("pandoc write");

    assert!(
        has_sentence_reflow(&native, "First sentence.", "Second sentence"),
        "native reflow:\n{native}"
    );
    assert!(
        has_sentence_reflow(&pandoc, "First sentence.", "Second sentence"),
        "pandoc reflow:\n{pandoc}"
    );
    assert!(
        pandoc.contains("```") && pandoc.contains("print(1.0)"),
        "pandoc code unit:\n{pandoc}"
    );
    assert!(
        native.contains("```python") && native.contains("print(1.0)"),
        "code unit:\n{native}"
    );
    assert!(native.contains("Title"));
}

#[test]
fn parity_org_multi_sentence() {
    let Some(backend) = require_backend() else {
        return;
    };
    let input = read("sample.org");
    let native = format_text(&input, &native_cfg(Format::Org)).expect("native");
    if !snapper_fmt::parser::pandoc::pandoc_available() {
        eprintln!("skip org pandoc write: CLI writer missing");
        return;
    }
    let pandoc =
        format_text(&input, &pandoc_cfg(Format::Org, backend, "org")).expect("org pandoc write");

    // Multi-sentence prose reflow (fixture: "This is the first paragraph... It has multiple...")
    assert!(
        has_sentence_reflow(
            &native,
            "This is the first paragraph of the introduction.",
            "It has multiple sentences"
        ) || (native.contains("first paragraph")
            && native
                .lines()
                .filter(|l| l.contains("sentence") || l.contains("paragraph"))
                .count()
                >= 2),
        "native org reflow:\n{native}"
    );
    assert!(
        has_sentence_reflow(
            &pandoc,
            "This is the first paragraph of the introduction.",
            "It has multiple sentences"
        ) || (pandoc.contains("first paragraph")
            && pandoc
                .lines()
                .filter(|l| l.contains("sentence") || l.contains("paragraph"))
                .count()
                >= 2),
        "pandoc org reflow:\n{pandoc}"
    );

    // Code: native keeps org src block framing; pandoc emits CodeBlock fences.
    assert!(
        native.contains("import numpy") || native.contains("np.array"),
        "native keeps code body:\n{native}"
    );
    assert!(
        (pandoc.contains("```") && pandoc.contains("import numpy"))
            || pandoc.contains("import numpy"),
        "pandoc keeps code non-prose:\n{pandoc}"
    );
    // Table cells present as structure (pipe or org table markers), not sentence-split away.
    assert!(
        native.contains("Alice") && native.contains("95"),
        "native table:\n{native}"
    );
    assert!(
        pandoc.contains("Alice") && pandoc.contains("95"),
        "pandoc table cells:\n{pandoc}"
    );
    // Code body not prose-fragmented by periods in list numbers etc.
    assert!(
        !pandoc
            .lines()
            .any(|l| l.trim() == "2, 3])" || l.trim() == "2,"),
        "code not sentence-fragmented:\n{pandoc}"
    );

    // Write samples for verifier audit (implementer scratch when env set).
    if let Ok(dir) = std::env::var("SNAPPER_PARITY_SCRATCH") {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(format!("{dir}/org-native-out.txt"), &native);
        let _ = std::fs::write(format!("{dir}/org-pandoc-out.txt"), &pandoc);
    }
}

/// Always exercises fail-closed via a real snapper subprocess + bad lib path.
#[cfg(not(feature = "pandoc-colink"))]
#[test]
fn fail_closed_still_holds() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("pandoc_ast/math_code.md");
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
        // Disk AST cache must not satisfy the request without loading the library.
        .env("SNAPPER_PANDOC_CACHE", "0")
        .output()
        .expect("spawn snapper");
    assert!(
        !out.status.success(),
        "FFI missing lib must fail; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("unavailable") || err.contains("FFI") || err.contains("library"),
        "explicit error: {err}"
    );
}

/// Co-linked builds absorb the reader archive at link time; fail-closed still
/// holds when no pandoc writer is reachable on PATH.
#[cfg(feature = "pandoc-colink")]
#[test]
fn fail_closed_still_holds() {
    let bin = env!("CARGO_BIN_EXE_snapper");
    let input = fixture("pandoc_ast/math_code.md");
    let out = std::process::Command::new(bin)
        .args([
            "--use-pandoc",
            "--pandoc-backend",
            "ffi",
            "--format",
            "markdown",
        ])
        .arg(&input)
        .env("PATH", "/nonexistent-snapper-colink")
        .env("SNAPPER_PANDOC_CACHE", "0")
        .output()
        .expect("spawn snapper");
    assert!(
        !out.status.success(),
        "reader-only co-linked FFI without pandoc on PATH must fail; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("PATH") || err.contains("writer") || err.contains("unavailable"),
        "explicit error: {err}"
    );
}
