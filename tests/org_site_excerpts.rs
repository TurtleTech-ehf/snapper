//! Excerpts from HaoZeke/haozeke.github.io, branch src, commit
//! ca14f9c337279a2e72d40f133144d5dfd91f7da6.
//!
//! The full `content-org` tree is too large to vendor. These windows are
//! the first `#+CAPTION` in each of the six caption files, plus the two
//! `all-posts.org` paragraphs that open on an overlong bracket link.
//! See `tests/fixtures/site-ca14f9c3/SOURCE`.

use snapper_fmt::format::Format;
use snapper_fmt::{FormatConfig, format_text};

fn cfg() -> FormatConfig {
    FormatConfig {
        format: Format::Org,
        max_width: 80,
        ..Default::default()
    }
}

fn is_keyword_line(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix("#+") else {
        return false;
    };
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    if i == 0 {
        return false;
    }
    if i < bytes.len() && bytes[i] == b'[' {
        let Some(close) = rest[i + 1..].find(']') else {
            return false;
        };
        i = i + 1 + close + 1;
    }
    if i < bytes.len() && bytes[i] == b'+' {
        i += 1;
    }
    i < bytes.len() && bytes[i] == b':'
}

fn keyword_lines_survive(name: &str, input: &str) {
    let out = format_text(input, &cfg()).unwrap_or_else(|e| panic!("{name}: {e}"));
    for line in input.lines() {
        if is_keyword_line(line) {
            assert!(
                out.lines().any(|got| got == line),
                "{name}: keyword line changed:\n{line}\n---\n{out}"
            );
        }
    }
    assert_eq!(
        format_text(&out, &cfg()).unwrap(),
        out,
        "{name} is not idempotent"
    );
}

#[test]
fn caption_file_excerpts_keep_keyword_lines() {
    keyword_lines_survive(
        "sol02.Rorg",
        include_str!("fixtures/site-ca14f9c3/solutions__SR2__sol02.Rorg"),
    );
    keyword_lines_survive(
        "sol01_ISLR.org",
        include_str!("fixtures/site-ca14f9c3/solutions__ISLR__sol01_ISLR.org"),
    );
    keyword_lines_survive(
        "sol02_ISLR.org",
        include_str!("fixtures/site-ca14f9c3/solutions__ISLR__sol02_ISLR.org"),
    );
    keyword_lines_survive(
        "sol03_ISLR.org",
        include_str!("fixtures/site-ca14f9c3/solutions__ISLR__sol03_ISLR.org"),
    );
    keyword_lines_survive(
        "all-snippets.org",
        include_str!("fixtures/site-ca14f9c3/all-snippets.org"),
    );
    keyword_lines_survive(
        "macKayAcademics.org",
        include_str!("fixtures/site-ca14f9c3/guest__macKayAcademics.org"),
    );
}

#[test]
fn all_posts_link_excerpts_keep_the_following_word() {
    let seri = include_str!("fixtures/site-ca14f9c3/all-posts__seri.org");
    let fortran = include_str!("fixtures/site-ca14f9c3/all-posts__fortran.org");
    for (name, input, link) in [
        (
            "seri",
            seri,
            "[[https://isoft.acm.org/seri2021/][SERI or the Software Engineering Research in India]]",
        ),
        (
            "fortran",
            fortran,
            "[[Simple Fortran Derived Types and Python][Derived types and their interoperability]]",
        ),
    ] {
        let out = format_text(input, &cfg()).unwrap();
        assert!(
            out.lines()
                .any(|l| l.contains(link) && l.split_whitespace().count() > 1),
            "{name}: link lost its following word:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l.trim() == link),
            "{name}: bare link line:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg()).unwrap(), out);
    }
}
