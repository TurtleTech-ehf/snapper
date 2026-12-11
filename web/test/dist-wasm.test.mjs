import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import init, { formatText, WasmConfig, WasmFormat } from "../dist/snapper_fmt.js";

const dist = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../dist");
const wasmPath = path.join(dist, "snapper_fmt_bg.wasm");
const wasmBytes = fs.readFileSync(wasmPath);

test("the built wasm instantiates and splits a fixture", async () => {
  await WebAssembly.compile(wasmBytes);
  await init({ module_or_path: wasmBytes });
  const config = new WasmConfig();
  try {
    config.set_format(WasmFormat.Plaintext);
    config.set_max_width(0);
    config.set_clause_breaks(false);
    config.set_lowercase_starts(false);
    assert.equal(
      formatText("Hello world. This is a test. Another sentence.\n", config),
      "Hello world.\nThis is a test.\nAnother sentence.\n",
    );
  } finally {
    config.free();
  }
});
