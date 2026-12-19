//! Icelandic and Polish catalogs must follow the English format notes.
//!
//! Caption lines used to hang under the keyword. The English notes now
//! keep the whole keyword line, and the prose note is the bracket link.

use std::fs;

fn catalog(lang: &str) -> String {
    let path = format!(
        "{}/docs/locale/{lang}/LC_MESSAGES/reference/formats.po",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path}: {err}"));
    let mut flat = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(inner) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            flat.push_str(&inner.replace("\\\"", "\""));
        } else {
            flat.push_str(t);
        }
        flat.push(' ');
    }
    flat
}

#[test]
fn caption_catalogs_match_the_english_notes() {
    for lang in ["is", "pl"] {
        let text = catalog(lang);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("The whole line stays unchanged"),
            "{lang} must say the keyword line stays unchanged"
        );
        assert!(
            flat.contains(
                "An overlong bracket link that opens a paragraph keeps the next word on its line"
            ),
            "{lang} must carry the current prose note"
        );
        assert!(
            !flat.contains("hang at the opener width"),
            "{lang} still describes the old caption hang"
        );
        assert!(
            !flat.contains("opener only"),
            "{lang} still says the caption opener is the only structure"
        );
    }
}
