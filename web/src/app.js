import init, {
  detectFormat,
  formatRange,
  formatText,
  version,
  WasmConfig,
} from "./snapper_fmt.js";

const source = document.querySelector("#source");
const output = document.querySelector("#output");
const status = document.querySelector("#status");
const formatBtn = document.querySelector("#format-btn");
const themeBtn = document.querySelector("#theme");
const formatSelect = document.querySelector("#format");
const root = document.documentElement;

let openedName = "";
let ready = false;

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

function readConfig() {
  const config = new WasmConfig();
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

let timer = 0;

function formatNow(note = "") {
  window.clearTimeout(timer);
  if (!ready) return;
  const input = source.value;
  const config = readConfig();
  try {
    const range = parseRange(document.querySelector("#range").value);
    const formatted = range
      ? formatRange(input, config, range.start, range.end)
      : formatText(input, config);
    output.value = formatted;
    const summary = `Formatted. ${lineCount(formatted)} lines.`;
    status.textContent = note ? `${note} ${summary}` : summary;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    status.textContent = `Could not format. ${message}`;
  } finally {
    config.free();
  }
}

source.addEventListener("input", () => {
  window.clearTimeout(timer);
  timer = window.setTimeout(() => formatNow(), 200);
});

for (const id of ["format", "max-width", "lang", "range", "abbreviations", "clause-breaks", "lowercase-starts"]) {
  document.querySelector(`#${id}`).addEventListener("change", () => formatNow());
}

formatBtn.addEventListener("click", () => formatNow());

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
  const detected = detectFormat(file.name);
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
    formatBtn.disabled = false;
    status.textContent = `Ready. Snapper ${version()}. Text stays in this browser.`;
    if ("serviceWorker" in navigator) {
      navigator.serviceWorker.register("./sw.js").catch(() => {});
    }
  })
  .catch((err) => {
    const message = err instanceof Error ? err.message : String(err);
    status.textContent = `The formatter did not load. ${message}`;
  });
