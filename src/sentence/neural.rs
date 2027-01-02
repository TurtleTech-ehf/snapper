use std::ops::Range;
use std::sync::Arc;
#[cfg(feature = "wasm-neural")]
use std::sync::Mutex;

use serde::Deserialize;
use tract_onnx::prelude::*;

use super::unicode::{UnicodeSentenceSplitter, restore_inline_tokens};
use super::{SentenceSplitter, keep_wide_spaces};
use crate::format::Format;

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
            let outputs = self.plan.run(tvec![input.into_tvalue()])?;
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
        .model()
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
    let batch = model.symbols.sym("batch");
    let length = model.symbols.sym("length");
    let shape = tvec![batch.to_dim(), length.to_dim() * length_divisor];
    model
        .with_input_fact(0, InferenceFact::dt_shape(u8::datum_type(), shape))?
        .into_optimized()?
        .into_runnable()
}

/// The models nnsplit published: read from the cache, or downloaded once.
#[cfg(all(feature = "neural", not(target_arch = "wasm32")))]
mod published {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use sha2::{Digest, Sha256};

    /// The commit that the tag 0.5.9 of nnsplit names. A tag can be moved.
    const BASE_URL: &str = "https://raw.githubusercontent.com/bminixhofer/nnsplit/12d648ff9d48224c42b9e62400b934f042f77160/models";

    /// Language and SHA-256 of `<language>/model.onnx` below [`BASE_URL`].
    const MODELS: [(&str, &str); 9] = [
        (
            "de",
            "7343badf2b14e295af702c766aba9c35e20254773ab0246ddcec71a63c8f2cfc",
        ),
        (
            "en",
            "af3b2f98a5964501e270d6ef34caec17da6b112fe24a20d0d09b155de822d73e",
        ),
        (
            "fr",
            "39ee404f120d9a6f4bf9886b33297d7e4e86f94fb7722432f8ce901b387293d2",
        ),
        (
            "no",
            "0261e2ca8fe0ca6853703745522274437f4eaf5e17613097fa37289aa962cb05",
        ),
        (
            "ru",
            "5765682e886caf63c17ac31be11a9adf201fc66bc1cecd74e8f1fc520eafc3c9",
        ),
        (
            "sv",
            "afeb926d4fed098745dce22d3424f5fdf59480e0a442018bc74ca65b3507fd6a",
        ),
        (
            "tr",
            "3c1f73f513f77fb71bc19020f8a023ee82c041ca77cbe759fd9b2b26317ecf31",
        ),
        (
            "uk",
            "95d12bee9eb215b5da07e76d0c2903d9dee20219b21f94e3159d0d78278fa068",
        ),
        (
            "zh",
            "6cfdf98b039e38e84f7efea279b87666de12b3928576a1b331a0c8260eb34894",
        ),
    ];

    /// The models have about 4 MB.
    pub(super) const MAX_BYTES: u64 = 8 * 1024 * 1024;
    /// Seconds for the whole download. 4 MB arrive in this time at 0.3 Mbit/s.
    const TIMEOUT: u64 = 120;

    /// Threads that need the same model wait for one download. Other
    /// processes are not held up: each stores a complete file.
    static DOWNLOAD: Mutex<()> = Mutex::new(());

    /// A file on the network whose content is known beforehand.
    pub(super) struct Source<'a> {
        pub(super) url: String,
        pub(super) sha256: &'a str,
        /// In seconds.
        pub(super) timeout: u64,
    }

    /// Bytes of the model for `language`.
    pub(super) fn model_bytes(language: &str) -> Result<Vec<u8>, String> {
        model_bytes_from(BASE_URL, cache_dir().as_deref(), language)
    }

    pub(super) fn model_bytes_from(
        base_url: &str,
        cache: Option<&Path>,
        language: &str,
    ) -> Result<Vec<u8>, String> {
        let Some((_, sha256)) = MODELS.iter().find(|(name, _)| *name == language) else {
            let known: Vec<&str> = MODELS.iter().map(|(name, _)| *name).collect();
            return Err(format!(
                "there is no neural model for the language {language:?}, only for {}",
                known.join(", ")
            ));
        };
        let source = Source {
            url: format!("{base_url}/{language}/model.onnx"),
            sha256,
            timeout: TIMEOUT,
        };
        let cached = cache.map(|dir| dir.join(language).join("model.onnx"));
        let _guard = DOWNLOAD.lock().unwrap_or_else(|e| e.into_inner());
        load(&source, cached.as_deref()).map_err(|e| {
            format!(
                "cannot download the neural model {}: {e}. No text was formatted. \
                 Leave out --neural to split with the built-in rules, \
                 or name a model file with --model-path",
                source.url
            )
        })
    }

    /// The directory nnsplit used, so that a model is not downloaded again.
    fn cache_dir() -> Option<PathBuf> {
        let absolute = |path: PathBuf| path.is_absolute().then_some(path);
        let variable = |name| std::env::var_os(name).map(PathBuf::from).and_then(absolute);
        let home = || std::env::home_dir().and_then(absolute);
        if cfg!(target_os = "windows") {
            let local = variable("LOCALAPPDATA").or_else(|| Some(home()?.join("AppData/Local")))?;
            Some(local.join("nnsplit").join("cache"))
        } else if cfg!(target_os = "macos") {
            Some(home()?.join("Library/Caches/nnsplit"))
        } else {
            let cache = variable("XDG_CACHE_HOME").or_else(|| Some(home()?.join(".cache")))?;
            Some(cache.join("nnsplit"))
        }
    }

    /// Read `source` from the file `cached`, or download it and keep it there.
    ///
    /// A cached file with other content is replaced: it is what an interrupted
    /// download of an earlier version left.
    pub(super) fn load(source: &Source, cached: Option<&Path>) -> Result<Vec<u8>, String> {
        if let Some(bytes) = cached.and_then(|path| std::fs::read(path).ok())
            && sha256(&bytes) == source.sha256
        {
            return Ok(bytes);
        }
        let bytes = download(source)?;
        if let Some(path) = cached
            && let Err(e) = store(path, &bytes)
        {
            // On Windows a file that another process reads cannot be replaced.
            let kept = std::fs::read(path).is_ok_and(|other| other == bytes);
            if !kept {
                eprintln!(
                    "note: cannot keep the neural model in {}: {e}. \
                     It is used now and downloaded again next time",
                    path.display()
                );
            }
        }
        Ok(bytes)
    }

    fn fetch_with_busy_retries(source: &Source) -> Result<minreq::ResponseLazy, String> {
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let budget = Duration::from_secs(source.timeout);
        let mut seconds = source.timeout;
        let mut pauses = [1, 3].into_iter();
        loop {
            let response = minreq::get(&source.url)
                .with_timeout(seconds)
                .with_follow_redirects(false)
                .send_lazy()
                .map_err(|e| e.to_string())?;
            if response.status_code == 200 {
                return Ok(response);
            }
            let message = format!(
                "the server answered {} {}",
                response.status_code, response.reason_phrase
            );
            let Some(delay) = pauses.next().filter(|_| response.status_code == 503) else {
                return Err(message);
            };
            let retry_after = response
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("Retry-After"));
            let wait = match retry_after {
                None => delay,
                Some((_, value)) => match value.trim().parse::<u64>() {
                    Ok(seconds) if value.trim().bytes().all(|b| b.is_ascii_digit()) => seconds,
                    _ => return Err(message),
                },
            };
            drop(response);
            if wait >= budget.saturating_sub(start.elapsed()).as_secs() {
                return Err(message);
            }
            std::thread::sleep(Duration::from_secs(wait));
            seconds = budget.saturating_sub(start.elapsed()).as_secs();
            if seconds == 0 {
                return Err(message);
            }
        }
    }

    fn download(source: &Source) -> Result<Vec<u8>, String> {
        let response = fetch_with_busy_retries(source)?;
        let mut bytes = Vec::new();
        response
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(format!("the file is larger than {MAX_BYTES} bytes"));
        }
        let found = sha256(&bytes);
        if found != source.sha256 {
            return Err(format!(
                "{} bytes with the SHA-256 {found} arrived, not the file with {}",
                bytes.len(),
                source.sha256
            ));
        }
        Ok(bytes)
    }

    /// Put a complete file at `path`, or leave what is there.
    fn store(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut file = temporary_file(dir)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    /// As for any new file, the umask decides who can read it.
    #[cfg(unix)]
    fn temporary_file(dir: &Path) -> std::io::Result<tempfile::NamedTempFile> {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o666))
            .tempfile_in(dir)
    }

    #[cfg(not(unix))]
    fn temporary_file(dir: &Path) -> std::io::Result<tempfile::NamedTempFile> {
        tempfile::NamedTempFile::new_in(dir)
    }

    pub(super) fn sha256(bytes: &[u8]) -> String {
        use std::fmt::Write;
        let mut hex = String::new();
        for byte in Sha256::digest(bytes) {
            // Writing to a string does not fail.
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }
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
        Self::from_onnx_bytes(&published::model_bytes(language)?, language, extras)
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

    /// Runs `neural_english_basic` in a process that has its own cache.
    fn split_with_cache_in(home: &std::path::Path) -> std::process::Output {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sentence::neural::tests::neural_english_basic"])
            .env("HOME", home)
            .env("LOCALAPPDATA", home)
            .env_remove("XDG_CACHE_HOME")
            .output()
            .unwrap()
    }

    /// The cache below the home directory on Linux, macOS and Windows.
    const CACHES: [&str; 3] = [".cache/nnsplit", "Library/Caches/nnsplit", "nnsplit/cache"];

    #[test]
    fn half_a_model_in_the_cache_is_replaced() {
        NeuralSentenceSplitter::new("en").unwrap();
        let model = std::fs::read(cached_model("en")).unwrap();
        let home = tempfile::tempdir().unwrap();
        for cache in CACHES {
            let dir = home.path().join(cache).join("en");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("model.onnx"), &model[..model.len() / 2]).unwrap();
        }
        let output = split_with_cache_in(home.path());
        assert!(output.status.success(), "{output:?}");
        let whole = CACHES.iter().any(|cache| {
            std::fs::read(home.path().join(cache).join("en/model.onnx")).unwrap() == model
        });
        assert!(whole);
    }

    #[test]
    fn without_the_network_the_program_says_what_happens() {
        let cache = tempfile::tempdir().unwrap();
        let message = published::model_bytes_from(&unreachable_address(), Some(cache.path()), "en")
            .unwrap_err();
        for part in ["en/model.onnx", "No text was formatted", "--model-path"] {
            assert!(message.contains(part), "{part}: {message}");
        }
        assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
    }

    /// An address on this machine where nothing listens any more.
    fn unreachable_address() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    }

    #[test]
    fn unknown_language_names_the_known_ones() {
        let message = NeuralSentenceSplitter::new("is")
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("\"is\"") && message.contains("de, en, fr"),
            "{message}"
        );
    }

    fn files_below(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files_below(&path));
            } else {
                found.push(path);
            }
        }
        found
    }

    /// Answers every request with `response` and closes the connection after
    /// `delay`. Returns the address.
    fn serve(response: Vec<u8>, delay: std::time::Duration) -> String {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let response = Arc::new(response);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let response = Arc::clone(&response);
                std::thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let request = BufReader::new(stream.try_clone().unwrap());
                    for line in request.lines() {
                        if line.unwrap_or_default().is_empty() {
                            break;
                        }
                    }
                    // A client that gave up has closed its side.
                    let _ = stream.write_all(&response);
                    std::thread::sleep(delay);
                });
            }
        });
        format!("http://{address}/model.onnx")
    }

    fn ok_response(length: u64, body: &[u8]) -> Vec<u8> {
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n").into_bytes();
        response.extend_from_slice(body);
        response
    }

    #[test]
    fn download_is_kept_and_read_from_the_cache() {
        let body = b"a model".to_vec();
        let sha256 = published::sha256(&body);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("en/model.onnx");
        let mut source = published::Source {
            url: serve(
                ok_response(body.len() as u64, &body),
                std::time::Duration::ZERO,
            ),
            sha256: &sha256,
            timeout: 20,
        };
        assert_eq!(
            published::load(&source, Some(path.as_path())).unwrap(),
            body
        );
        assert_eq!(files_below(dir.path()), std::slice::from_ref(&path));

        source.url = unreachable_address();
        assert_eq!(
            published::load(&source, Some(path.as_path())).unwrap(),
            body
        );
    }

    fn download_sequence(
        replies: &[Vec<u8>],
        expected: &[u8],
        cached: &std::path::Path,
    ) -> Result<Vec<u8>, String> {
        use std::io::{BufRead, BufReader, ErrorKind, Write};
        use std::time::Duration;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let digest = published::sha256(expected);
        let source = published::Source {
            url: format!("http://{}/en/model.onnx", listener.local_addr().unwrap()),
            sha256: &digest,
            timeout: 10,
        };
        std::thread::scope(|scope| {
            let client = scope.spawn(|| published::load(&source, Some(cached)));
            let mut requests = 0;
            while !client.is_finished() {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = BufReader::new(&stream).lines();
                assert_eq!(
                    request.next().unwrap().unwrap(),
                    "GET /en/model.onnx HTTP/1.1"
                );
                assert!(request.any(|line| line.unwrap().is_empty()));
                stream.write_all(&replies[requests]).unwrap();
                requests += 1;
            }
            let result = client.join().unwrap();
            assert_eq!(requests, replies.len(), "{result:?}");
            result
        })
    }

    #[test]
    fn a_busy_host_can_supply_the_file_on_a_later_request() {
        let body = b"verified bytes";
        let busy = b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n".to_vec();
        let ok = ok_response(body.len() as u64, body);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("en/model.onnx");
        let bytes = download_sequence(&[busy.clone(), ok], body, &path).unwrap();
        assert_eq!(bytes, body);
        assert_eq!(std::fs::read(&path).unwrap(), body);

        let wrong = dir.path().join("other/model.onnx");
        let error = download_sequence(&[busy, ok_response(5, b"other")], body, &wrong).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        assert_eq!(files_below(dir.path()), [path]);
    }

    #[test]
    fn retries_stop_at_the_attempt_and_time_limits() {
        let busy = |delay: &str| {
            format!("HTTP/1.1 503 Busy\r\nretry-after: {delay}\r\nContent-Length: 0\r\n\r\n")
                .into_bytes()
        };
        for replies in [
            vec![busy("0"); 3],
            vec![busy("10")],
            vec![busy("invalid")],
            vec![busy("+0")],
            vec![busy("Sun, 06 Nov 1994 08:49:37 GMT")],
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("en/model.onnx");
            let error = download_sequence(&replies, b"data", &path).unwrap_err();
            assert!(error.contains("503 Busy"), "{error}");
            assert!(files_below(dir.path()).is_empty());
        }
    }

    #[test]
    fn failed_download_leaves_nothing_behind() {
        use std::time::Duration;

        let body = b"a model".to_vec();
        let sha256 = published::sha256(&body);
        let length = body.len() as u64;
        let too_much = vec![0; published::MAX_BYTES as usize + 1];
        let mut endless = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        endless.extend_from_slice(&too_much);
        let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 7\r\n\r\na model".to_vec();
        let elsewhere = b"HTTP/1.1 302 Found\r\nLocation: /model.onnx\r\nContent-Length: 0\r\n\r\n";
        let cases = [
            ("not found", missing, Duration::ZERO),
            ("other content", ok_response(7, b"a mudel"), Duration::ZERO),
            ("cut off", ok_response(length, b"a mo"), Duration::ZERO),
            (
                "too long",
                ok_response(published::MAX_BYTES + 1, &too_much),
                Duration::ZERO,
            ),
            ("too long without a length", endless, Duration::ZERO),
            ("redirected", elsewhere.to_vec(), Duration::ZERO),
            (
                "stalled",
                ok_response(length, b"a mo"),
                Duration::from_secs(60),
            ),
        ];
        for (case, response, delay) in cases {
            let dir = tempfile::tempdir().unwrap();
            let source = published::Source {
                url: serve(response, delay),
                sha256: &sha256,
                timeout: if case == "stalled" { 1 } else { 20 },
            };
            let path = dir.path().join("en/model.onnx");
            let started = std::time::Instant::now();
            let result = published::load(&source, Some(path.as_path()));
            assert!(result.is_err(), "{case}: {result:?}");
            assert!(started.elapsed() < Duration::from_secs(20), "{case}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{case}");
        }
    }

    #[test]
    fn downloads_at_the_same_time_do_not_disturb_each_other() {
        let body: Vec<u8> = (0..4_000_000u32).map(|i| (i % 251) as u8).collect();
        let sha256 = published::sha256(&body);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("en/model.onnx");
        let source = published::Source {
            url: serve(
                ok_response(body.len() as u64, &body),
                std::time::Duration::ZERO,
            ),
            sha256: &sha256,
            timeout: 60,
        };
        let start = std::sync::Barrier::new(9);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    assert!(published::load(&source, Some(path.as_path())).unwrap() == body);
                });
            }
            start.wait();
            // What can be seen under the final name is always the whole file.
            for _ in 0..200 {
                if let Ok(seen) = std::fs::read(&path) {
                    assert!(seen == body, "{} bytes", seen.len());
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        assert_eq!(files_below(dir.path()), [path]);
    }

    #[test]
    fn model_is_used_when_the_cache_cannot_be_written() {
        let body = b"a model".to_vec();
        let sha256 = published::sha256(&body);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let source = published::Source {
            url: serve(
                ok_response(body.len() as u64, &body),
                std::time::Duration::ZERO,
            ),
            sha256: &sha256,
            timeout: 20,
        };
        let inside_a_file = file.join("model.onnx");
        assert_eq!(
            published::load(&source, Some(inside_a_file.as_path())).unwrap(),
            body
        );
        assert_eq!(published::load(&source, None).unwrap(), body);
    }

    /// `|` marks where nnsplit 0.5.9 with tract 0.15.8 cut these texts.
    #[test]
    fn cuts_are_those_of_nnsplit_in_every_language() {
        std::thread::scope(|scope| {
            for (lang, texts) in NNSPLIT_CUTS {
                scope.spawn(move || {
                    let bytes = published::model_bytes(lang).unwrap();
                    let model = ParsedModel::from_bytes(&bytes).unwrap();
                    for marked in *texts {
                        let text = marked.replace('|', "");
                        let cuts = model.split(&text).unwrap().join("|");
                        assert_eq!(cuts, *marked, "{lang}");
                    }
                });
            }
        });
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
