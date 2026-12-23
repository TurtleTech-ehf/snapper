use std::ops::Range;
use std::sync::Arc;
#[cfg(any(feature = "wasm-neural", not(target_arch = "wasm32")))]
use std::sync::Mutex;

use serde::Deserialize;
use tract_onnx::prelude::*;

use super::unicode::{UnicodeSentenceSplitter, restore_inline_tokens};
use super::{SentenceSplitter, keep_wide_spaces};
use crate::format::Format;

/// nnsplit downloads models to `~/.cache/nnsplit/` on first use; concurrent
/// loads race the download and can observe a partially written model
/// ("model proto does not contain a graph"). Serialize loads process-wide.
#[cfg(all(feature = "neural", not(target_arch = "wasm32")))]
static MODEL_LOAD_LOCK: Mutex<()> = Mutex::new(());

type TractModel = TypedSimplePlan<TypedModel>;

/// How a text is laid out for the network and read back.
///
/// The published models were trained and tuned with the default values, so
/// they are part of what a model means and not a user setting.
#[derive(Debug, Clone, Copy)]
struct SplitOptions {
    /// A byte ends a sentence when its score is above this value.
    threshold: f32,
    /// Bytes between the starts of two neighbouring windows.
    stride: usize,
    /// Bytes the network reads at once.
    max_length: usize,
    /// Zero bytes put before and after the text.
    padding: usize,
    /// The padded length is a multiple of this.
    length_divisor: usize,
    /// Windows the network reads in one run.
    batch_size: usize,
}

impl Default for SplitOptions {
    fn default() -> Self {
        SplitOptions {
            threshold: 0.8,
            stride: 250,
            max_length: 500,
            padding: 5,
            length_divisor: 2,
            batch_size: 256,
        }
    }
}

impl SplitOptions {
    fn padded_length(&self, length: usize) -> usize {
        (length + self.padding * 2).next_multiple_of(self.length_divisor)
    }

    /// Windows that cover `0..length`. All have the same length, so the last
    /// one starts early enough to end at `length`.
    fn windows(&self, length: usize) -> Vec<Range<usize>> {
        let mut windows = Vec::new();
        let mut start = 0;
        loop {
            let end = length.min(start + self.max_length);
            start = end.saturating_sub(self.max_length);
            windows.push(start..end);
            if end == length {
                return windows;
            }
            start += self.stride;
        }
    }
}

/// The `split_sequence` metadata of a model: one instruction per level, from
/// sentences down to parts of words. Only the first level is used here.
#[derive(Deserialize)]
struct SplitSequence {
    instructions: Vec<(String, SplitInstruction)>,
}

#[derive(Deserialize)]
enum SplitInstruction {
    /// Cut where this output of the network is above the threshold.
    PredictionIndex(usize),
    /// Cut with a function that is known by name.
    Function(String),
}

/// How the text is cut into sentences.
enum SentenceCut {
    Score(usize),
    TrailingWhitespace,
}

impl SentenceCut {
    /// What the model asks for is checked here, so that a model that does not
    /// fit is refused when it is loaded and not in the middle of a document.
    fn from_metadata(json: &str, n_outputs: usize) -> Result<Self, Box<dyn std::error::Error>> {
        let sequence: SplitSequence = serde_json::from_str(json)?;
        match sequence.instructions.into_iter().next() {
            Some((_, SplitInstruction::PredictionIndex(index))) if index < n_outputs => {
                Ok(SentenceCut::Score(index))
            }
            Some((level, SplitInstruction::PredictionIndex(index))) => Err(format!(
                "`split_sequence` reads output {index} for {level:?}, but the model has {n_outputs}"
            )
            .into()),
            Some((_, SplitInstruction::Function(name))) if name == "whitespace" => {
                Ok(SentenceCut::TrailingWhitespace)
            }
            Some((level, SplitInstruction::Function(name))) => Err(format!(
                "`split_sequence` names the unknown function {name:?} for {level:?}"
            )
            .into()),
            None => Err("`split_sequence` has no instructions".into()),
        }
    }
}

/// A sentence model, ready to run.
///
/// The model reads bytes and scores for each byte whether a sentence ends
/// there. Long texts are read in overlapping windows, and the scores of a byte
/// that lies in several windows are averaged. The scheme, the default options
/// and the `split_sequence` metadata are those of nnsplit
/// (<https://github.com/bminixhofer/nnsplit>, MIT, Benjamin Minixhofer),
/// which made and published the models.
pub struct ParsedModel {
    plan: TractModel,
    n_outputs: usize,
    options: SplitOptions,
    cut: SentenceCut,
}

impl ParsedModel {
    /// Load an nnsplit ONNX model from bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        let options = SplitOptions::default();
        let mut cursor = std::io::Cursor::new(bytes);
        let model_proto = onnx().proto_model_for_read(&mut cursor)?;
        let plan = type_model(
            onnx().model_for_proto_model(&model_proto)?,
            options.length_divisor,
        )?;
        let n_outputs = output_count(&plan)?;
        let split_sequence = model_proto
            .metadata_props
            .iter()
            .find(|prop| prop.key == "split_sequence")
            .ok_or("Model must contain `split_sequence` metadata key")?;
        let cut = SentenceCut::from_metadata(&split_sequence.value, n_outputs)?;
        Ok(ParsedModel {
            plan,
            n_outputs,
            options,
            cut,
        })
    }

    /// Cut `text` into sentences. Joined, they are `text` again.
    ///
    /// An inference error is returned rather than raised: in the browser a
    /// panic aborts the whole module, not only this call.
    fn split<'a>(&self, text: &'a str) -> Result<Vec<&'a str>, Box<dyn std::error::Error>> {
        match self.cut {
            SentenceCut::Score(output) => {
                let scores = self.scores(text, output)?;
                Ok(cut_at_scores(text, &scores, self.options.threshold))
            }
            SentenceCut::TrailingWhitespace => {
                let (body, blank) = text.split_at(text.trim_end().len());
                Ok(vec![body, blank])
            }
        }
    }

    /// The value of one network output for every byte of `text`, from 0 to 1.
    fn scores(&self, text: &str, output: usize) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
        let options = &self.options;
        let length = options.padded_length(text.len());
        let in_text = options.padding..options.padding + text.len();
        let mut padded = vec![0u8; length];
        padded[in_text.clone()].copy_from_slice(text.as_bytes());

        let width = length.min(options.max_length);
        let mut sums = vec![0f32; length];
        let mut counts = vec![0f32; length];
        for batch in options.windows(length).chunks(options.batch_size) {
            let mut input = Vec::with_capacity(batch.len() * width);
            for window in batch {
                input.extend_from_slice(&padded[window.clone()]);
            }
            let input = Tensor::from_shape(&[batch.len(), width], &input)?;
            let outputs = self.plan.run(tvec![input])?;
            let values = outputs.first().ok_or("the model returned no output")?;
            if values.shape() != [batch.len(), width, self.n_outputs] {
                return Err(format!("unexpected output shape {:?}", values.shape()).into());
            }
            let rows = values.as_slice::<f32>()?.chunks_exact(self.n_outputs);
            for (position, row) in batch.iter().cloned().flatten().zip(rows) {
                sums[position] += sigmoid(row[output]);
                counts[position] += 1.0;
            }
        }
        Ok(sums[in_text.clone()]
            .iter()
            .zip(&counts[in_text])
            .map(|(sum, count)| sum / count)
            .collect())
    }
}

fn sigmoid(x: f32) -> f32 {
    1f32 / (1f32 + (-x).exp())
}

/// End a sentence after each byte whose score is above `threshold`. A cut
/// inside a character moves to the end of that character.
fn cut_at_scores<'a>(text: &'a str, scores: &[f32], threshold: f32) -> Vec<&'a str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    for (index, score) in scores.iter().enumerate() {
        let mut end = index + 1;
        if *score <= threshold || end <= start {
            continue;
        }
        while !text.is_char_boundary(end) {
            end += 1;
        }
        sentences.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        sentences.push(&text[start..]);
    }
    sentences
}

/// Values the network returns per byte.
fn output_count(plan: &TractModel) -> TractResult<usize> {
    let outlet = *plan
        .outputs
        .first()
        .ok_or_else(|| anyhow::anyhow!("ONNX model has no outputs"))?;
    let fact = plan.model().outlet_fact(outlet)?;
    if fact.shape.rank() != 3 {
        anyhow::bail!(
            "ONNX model output rank must be 3, got {}",
            fact.shape.rank()
        );
    }
    match fact.shape[2] {
        TDim::Val(value) if value > 0 => Ok(value as usize),
        _ => anyhow::bail!("ONNX model output dimension must be a positive constant"),
    }
}

fn type_model(model: InferenceModel, length_divisor: usize) -> TractResult<TractModel> {
    model
        .with_input_fact(
            0,
            InferenceFact::dt_shape(
                u8::datum_type(),
                tvec!(
                    TDim::from(Symbol::from('b')),
                    TDim::from(Symbol::from('s')) * length_divisor
                ),
            ),
        )?
        .into_optimized()?
        .declutter()?
        .into_runnable()
}

/// Bytes of the model for `language`, from the cache or the network.
#[cfg(all(feature = "neural", not(target_arch = "wasm32")))]
fn model_bytes(language: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::Read;

    let _guard = MODEL_LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut file, _) = nnsplit::model_loader::get_resource(language, "model.onnx")?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Sentence splitter using nnsplit's neural network (byte-level LSTM via tract).
/// Models download and cache to ~/.cache/nnsplit/ on first use.
///
/// Pipeline matches the rules path for markup safety:
/// protect inline tokens → model on protected text → restore → abbrev + delim refine.
pub struct NeuralSentenceSplitter {
    model: Arc<ParsedModel>,
    post: UnicodeSentenceSplitter,
}

impl NeuralSentenceSplitter {
    /// Load a model by language code (e.g. "en", "de", "fr").
    /// Downloads and caches to ~/.cache/nnsplit/ on first use.
    #[cfg(all(feature = "neural", not(target_arch = "wasm32")))]
    pub fn new(language: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_extras(language, &[])
    }

    /// Like [`Self::new`] but merges project `extra_abbreviations` in post-process.
    #[cfg(all(feature = "neural", not(target_arch = "wasm32")))]
    pub fn with_extras(
        language: &str,
        extras: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Self::from_onnx_bytes(&model_bytes(language)?, language, extras)
    }

    /// Select the document format for the shared token protection pipeline.
    pub fn with_format(mut self, format: Format) -> Self {
        self.post = self.post.with_format(format);
        self
    }

    /// Extra LaTeX command names tokenized like `\verb` before split.
    pub fn with_verbatim_commands(mut self, cmds: Vec<String>) -> Self {
        self.post = self.post.with_verbatim_commands(cmds);
        self
    }

    /// Open a sentence at a lowercase word after a terminator and a space.
    pub fn with_lowercase_starts(mut self, on: bool) -> Self {
        self.post = self.post.with_lowercase_starts(on);
        self
    }

    /// Load from a custom ONNX model file path.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_path(path: &std::path::Path) -> Result<Self, Box<dyn std::error::Error>> {
        Self::from_path_with_extras(path, "en", &[])
    }

    /// Custom model path plus language/extras for the shared post-pipeline.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_path_with_extras(
        path: &std::path::Path,
        language: &str,
        extras: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("cannot read the neural model {}: {e}", path.display()))?;
        Self::from_onnx_bytes(&bytes, language, extras)
    }

    /// Same network as [`Self::from_path`], reading the ONNX bytes directly.
    ///
    /// The browser build calls this itself: it has no filesystem.
    pub fn from_onnx_bytes(
        bytes: &[u8],
        language: &str,
        extras: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            model: Arc::new(ParsedModel::from_bytes(bytes)?),
            post: UnicodeSentenceSplitter::for_lang(language, extras),
        })
    }
}

impl SentenceSplitter for NeuralSentenceSplitter {
    fn split(&self, source: &str) -> Vec<String> {
        let text = source.trim();
        if text.is_empty() {
            return vec![];
        }

        let (protected, placeholders) = self.post.protect_inline_tokens(text);

        let Ok(sentences) = self.model.split(&protected) else {
            // The rules splitter still answers when inference fails.
            return self.post.split(source);
        };
        let raw: Vec<String> = sentences
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .collect();
        // Same rule as the Unicode path: a `*` after a blank is not a closer.
        let raw = crate::sentence::unicode::reattach_leading_closer_runs(raw);

        let restored = restore_inline_tokens(raw, &placeholders);
        let refined = self.post.refine_segments(restored);
        keep_wide_spaces(source, self.post.split_markup_sentences(refined))
    }
}

/// Model installed by the browser build. One model at a time.
#[cfg(feature = "wasm-neural")]
static INSTALLED: Mutex<Option<(String, Arc<ParsedModel>)>> = Mutex::new(None);

/// Keep `bytes` as the neural model for `lang`.
#[cfg(feature = "wasm-neural")]
pub fn install_onnx_model(bytes: &[u8], lang: &str) -> Result<(), Box<dyn std::error::Error>> {
    let model = Arc::new(ParsedModel::from_bytes(bytes)?);
    let mut guard = INSTALLED.lock().unwrap_or_else(|err| err.into_inner());
    *guard = Some((lang.to_string(), model));
    Ok(())
}

/// Build a splitter from the model [`install_onnx_model`] stored.
#[cfg(all(feature = "wasm-neural", target_arch = "wasm32"))]
pub fn splitter_from_installed(
    lang: &str,
    extras: &[String],
) -> Result<NeuralSentenceSplitter, String> {
    let guard = INSTALLED.lock().unwrap_or_else(|err| err.into_inner());
    let (loaded_lang, model) = guard
        .as_ref()
        .ok_or_else(|| "Load the neural model before formatting.".to_string())?;
    if loaded_lang != lang {
        return Err(format!(
            "The loaded neural model is for {loaded_lang}, not {lang}."
        ));
    }
    Ok(NeuralSentenceSplitter {
        model: Arc::clone(model),
        post: UnicodeSentenceSplitter::for_lang(lang, extras),
    })
}

#[cfg(all(test, feature = "neural", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::sentence::unicode::UnicodeSentenceSplitter;

    fn cached_model(lang: &str) -> std::path::PathBuf {
        #[cfg(target_os = "macos")]
        let base = {
            let home = std::env::var("HOME").expect("HOME");
            std::path::PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("nnsplit")
        };
        #[cfg(target_os = "windows")]
        let base = {
            let local = std::env::var("LOCALAPPDATA").expect("LOCALAPPDATA");
            std::path::PathBuf::from(local)
                .join("nnsplit")
                .join("cache")
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let base = if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
            if !xdg.is_empty() {
                std::path::PathBuf::from(xdg).join("nnsplit")
            } else {
                let home = std::env::var("HOME").expect("HOME");
                std::path::PathBuf::from(home)
                    .join(".cache")
                    .join("nnsplit")
            }
        } else {
            let home = std::env::var("HOME").expect("HOME");
            std::path::PathBuf::from(home)
                .join(".cache")
                .join("nnsplit")
        };
        base.join(lang).join("model.onnx")
    }

    #[test]
    fn neural_english_basic() {
        let splitter = NeuralSentenceSplitter::new("en").unwrap();
        let result = splitter.split("Hello world. This is a test. Another sentence.");
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn neural_empty_input() {
        let splitter = NeuralSentenceSplitter::new("en").unwrap();
        assert!(splitter.split("").is_empty());
    }

    #[test]
    fn neural_abbreviation_handling() {
        let splitter = NeuralSentenceSplitter::new("en").unwrap();
        let result = splitter.split("Dr. Smith went home. He was tired.");
        assert!(result.len() >= 2);
    }

    #[test]
    fn neural_dialogue_quote_not_fractured() {
        let splitter = NeuralSentenceSplitter::new("en").unwrap();
        let result = splitter.split(r#"He said "Hello world. How are you?" Then he left."#);
        assert!(
            result
                .iter()
                .any(|s| s.contains("Hello world.") && s.contains("How are you?")),
            "expected glued dialogue span, got {result:?}"
        );
    }

    #[test]
    fn neural_org_emphasis_matches_rules_protection() {
        let neural = NeuralSentenceSplitter::new("en").unwrap();
        let rules = UnicodeSentenceSplitter::new();
        let input = "End of first. *Bold spans period. Continues* after.";
        let n = neural.split(input);
        let r = rules.split(input);
        assert!(
            n.iter()
                .any(|s| s.contains("*Bold spans period. Continues*")),
            "neural fractured emphasis: {n:?}"
        );
        assert!(
            r.iter()
                .any(|s| s.contains("*Bold spans period. Continues*")),
            "rules fractured emphasis: {r:?}"
        );
    }

    #[test]
    fn neural_org_link_not_split_on_abbrev_in_desc() {
        let neural = NeuralSentenceSplitter::new("en").unwrap();
        let input = "See [[https://example.com][Ex. Site]] for details. Then continue.";
        let n = neural.split(input);
        assert!(
            n.iter()
                .any(|s| s.contains("[[https://example.com][Ex. Site]]")),
            "neural split inside org link: {n:?}"
        );
        assert!(n.len() >= 2, "expected sentence after link: {n:?}");
    }

    #[test]
    fn onnx_bytes_match_nnsplit() {
        let native = NeuralSentenceSplitter::new("en").unwrap();
        let path = cached_model("en");
        let bytes = std::fs::read(&path).unwrap_or_else(|err| {
            panic!("read {}: {err}", path.display());
        });
        let parsed = NeuralSentenceSplitter::from_onnx_bytes(&bytes, "en", &[]).unwrap();
        let samples = [
            "Hello world. This is a test. Another sentence.",
            "Dr. Smith went home. He was tired.",
            "This is a sentence This is another.",
            "See [[https://example.com][Ex. Site]] for details. Then continue.",
            "Dr. Smith checked Fig. 3, then left. A later sentence follows.",
            "",
        ];
        for sample in samples {
            assert_eq!(native.split(sample), parsed.split(sample), "{sample}");
        }

        let cfg = crate::FormatConfig {
            format: Format::Plaintext,
            use_neural: true,
            neural_model_path: Some(path),
            ..crate::FormatConfig::default()
        };
        let input = "This is a sentence This is another. A second line is normal.\n";
        let via_path = crate::format_text(input, &cfg).unwrap();
        let via_bytes = crate::format_text_with_splitter(
            input,
            &cfg,
            &parsed
                .with_format(cfg.format)
                .with_verbatim_commands(cfg.latex_verbatim_commands.clone())
                .with_lowercase_starts(cfg.lowercase_starts),
        )
        .unwrap();
        assert_eq!(via_path, via_bytes);
        assert_ne!(via_path, input);
    }

    /// `{"PredictionIndex": 0}` of the English model, with another number in it.
    fn model_reading_output(index: u8) -> Vec<u8> {
        NeuralSentenceSplitter::new("en").unwrap();
        let mut bytes = std::fs::read(cached_model("en")).unwrap();
        let old = b"\"PredictionIndex\": 0";
        let at = bytes
            .windows(old.len())
            .position(|part| part == old)
            .expect("the model names its sentence output");
        bytes[at + old.len() - 1] = b'0' + index;
        bytes
    }

    #[test]
    fn model_that_reads_a_missing_output_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.onnx");
        std::fs::write(&path, model_reading_output(1)).unwrap();
        assert!(NeuralSentenceSplitter::from_path(&path).is_ok());

        std::fs::write(&path, model_reading_output(9)).unwrap();
        let split = NeuralSentenceSplitter::from_path(&path)
            .map(|splitter| splitter.split("Hello world. This is a test."));
        let message = split.expect_err("the model has no output 9").to_string();
        assert!(message.contains("output 9"), "{message}");
    }

    #[test]
    fn missing_model_file_is_named() {
        let message = NeuralSentenceSplitter::from_path("/no/such/model.onnx".as_ref())
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(message.contains("/no/such/model.onnx"), "{message}");
    }

    #[test]
    fn split_sequence_is_checked() {
        let read = |json: &str| SentenceCut::from_metadata(json, 2);
        assert!(matches!(
            read(r#"{"instructions": [["Sentence", {"PredictionIndex": 1}]]}"#),
            Ok(SentenceCut::Score(1))
        ));
        assert!(matches!(
            read(r#"{"instructions": [["Line", {"Function": "whitespace"}]]}"#),
            Ok(SentenceCut::TrailingWhitespace)
        ));
        for json in [
            r#"{"instructions": [["Sentence", {"PredictionIndex": 2}]]}"#,
            r#"{"instructions": [["Line", {"Function": "newline"}]]}"#,
            r#"{"instructions": []}"#,
            "{}",
            "",
        ] {
            assert!(read(json).is_err(), "{json}");
        }
    }

    #[test]
    fn windows_cover_the_text_and_end_with_it() {
        let options = SplitOptions::default();
        let edges = |length| -> Vec<(usize, usize)> {
            let windows = options.windows(length);
            windows.iter().map(|w| (w.start, w.end)).collect()
        };
        assert_eq!(edges(12), [(0, 12)]);
        assert_eq!(edges(500), [(0, 500)]);
        assert_eq!(edges(502), [(0, 500), (2, 502)]);
        assert_eq!(edges(800), [(0, 500), (250, 750), (300, 800)]);
        for length in (10..3000).step_by(2) {
            let windows = options.windows(length);
            let mut covered = 0;
            for window in &windows {
                assert!(window.start <= covered, "gap in {length}: {windows:?}");
                assert_eq!(window.len(), length.min(500), "{length}");
                covered = window.end;
            }
            assert_eq!(covered, length);
        }
    }

    #[test]
    fn cut_inside_a_character_moves_behind_it() {
        // `é` is two bytes and both score as an end.
        let scores = [0.0, 0.9, 0.9, 0.0, 0.8];
        assert_eq!(cut_at_scores("aébc", &scores, 0.8), ["aé", "bc"]);
        assert_eq!(cut_at_scores("aébc", &[0.0; 5], 0.8), ["aébc"]);
    }

    /// `|` marks where nnsplit 0.5.9 with tract 0.15.8 cut these texts.
    #[test]
    fn cuts_are_those_of_nnsplit_in_every_language() {
        for (lang, texts) in NNSPLIT_CUTS {
            let model = ParsedModel::from_bytes(&model_bytes(lang).unwrap()).unwrap();
            for marked in *texts {
                let text = marked.replace('|', "");
                let cuts = model.split(&text).unwrap().join("|");
                assert_eq!(cuts, *marked, "{lang}");
            }
        }
    }

    const NNSPLIT_CUTS: &[(&str, &[&str])] = &[
        (
            "de",
            &[
                "Der Zug fuhr am Mittag ab. |Niemand hatte dem Fahrer vom Schnee erzählt. |Er merkte es bald genug.",
                "wir trafen uns am Hafen |es war noch dunkel |die Boote waren schon weg",
                "Dr. Müller zahlte 3,50 Euro für das Buch, d. h. den halben Preis. |War es das wert? |Sie meint ja!",
                "„Komm herein“, sagte sie. „|Die Tür ist offen.“ |Er wartete draußen",
                "Version 2.4.1 behebt den Fehler |Sie bringt auch eine neue Option |Mehr dazu steht im Handbuch",
                "Der Zug fuhr am Mittag ab. |Niemand hatte dem Fahrer vom Schnee erzählt. |Er merkte es bald genug. |wir trafen uns am Hafen |es war noch dunkel |die Boote waren schon |weg |Dr. Müller zahlte 3,50 Euro für das Buch, d. h. den halben Preis. |War es das wert? |Sie meint ja! „|Komm herein“, sagte sie. „|Die Tür ist offen.“ |Er wartete draußen Version 2.4.1 behebt den Fehler |Sie bringt auch eine neue Option |Mehr dazu steht im Handbuch |Der Zug fuhr am Mittag ab. |Niemand hatte dem Fahrer vom Schnee erzählt. |Er merkte es bald genug. |wir trafen uns am Hafen |es war noch dunkel |die Boote waren schon weg |Dr. Müller zahlte 3,50 Euro für das Buch, d. h. den halben Preis. |War es das wert? |Sie meint ja!",
            ],
        ),
        (
            "en",
            &[
                "The train left at noon. |Nobody had told the driver about the snow. |He found out soon enough.",
                "we met at the harbour |it was still dark |the boats were already gone",
                "Dr. Miller paid 3.50 dollars for the book, i.e. half the price. |Was it worth it? |She thinks so!",
                "\"Come in,\" she said. \"|The door is open.\" |He waited outside",
                "Version 2.4.1 fixes the bug |It also adds a new option |See the manual for details",
                "The train left at noon. |Nobody had told the driver about the snow. |He found out soon enough. |we met at the harbour |it was still dark |the boats were already gone Dr. Miller paid 3.50 dollars for the book, i.e. half the price. |Was it worth it? |She thinks so! \"|Come in,\" she said. \"|The door is open.\" |He waited outside Version 2.4.1 fixes the bug |It also adds a new option |See the manual for details |The train left at noon. |Nobody had told the driver about the snow. |He found out soon enough. |we met at the harbour |it was still dark |the boats were already gone |Dr. Miller paid 3.50 dollars for the book, i.e. half the price. |Was it worth it? |She thinks so!",
            ],
        ),
        (
            "fr",
            &[
                "Le train est parti à midi. |Personne n'avait parlé de la neige au conducteur. |Il l'a vite appris.",
                "nous nous sommes vus au port |il faisait encore nuit |les bateaux étaient déjà partis",
                "Le Dr. Martin a payé le livre 3,50 euros, c.-à-d. |la moitié du prix. |Cela valait-il la peine ? |Elle pense que oui !",
                "« Entre », dit-elle. « |La porte est ouverte. » |Il attendait dehors",
                "La version 2.4.1 corrige l'erreur |Elle ajoute aussi une option Voir le manuel pour les détails",
                "Le train est parti à midi. |Personne n'avait parlé de la neige au conducteur. |Il l'a vite appris. |nous nous sommes vus au port |il faisait encore nuit |les bateaux étaient déjà partis |Le Dr. Martin a payé le livre 3,50 euros, c.-à-d. |la moitié du prix. |Cela valait-il la peine ? |Elle pense que oui ! « |Entre », dit-elle. « |La porte est ouverte. » |Il attendait dehors |La version 2.4.1 corrige l'erreur |Elle ajoute aussi une option Voir le manuel pour les détails |Le train est parti à midi. |Personne n'avait parlé de la neige au conducteur. |Il l'a vite appris. |nous nous sommes vus au port |il faisait encore nuit |les bateaux étaient déjà partis |Le Dr. Martin a payé le livre 3,50 euros, c.-à-d. |la moitié du prix. |Cela valait-il la peine ? |Elle pense que oui !",
            ],
        ),
        (
            "no",
            &[
                "Toget gikk klokken tolv. |Ingen hadde fortalt føreren om snøen. |Han fant det snart ut selv.",
                "vi møttes på havna |det var fortsatt mørkt |båtene var allerede borte",
                "Dr. Hansen betalte 3,50 kroner for boka, dvs. halve prisen. |Var den verdt det? |Hun mener det!",
                "«Kom inn», sa hun. «|Døra er åpen.» |Han ventet utenfor",
                "Versjon 2.4.1 retter feilen |Den har også et nytt valg |Les mer i håndboka",
                "Toget gikk klokken tolv. |Ingen hadde fortalt føreren om snøen. |Han fant det snart ut selv. |vi møttes på havna |det var fortsatt mørkt |båtene var allerede borte |Dr. Hansen betalte 3,50 kroner for boka, dvs. halve prisen. |Var den verdt det? |Hun mener det! «|Kom inn», sa hun. «|Døra er åpen.» |Han ventet utenfor Versjon 2.4.1 retter feilen |Den har også et nytt valg |Les mer i håndboka |Toget gikk klokken tolv. |Ingen hadde fortalt føreren om snøen. |Han fant det snart ut selv. |vi møttes på havna |det var fortsatt mørkt |båtene var allerede borte |Dr. Hansen betalte 3,50 kroner for boka, dvs. halve prisen. |Var den verdt det? |Hun mener det!",
            ],
        ),
        (
            "ru",
            &[
                "Поезд ушёл в полдень. |Никто не сказал машинисту о снеге. |Он скоро узнал об этом сам.",
                "мы встретились |в порту |было ещё темно лодки |уже ушли",
                "Доктор Иванов заплатил за книгу 3,50 руб., |т. |е. |половину цены. |Стоило ли оно того? |Она думает, что да!",
                "«Входи», — сказала она. «|Дверь открыта». |Он ждал снаружи",
                "Версия 2.4.1 исправляет ошибку |Она также добавляет новый параметр |Подробности смотрите в руководстве",
                "Поезд ушёл в полдень. |Никто не сказал машинисту о снеге. |Он скоро узнал об этом сам. |мы встретились в порту |было ещё темно лодки уже ушли |Доктор Иванов заплатил за книгу 3,50 руб., |т. |е. |половину цены. |Стоило ли оно того? |Она думает, что да! «|Входи», — сказала она. «|Дверь открыта». |Он ждал снаружи Версия 2.4.1 исправляет ошибку |Она также добавляет новый параметр Подробности |смотрите в руководстве |Поезд ушёл в полдень. |Никто не сказал машинисту о снеге. |Он скоро узнал об этом сам. |мы встретились |в порту |было ещё темно лодки уже ушли |Доктор Иванов заплатил за книгу 3,50 руб., |т. |е. |половину цены. |Стоило ли оно того? |Она думает, что да!",
            ],
        ),
        (
            "sv",
            &[
                "Tåget gick klockan tolv. |Ingen hade berättat för föraren om snön. |Han märkte det snart själv.",
                "vi träffades i hamnen |det var fortfarande mörkt |båtarna var redan borta",
                "Dr. Lind betalade 3,50 kronor för boken, dvs. halva priset. |Var den värd det? |Hon tycker det!",
                "”Kom in”, sade hon. ”|Dörren är öppen.” |Han väntade utanför",
                "Version 2.4.1 rättar felet |Den ger också ett nytt val |Läs mer i handboken",
                "Tåget gick klockan tolv. |Ingen hade berättat för föraren om snön. |Han märkte det snart själv. |vi träffades i hamnen |det var fortfarande mörkt |båtarna var redan borta Dr. Lind betalade 3,50 kronor för boken, dvs. halva priset. |Var den värd det? |Hon tycker det! ”|Kom in”, sade hon. ”|Dörren är öppen.” |Han väntade utanför Version 2.4.1 rättar felet |Den ger också ett nytt val Läs mer i handboken |Tåget gick klockan tolv. |Ingen hade berättat för föraren om snön. |Han märkte det snart själv. |vi träffades i hamnen |det var fortfarande mörkt |båtarna var redan borta Dr. Lind betalade 3,50 kronor för boken, dvs. halva priset. |Var den värd det? |Hon tycker det!",
            ],
        ),
        (
            "tr",
            &[
                "Tren öğlen kalktı. |Kimse sürücüye kardan söz etmemişti. |O da kısa sürede öğrendi.",
                "limanda buluştuk hava hâlâ karanlıktı |tekneler çoktan gitmişti",
                "Dr. Yılmaz kitaba 3,50 lira ödedi, yani yarı fiyatını. |Buna değdi mi? |O öyle düşünüyor!",
                "“İçeri gel,” dedi. “|Kapı açık.” |Adam dışarıda bekledi",
                "Sürüm 2.4.1 hatayı giderir |Yeni bir seçenek de ekler |Ayrıntılar için kılavuza bakın",
                "Tren öğlen kalktı. |Kimse sürücüye kardan söz etmemişti. |O da kısa sürede öğrendi. |limanda buluştuk |hava hâlâ karanlıktı |tekneler çoktan gitmişti |Dr. Yılmaz kitaba 3,50 lira ödedi, yani yarı fiyatını. |Buna değdi mi? |O öyle düşünüyor! “|İçeri gel,” dedi. “|Kapı açık.” |Adam dışarıda bekledi |Sürüm 2.4.1 hatayı giderir |Yeni bir seçenek de ekler |Ayrıntılar için kılavuza bakın |Tren öğlen kalktı. |Kimse sürücüye kardan söz etmemişti. |O da kısa sürede öğrendi. |limanda buluştuk |hava hâlâ karanlıktı |tekneler çoktan gitmişti |Dr. Yılmaz kitaba 3,50 lira ödedi, yani yarı fiyatını. |Buna değdi mi? |O öyle düşünüyor!",
            ],
        ),
        (
            "uk",
            &[
                "Потяг вирушив опівдні. |Ніхто не сказав машиністові про сніг. |Він невдовзі дізнався про це сам.",
                "ми зустрілися в порту було ще темно |човни вже пішли",
                "Лікар Іваненко заплатив за книжку 3,50 грн, тобто половину ціни. |Чи було воно того варте? |Вона вважає, що так!",
                "«Заходь», — сказала вона. «|Двері відчинено». |Він чекав надворі",
                "Версія 2.4.1 виправляє помилку |Вона також додає новий параметр |Докладніше дивіться в посібнику",
                "Потяг вирушив опівдні. |Ніхто не сказав машиністові про сніг. |Він невдовзі дізнався про це сам. |ми зустрілися в порту було ще темно |човни вже пішли |Лікар Іваненко заплатив за книжку 3,50 грн, тобто половину ціни. |Чи було воно того варте? |Вона вважає, що так! «|Заходь», — сказала вона. «|Двері відчинено». |Він чекав надворі Версія 2.4.1 виправляє помилку |Вона також додає новий параметр |Докладніше дивіться в посібнику |Потяг вирушив опівдні. |Ніхто не сказав машиністові про сніг. |Він невдовзі дізнався про це сам. |ми зустрілися |в порту було ще темно човни |вже пішли |Лікар Іваненко заплатив за книжку 3,50 грн, тобто половину ціни. |Чи було воно того варте? |Вона вважає, що так!",
            ],
        ),
        (
            "zh",
            &[
                "火车中午出发了。|没有人告诉司机下雪的事。|他很快就知道了。",
                "我们在港口见面 天还没亮 船已经走了",
                "李医生花了3.|50元买这本书，也就是半价。|值得吗？|她觉得值得！",
                "“请进，”她说。“|门开着。”|他在外面等着",
                "2.4.1版修复了这个错误 |它还增加了一个新选项 |详情请看手册",
                "火车中午出发了。|没有人告诉司机下雪的事。|他很快就知道了。|我们在港口见面 |天还没亮 船已经走了|李医生花了3.|50元买这本书，也就是半价。|值得吗？|她觉得值得！“|请进，”她说。“|门开着。”|他在外面等着2.|4.|1版修复了这个错误 |它还增加了一个新选项 |详情请看手册火车中午出发了。|没有人告诉司机下雪的事。|他很快就知道了。|我们在港口见面 |天还没亮 |船已经走了|李医生花了3.|50元买这本书，也就是半价。|值得吗？|她觉得值得！",
            ],
        ),
    ];
}
