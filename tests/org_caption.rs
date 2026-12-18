//! Org keyword lines stay whole.
//!
//! `#+CAPTION:`, `#+caption:`, `#+CAPTION[short]:`, `#+CAPTION+:`, and
//! `#+CAPTION[short]+:` are keyword lines.
//! The value does not hang. `#+NAME:` and `#+ATTR_*` stay whole-line too.
//! Following prose still reflows. The WebAssembly entry point calls the
//! same `format_text` path.

use snapper_fmt::format::Format;
use snapper_fmt::parser::org::OrgParser;
use snapper_fmt::parser::{FormatParser, Region};
use snapper_fmt::{FormatConfig, format_text};

fn org_cfg() -> FormatConfig {
    FormatConfig {
        format: Format::Org,
        max_width: 0,
        ..Default::default()
    }
    .without_safety_backstops()
}

fn ticket_fixture() -> &'static str {
    concat!(
        "#+CAPTION: This is a long figure caption that must reflow as prose. Second sentence.\n",
        "[[file:plot.png]]\n",
        "After the figure. More.\n",
    )
}

#[test]
fn caption_line_passes_through_any_case() {
    for input in [
        "#+CAPTION: This is a long figure caption that must stay one line. Second sentence.\n",
        "#+caption: This is a long figure caption that must stay one line. Second sentence.\n",
        "#+Caption: This is a long figure caption that must stay one line. Second sentence.\n",
        "#+CAPTION[Short. Title.]: Long caption. Second.\n",
        "#+caption[short]: Long caption. Second.\n",
        "#+CAPTION+: Long caption. Second.\n",
        "#+CAPTION[short]+: Long caption. Second.\n",
    ] {
        let regions = OrgParser.parse(input);
        assert!(
            regions.iter().any(|r| matches!(
                r,
                Region::Structure(s) if s.trim_end() == input.trim_end()
            )),
            "keyword must be one structure line, got {regions:?} for {input:?}"
        );
        assert!(
            !regions.iter().any(
                |r| matches!(r, Region::Prose(s) if s.contains("caption") || s.contains("Second"))
            ),
            "keyword value must not be Prose, got {regions:?}"
        );
        let out = format_text(input, &org_cfg()).unwrap();
        assert_eq!(out, input, "keyword line must be unchanged, got:\n{out}");
    }
}

#[test]
fn caption_short_plus_stays_whole_at_width_20_and_80() {
    let line = "#+CAPTION[Short. Title.]+: Long caption value. Second sentence.";
    let input = format!("{line}\n");
    for width in [20usize, 80] {
        let cfg = FormatConfig {
            format: Format::Org,
            max_width: width,
            ..Default::default()
        };
        let out = format_text(&input, &cfg).unwrap();
        assert!(
            out.lines().any(|got| got == line),
            "width {width} split or dropped the caption:\n{out}"
        );
        assert!(
            !out.lines().any(|got| got.trim() == "Second sentence."),
            "width {width} dropped the second sentence out of the caption:\n{out}"
        );
        assert!(
            !out.lines()
                .any(|got| got.trim() == "Long caption value. Second sentence."),
            "width {width} dropped the caption value:\n{out}"
        );
        assert_eq!(format_text(&out, &cfg).unwrap(), out);
    }
}

#[test]
fn caption_fixture_leaves_keyword_and_reflows_prose() {
    let input = ticket_fixture();
    let out = format_text(input, &org_cfg()).unwrap();
    assert!(
        out.starts_with(
            "#+CAPTION: This is a long figure caption that must reflow as prose. Second sentence.\n"
        ),
        "CAPTION line must pass through, got:\n{out}"
    );
    assert!(
        out.contains("[[file:plot.png]]\n"),
        "figure link must stay, got:\n{out}"
    );
    assert!(
        out.contains("After the figure.\nMore.\n"),
        "following prose must still split, got:\n{out}"
    );
    assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
}

#[test]
fn name_and_attr_stay_whole_line_structure() {
    let input = concat!(
        "#+NAME: First sentence. Second sentence.\n",
        "#+ATTR_HTML: :alt First sentence. Second.\n",
        "#+ATTR_LATEX: :width 0.9 :alt First sentence. Second sentence.\n",
        "#+CAPTION: Long caption. Second.\n",
        "[[file:fig.png]]\n",
        "\n",
        "After the figure. Next.\n",
    );
    let out = format_text(input, &org_cfg()).unwrap();
    assert!(
        out.contains("#+NAME: First sentence. Second sentence.\n"),
        "#+NAME: must stay whole-line, got:\n{out}"
    );
    assert!(
        out.contains("#+ATTR_HTML: :alt First sentence. Second.\n"),
        "#+ATTR_HTML: must stay whole-line, got:\n{out}"
    );
    assert!(
        out.contains("#+ATTR_LATEX: :width 0.9 :alt First sentence. Second sentence.\n"),
        "#+ATTR_LATEX: must stay whole-line, got:\n{out}"
    );
    assert!(
        out.contains("#+CAPTION: Long caption. Second.\n"),
        "CAPTION must stay one line, got:\n{out}"
    );
    assert!(
        out.contains("After the figure.\nNext.\n"),
        "following prose must still reflow, got:\n{out}"
    );
    assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
}

#[test]
fn format_text_does_not_panic_when_second_line_starts_with_emdash_or_arrow() {
    let input = concat!(
        "rgpot-core Cargo.toml and pixi.toml (workspace key only\n",
        "— not dependency pins such as nickel).\n",
        "Hartree → eV at the boundary.\n",
        "After. Next.\n",
    );
    let out = format_text(input, &org_cfg()).unwrap();
    assert!(
        out.contains("— not dependency"),
        "em-dash wrap line must survive, got:\n{out}"
    );
    assert!(
        out.contains("Hartree → eV"),
        "arrow line must survive, got:\n{out}"
    );
    assert_eq!(format_text(&out, &org_cfg()).unwrap(), out);
}
