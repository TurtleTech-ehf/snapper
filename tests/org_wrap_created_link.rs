//! A width cut must not leave `[[bracket-link]]` alone on a line.
//! The next word stays with the link. A link plus a word is prose.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn wrap_cfg(width: usize) -> FormatConfig {
    FormatConfig {
        format: Format::Org,
        max_width: width,
        ..Default::default()
    }
    .without_safety_backstops()
}

#[test]
fn wrap_created_bracket_link_is_not_standalone_structure() {
    let input = "See the figure [[file:plot.png]] and more words after.\n";
    let token = "[[file:plot.png]]";
    let out = format_text(input, &wrap_cfg(20)).unwrap();
    assert!(
        out.lines().all(|line| line.trim() != token),
        "wrap left a lone link, got:\n{out}"
    );
    assert!(
        out.lines()
            .filter(|line| line.contains(token))
            .all(|line| line.split_whitespace().count() > 1),
        "the link line needs one more word, got:\n{out}"
    );
    assert!(
        out.contains(token),
        "bracket link must stay intact, got:\n{out}"
    );
    assert_eq!(format_text(&out, &wrap_cfg(20)).unwrap(), out);
    let guarded = FormatConfig {
        format: Format::Org,
        max_width: 20,
        ..Default::default()
    };
    assert_eq!(format_text(input, &guarded).unwrap(), out);
}
