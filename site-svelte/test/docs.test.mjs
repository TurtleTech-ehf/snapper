import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { lowContrast, tabStops } from "../../web/test/contrast.mjs";
import { modes, open, widths } from "./serve.mjs";

let site;
before(async () => { site = await open(); });
after(() => site.close());

const guide = "/docs/howto/web-reader-toggle";

test("docs activate the wasm reader engine from snapper.turtletech.us alone", async () => {
  const page = await site.page();
  const hosts = [];
  page.on("request", (request) => hosts.push(new URL(request.url()).host));
  await page.goto(site.base + guide, { waitUntil: "load" });
  await page.waitForSelector('html[data-sembr-active-engine="wasm"]');
  assert.ok(!hosts.includes("app.snapper.turtletech.us"));
  await page.context().close();
});

test("a jump to a heading ends right below the header", async () => {
  for (const width of widths) {
    for (const [target, reducedMotion] of [["#quick-drop-in", "reduce"], ["#hugo", "reduce"], ["#hugo", "no-preference"]]) {
      const page = await site.page(guide + target, { width, reducedMotion });
      // The reader splits the paragraphs above after the browser has jumped.
      await page.waitForSelector("html[data-sembr-active-engine]");
      await page.waitForFunction(() => {
        const still = window.lastTop === window.scrollY;
        window.lastTop = window.scrollY;
        return still;
      }, null, { polling: 400 });
      const gap = await page.evaluate((id) => {
        const bars = [...document.querySelectorAll(".sy-head, .sy-breadcrumbs")].map((bar) => bar.getBoundingClientRect().bottom);
        const heading = document.querySelector(id).querySelector("h1, h2, h3");
        return heading.getBoundingClientRect().top - Math.max(0, ...bars.filter((bottom) => bottom < 160));
      }, target);
      await page.context().close();
      assert.ok(gap >= 0 && gap <= 48, `${width} ${target}: ${gap}`);
    }
  }
});

test("a reader who scrolls is not pulled back to the heading", async () => {
  const page = await site.page();
  await page.goto(`${site.base}${guide}#hugo`, { waitUntil: "commit" });
  await page.waitForSelector("#hugo");
  await page.mouse.move(700, 500);
  await page.mouse.wheel(0, -200);
  await page.waitForLoadState("load");
  await page.waitForSelector('html[data-sembr-active-engine]');
  await page.waitForTimeout(300);
  await page.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
  await page.evaluate(() => { document.querySelector("article").append(document.createElement("hr")); });
  await page.waitForTimeout(200);
  assert.equal(await page.evaluate(() => window.scrollY), 0);
  await page.context().close();
});

test("code stays on the page and takes no extra stop of the Tab key", async () => {
  for (const width of widths) {
    const page = await site.page(guide, { width });
    const wide = await page.evaluate(() => {
      const found = [...document.querySelectorAll("pre")].filter((pre) => pre.scrollWidth > pre.clientWidth + 1);
      return found.map((pre) => pre.innerText.slice(0, 40)).concat(document.documentElement.scrollWidth > innerWidth ? ["page"] : []);
    });
    assert.deepEqual(wide, [], `${width}`);
    const stops = await tabStops(page);
    assert.deepEqual(stops.filter((stop) => ["pre", "div"].includes(stop.tag)), [], `${width}`);
    await page.context().close();
  }
});

test("a closed side panel takes no stops, and an open one can be used", async () => {
  const page = await site.page(guide, { width: 390 });
  const labels = async () => (await tabStops(page)).map((stop) => stop.label);
  assert.ok(!(await labels()).includes("CI Enforcement"));
  await page.locator('.sy-breadcrumbs button[aria-controls="lside"]').click();
  assert.ok((await labels()).includes("CI Enforcement"));
  await page.context().close();
});

test("the language can be changed from the keyboard", async () => {
  const page = await site.page(guide);
  const button = page.getByRole("button", { name: "Translations" });
  await button.focus();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.innerText), "Islenska");
  assert.ok(await page.getByRole("link", { name: "Islenska" }).isVisible());
  await page.context().close();
});

for (const { system, chosen } of modes) {
  test(`docs: text, controls and focus rings stand out: ${chosen ?? system} on a ${system} system`, async () => {
    for (const width of widths) {
      for (const address of ["/docs/", guide, "/docs/reference/config", "/docs/faq/"]) {
        const page = await site.page(address, { width, system, chosen });
        assert.deepEqual(await page.evaluate(lowContrast), [], `${width} ${address}`);
        const stops = await tabStops(page);
        assert.deepEqual(stops.filter((stop) => stop.ring < 3), [], `${width} ${address}`);
        await page.context().close();
      }
    }
  });
}
