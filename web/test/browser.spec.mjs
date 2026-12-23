import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";

const TOKEN = "SNAPPER_BROWSER_SAMPLE";
const PHRASE = "the diff stays small";
const AUDIT =
  `${TOKEN} sits in this sentence. A second sentence follows it.`;
const AUDIT_OUT =
  `${TOKEN} sits in this sentence.\nA second sentence follows it.`;
const PRETTY =
  "Semantic line breaks keep each sentence on its own line. Dr. Smith checked Fig. 3, then left the lab. A later edit touches one sentence and the diff stays small.";
const PRETTY_OUT =
  "Semantic line breaks keep each sentence on its own line.\nDr. Smith checked Fig. 3, then left the lab.\nA later edit touches one sentence and the diff stays small.";

const ALLOWED = new Set([
  "/",
  "/index.html",
  "/app.js",
  "/app.css",
  "/favicon.svg",
  "/favicon.ico",
  "/snapper_logo.png",
  "/antics-badge.svg",
  "/fonts/atkinson-hyperlegible-next-400.woff2",
  "/fonts/atkinson-hyperlegible-next-500.woff2",
  "/fonts/atkinson-hyperlegible-next-600.woff2",
  "/fonts/atkinson-hyperlegible-next-700.woff2",
  "/fonts/atkinson-hyperlegible-next-800.woff2",
  "/fonts/jetbrains-mono-400.woff2",
  "/snapper_fmt.js",
  "/snapper_fmt_bg.wasm",
  "/snapper_neural.js",
  "/snapper_neural_bg.wasm",
  "/models/en.onnx",
  "/models/de.onnx",
  "/models/fr.onnx",
  "/sw.js",
]);

const records = [];
const responses = [];
const consoleErrors = [];

function redact(value) {
  return value.split(TOKEN).join("[sample]").split(PHRASE).join("[phrase]");
}

function note(phase, request) {
  const url = request.url();
  const body = request.postData() ?? "";
  const entry = {
    phase,
    method: request.method(),
    url,
    type: request.resourceType(),
    bodyBytes: Buffer.byteLength(body),
    sampleInUrl: url.includes(TOKEN) || url.includes(PHRASE),
    sampleInBody: body.includes(TOKEN) || body.includes(PHRASE),
  };
  records.push(entry);
  return entry;
}

const ANTICS_ORIGIN = "https://antics-api.turtletech.us";

function assertSafe(entry, origin) {
  expect(entry.sampleInUrl, redact(entry.url)).toBe(false);
  expect(entry.sampleInBody).toBe(false);
  if (entry.url.startsWith("blob:") || entry.url.startsWith("data:")) return;
  const url = new URL(entry.url);
  expect(url.search).toBe("");
  expect(url.username).toBe("");
  expect(url.password).toBe("");
  if (url.origin === ANTICS_ORIGIN) {
    if (entry.method === "GET") {
      expect(url.pathname).toBe("/antics.js");
      expect(entry.bodyBytes).toBe(0);
    } else {
      expect(entry.method).toBe("POST");
      expect(url.pathname).toBe("/api/event");
    }
    return;
  }
  expect(entry.bodyBytes).toBe(0);
  expect(entry.method).toBe("GET");
  expect(url.origin).toBe(origin);
  const allowed =
    ALLOWED.has(url.pathname) || url.pathname.startsWith("/snippets/");
  expect(allowed, url.pathname).toBe(true);
}

async function arm(page, origin, phase) {
  await page.route("**/*", async (route) => {
    const request = route.request();
    const entry = note(phase.current, request);
    assertSafe(entry, origin);
    const url = new URL(request.url());
    if (url.origin === ANTICS_ORIGIN) {
      if (url.pathname === "/antics.js") {
        await route.fulfill({
          status: 200,
          contentType: "application/javascript; charset=utf-8",
          body: 'fetch("https://antics-api.turtletech.us/api/event",{method:"POST",headers:{"Content-Type":"text/plain"},body:JSON.stringify({n:null,u:location.href})}).catch(function(){});',
        });
        return;
      }
      await route.fulfill({ status: 202, body: "" });
      return;
    }
    await route.continue();
  });
  page.on("console", (msg) => {
    if (msg.type() === "error") {
      const locUrl = msg.location()?.url ?? "";
      if (
        locUrl.startsWith(ANTICS_ORIGIN) &&
        msg.text().includes("ERR_INTERNET_DISCONNECTED")
      ) {
        return;
      }
      consoleErrors.push(redact(msg.text()));
    }
  });
  page.on("pageerror", (err) => {
    consoleErrors.push(redact(String(err)));
  });
  page.on("response", (response) => {
    const request = response.request();
    responses.push({
      phase: phase.current,
      url: request.url(),
      status: response.status(),
      bytes: Number(response.headers()["content-length"] || 0),
    });
  });
}

test.afterAll(() => {
  const dest = process.env.NETWORK_AUDIT
    ? process.env.NETWORK_AUDIT
    : path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../test-results/network-audit.log");
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  const lines = records.map((entry) =>
    [
      `phase=${entry.phase}`,
      `method=${entry.method}`,
      `type=${entry.type}`,
      `bytes=${entry.bodyBytes}`,
      `sample=${entry.sampleInUrl || entry.sampleInBody}`,
      `url=${redact(entry.url)}`,
    ].join(" "),
  );
  const formatPhases = records.filter((entry) => entry.phase === "format");
  lines.push(`requests=${records.length}`);
  lines.push(`format_phase_requests=${formatPhases.length}`);
  lines.push(
    `app_with_body=${records.filter((entry) => entry.bodyBytes > 0 && !entry.url.startsWith(ANTICS_ORIGIN)).length}`,
  );
  lines.push(
    `carrying_sample=${records.filter((entry) => entry.sampleInUrl || entry.sampleInBody).length}`,
  );
  lines.push(`console_errors=${consoleErrors.length}`);
  for (const error of consoleErrors) lines.push(`console=${error}`);
  const sums = new Map();
  for (const item of responses) {
    const key = item.phase;
    sums.set(key, (sums.get(key) || 0) + item.bytes);
  }
  for (const [phase, bytes] of sums) {
    lines.push(`response_bytes phase=${phase} bytes=${bytes}`);
  }
  fs.writeFileSync(dest, lines.join("\n") + "\n");
});

async function heapSnapshot(page) {
  const session = await page.context().newCDPSession(page);
  await session.send("Performance.enable");
  const { metrics } = await session.send("Performance.getMetrics");
  await session.detach();
  const jsHeap = metrics.find((item) => item.name === "JSHeapUsedSize");
  const memory = await page.evaluate(() => {
    const heap = performance.memory;
    if (!heap) return null;
    return {
      usedJSHeapSize: heap.usedJSHeapSize,
      totalJSHeapSize: heap.totalJSHeapSize,
    };
  });
  return {
    jsHeapUsedSize: jsHeap ? jsHeap.value : null,
    performanceMemory: memory,
  };
}

test.describe("network audit", () => {
  test.use({
    serviceWorkers: "block",
    viewport: { width: 1280, height: 860 },
  });

  test("formatting stays in the browser", async ({ page, baseURL }) => {
    const origin = new URL(baseURL).origin;
    const phase = { current: "load" };
    await arm(page, origin, phase);
    await page.goto("/");
    await expect(page.getByRole("note")).toContainText("not uploaded");
    await expect(page.getByRole("textbox", { name: "Input" })).toBeVisible();
    await expect(page.getByRole("textbox", { name: "Output" })).toBeVisible();
    await expect(page.locator("#status")).toContainText("Ready");
    await page.waitForLoadState("networkidle");
    expect(consoleErrors).toEqual([]);

    const fonts = await page.evaluate(async () => {
      await document.fonts.ready;
      const faces = [];
      for (const sheet of document.styleSheets) {
        for (const rule of sheet.cssRules) {
          if (rule.type !== CSSRule.FONT_FACE_RULE) continue;
          const src = rule.style.getPropertyValue("src");
          const match = /url\("([^"]+)"\)/.exec(src);
          faces.push({
            family: rule.style.getPropertyValue("font-family").replaceAll('"', ""),
            weight: rule.style.getPropertyValue("font-weight"),
            display: rule.style.getPropertyValue("font-display"),
            url: match ? match[1] : "",
          });
        }
      }
      const loaded = [];
      for (const face of faces) {
        const response = await fetch(face.url);
        const bytes = new Uint8Array(await response.arrayBuffer());
        loaded.push({
          url: face.url,
          status: response.status,
          origin: new URL(face.url, location.href).origin,
          magic: Array.from(bytes.subarray(0, 4)),
        });
      }
      return {
        faces,
        loaded,
        sans: document.fonts.check('16px "Atkinson Hyperlegible Next"'),
        heavy: document.fonts.check('800 32px "Atkinson Hyperlegible Next"'),
        mono: document.fonts.check('16px "JetBrains Mono"'),
        h1: getComputedStyle(document.querySelector("h1")).fontFamily,
        body: getComputedStyle(document.body).fontFamily,
        area: getComputedStyle(document.querySelector("#source")).fontFamily,
      };
    });
    expect(fonts.faces).toHaveLength(6);
    expect(fonts.sans).toBe(true);
    expect(fonts.heavy).toBe(true);
    expect(fonts.mono).toBe(true);
    expect(fonts.h1).toContain("Atkinson Hyperlegible Next");
    expect(fonts.body).toContain("Atkinson Hyperlegible Next");
    expect(fonts.area).toContain("JetBrains Mono");
    for (const face of fonts.faces) {
      expect(face.display).toBe("swap");
      expect(face.url.includes("://")).toBe(false);
    }
    for (const file of fonts.loaded) {
      expect(file.status, file.url).toBe(200);
      expect(file.origin).toBe(origin);
      expect(file.magic).toEqual([0x77, 0x4f, 0x46, 0x32]);
    }

    phase.current = "format";
    const before = records.length;
    await page.locator("#source").fill(AUDIT);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(AUDIT_OUT);
    expect(records.length).toBe(before);

    await page.locator("#source").fill(PRETTY);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(PRETTY_OUT);
    expect(records.length).toBe(before);

    await page.locator("#clause-breaks").check();
    await page.locator("#source").fill("Alpha, beta, and gamma.\n");
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue("Alpha,\nbeta,\nand gamma.\n");
    expect(records.length).toBe(before);
    await page.locator("#clause-breaks").uncheck();

    await page.setInputFiles("#open-file", {
      name: "note.md",
      mimeType: "text/markdown",
      buffer: Buffer.from("Hello world. Another sentence.\n"),
    });
    await expect(page.locator("#format")).toHaveValue("2");
    await expect(page.locator("#output")).toHaveValue("Hello world.\nAnother sentence.\n");
    expect(records.length).toBe(before);

    await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
    await page.getByRole("button", { name: "Copy" }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(
      "Hello world.\nAnother sentence.\n",
    );

    const downloadPromise = page.waitForEvent("download");
    await page.getByRole("button", { name: "Download" }).click();
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toBe("note.md");
    expect(fs.readFileSync(await download.path(), "utf8")).toBe(
      "Hello world.\nAnother sentence.\n",
    );
    expect(records.length).toBe(before);

    phase.current = "offline";
    await page.context().setOffline(true);
    await page.locator("#source").fill("Offline sentence one. Offline sentence two.");
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(
      "Offline sentence one.\nOffline sentence two.",
    );
    expect(records.length).toBe(before);
    await page.context().setOffline(false);

    const shotDir = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "../test-results/screenshots",
    );
    fs.mkdirSync(shotDir, { recursive: true });
    await page.locator("#source").fill(PRETTY);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(PRETTY_OUT);

    async function setTheme(theme) {
      const pressed = await page.locator("#theme").getAttribute("aria-pressed");
      const dark = pressed === "true";
      if ((theme === "dark") !== dark) {
        await page.locator("#theme").click();
        await page.locator("#theme").blur();
        await page.mouse.move(0, 0);
      }
    }
    await setTheme("light");
    await page.screenshot({ path: path.join(shotDir, "light.png"), animations: "disabled" });
    await setTheme("dark");
    await page.screenshot({ path: path.join(shotDir, "dark.png"), animations: "disabled" });

    await page.setInputFiles("#open-file", {
      name: "key.asc",
      mimeType: "text/plain",
      buffer: Buffer.from("Hello world. Another sentence.\n"),
    });
    await expect(page.locator("#status")).toContainText("not a snapper format");

    const storageState = await page.evaluate(() => ({
      localKeys: Object.keys(localStorage),
      theme: localStorage.getItem("snapper-theme"),
      sessionLen: sessionStorage.length,
      cookie: document.cookie,
      search: window.location.search,
      hash: window.location.hash,
    }));
    expect(storageState.localKeys).toEqual(["snapper-theme"]);
    expect(["light", "dark"]).toContain(storageState.theme);
    expect(storageState.sessionLen).toBe(0);
    expect(storageState.cookie).toBe("");
    expect(storageState.search).toBe("");
    expect(storageState.hash).toBe("");

    expect(records.length).toBe(before);
    expect(consoleErrors).toEqual([]);
  });

  test("page still loads and formats when storage is blocked", async ({ page, baseURL }) => {
    const origin = new URL(baseURL).origin;
    const phase = { current: "load" };
    await page.addInitScript(() => {
      Object.defineProperty(window, "localStorage", {
        get() {
          throw new DOMException("Access is denied for this document.", "SecurityError");
        },
      });
    });
    await arm(page, origin, phase);
    await page.goto("/");
    await expect(page.locator("#status")).toContainText("Ready");
    phase.current = "format";
    const before = records.length;
    await page.locator("#source").fill("First sentence. Second sentence.");
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue("First sentence.\nSecond sentence.");
    await page.locator("#theme").click();
    expect(records.length).toBe(before);
    expect(consoleErrors).toEqual([]);
  });

  test("neural formatting stays on this origin", async ({ page, baseURL }) => {
    test.setTimeout(90_000);
    const origin = new URL(baseURL).origin;
    const phase = { current: "load" };
    await arm(page, origin, phase);
    await page.goto("/");
    await expect(page.locator("#status")).toContainText("Ready");
    await expect(page.locator("#neural")).not.toBeChecked();
    await expect(page.locator("#splitter-note")).toContainText("Neural mode is off");
    const memory = { defaultReady: await heapSnapshot(page) };

    phase.current = "format";
    const beforeFormat = records.length;
    await page.locator("#source").fill(PRETTY);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(PRETTY_OUT);
    expect(records.length).toBe(beforeFormat);
    memory.defaultFormatted = await heapSnapshot(page);

    const neuralIn = `${TOKEN} is a sentence This is another.`;
    const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
    const bin = process.env.SNAPPER_BIN ?? path.join(repo, "target", "debug", "snapper");
    const model = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "../models/en.onnx",
    );
    const cli = spawnSync(
      bin,
      ["--native", "--format", "plaintext", "--neural", "--model-path", model, "--lang", "en"],
      { input: neuralIn, encoding: "utf8" },
    );
    expect(cli.status, cli.stderr).toBe(0);
    const neuralOut = cli.stdout;
    const plainCli = spawnSync(bin, ["--native", "--format", "plaintext"], {
      input: neuralIn,
      encoding: "utf8",
    });
    expect(plainCli.status, plainCli.stderr).toBe(0);
    expect(neuralOut).not.toBe(plainCli.stdout);

    phase.current = "neural-load";
    const beforeNeural = records.length;
    await page.locator("#neural").check();
    await expect(page.locator("#status")).toContainText("Loading the neural model");
    await expect(page.locator("#splitter-note")).toContainText("loaded from this site", {
      timeout: 60_000,
    });
    await expect(page.locator("#status")).toContainText("neural model");
    const loadRequests = records.slice(beforeNeural);
    expect(loadRequests.length).toBeGreaterThan(0);
    for (const entry of loadRequests) {
      expect(entry.sampleInUrl, redact(entry.url)).toBe(false);
      expect(entry.sampleInBody).toBe(false);
      expect(new URL(entry.url).origin).toBe(origin);
    }
    const paths = loadRequests.map((entry) => new URL(entry.url).pathname);
    expect(paths).toContain("/models/en.onnx");
    expect(paths).toContain("/snapper_neural_bg.wasm");
    memory.neuralReady = await heapSnapshot(page);

    phase.current = "neural-format";
    const beforeNeuralFormat = records.length;
    await page.locator("#source").fill(neuralIn);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(neuralOut);
    expect(records.length).toBe(beforeNeuralFormat);
    memory.neuralFormatted = await heapSnapshot(page);

    await page.locator("#neural").uncheck();
    await expect(page.locator("#output")).toHaveValue(plainCli.stdout);
    expect(records.length).toBe(beforeNeuralFormat);

    phase.current = "neural-cached";
    await page.locator("#neural").check();
    await expect(page.locator("#splitter-note")).toContainText("loaded from this site");
    await expect(page.locator("#output")).toHaveValue(neuralOut);
    expect(records.length).toBe(beforeNeuralFormat);

    phase.current = "neural-offline";
    await page.context().setOffline(true);
    await page.locator("#source").fill(neuralIn);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(neuralOut);
    expect(records.length).toBe(beforeNeuralFormat);
    await page.context().setOffline(false);

    const shotDir = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "../test-results/screenshots",
    );
    fs.mkdirSync(shotDir, { recursive: true });
    await page.locator("#source").fill(PRETTY);
    await page.getByRole("button", { name: "Format" }).click();
    async function setTheme(theme) {
      const pressed = await page.locator("#theme").getAttribute("aria-pressed");
      const dark = pressed === "true";
      if ((theme === "dark") !== dark) {
        await page.locator("#theme").click();
        await page.locator("#theme").blur();
        await page.mouse.move(0, 0);
      }
    }
    await setTheme("light");
    await page.screenshot({ path: path.join(shotDir, "neural-light.png"), animations: "disabled" });
    await setTheme("dark");
    await page.screenshot({ path: path.join(shotDir, "neural-dark.png"), animations: "disabled" });

    const memPath = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "../test-results/memory.json",
    );
    fs.writeFileSync(memPath, JSON.stringify(memory, null, 2) + "\n");
    expect(consoleErrors).toEqual([]);
  });
});

test.describe("offline reload", () => {
  test.use({
    serviceWorkers: "allow",
    viewport: { width: 1280, height: 860 },
  });

  test("a reload after the first load still formats offline", async ({ page, baseURL }) => {
    const origin = new URL(baseURL).origin;
    const phase = { current: "worker" };
    await arm(page, origin, phase);
    await page.goto("/");
    await expect(page.locator("#status")).toContainText("Ready");
    await page.evaluate(async () => {
      await navigator.serviceWorker.ready;
    });
    await page.reload();
    await expect(page.locator("#status")).toContainText("Ready");
    await page.context().setOffline(true);
    await page.reload();
    await expect(page.locator("#status")).toContainText("Ready");
    phase.current = "format";
    const before = records.length;
    await page.locator("#source").fill("Cached page. Still local.");
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue("Cached page.\nStill local.");
    expect(records.length).toBe(before);
    expect(consoleErrors).toEqual([]);
  });

  test("a reload after the neural model loads still formats offline", async ({ page, baseURL }) => {
    test.setTimeout(90_000);
    const origin = new URL(baseURL).origin;
    const phase = { current: "worker" };
    await arm(page, origin, phase);
    await page.goto("/");
    await expect(page.locator("#status")).toContainText("Ready");
    await page.evaluate(async () => {
      await navigator.serviceWorker.ready;
    });
    await page.locator("#neural").check();
    await expect(page.locator("#splitter-note")).toContainText("loaded from this site", {
      timeout: 60_000,
    });
    await page.reload();
    await expect(page.locator("#status")).toContainText("Ready");
    await page.locator("#neural").check();
    await expect(page.locator("#splitter-note")).toContainText("loaded from this site", {
      timeout: 60_000,
    });
    await page.context().setOffline(true);
    await page.reload();
    await expect(page.locator("#status")).toContainText("Ready");
    await page.locator("#neural").check();
    await expect(page.locator("#splitter-note")).toContainText("loaded from this site", {
      timeout: 60_000,
    });
    phase.current = "format";
    const before = records.length;
    const cachedIn = "Cached neural sentence. Still local.";
    const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
    const bin = process.env.SNAPPER_BIN ?? path.join(repo, "target", "debug", "snapper");
    const model = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../models/en.onnx");
    const cli = spawnSync(
      bin,
      ["--native", "--format", "plaintext", "--neural", "--model-path", model, "--lang", "en"],
      { input: cachedIn, encoding: "utf8" },
    );
    expect(cli.status, cli.stderr).toBe(0);
    await page.locator("#source").fill(cachedIn);
    await page.getByRole("button", { name: "Format" }).click();
    await expect(page.locator("#output")).toHaveValue(cli.stdout);
    expect(records.length).toBe(before);
    expect(consoleErrors).toEqual([]);
  });
});
