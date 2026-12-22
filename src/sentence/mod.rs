#[cfg(any(feature = "neural", feature = "wasm-neural"))]
pub mod neural;
pub mod unicode;

/// Trait for sentence boundary detection.
///
/// `Send + Sync` so large documents can reflow independent regions in parallel
/// (cli feature / rayon) without cloning the splitter.
pub trait SentenceSplitter: Send + Sync {
    /// Split a prose string into individual sentences.
    fn split(&self, text: &str) -> Vec<String>;

    /// Split `text`, and let the quote probe read `tail`.
    ///
    /// `tail` is the document after this paragraph. A blank line is not
    /// part of `text`, and the probe still has to see a closer there.
    /// The default ignores `tail`.
    fn split_with_tail(&self, text: &str, tail: &str) -> Vec<String> {
        let _ = tail;
        self.split(text)
    }
}
