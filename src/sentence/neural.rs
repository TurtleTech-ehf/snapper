use std::sync::{Arc, Mutex};

use ndarray::prelude::*;
use tract_onnx::prelude::*;

use super::unicode::{UnicodeSentenceSplitter, restore_inline_tokens};
use super::{SentenceSplitter, keep_wide_spaces};
use crate::format::Format;

#[cfg(not(target_arch = "wasm32"))]
use nnsplit::NNSplit;
use nnsplit::{NNSplitLogic, NNSplitOptions};

/// nnsplit downloads models to `~/.cache/nnsplit/` on first use; concurrent
/// loads race the download and can observe a partially written model
/// ("model proto does not contain a graph"). Serialize loads process-wide.
#[cfg(not(target_arch = "wasm32"))]
static MODEL_LOAD_LOCK: Mutex<()> = Mutex::new(());

type TractModel = TypedSimplePlan<TypedModel>;

/// Tract plan plus the nnsplit windowing logic, loaded from ONNX bytes.
///
/// This is the same sequence `nnsplit` 0.5 uses inside `NNSplit::new`:
/// parse the protobuf, read the `split_sequence` metadata, type the input,
/// optimize, then sigmoid the network outputs. The browser cannot call
/// `NNSplit::new` because that reads a filesystem path.
pub struct ParsedModel {
    backend: TractBackend,
    logic: NNSplitLogic,
}

struct TractBackend {
    model: TractModel,
    n_outputs: usize,
}

impl TractBackend {
    fn new(model: TractModel) -> TractResult<Self> {
        let outlet = *model
            .outputs
            .first()
            .ok_or_else(|| anyhow::anyhow!("ONNX model has no outputs"))?;
        let fact = model.model().outlet_fact(outlet)?;
        if fact.shape.rank() < 3 {
            anyhow::bail!(
                "ONNX model output rank must be at least 3, got {}",
                fact.shape.rank()
            );
        }
        let n_outputs = match fact.shape[2] {
            TDim::Val(value) if value > 0 => value as usize,
            _ => anyhow::bail!("ONNX model output dimension must be a positive constant"),
        };
        Ok(TractBackend { model, n_outputs })
    }

    fn predict(
        &self,
        input: Array2<u8>,
        batch_size: usize,
    ) -> Result<ndarray::Array3<f32>, Box<dyn std::error::Error>> {
        let input_shape = input.shape();
        let mut preds = Array3::<f32>::zeros((input_shape[0], input_shape[1], self.n_outputs));
        let step = batch_size.max(1);

        for start in (0..input_shape[0]).step_by(step) {
            let end = std::cmp::min(start + step, input_shape[0]);
            let batch_inputs: Tensor = input.slice(s![start..end, ..]).to_owned().into();
            let batch_preds = self.model.run(tvec![batch_inputs])?.remove(0);
            let mut batch_preds: ArrayD<f32> = (*batch_preds).clone().into_array()?;
            batch_preds.mapv_inplace(|x| 1f32 / (1f32 + (-x).exp()));
            preds.slice_mut(s![start..end, .., ..]).assign(&batch_preds);
        }
        Ok(preds)
    }
}

impl ParsedModel {
    /// Load an nnsplit ONNX model from bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        Self::from_bytes_with_options(bytes, NNSplitOptions::default())
    }

    fn from_bytes_with_options(
        bytes: &[u8],
        options: NNSplitOptions,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut cursor = std::io::Cursor::new(bytes);
        let model_proto = onnx().proto_model_for_read(&mut cursor)?;
        let model = type_model(
            onnx().model_for_proto_model(&model_proto)?,
            options.length_divisor,
        )?;
        let split_sequence_string = model_proto
            .metadata_props
            .into_iter()
            .find_map(|prop| {
                if prop.key == "split_sequence" {
                    Some(prop.value)
                } else {
                    None
                }
            })
            .ok_or("Model must contain `split_sequence` metadata key")?;
        let backend = TractBackend::new(model)?;
        Ok(ParsedModel {
            backend,
            logic: NNSplitLogic::new(options, serde_json::from_str(&split_sequence_string)?),
        })
    }

    /// An inference error is returned rather than raised: in the browser a
    /// panic aborts the whole module, not only this call.
    fn split<'a>(
        &self,
        texts: &[&'a str],
    ) -> Result<Vec<nnsplit::Split<'a>>, Box<dyn std::error::Error>> {
        let (inputs, indices) = self.logic.get_inputs_and_indices(texts);
        let slice_preds = self
            .backend
            .predict(inputs, self.logic.options().batch_size)?;
        Ok(self.logic.split(texts, slice_preds, indices))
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

enum SplitEngine {
    #[cfg(not(target_arch = "wasm32"))]
    Native(Box<NNSplit>),
    Shared(Arc<ParsedModel>),
}

impl SplitEngine {
    /// `None` when the network could not run on `text`.
    fn split<'a>(&self, text: &'a str) -> Option<Vec<nnsplit::Split<'a>>> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            SplitEngine::Native(model) => Some(model.split(&[text])),
            SplitEngine::Shared(model) => model.split(&[text]).ok(),
        }
    }
}

/// Sentence splitter using nnsplit's neural network (byte-level LSTM via tract).
/// Models download and cache to ~/.cache/nnsplit/ on first use.
///
/// Pipeline matches the rules path for markup safety:
/// protect inline tokens → model on protected text → restore → abbrev + delim refine.
pub struct NeuralSentenceSplitter {
    inner: SplitEngine,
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
        let options = nnsplit::NNSplitOptions::default();
        let inner = {
            let _guard = MODEL_LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            NNSplit::load(language, options)?
        };
        Ok(Self {
            inner: SplitEngine::Native(Box::new(inner)),
            post: UnicodeSentenceSplitter::for_lang(language, extras),
        })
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
    ///
    /// The bytes are read and parsed here. `NNSplit::new` would map the file
    /// with `mapr`, and that mapper is not called.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_path_with_extras(
        path: &std::path::Path,
        language: &str,
        extras: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let bytes = std::fs::read(path)?;
        let options = nnsplit::NNSplitOptions::default();
        let model = {
            let _guard = MODEL_LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            ParsedModel::from_bytes_with_options(&bytes, options)?
        };
        Ok(Self {
            inner: SplitEngine::Shared(Arc::new(model)),
            post: UnicodeSentenceSplitter::for_lang(language, extras),
        })
    }

    /// Same network as [`Self::from_path`], reading the ONNX bytes directly.
    ///
    /// Used by the browser build, which has no filesystem cache, and by tests
    /// that check those bytes against `NNSplit::load`.
    pub fn from_onnx_bytes(
        bytes: &[u8],
        language: &str,
        extras: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let model = Arc::new(ParsedModel::from_bytes(bytes)?);
        Ok(Self {
            inner: SplitEngine::Shared(model),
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

        let Some(splits) = self.inner.split(protected.as_str()) else {
            // The rules splitter still answers when inference fails.
            return self.post.split(source);
        };
        let raw: Vec<String> = if splits.is_empty() {
            vec![protected.clone()]
        } else {
            splits[0]
                .flatten(0)
                .into_iter()
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty())
                .collect()
        };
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
        inner: SplitEngine::Shared(Arc::clone(model)),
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
}
