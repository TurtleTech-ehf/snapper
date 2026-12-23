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

// A page script that made the text holds on to its text node.
const keep = "<script>window.kept = document.querySelector('p').lastChild;</script>";

test("text updated by the page replaces all of its old sentences", async t => {
  const page = await example(t, `<p><b>Nota.</b> Hola. Adiós.</p>${keep}`);
  const p = page.locator("p");
  const toggle = page.locator("button");
  const write = value => page.evaluate(value => { window.kept.data = value; }, value);
  assert.equal(await p.innerText(), "Nota.\nHola.\nAdiós.");
  await write(" Hello. Goodbye. Thanks.");
  assert.equal(await p.innerText(), "Nota.\nHello.\nGoodbye.\nThanks.");
  await toggle.click();
  await write(" Hallo. Danke.");
  assert.equal(await p.innerText(), "Nota. Hallo. Danke.");
  await toggle.click();
  assert.equal(await p.innerText(), "Nota.\nHallo.\nDanke.");
  await write("");
  assert.equal(await p.innerText(), "Nota.");
});

test("text added by the page follows the text that was there", async t => {
  const page = await example(t, `<p><b>Nota.</b> One. Two.</p>${keep}`);
  const p = page.locator("p");
  const toggle = page.locator("button");
  await page.evaluate(() => { window.kept.data += " Three."; });
  assert.equal(await p.innerText(), "Nota.\nOne.\nTwo.\nThree.");
  await page.evaluate(() => { window.kept.appendData(" Four."); });
  assert.equal(await p.innerText(), "Nota.\nOne.\nTwo.\nThree.\nFour.");
  await page.evaluate(() => {
    window.kept.nodeValue += " Five";
    window.kept.nodeValue += " again.";
    window.kept.textContent += " Six.";
  });
  assert.equal(await p.innerText(), "Nota.\nOne.\nTwo.\nThree.\nFour.\nFive again.\nSix.");
  await toggle.click();
  await page.evaluate(() => { window.kept.insertData(window.kept.length, " Seven."); });
  assert.equal(await p.textContent(), "Nota. One. Two. Three. Four. Five again. Six. Seven.");
  await toggle.click();
  assert.equal(await p.innerText(), "Nota.\nOne.\nTwo.\nThree.\nFour.\nFive again.\nSix.\nSeven.");
});

test("the page edits its text by the offsets it knows", async t => {
  const page = await example(t, `<p>One. Two.</p>${keep}`);
  const p = page.locator("p");
  await page.evaluate(() => { window.kept.insertData(5, "New. "); });
  assert.equal(await p.innerText(), "One.\nNew.\nTwo.");
  await page.evaluate(() => { window.kept.deleteData(0, 5); });
  assert.equal(await p.innerText(), "New.\nTwo.");
  await page.evaluate(() => { window.kept.data = window.kept.data; });
  assert.equal(await p.innerText(), "New.\nTwo.");
  await page.evaluate(() => { window.kept.data = "Zero. " + window.kept.data; });
  assert.equal(await p.innerText(), "Zero.\nNew.\nTwo.");
  await page.evaluate(() => { window.kept.replaceData(0, window.kept.length, "Else. Now."); });
  assert.equal(await p.innerText(), "Else.\nNow.");
  await page.evaluate(() => { window.kept.nodeValue = null; });
  assert.equal(await p.innerText(), "");
});

test("text moved by the page takes its sentences along", async t => {
  const page = await example(t, `<p>One. Two.</p>${keep}`);
  const p = page.locator("p");
  await page.evaluate(() => { window.kept.remove(); });
  assert.equal(await p.textContent(), "");
  assert.equal(await page.evaluate(() => window.kept.data), "One. Two.");
  await page.evaluate(() => { document.querySelector("p").append(window.kept); });
  assert.equal(await p.innerText(), "One.\nTwo.");

  // A placeholder stands in for the text, for a while or only for a moment.
  await page.evaluate(() => { document.querySelector("p").replaceChildren("Loading"); });
  assert.equal(await p.innerText(), "Loading");
  await page.evaluate(() => { document.querySelector("p").replaceChildren(window.kept); });
  assert.equal(await p.innerText(), "One.\nTwo.");
  await page.evaluate(() => {
    const p = document.querySelector("p");
    p.replaceChildren("Loading");
    p.replaceChildren(window.kept);
  });
  assert.equal(await p.innerText(), "One.\nTwo.");
  await page.evaluate(() => {
    const p = document.querySelector("p");
    const all = [...p.childNodes];
    p.replaceChildren("Loading");
    p.replaceChildren(...all);
  });
  assert.equal(await p.innerText(), "One.\nTwo.");

  await page.evaluate(() => {
    const next = document.createElement("b");
    next.textContent = " Three.";
    window.kept.after(next);
  });
  assert.equal(await p.innerText(), "One.\nTwo.\nThree.");
  await page.evaluate(() => { window.kept.replaceWith("Four. Five."); });
  assert.equal(await p.innerText(), "Four.\nFive.\nThree.");
});

test("scripts that go through the text of a page lose no sentence", async t => {
  const page = await example(t, `<p>One. Two. Three.</p>${keep}`);
  const p = page.locator("p");
  await page.evaluate(() => { document.querySelector("p").normalize(); });
  assert.equal(await p.innerText(), "One.\nTwo.\nThree.");

  // Translators write into the text nodes that they find or replace them.
  await page.evaluate(() => {
    const walker = document.createTreeWalker(document.querySelector("p"), NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const text = walker.currentNode;
      text.data = text.data.replace(/\w+/, "[$&]");
    }
  });
  assert.equal(await p.innerText(), "[One].\n[Two].\n[Three].");
  await page.evaluate(() => {
    const walker = document.createTreeWalker(document.querySelector("p"), NodeFilter.SHOW_TEXT);
    const texts = [];
    while (walker.nextNode()) texts.push(walker.currentNode);
    for (const text of texts.filter(text => text.data.trim())) {
      const font = document.createElement("font");
      font.textContent = `(${text.data})`;
      text.replaceWith(font);
    }
  });
  assert.equal(await p.innerText(), "([One].)\n([Two].)\n([Three].)");

  await page.evaluate(() => { window.kept.data = "New. Text."; });
  assert.equal(await p.innerText(), "New.\nText.");
});
