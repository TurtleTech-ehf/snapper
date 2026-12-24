import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { after, before, test } from "node:test";
import { chromium } from "playwright";

let browser;
before(async () => { browser = await chromium.launch(); });
after(async () => { await browser.close(); });

const badges = {
  snapper: "Read with Snapper",
  antics: "Stats by Antics",
  ookcite: "Cite with OokCite",
  ridley: "Papers in Ridley",
};

for (const [file, title] of Object.entries(badges)) {
  test(`the words "${title}" need no font and fit into the badge`, async () => {
    const svg = await readFile(new URL(`../static/${file}-badge.svg`, import.meta.url), "utf8");
    assert.doesNotMatch(svg, /<text|font-family/, "the badge depends on the fonts of the page around it");
    assert.match(svg, new RegExp(`<title id="badge-title">${title}</title>`));
    const page = await browser.newPage();
    await page.setContent(svg);
    const label = await page.locator(".label").evaluate((group) => {
      const { x, y, width, height } = group.getBBox();
      return { left: x, right: x + width, top: y, bottom: y + height };
    });
    await page.close();
    assert.ok(label.left >= 40 && label.right <= 160, JSON.stringify(label));
    assert.ok(label.top >= 8 && label.bottom <= 28, JSON.stringify(label));
  });
}
