import init, * as plain from "./snapper_fmt.js";

// build.sh replaces __BUILD__ with a digest of the shipped files, so a new
// release opens a new cache and the worker drops the old one.
const CACHE = "snapper-web-__BUILD__";
const NEURAL_LANGS = new Set(["en", "de", "fr"]);

const source = document.querySelector("#source");
const output = document.querySelector("#output");
const status = document.querySelector("#status");
const formatBtn = document.querySelector("#format-btn");
const themeBtn = document.querySelector("#theme");
const formatSelect = document.querySelector("#format");
const neuralBox = document.querySelector("#neural");
const splitterNote = document.querySelector("#splitter-note");
const root = document.documentElement;

let openedName = "";
let ready = false;
let neuralReady = false;
let neuralMod = null;
let neuralPromise = null;
let loadedLang = "";
let loadToken = 0;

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
    const formatted = range
      ? api.formatRange(input, config, range.start, range.end)
      : api.formatText(input, config);
    output.value = formatted;
    const summary = neuralBox.checked
      ? `Formatted with the neural model. ${lineCount(formatted)} lines.`
      : `Formatted. ${lineCount(formatted)} lines.`;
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

document.querySelector("#open-file").addEventListener("change", async (event) => {
  const inputEl = event.target;
  const file = inputEl.files && inputEl.files[0];
  if (!file) return;
  if (!ready) {
    status.textContent = "The formatter is still loading.";
    return;
  }
  openedName = file.name;
  source.value = await file.text();
  inputEl.value = "";
  const detected = plain.detectFormat(file.name);
  let note;
  if (detected === undefined || detected === null) {
    note = "That extension is not a snapper format. The format menu was left as it is.";
  } else {
    formatSelect.value = String(detected);
    note = `Opened ${file.name}.`;
  }
  formatNow(note);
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

init()
  .then(() => {
    ready = true;
    neuralBox.disabled = false;
    syncFormatButton();
    status.textContent = `Ready. Snapper ${plain.version()}. Text stays in this browser.`;
    if ("serviceWorker" in navigator) {
      navigator.serviceWorker.register("./sw.js").catch(() => {});
    }
  })
  .catch((err) => {
    const message = err instanceof Error ? err.message : String(err);
    status.textContent = `The formatter did not load. ${message}`;
  });
