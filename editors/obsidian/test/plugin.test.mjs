import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";
import esbuild from "esbuild";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const built = await esbuild.build({
  entryPoints: [path.join(root, "src/main.ts")],
  bundle: true,
  write: false,
  platform: "node",
  format: "cjs",
  external: ["obsidian", "@snapper/wasm", "@snapper/wasm/*"],
});
const code = built.outputFiles[0].text;

/** Loads the real plugin with a stand-in vault, editor and formatter. */
async function load(saved, fileName = "note.md") {
  const listeners = [];
  const file = { name: fileName };
  const formats = [];
  const editor = {
    text: "",
    getValue() { return this.text; },
    setValue(value) { this.text = value; },
    getCursor: () => 0,
    setCursor() {},
  };
  const tabs = [];
  class Plugin {
    app = {
      vault: { on: (name, run) => { listeners.push({ name, run }); return listeners.length; } },
      workspace: { getActiveViewOfType: () => ({ file, editor }) },
    };
    data = saved;
    async loadData() { return this.data; }
    async saveData(value) { this.data = structuredClone(value); }
    addCommand() {}
    addSettingTab(tab) { tabs.push(tab); }
    registerEvent() {}
  }
  const toggles = new Map();
  class Setting {
    setName(name) { this.name = name; return this; }
    setDesc() { return this; }
    control(add) {
      const chain = new Proxy({}, {
        get: (_, key) => (value) => {
          if (key === "onChange") toggles.set(this.name, value);
          return chain;
        },
      });
      add(chain);
      return this;
    }
    addToggle(add) { return this.control(add); }
    addText(add) { return this.control(add); }
    addDropdown(add) { return this.control(add); }
  }
  class PluginSettingTab { containerEl = { empty() {} }; }
  const modules = {
    obsidian: { Plugin, Setting, PluginSettingTab, MarkdownView: class {} },
    "@snapper/wasm": {
      Format: { Markdown: 2 },
      SnapperFormatter: class {
        async init() {}
        detectFormat(name) { return name.endsWith(".md") ? 2 : null; }
        formatText(text, options) {
          formats.push(options.format);
          return text.replaceAll(". ", ".\n");
        }
      },
    },
    "@snapper/wasm/pkg/snapper_fmt_bg.wasm": new ArrayBuffer(0),
  };
  const module = { exports: {} };
  vm.runInThisContext(`(function (module, exports, require) {${code}\n})`)(
    module, module.exports, (name) => modules[name],
  );
  const plugin = new module.exports.default();
  await plugin.onload();
  tabs[0].display();
  return {
    formats,
    set: (on) => toggles.get("Format on save")(on),
    save(text) {
      editor.text = text;
      for (const { name, run } of listeners) if (name === "modify") run(file);
      return editor.text;
    },
  };
}

test("format on save starts and stops with its setting, without a reload", async () => {
  const plugin = await load({ formatOnSave: false });
  assert.equal(plugin.save("One. Two."), "One. Two.");
  await plugin.set(true);
  assert.equal(plugin.save("One. Two."), "One.\nTwo.");
  await plugin.set(false);
  assert.equal(plugin.save("One. Two."), "One. Two.");
});

test("a saved setting counts from the start", async () => {
  const plugin = await load({ formatOnSave: true });
  assert.equal(plugin.save("One. Two."), "One.\nTwo.");
  await plugin.set(false);
  assert.equal(plugin.save("One. Two."), "One. Two.");
});

test("a note with an unknown suffix is formatted as Markdown", async () => {
  const plugin = await load({ formatOnSave: true }, "note.notes");
  plugin.save("One. Two.");
  assert.deepEqual(plugin.formats, [2]);
});
