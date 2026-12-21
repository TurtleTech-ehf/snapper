//! libfuzzer target for `format_bytes` across every [`Format`].
//!
//! Run: `cargo fuzz run format_text` from the repository root (requires
//! `cargo-fuzz`). The always-on `tests/safety_props.rs` suite covers the
//! same oracles under proptest.

#![no_main]

use libfuzzer_sys::fuzz_target;
use snapper_fmt::format::Format;
use snapper_fmt::oracle;
use snapper_fmt::{FormatConfig, InvalidUtf8Error, format_bytes};

fn cfg(format: Format) -> FormatConfig {
    FormatConfig {
        format,
        fixpoint_backstop: false,
        render_backstop: false,
        ..Default::default()
    }
}

fn format_of(b: u8) -> Format {
    match b % 7 {
        0 => Format::Plaintext,
        1 => Format::Markdown,
        2 => Format::Org,
        3 => Format::Latex,
        4 => Format::Rst,
        5 => Format::Typst,
        _ => Format::AsciiDoc,
    }
}

fuzz_target!(|data: &[u8]| {
    // Fixture corpus files are raw document bytes. Drive every Format.
    for tag in 0u8..7 {
        let format = format_of(tag);
        let c = cfg(format);
        match format_bytes(data, &c) {
            Err(e) => {
                assert!(
                    e.downcast_ref::<InvalidUtf8Error>().is_some(),
                    "only InvalidUtf8Error is allowed, got {e}"
                );
            }
            Ok(out) => {
                let twice = format_bytes(&out, &c).expect("second pass on valid UTF-8");
                assert_eq!(out, twice, "not idempotent");
                if let (Ok(s), Ok(o)) = (std::str::from_utf8(data), std::str::from_utf8(&out)) {
                    assert!(
                        oracle::matches(format, s, o),
                        "oracle mismatch format={format:?}\n in={s:?}\n out={o:?}"
                    );
                }
            }
        }
    }
});
