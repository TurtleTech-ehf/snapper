import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { after, before, test } from "node:test";
import { chromium } from "playwright";

const reader = await readFile(new URL("../static/sembr.js", import.meta.url), "utf8");
let browser;
before(async () => { browser = await chromium.launch(); });
after(async () => { await browser.close(); });

async function example(t, markup, options = "") {
  const page = await browser.newPage();
  t.after(() => page.close());
  await page.route("https://example.test/**", route => {
    if (route.request().url().endsWith("/sembr.js")) {
      return route.fulfill({ contentType: "application/javascript", body: reader });
    }
    return route.fulfill({ contentType: "text/html; charset=utf-8", body: `
      <!doctype html><main>${markup}</main>
      <button class="sembr-toggle">Reading <span class="sembr-state">off</span></button>
      <script defer src="/sembr.js" ${options}></script>` });
  });
  await page.goto("https://example.test/");
  return page;
}

test("questions survive links, curly quotes, line wraps and nonbreaking spaces", async t => {
  const page = await example(t, '<p><a href="#why">“Why?”</a>&nbsp;<strong>Ready?</strong> Yes.\nNext?</p>');
  const p = page.locator("p");
  const source = await p.textContent();
  assert.equal(await p.innerText(), "“Why?”\nReady?\nYes.\nNext?");
  assert.equal(await p.locator("a").getAttribute("href"), "#why");
  assert.equal(await p.locator("strong").textContent(), "Ready?");
  assert.equal(await page.evaluate(() => localStorage.getItem("sembr")), null);
  const toggle = page.locator("button");
  assert.equal(await toggle.getAttribute("aria-pressed"), "true");
  await toggle.press("Space");
  assert.equal(await p.textContent(), source);
  assert.equal(await toggle.getAttribute("aria-pressed"), "false");
  await page.reload();
  assert.equal(await toggle.innerText(), "Reading off");
  assert.equal(await p.locator(".snapper-br").count(), 0);
  await toggle.press("Enter");
  assert.equal(await p.innerText(), "“Why?”\nReady?\nYes.\nNext?");
});

test("source line wrapping, mixed lines and protected content", async t => {
  const page = await example(t, `
    <p>Why?\n  This sentence\n  wraps.</p>
    <p>First? Second.\nThird.</p>
    <p>Dr. Brown uses 3.14 and <code>why? yes.</code> in a test. Works!</p>
    <p class="no-sembr">Skip? Me.</p>`);
  assert.deepEqual(await page.locator("p").allInnerTexts(), [
    "Why?\nThis sentence wraps.", "First?\nSecond.\nThird.",
    "Dr. Brown uses 3.14 and why? yes. in a test.\nWorks!", "Skip? Me."
  ]);
});

test("saved preference overrides the site default and follows navigation", async t => {
  const page = await example(t, "<p>Wait? Go.</p>", 'data-sembr-default="off"');
  const toggle = page.locator("button");
  assert.equal(await toggle.innerText(), "Reading off");
  await toggle.click();
  await page.reload();
  assert.equal(await toggle.innerText(), "Reading on");
  await page.evaluate(() => {
    const p = document.createElement("p");
    p.textContent = "Still here? Yes.";
    document.querySelector("main").replaceChildren(p);
  });
  assert.equal(await page.locator("p").innerText(), "Still here?\nYes.");
  await toggle.click();
  await toggle.click();
  assert.equal(await page.locator(".snapper-br").count(), 1);
});

test("an unavailable formatter leaves a working JavaScript reader", async t => {
  const page = await example(t, "<p>One? Two.</p>", 'data-sembr-default="off" data-sembr-engine="wasm"');
  await page.route("https://app.snapper.turtletech.us/**", route => route.abort());
  await page.locator("button").click();
  await page.waitForSelector('html[data-sembr-active-engine="js"]');
  assert.equal(await page.locator("p").innerText(), "One?\nTwo.");
});
