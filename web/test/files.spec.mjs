import fs from "node:fs";
import { expect, test } from "@playwright/test";

test.use({ serviceWorkers: "block" });

test.beforeEach(async ({ page }) => {
  await page.route("https://antics-api.turtletech.us/**", (route) => route.abort());
});

/** Drops a file whose text arrives when the test calls `arrive(name)`. */
async function drop(page, name, text) {
  await page.evaluate(({ name, text }) => {
    window.arrivals ??= {};
    const file = new File([text], name);
    file.text = () => new Promise((resolve, reject) => {
      window.arrivals[name] = () => (text === null ? reject(new Error("The file is gone.")) : resolve(text));
    });
    const event = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", { value: { files: [file] } });
    document.querySelector("#input-pane").dispatchEvent(event);
  }, { name, text });
}

async function arrive(page, name) {
  await page.waitForFunction((name) => window.arrivals[name], name);
  await page.evaluate(async (name) => {
    window.arrivals[name]();
    await new Promise((resolve) => setTimeout(resolve, 50));
  }, name);
}

async function downloaded(page) {
  const waiting = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download" }).click();
  const download = await waiting;
  return [download.suggestedFilename(), fs.readFileSync(await download.path(), "utf8")];
}

test("the last file that was opened wins, with its own name", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#status")).toContainText("Ready");
  await drop(page, "large.org", "Large one. Large two.");
  await drop(page, "small.md", "Small one. Small two.");
  await arrive(page, "small.md");
  await arrive(page, "large.org");
  await expect(page.locator("#source")).toHaveValue("Small one. Small two.");
  await expect(page.locator("#format")).toHaveValue("2");
  expect(await downloaded(page)).toEqual(["small.md", "Small one.\nSmall two."]);
});

test("a sample or an empty page is not overwritten by a file that arrives late", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#status")).toContainText("Ready");
  await drop(page, "late.org", "Late one. Late two.");
  await page.getByRole("button", { name: "LaTeX" }).click();
  await arrive(page, "late.org");
  await expect(page.locator("#source")).toHaveValue(/section\{Introduction\}/);
  expect((await downloaded(page))[0]).toBe("sample.tex");

  await drop(page, "later.org", "Later one. Later two.");
  await page.getByRole("button", { name: "Clear" }).click();
  await arrive(page, "later.org");
  await expect(page.locator("#source")).toHaveValue("");
});

test("a file that cannot be read leaves the open document alone", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#status")).toContainText("Ready");
  await drop(page, "good.md", "Good one. Good two.");
  await arrive(page, "good.md");
  await drop(page, "gone.md", null);
  await arrive(page, "gone.md");
  await expect(page.locator("#status")).toContainText("Could not open gone.md");
  expect(await downloaded(page)).toEqual(["good.md", "Good one.\nGood two."]);
});

test("text that is there before the formatter is ready gets formatted", async ({ page }) => {
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  await page.route("**/snapper_fmt_bg.wasm", async (route) => {
    await held;
    await route.continue();
  });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await page.locator("#source").fill("Early one. Early two.");
  await page.waitForTimeout(300);
  await expect(page.locator("#output")).toHaveValue("");
  release();
  await expect(page.locator("#output")).toHaveValue("Early one.\nEarly two.");

  const again = await page.context().newPage();
  let releaseFile;
  const heldFile = new Promise((resolve) => { releaseFile = resolve; });
  await again.route("**/snapper_fmt_bg.wasm", async (route) => {
    await heldFile;
    await route.continue();
  });
  await again.goto("/", { waitUntil: "domcontentloaded" });
  await again.setInputFiles("#open-file", { name: "early.md", mimeType: "", buffer: Buffer.from("File one. File two.") });
  releaseFile();
  await expect(again.locator("#output")).toHaveValue("File one.\nFile two.");
  await expect(again.locator("#format")).toHaveValue("2");
});
