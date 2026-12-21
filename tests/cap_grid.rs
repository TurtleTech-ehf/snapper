//! Cap-edge grid. A wrap rewrites whitespace, so pass 2 must see the same
//! words as pass 1. The second format equals the first with the render
//! check off, and the default config returns that text.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

const LOOKAHEAD_TAIL_MAX: usize = 8192;

fn cap_edge_dist(pair: &str, spaces: usize, dist: usize) -> String {
    let head = "'See d'Artagnan today. ";
    let apo = pair.find('\'').expect("apostrophe");
    let body = LOOKAHEAD_TAIL_MAX - 1 - spaces - apo;
    let unit = "Note this well. ";
    let mut text = String::from(head);
    text.push_str(&unit.repeat(body / unit.len()));
    text.push_str(&"Z".repeat(body % unit.len()));
    text.push_str(&" ".repeat(spaces));
    text.push_str(pair);
    let at = head.len() + LOOKAHEAD_TAIL_MAX - 1;
    assert_eq!(text.as_bytes()[at], b'\'', "{pair} {spaces}");
    let need = dist - 2;
    let tail = " well. He left.";
    let mut mid = String::new();
    if need >= tail.len() {
        mid.push_str(&"x".repeat(need - tail.len()));
        mid.push_str(tail);
    } else if need > 0 {
        mid.push_str(&"x".repeat(need - 1));
        mid.push('.');
    }
    assert_eq!(mid.len(), need, "dist {dist}");
    text.push_str(&mid);
    text.push('\'');
    assert_eq!(text.rfind('\'').unwrap() - at, dist);
    text
}

fn formats_for(width: usize) -> Vec<Format> {
    if width == 80 {
        vec![
            Format::Plaintext,
            Format::Markdown,
            Format::Org,
            Format::Latex,
            Format::Rst,
            Format::Typst,
            Format::AsciiDoc,
        ]
    } else {
        vec![Format::Plaintext]
    }
}

/// The values of `full` that a grid walks.
///
/// The full grid is about 90000 formats a pair, which takes hours
/// without optimization. A debug build walks both ends and the middle,
/// and `cargo test --release` walks every value.
fn axis(full: std::ops::RangeInclusive<usize>) -> Vec<usize> {
    let (lo, hi) = (*full.start(), *full.end());
    if cfg!(debug_assertions) {
        vec![lo, lo + 1, lo + (hi - lo) / 2, hi - 1, hi]
    } else {
        full.collect()
    }
}

fn grid(pair: &str) {
    let mut unstable = 0u32;
    let mut cells = 0u32;
    let mut default_is_input = 0u32;
    for spaces in axis(1..=60) {
        for dist in axis(17..=62) {
            let input = cap_edge_dist(pair, spaces, dist);
            for width in [0usize, 79, 80, 81, 100] {
                for format in formats_for(width) {
                    cells += 1;
                    let bare = FormatConfig {
                        format,
                        max_width: width,
                        ..Default::default()
                    }
                    .without_safety_backstops();
                    let out = format_text(&input, &bare).unwrap();
                    let again = format_text(&out, &bare).unwrap();
                    if again != out {
                        unstable += 1;
                    }
                    let def = FormatConfig {
                        format,
                        max_width: width,
                        ..Default::default()
                    };
                    let full = format_text(&input, &def).unwrap();
                    if full != out {
                        unstable += 1;
                    }
                    if full == input {
                        default_is_input += 1;
                    }
                }
            }
        }
    }
    assert_eq!(
        unstable, 0,
        "{pair} unstable {unstable} of {cells}, default returned the input on {default_is_input}"
    );
    eprintln!("{pair} cells {cells} default_is_input {default_is_input}");
}

#[test]
fn grid_d_z() {
    grid("d'Z");
}

#[test]
fn grid_o_b() {
    grid("o'B");
}

#[test]
fn grid_l_q() {
    grid("l'Q");
}

#[test]
fn grid_d_a() {
    grid("d'A");
}

#[test]
fn grid_nt() {
    grid("n't");
}

#[test]
fn grid_spaced_nt() {
    grid(" n't");
}
