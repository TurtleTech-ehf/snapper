import assert from "node:assert/strict";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";
import esbuild from "esbuild";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const built = await esbuild.build({
    entryPoints: [path.join(root, "src/extension.ts")],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    external: ["vscode", "vscode-languageclient/node"],
});
const code = built.outputFiles[0].text;

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));

/** Loads the real extension with a stand-in editor and language client. */
function load(t, { script = "exit 0", setting, file = "/tmp/note.md", startClient, folder } = {}) {
    const dir = mkdtempSync(path.join(tmpdir(), "snapper-ext-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const bin = path.join(dir, "snapper");
    writeFileSync(bin, `#!/bin/sh\n[ "$1" = --version ] && { echo snapper 1; exit 0; }\n${script}\n`);
    chmodSync(bin, 0o755);

    const shown = { error: [], warning: [], info: [], output: [] };
    const commands = new Map();
    const configListeners = [];
    const clients = [];
    const watchers = [];
    const say = (kind) => (text) => {
        shown[kind].push(text);
        return Promise.resolve(undefined);
    };
    const disposable = { dispose() {} };
    const channel = { appendLine: (line) => shown.output.push(line), append() {}, show() {}, dispose() {} };
    const config = { path: setting ?? bin };
    const vscode = {
        commands: {
            registerCommand: (name, run) => { commands.set(name, run); return disposable; },
            executeCommand: (name, ...args) => Promise.resolve(commands.get(name)?.(...args)),
        },
        env: { openExternal() {} },
        StatusBarAlignment: { Right: 2 },
        Uri: { parse: (value) => value },
        window: {
            createOutputChannel: () => channel,
            createStatusBarItem: () => ({ show() {}, dispose() {} }),
            showErrorMessage: say("error"),
            showWarningMessage: say("warning"),
            showInformationMessage: say("info"),
            activeTextEditor: { document: { uri: { fsPath: file } } },
        },
        workspace: {
            workspaceFolders: folder ? [{ uri: { fsPath: folder } }] : undefined,
            getConfiguration: () => ({ inspect: () => ({ globalValue: config.path }) }),
            createFileSystemWatcher: () => {
                const watcher = { disposed: false, dispose() { this.disposed = true; } };
                watchers.push(watcher);
                return watcher;
            },
            onDidChangeConfiguration: (listener) => { configListeners.push(listener); return disposable; },
        },
    };
    class LanguageClient {
        state = "initial";
        constructor(_id, _name, server) { this.server = server; clients.push(this); }
        onDidChangeState() { return disposable; }
        async start() {
            this.state = "starting";
            await (startClient ? startClient(this, clients.length) : settle());
            this.state = "running";
        }
        async stop() {
            // The real client joins a stop under way and refuses one before it runs.
            if (this.state === "stopping") return this.stopped;
            if (this.state !== "running") throw new Error(`can't be stopped: ${this.state}`);
            this.state = "stopping";
            this.stopped = settle();
            await this.stopped;
            this.state = "stopped";
        }
    }
    const modules = {
        vscode,
        "vscode-languageclient/node": {
            LanguageClient,
            CloseAction: {},
            ErrorAction: {},
            State: { Running: "running" },
        },
    };
    const module = { exports: {} };
    const nodeRequire = createRequire(import.meta.url);
    vm.runInThisContext(`(function (module, exports, require) {${code}\n})`)(
        module, module.exports, (name) => modules[name] ?? nodeRequire(name),
    );
    const context = { subscriptions: [], globalState: { get: () => true, update() {} } };
    module.exports.activate(context);
    return {
        dir, bin, shown, clients, watchers, config,
        run: (name) => Promise.resolve(commands.get(`snapper.${name}`)()),
        changePath: (value) => {
            config.path = value;
            configListeners.forEach((listener) => listener({ affectsConfiguration: () => true }));
        },
        deactivate: () => module.exports.deactivate(),
        live: () => clients.filter((client) => client.state === "running" || client.state === "starting"),
    };
}

test("a complete diff is shown", async (t) => {
    const ext = load(t, { script: "echo '-one two'; echo '+one'; exit 1" });
    await ext.run("showDiff");
    assert.match(ext.shown.output.join("\n"), /--- Diff preview ---\n-one two\n\+one/);
    assert.deepEqual(ext.shown.error, []);
});

test("a diff that fails says why instead of showing nothing", async (t) => {
    // snapper exits with 1 for an error too, not only for a difference.
    const ext = load(t, { script: "echo 'error: failed to read note.md' >&2; exit 1" });
    await ext.run("showDiff");
    assert.match(ext.shown.error.join("\n"), /failed to read note\.md/);
    assert.doesNotMatch(ext.shown.output.join("\n"), /Diff preview/);
});

test("a diff that breaks off is not shown as the whole diff", async (t) => {
    const ext = load(t, { script: "echo '-one two'; kill -9 $$" });
    await ext.run("showDiff");
    assert.equal(ext.shown.error.length, 1);
    assert.doesNotMatch(ext.shown.output.join("\n"), /Diff preview/);
});

test("a diff of more than one megabyte is shown to its end", async (t) => {
    const ext = load(t, { script: "head -c 3000000 /dev/zero | tr '\\0' x; echo; echo LAST; exit 1" });
    await ext.run("showDiff");
    assert.deepEqual(ext.shown.error, []);
    assert.match(ext.shown.output.join("\n"), /LAST/);
});

test("a check that fails is not reported as a file that needs formatting", async (t) => {
    const ext = load(t, { script: "echo 'error: failed to read note.md' >&2; exit 1" });
    await ext.run("checkFile");
    assert.deepEqual(ext.shown.warning, []);
    assert.match(ext.shown.error.join("\n"), /failed to read note\.md/);
    const other = load(t, { script: "echo 'would reformat: note.md' >&2; exit 1" });
    await other.run("checkFile");
    assert.deepEqual(other.shown.warning, ["File needs formatting."]);
});

test("overlapping restarts leave one server running", async (t) => {
    const ext = load(t);
    await Promise.allSettled([ext.run("restartServer"), ext.run("restartServer"), ext.run("restartServer")]);
    await settle();
    assert.equal(ext.live().length, 1);
    assert.equal(ext.watchers.filter((watcher) => !watcher.disposed).length, 1);
    ext.changePath(ext.bin);
    ext.changePath(ext.bin);
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(ext.live().length, 1);
    await ext.deactivate();
    assert.equal(ext.live().length, 0);
});

test("a server that failed to start can be started again", async (t) => {
    const ext = load(t, {
        startClient: async (client, count) => {
            if (count === 1) {
                client.state = "startFailed";
                throw new Error("no answer");
            }
        },
    });
    await settle();
    await ext.run("restartServer");
    assert.equal(ext.live().length, 1);
});

test("a relative program path never starts a file of the opened folder", async (t) => {
    const ext = load(t, { setting: "./snapper" });
    await settle();
    assert.equal(ext.clients.length, 0);
    assert.match(ext.shown.output.join("\n"), /full path/);
    await ext.run("initProject").catch(() => {});
    await ext.run("showDiff");
    assert.doesNotMatch(ext.shown.output.join("\n"), /Diff preview/);
});

test("the extension waits for workspace trust", async () => {
    const manifest = createRequire(import.meta.url)("../package.json");
    assert.equal(manifest.capabilities?.untrustedWorkspaces?.supported, false);
    assert.equal(manifest.contributes.configuration.properties["snapper.path"].scope, "machine");
});
