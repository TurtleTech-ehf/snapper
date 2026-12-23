//! `cargo install`, the release archives, the installers, the wheels and the
//! Homebrew formula all ship every `[[bin]]` of the manifest.

#[test]
fn only_the_command_line_tool_is_installed() {
    let manifest: toml::Table = include_str!("../Cargo.toml").parse().unwrap();
    let names: Vec<&str> = manifest["bin"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|bin| bin["name"].as_str())
        .collect();
    assert_eq!(names, ["snapper", "snapper-fmt"]);
}
