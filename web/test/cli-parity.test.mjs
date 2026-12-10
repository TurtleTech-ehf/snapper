import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import init, {
  formatRange,
  formatText,
  version,
  WasmConfig,
  WasmFormat,
} from "../pkg/snapper_fmt.js";
import initNeural, * as neural from "../pkg-neural/snapper_neural.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../..");
const bin =
  process.env.SNAPPER_BIN ?? path.join(repo, "target", "debug", "snapper");
const wasmBytes = fs.readFileSync(path.join(here, "../pkg/snapper_fmt_bg.wasm"));
await init({ module_or_path: wasmBytes });
const neuralWasmBytes = fs.readFileSync(path.join(here, "../pkg-neural/snapper_neural_bg.wasm"));
await initNeural({ module_or_path: neuralWasmBytes });

function modelFile(lang) {
  return path.join(here, "../models", `${lang}.onnx`);
}

let loadedNeuralLang = "";
function useNeuralModel(lang) {
  if (loadedNeuralLang === lang) return;
  neural.loadNeuralModel(fs.readFileSync(modelFile(lang)), lang);
  loadedNeuralLang = lang;
}

const cargo = fs.readFileSync(path.join(repo, "Cargo.toml"), "utf8");
const crateVersion = cargo.match(/^version = "([^"]+)"/m)[1];

function fixture(name) {
  return fs.readFileSync(path.join(repo, "tests", "fixtures", name), "utf8");
}

function base(name, input, format, cliFormat) {
  return {
    name,
    input,
    format,
    cliFormat,
    maxWidth: 0,
    clauseBreaks: false,
    lowercaseStarts: false,
    lang: null,
    abbrevs: [],
    range: null,
  };
}

const cases = [
  base("sample.md", fixture("sample.md"), WasmFormat.Markdown, "markdown"),
  base("md_fences.md", fixture("md_fences.md"), WasmFormat.Markdown, "markdown"),
  base("mixed_list.md", fixture("mixed_list.md"), WasmFormat.Markdown, "markdown"),
  base("edge_cases.txt", fixture("edge_cases.txt"), WasmFormat.Plaintext, "plaintext"),
  base("abbreviations.txt", fixture("abbreviations.txt"), WasmFormat.Plaintext, "plaintext"),
  base("edge_cases.org", fixture("edge_cases.org"), WasmFormat.Org, "org"),
  base("comment.tex", fixture("comment.tex"), WasmFormat.Latex, "latex"),
  base("math.tex", fixture("math.tex"), WasmFormat.Latex, "latex"),
  base("rst", "Hello world.\n\nAnother sentence.\n", WasmFormat.Rst, "rst"),
  base("typst", "Hello world. Another sentence.\n", WasmFormat.Typst, "typst"),
  base("asciidoc", "Hello world. Another sentence.\n", WasmFormat.AsciiDoc, "asciidoc"),
];

{
  const width = base(
    "max-width",
    "This sentence is long enough to wrap when the width is small.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  width.maxWidth = 24;
  cases.push(width);
}

{
  const clause = base(
    "clause-breaks",
    "Alpha, beta, and gamma.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  clause.clauseBreaks = true;
  cases.push(clause);
}

{
  const lower = base(
    "lowercase-starts",
    "pass. pytest starts here.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  lower.lowercaseStarts = true;
  cases.push(lower);
}

{
  const abbrev = base(
    "extra-abbreviation",
    "Run GROMACS. Then analyse the output.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  abbrev.abbrevs = ["GROMACS"];
  cases.push(abbrev);
}

{
  const lang = base(
    "lang-de",
    "Dr. Schmidt ging nach Hause. Er war müde.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  lang.lang = "de";
  cases.push(lang);
}

{
  const range = base(
    "range",
    "One. Two.\nThree. Four.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  range.range = [2, 2];
  cases.push(range);
}

function cliOutput(spec, extraArgs = []) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "snapper-web-"));
  const toml = spec.abbrevs.length
    ? `extra_abbreviations = [${spec.abbrevs.map((item) => JSON.stringify(item)).join(", ")}]\n`
    : "";
  const cfg = path.join(dir, "snapperrc.toml");
  fs.writeFileSync(cfg, toml);
  const args = [
    "--native",
    "--config",
    cfg,
    "--format",
    spec.cliFormat,
    "--max-width",
    String(spec.maxWidth),
  ];
  if (spec.clauseBreaks) args.push("--clause-breaks");
  if (spec.lowercaseStarts) args.push("--lowercase-starts");
  if (spec.lang) args.push("--lang", spec.lang);
  if (spec.range) args.push("--range", `${spec.range[0]}:${spec.range[1]}`);
  args.push(...extraArgs);
  const result = spawnSync(bin, args, {
    cwd: dir,
    input: spec.input,
    encoding: "utf8",
  });
  assert.equal(result.status, 0, `${spec.name}: ${result.stderr}`);
  return result.stdout;
}

function wasmOutput(spec) {
  const config = new WasmConfig();
  try {
    config.set_format(spec.format);
    config.set_max_width(spec.maxWidth);
    config.set_clause_breaks(spec.clauseBreaks);
    config.set_lowercase_starts(spec.lowercaseStarts);
    if (spec.lang) config.set_lang(spec.lang);
    for (const abbrev of spec.abbrevs) config.add_abbreviation(abbrev);
    if (spec.range) return formatRange(spec.input, config, spec.range[0], spec.range[1]);
    return formatText(spec.input, config);
  } finally {
    config.free();
  }
}

test("wasm package version matches the crate", () => {
  assert.equal(version(), crateVersion);
});

for (const spec of cases) {
  test(`wasm matches the CLI: ${spec.name}`, () => {
    assert.equal(wasmOutput(spec), cliOutput(spec));
  });
}

function neuralWasmOutput(spec) {
  const lang = spec.lang || "en";
  useNeuralModel(lang);
  const config = new neural.WasmConfig();
  try {
    config.set_format(spec.format);
    config.set_max_width(spec.maxWidth);
    config.set_clause_breaks(spec.clauseBreaks);
    config.set_lowercase_starts(spec.lowercaseStarts);
    config.set_lang(lang);
    for (const abbrev of spec.abbrevs) config.add_abbreviation(abbrev);
    if (spec.range) return neural.formatRange(spec.input, config, spec.range[0], spec.range[1]);
    return neural.formatText(spec.input, config);
  } finally {
    config.free();
  }
}

function neuralCliOutput(spec) {
  const lang = spec.lang || "en";
  const withLang = spec.lang ? spec : { ...spec, lang };
  return cliOutput(withLang, ["--neural", "--model-path", modelFile(lang)]);
}

const neuralCases = [
  base(
    "neural-plain",
    "Hello world. This is a test. Another sentence.\n",
    WasmFormat.Plaintext,
    "plaintext",
  ),
  base(
    "neural-no-period",
    "This is a sentence This is another.\n",
    WasmFormat.Plaintext,
    "plaintext",
  ),
  base(
    "neural-fig",
    "Dr. Smith checked Fig. 3, then left. A later sentence follows.\n",
    WasmFormat.Plaintext,
    "plaintext",
  ),
  base(
    "neural-markdown",
    "Hello world. Another sentence.\n",
    WasmFormat.Markdown,
    "markdown",
  ),
  base(
    "neural-org-link",
    "See [[https://example.com][Ex. Site]] for details. Then continue.\n",
    WasmFormat.Org,
    "org",
  ),
];

{
  const clause = base(
    "neural-clause",
    "Alpha, beta, and gamma.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  clause.clauseBreaks = true;
  neuralCases.push(clause);
}

{
  const lower = base(
    "neural-lower",
    "pass. pytest starts here.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  lower.lowercaseStarts = true;
  neuralCases.push(lower);
}

{
  const abbrev = base(
    "neural-abbrev",
    "Run GROMACS. Then analyse the output.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  abbrev.abbrevs = ["GROMACS"];
  neuralCases.push(abbrev);
}

{
  const german = base(
    "neural-de",
    "Das ist ein Test. Das ist noch ein Test.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  german.lang = "de";
  neuralCases.push(german);
}

{
  const french = base(
    "neural-fr",
    "Bonjour le monde. Ceci est un test.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  french.lang = "fr";
  neuralCases.push(french);
}

{
  const range = base(
    "neural-range",
    "One. Two.\nThree. Four.\n",
    WasmFormat.Plaintext,
    "plaintext",
  );
  range.range = [2, 2];
  neuralCases.push(range);
}

test("neural wasm matches the CLI", () => {
  const bare = neuralCases.find((item) => item.name === "neural-no-period");
  assert.notEqual(wasmOutput(bare), neuralWasmOutput(bare));
  for (const spec of neuralCases) {
    assert.equal(neuralWasmOutput(spec), neuralCliOutput(spec), spec.name);
  }
});
