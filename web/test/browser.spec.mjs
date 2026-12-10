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
  "/snapper_fmt.js",
  "/snapper_fmt_bg.wasm",
  "/sw.js",
]);

const records = [];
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

function assertSafe(entry, origin) {
  expect(entry.sampleInUrl, redact(entry.url)).toBe(false);
  expect(entry.sampleInBody).toBe(false);
  expect(entry.bodyBytes).toBe(0);
  if (entry.url.startsWith("blob:") || entry.url.startsWith("data:")) return;
  expect(entry.method).toBe("GET");
  const url = new URL(entry.url);
  expect(url.origin).toBe(origin);
  expect(url.search).toBe("");
  expect(url.username).toBe("");
  expect(url.password).toBe("");
  expect(ALLOWED.has(url.pathname), url.pathname).toBe(true);
}

async function arm(page, origin, phase) {
  await page.route("**/*", async (route) => {
    const request = route.request();
    const entry = note(phase.current, request);
    assertSafe(entry, origin);
    await route.continue();
  });
  page.on("console", (msg) => {
    if (msg.type() === "error") consoleErrors.push(redact(msg.text()));
  });
  page.on("pageerror", (err) => {
    consoleErrors.push(redact(String(err)));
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
  lines.push(`with_body=${records.filter((entry) => entry.bodyBytes > 0).length}`);
  lines.push(
    `carrying_sample=${records.filter((entry) => entry.sampleInUrl || entry.sampleInBody).length}`,
  );
  lines.push(`console_errors=${consoleErrors.length}`);
  for (const error of consoleErrors) lines.push(`console=${error}`);
  fs.writeFileSync(dest, lines.join("\n") + "\n");
});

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
      if ((theme === "dark") !== dark) await page.locator("#theme").click();
    }
    await setTheme("light");
    await page.screenshot({ path: path.join(shotDir, "light.png") });
    await setTheme("dark");
    await page.screenshot({ path: path.join(shotDir, "dark.png") });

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
});
