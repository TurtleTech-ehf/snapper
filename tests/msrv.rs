//! The declared toolchain has to be one darling can compile.
//!
//! rmcp-macros pulls darling 0.23, whose own `rust-version` is 1.88.
//! A crate MSRV of 1.85, or a CI job that never installs 1.88, disagrees
//! with that dependency.

use std::fs;
use std::path::Path;

#[test]
fn msrv_is_1_88_and_ci_agrees() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let rust_version = manifest
        .lines()
        .find(|line| line.trim_start().starts_with("rust-version"))
        .expect("Cargo.toml rust-version");
    assert!(
        rust_version.contains("\"1.88\""),
        "darling 0.23 needs Rust 1.88, got {rust_version}"
    );
    let pixi = fs::read_to_string(root.join("pixi.toml")).unwrap();
    assert!(
        pixi.contains(">=1.88"),
        "pixi.toml must ask for the same MSRV, got the rust line in:\n{pixi}"
    );
    const RUST_TOOLCHAIN_1_88_SHA: &str = "5445741acf05630efa19e221cc588ebe0842b13d";
    let workflows = root.join(".github/workflows");
    for entry in fs::read_dir(&workflows).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for (idx, line) in text.lines().enumerate() {
            let Some((_, after)) = line.split_once("rust-toolchain@") else {
                continue;
            };
            let trimmed = after.trim();
            assert!(
                !trimmed.starts_with("stable") && !trimmed.contains("# stable"),
                "{}:{} installs stable instead of the 1.88 MSRV: {line}",
                path.display(),
                idx + 1
            );
            let is_tag_1_88 =
                trimmed == "1.88" || trimmed.starts_with("1.88 ") || trimmed.starts_with("1.88#");
            let is_sha_1_88 =
                trimmed.starts_with(RUST_TOOLCHAIN_1_88_SHA) && trimmed.contains("# 1.88");
            assert!(
                is_tag_1_88 || is_sha_1_88,
                "{}:{} must install Rust 1.88 (tag @1.88 or pinned SHA {RUST_TOOLCHAIN_1_88_SHA} # 1.88) so CI matches Cargo.toml and darling, got: {line}",
                path.display(),
                idx + 1
            );
        }
    }
}
