//! A paragraph that opens with an overlong `[[target][desc]]` must keep
//! the next word on that line.
//!
//! The link is one atomic word. At a width shorter than the link, a cut
//! that emits the link alone is an org structure line. The render check
//! then fails and salvage reparses the document once per prose region.
//! That is the hang on the 1.2 MB blog source. The WebAssembly entry
//! point calls the same `format_text` path.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

const LINK: &str =
    "[[Simple Fortran Derived Types and Python][Derived types and their interoperability]]";

fn width_cfg() -> FormatConfig {
    FormatConfig {
        format: Format::Org,
        max_width: 80,
        ..Default::default()
    }
}

fn minimal_hang_input() -> String {
    let mut input = format!(
        "{LINK} have been covered previously in the context of usage from Python. However, much of the focus stayed on the module.\n\n"
    );
    let filler = "A short sentence about Fortran. Another follows it.\n\n";
    for _ in 0..800 {
        input.push_str(filler);
    }
    input
}

#[test]
fn overlong_bracket_link_keeps_the_next_word() {
    let input = format!("{LINK} have been covered previously.\n");
    let cfg = width_cfg();
    let out = format_text(&input, &cfg).unwrap();
    let first = out.lines().next().unwrap_or("");
    assert!(
        first.contains(LINK) && first.contains("have"),
        "the link must keep the next word, got:\n{out}"
    );
    assert!(
        !first.contains("previously"),
        "the paragraph must wrap past the link line, got:\n{first}"
    );
    assert!(
        !out.lines().any(|l| l.trim() == LINK),
        "the link must not sit on its own line, got:\n{out}"
    );
    assert_eq!(format_text(&out, &cfg).unwrap(), out);
}

#[test]
fn minimal_hang_input_wraps_without_a_bare_link() {
    let input = minimal_hang_input();
    let cfg = width_cfg();
    let out = format_text(&input, &cfg).unwrap();
    let first = out.lines().next().unwrap_or("");
    assert!(
        first.contains(LINK) && first.contains("have"),
        "the link must keep the next word, got:\n{first}"
    );
    assert!(
        !first.contains("However"),
        "the paragraph must wrap past the link line, got:\n{first}"
    );
    assert!(
        !out.lines().any(|l| l.trim() == LINK),
        "the link must not sit on its own line"
    );
    assert_eq!(format_text(&out, &cfg).unwrap(), out);
}
