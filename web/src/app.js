import init, * as plain from "./snapper_fmt.js";

// build.sh replaces __BUILD__ with a digest of the shipped files, so a new
// release opens a new cache and the worker drops the old one.
const CACHE = "snapper-web-__BUILD__";
const NEURAL_LANGS = new Set(["en", "de", "fr"]);

const SAMPLES = {
  markdown: {
    format: "2",
    text: [
      "# Semantic Line Breaks",
      "",
      "We present a method for formatting prose documents with semantic line breaks, where each sentence occupies its own line. Dr. Smith checked Fig. 3 before submitting the revision. This keeps Git diffs clean when multiple authors edit the same manuscript.",
      "",
      "- Lists stay intact and readable. Even multi-sentence list items break cleanly.",
      "- Inline code like `snapper --check paper.md` is never split.",
      "",
    ].join("\n"),
  },
  latex: {
    format: "1",
    text: [
      "\\section{Introduction}",
      "Semantic line breaks make \\LaTeX{} manuscripts far easier to review in Git. See Eq.~\\ref{eq:energy} and Fig.~3 for the convergence profile (e.g., at $T = 300\\,\\text{K}$). Inline math such as $E = mc^2$ and citations~\\cite{knuth1984} stay intact.",
      "",
    ].join("\n"),
  },
  org: {
    format: "0",
    text: [
      "* Overview",
      "Semantic line breaks keep each sentence on its own line in Org-mode documents. This avoids noisy paragraph reflows in version control diffs. Export blocks, drawers, and source blocks remain untouched.",
      "",
    ].join("\n"),
  },
  plaintext: {
    format: "4",
    text:
      "Semantic line breaks keep each sentence on its own line. Dr. Smith checked Fig. 3, then left the lab. A later edit touches one sentence and the diff stays small.\n",
  },
};

const source = document.querySelector("#source");
const output = document.querySelector("#output");
const status = document.querySelector("#status");
const formatBtn = document.querySelector("#format-btn");
const themeBtn = document.querySelector("#theme");
const formatSelect = document.querySelector("#format");
const neuralBox = document.querySelector("#neural");
const splitterNote = document.querySelector("#splitter-note");
const inputStats = document.querySelector("#input-stats");
const outputStats = document.querySelector("#output-stats");
const previewSentences = document.querySelector("#preview-sentences");
const previewDiff = document.querySelector("#preview-diff");
const inputPane = document.querySelector("#input-pane");
const viewTabs = [...document.querySelectorAll(".view-tab")];
const root = document.documentElement;

let openedName = "";
let ready = false;
let neuralReady = false;
let neuralMod = null;
let neuralPromise = null;
let loadedLang = "";
let loadToken = 0;
// Reading a file takes time. Only the last thing that was opened may be shown.
let openToken = 0;
let activeView = "text";

function themeIsDark() {
  if (root.dataset.theme === "dark") return true;
  if (root.dataset.theme === "light") return false;
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function paintThemeButton() {
  const dark = themeIsDark();
  themeBtn.textContent = dark ? "Light theme" : "Dark theme";
  themeBtn.setAttribute("aria-pressed", dark ? "true" : "false");
}

function initTheme() {
  let stored = null;
  try {
    stored = localStorage.getItem("snapper-theme");
  } catch {
    stored = null;
  }
  if (stored === "light" || stored === "dark") {
    root.dataset.theme = stored;
  }
  paintThemeButton();
}

themeBtn.addEventListener("click", () => {
  const next = themeIsDark() ? "light" : "dark";
  root.dataset.theme = next;
  try {
    localStorage.setItem("snapper-theme", next);
  } catch {
    // Storage may be disabled; keep the in-memory theme choice.
  }
  paintThemeButton();
});

function parseRange(raw) {
  const text = raw.trim();
  if (!text) return null;
  const match = /^(\d+)\s*[:\-]\s*(\d+)$/.exec(text);
  if (!match) {
    throw new Error("Line range must look like 1:20.");
  }
  const start = Number(match[1]);
  const end = Number(match[2]);
  if (start < 1 || end < start) {
    throw new Error("Line range must start at 1 and not run backwards.");
  }
  return { start, end };
}

function readConfig(api) {
  const config = new api.WasmConfig();
  config.set_format(Number(formatSelect.value));
  const width = Number(document.querySelector("#max-width").value);
  config.set_max_width(Number.isFinite(width) && width > 0 ? Math.floor(width) : 0);
  config.set_lang(document.querySelector("#lang").value);
  config.set_clause_breaks(document.querySelector("#clause-breaks").checked);
  config.set_lowercase_starts(document.querySelector("#lowercase-starts").checked);
  const extras = document
    .querySelector("#abbreviations")
    .value.split(",")
    .map((part) => part.trim())
    .filter(Boolean);
  for (const abbrev of extras) config.add_abbreviation(abbrev);
  return config;
}

function lineCount(text) {
  if (text === "") return 0;
  const body = text.endsWith("\n") ? text.slice(0, -1) : text;
  return body.split("\n").length;
}

function wordCount(text) {
  const trimmed = text.trim();
  if (!trimmed) return 0;
  return trimmed.split(/\s+/).length;
}

function updateStats(inputText, outputText) {
  const inLines = lineCount(inputText);
  const inWords = wordCount(inputText);
  inputStats.textContent = `${inLines} ${inLines === 1 ? "line" : "lines"} · ${inWords} ${inWords === 1 ? "word" : "words"}`;

  const outLines = lineCount(outputText);
  const delta = outLines - inLines;
  const deltaText =
    inputText && delta !== 0 ? ` (${delta > 0 ? "+" : ""}${delta})` : "";
  outputStats.textContent = `${outLines} ${outLines === 1 ? "line" : "lines"}${deltaText}`;
}

function renderSentencesPreview(text) {
  previewSentences.replaceChildren();
  if (!text) {
    const empty = document.createElement("p");
    empty.className = "diff-empty";
    empty.textContent = "Formatted sentences will appear here.";
    previewSentences.appendChild(empty);
    return;
  }
  const body = text.endsWith("\n") ? text.slice(0, -1) : text;
  const lines = body.split("\n");
  const frag = document.createDocumentFragment();
  lines.forEach((line, idx) => {
    const row = document.createElement("div");
    row.className = line.trim() === "" ? "sentence-line blank-line" : "sentence-line";
    const num = document.createElement("span");
    num.className = "line-num";
    num.textContent = String(idx + 1);
    const content = document.createElement("span");
    content.textContent = line;
    row.append(num, content);
    frag.appendChild(row);
  });
  previewSentences.appendChild(frag);
}

function renderDiffPreview(beforeText, afterText) {
  previewDiff.replaceChildren();
  if (!beforeText && !afterText) {
    const empty = document.createElement("span");
    empty.className = "diff-empty";
    empty.textContent = "Format text to inspect line-break changes.";
    previewDiff.appendChild(empty);
    return;
  }
  if (beforeText === afterText) {
    const same = document.createElement("span");
    same.className = "diff-empty";
    same.textContent = "No changes. The text is already formatted.";
    previewDiff.appendChild(same);
    return;
  }
  const a = (beforeText.endsWith("\n") ? beforeText.slice(0, -1) : beforeText).split("\n");
  const b = (afterText.endsWith("\n") ? afterText.slice(0, -1) : afterText).split("\n");
  const frag = document.createDocumentFragment();
  const addLine = (cls, prefix, text) => {
    const el = document.createElement("span");
    el.className = `diff-line ${cls}`;
    el.textContent = `${prefix}${text}`;
    frag.appendChild(el);
  };
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length && a[i] === b[j]) {
    addLine("diff-ctx", "  ", a[i]);
    i++;
    j++;
  }
  let ai = a.length - 1;
  let bi = b.length - 1;
  const tail = [];
  while (ai >= i && bi >= j && a[ai] === b[bi]) {
    tail.push(a[ai]);
    ai--;
    bi--;
  }
  for (let k = i; k <= ai; k++) addLine("diff-rm", "- ", a[k]);
  for (let k = j; k <= bi; k++) addLine("diff-add", "+ ", b[k]);
  for (let k = tail.length - 1; k >= 0; k--) addLine("diff-ctx", "  ", tail[k]);
  previewDiff.appendChild(frag);
}

function syncView() {
  output.classList.toggle("hidden", activeView !== "text");
  previewSentences.classList.toggle("hidden", activeView !== "sentences");
  previewDiff.classList.toggle("hidden", activeView !== "diff");
  for (const tab of viewTabs) {
    const on = tab.dataset.view === activeView;
    tab.classList.toggle("active", on);
    tab.setAttribute("aria-selected", on ? "true" : "false");
    tab.tabIndex = on ? 0 : -1;
  }
  if (activeView === "sentences") renderSentencesPreview(output.value);
  if (activeView === "diff") renderDiffPreview(source.value, output.value);
}

for (const tab of viewTabs) {
  tab.addEventListener("click", () => {
    activeView = tab.dataset.view || "text";
    syncView();
  });
  tab.addEventListener("keydown", (event) => {
    const at = viewTabs.indexOf(tab);
    const next = {
      ArrowRight: at + 1,
      ArrowLeft: at - 1,
      Home: 0,
      End: viewTabs.length - 1,
    }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const target = viewTabs[(next + viewTabs.length) % viewTabs.length];
    target.click();
    target.focus();
  });
}

function syncFormatButton() {
  formatBtn.disabled = !ready || (neuralBox.checked && !neuralReady);
}

let timer = 0;

function formatNow(note = "") {
  window.clearTimeout(timer);
  if (!ready) return;
  if (neuralBox.checked && !neuralReady) return;
  const api = neuralBox.checked ? neuralMod : plain;
  const input = source.value;
  const config = readConfig(api);
  try {
    const range = parseRange(document.querySelector("#range").value);
    const t0 = performance.now();
    const formatted = range
      ? api.formatRange(input, config, range.start, range.end)
      : api.formatText(input, config);
    const ms = Math.max(0.1, performance.now() - t0).toFixed(1);
    output.value = formatted;
    updateStats(input, formatted);
    if (activeView === "sentences") renderSentencesPreview(formatted);
    if (activeView === "diff") renderDiffPreview(input, formatted);
    const summary = neuralBox.checked
      ? `Formatted with the neural model in ${ms} ms. ${lineCount(formatted)} lines.`
      : `Formatted in ${ms} ms. ${lineCount(formatted)} lines.`;
    status.textContent = note ? `${note} ${summary}` : summary;
    status.removeAttribute("aria-busy");
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    status.textContent = `Could not format. ${message}`;
    status.removeAttribute("aria-busy");
  } finally {
    config.free();
  }
}

source.addEventListener("input", () => {
  updateStats(source.value, output.value);
  window.clearTimeout(timer);
  timer = window.setTimeout(() => formatNow(), 200);
});

for (const id of [
  "format",
  "max-width",
  "range",
  "abbreviations",
  "clause-breaks",
  "lowercase-starts",
]) {
  document.querySelector(`#${id}`).addEventListener("change", () => formatNow());
}

document.querySelector("#lang").addEventListener("change", () => {
  if (neuralBox.checked) {
    void activateNeural();
  } else {
    formatNow();
  }
});

formatBtn.addEventListener("click", () => formatNow());

document.querySelector("#clear-btn").addEventListener("click", () => {
  openToken++;
  openedName = "";
  source.value = "";
  output.value = "";
  updateStats("", "");
  if (activeView === "sentences") renderSentencesPreview("");
  if (activeView === "diff") renderDiffPreview("", "");
  status.textContent = "Cleared.";
  source.focus();
});

for (const btn of document.querySelectorAll(".sample-btn")) {
  btn.addEventListener("click", () => {
    const key = btn.dataset.sample;
    const sample = key && SAMPLES[key];
    if (!sample) return;
    openToken++;
    openedName = `sample.${key === "latex" ? "tex" : key === "markdown" ? "md" : key === "org" ? "org" : "txt"}`;
    formatSelect.value = sample.format;
    source.value = sample.text;
    formatNow(`Loaded ${key} sample.`);
  });
}

async function fetchSameOrigin(rel) {
  const url = new URL(rel, document.baseURI);
  if (url.origin !== location.origin) {
    throw new Error("The model must come from this site.");
  }
  let cache = null;
  try {
    cache = await caches.open(CACHE);
    const hit = await cache.match(url);
    if (hit) return new Uint8Array(await hit.arrayBuffer());
  } catch {
    cache = null;
  }
  const fresh = await fetch(url.href);
  if (!fresh.ok) {
    throw new Error("The neural model file did not load.");
  }
  if (cache) {
    try {
      await cache.put(url, fresh.clone());
    } catch {
      // Cache Storage may be blocked. The bytes are still in memory.
    }
  }
  return new Uint8Array(await fresh.arrayBuffer());
}

function ensureNeural() {
  if (!neuralPromise) {
    neuralPromise = import("./snapper_neural.js")
      .then(async (mod) => {
        await mod.default();
        neuralMod = mod;
        return mod;
      })
      .catch((err) => {
        neuralPromise = null;
        throw err;
      });
  }
  return neuralPromise;
}

async function activateNeural() {
  const token = ++loadToken;
  if (!neuralBox.checked) {
    neuralReady = false;
    splitterNote.textContent = "Default splitter. Neural mode is off.";
    status.removeAttribute("aria-busy");
    syncFormatButton();
    formatNow();
    return;
  }
  neuralReady = false;
  syncFormatButton();
  status.setAttribute("aria-busy", "true");
  status.textContent = "Loading the neural model.";
  splitterNote.textContent = "Loading the neural model from this site.";
  const lang = document.querySelector("#lang").value;
  if (!NEURAL_LANGS.has(lang)) {
    if (token !== loadToken) return;
    status.textContent = `No neural model is published for ${lang}. Choose en, de, or fr.`;
    splitterNote.textContent = "Neural mode needs a model for this language.";
    status.removeAttribute("aria-busy");
    return;
  }
  try {
    const api = await ensureNeural();
    if (token !== loadToken) return;
    if (loadedLang !== lang) {
      const bytes = await fetchSameOrigin(`models/${lang}.onnx`);
      if (token !== loadToken) return;
      api.loadNeuralModel(bytes, lang);
      loadedLang = lang;
    }
    neuralReady = true;
    status.textContent = "Neural model ready. Text stays in this browser.";
    splitterNote.textContent =
      "Neural model loaded from this site. Your text stays in this browser.";
    status.removeAttribute("aria-busy");
    syncFormatButton();
    formatNow();
  } catch (err) {
    if (token !== loadToken) return;
    neuralReady = false;
    loadedLang = "";
    neuralBox.checked = false;
    const message = err instanceof Error ? err.message : String(err);
    const note = `The neural model did not load. ${message}`;
    status.textContent = note;
    splitterNote.textContent = "Default splitter. Neural mode is off.";
    status.removeAttribute("aria-busy");
    syncFormatButton();
    formatNow(note);
  }
}

neuralBox.addEventListener("change", () => {
  void activateNeural();
});

async function loadFile(file) {
  if (!file) return;
  const token = ++openToken;
  if (!ready) status.textContent = "The formatter is still loading.";
  let text;
  try {
    text = await file.text();
  } catch {
    if (token === openToken) status.textContent = `Could not open ${file.name}. The browser cannot read it.`;
    return;
  }
  await loading;
  if (!ready || token !== openToken) return;
  openedName = file.name;
  source.value = text;
  const detected = plain.detectFormat(file.name);
  let note;
  if (detected === undefined || detected === null) {
    note = "That extension is not a snapper format. The format menu was left as it is.";
  } else {
    formatSelect.value = String(detected);
    note = `Opened ${file.name}.`;
  }
  formatNow(note);
}

document.querySelector("#open-file").addEventListener("change", async (event) => {
  const inputEl = event.target;
  const file = inputEl.files && inputEl.files[0];
  inputEl.value = "";
  await loadFile(file);
});

inputPane.addEventListener("dragover", (event) => {
  event.preventDefault();
  inputPane.classList.add("drag-over");
});

inputPane.addEventListener("dragleave", () => {
  inputPane.classList.remove("drag-over");
});

inputPane.addEventListener("drop", async (event) => {
  event.preventDefault();
  inputPane.classList.remove("drag-over");
  const file = event.dataTransfer && event.dataTransfer.files && event.dataTransfer.files[0];
  await loadFile(file);
});

document.querySelector("#copy-btn").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(output.value);
    status.textContent = "Copied.";
  } catch {
    output.focus();
    output.select();
    status.textContent = "Clipboard unavailable. The output is selected.";
  }
});

document.querySelector("#download-btn").addEventListener("click", () => {
  const name = (openedName.split(/[/\\]/).pop() || "formatted.txt").replace(/[^\w.\-]+/g, "_");
  const blob = new Blob([output.value], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = name || "formatted.txt";
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  status.textContent = "Downloaded.";
});

source.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
    event.preventDefault();
    formatNow();
  }
});

initTheme();
updateStats("", "");

const FORMAT_IDS = {
  org: 0,
  latex: 1,
  markdown: 2,
  rst: 3,
  plaintext: 4,
  typst: 5,
  asciidoc: 6,
};

function registerWebMcp() {
  const mc = typeof navigator !== "undefined" ? navigator.modelContext : null;
  if (!mc || typeof mc.registerTool !== "function") return;
  if (window.__snapperWebAppMcpRegistered) return;
  window.__snapperWebAppMcpRegistered = true;

  const tools = [
    {
      name: "reflow_semantic_linebreaks",
      description: "Format prose with semantic line breaks entirely in browser WebAssembly without uploading text.",
      annotations: { readOnlyHint: true },
      inputSchema: {
        type: "object",
        properties: {
          text: { type: "string", description: "Prose document to format" },
          format: {
            type: "string",
            enum: Object.keys(FORMAT_IDS),
            description: "Markup format (default: markdown)",
          },
          lang: {
            type: "string",
            enum: ["en", "de", "fr", "is", "pl"],
            description: "Sentence language (default: en)",
          },
          max_width: { type: "integer", minimum: 0, description: "Optional line width limit (0 = unlimited)" },
          clause_breaks: { type: "boolean", description: "Break long clauses inside sentences" },
          lowercase_starts: { type: "boolean", description: "Allow sentences starting with lowercase letters" },
          abbreviations: {
            type: "array",
            items: { type: "string" },
            description: "Additional abbreviations that should not end sentences",
          },
          range: { type: "string", description: "Optional 1-indexed line range like 1:20" },
          apply_to_editor: { type: "boolean", description: "Also place the input and formatted output into the page editor" },
        },
        required: ["text"],
        additionalProperties: false,
      },
      execute: async (input) => {
        if (!ready) throw new Error("Snapper WebAssembly formatter is still loading.");
        const text = typeof input?.text === "string" ? input.text : "";
        const formatKey =
          typeof input?.format === "string" && Object.prototype.hasOwnProperty.call(FORMAT_IDS, input.format)
            ? input.format
            : "markdown";
        const lang =
          typeof input?.lang === "string" && ["en", "de", "fr", "is", "pl"].includes(input.lang)
            ? input.lang
            : "en";
        const config = new plain.WasmConfig();
        try {
          config.set_format(FORMAT_IDS[formatKey]);
          const width = Number(input?.max_width ?? 0);
          config.set_max_width(Number.isFinite(width) && width > 0 ? Math.floor(width) : 0);
          config.set_lang(lang);
          config.set_clause_breaks(Boolean(input?.clause_breaks));
          config.set_lowercase_starts(Boolean(input?.lowercase_starts));
          if (Array.isArray(input?.abbreviations)) {
            for (const item of input.abbreviations) {
              const trimmed = String(item).trim();
              if (trimmed) config.add_abbreviation(trimmed);
            }
          }
          const range = typeof input?.range === "string" ? parseRange(input.range) : null;
          const formatted = range
            ? plain.formatRange(text, config, range.start, range.end)
            : plain.formatText(text, config);
          if (input?.apply_to_editor) {
            formatSelect.value = String(FORMAT_IDS[formatKey]);
            document.querySelector("#lang").value = lang;
            source.value = text;
            output.value = formatted;
            updateStats(text, formatted);
          }
          return {
            formatted,
            lineCount: lineCount(formatted),
            format: formatKey,
            lang,
            version: plain.version(),
            localOnly: true,
          };
        } finally {
          config.free();
        }
      },
    },
    {
      name: "list_snapper_formats",
      description: "Return supported formats, languages, sample names, and the loaded Snapper WebAssembly version.",
      annotations: { readOnlyHint: true },
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      execute: async () => ({
        formats: Object.keys(FORMAT_IDS),
        languages: ["en", "de", "fr", "is", "pl"],
        neuralLanguages: [...NEURAL_LANGS],
        samples: Object.keys(SAMPLES),
        version: ready ? plain.version() : "loading",
        localOnly: true,
      }),
    },
    {
      name: "load_snapper_sample",
      description: "Load one of the built-in prose samples into the Snapper Web editor and format it locally.",
      inputSchema: {
        type: "object",
        properties: {
          sample: { type: "string", enum: Object.keys(SAMPLES) },
        },
        required: ["sample"],
        additionalProperties: false,
      },
      execute: async (input) => {
        const key = typeof input?.sample === "string" ? input.sample : "";
        const sample = SAMPLES[key];
        if (!sample) throw new Error(`Unknown sample: ${key}`);
        formatSelect.value = sample.format;
        source.value = sample.text;
        formatNow(`Loaded ${key} sample.`);
        return {
          sample: key,
          format: key,
          input: sample.text,
          formatted: output.value,
        };
      },
    },
  ];

  for (const tool of tools) {
    try {
      mc.registerTool(tool);
    } catch {}
  }
}

const loading = init()
  .then(() => {
    ready = true;
    neuralBox.disabled = false;
    syncFormatButton();
    registerWebMcp();
    status.textContent = `Ready. Snapper ${plain.version()}. Text stays in this browser.`;
    if (source.value) formatNow();
    if ("serviceWorker" in navigator) {
      navigator.serviceWorker.register("./sw.js").catch(() => {});
    }
  })
  .catch((err) => {
    const message = err instanceof Error ? err.message : String(err);
    status.textContent = `The formatter did not load. ${message}`;
  });
