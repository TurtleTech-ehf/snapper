import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { lowContrast, tabStops } from "../../web/test/contrast.mjs";
import { modes, open, widths } from "./serve.mjs";

let site;
before(async () => { site = await open(); });
after(() => site.close());

const addresses = ["/", "/community/", "/community/sites/", "/no-such-page"];

for (const { system, chosen } of modes) {
  test(`text, controls and focus rings stand out: ${chosen ?? system} on a ${system} system`, async () => {
    for (const width of widths) {
      for (const address of addresses) {
        const page = await site.page(address, { width, system, chosen });
        const where = `${width} ${address}`;
        assert.deepEqual(await page.evaluate(lowContrast), [], where);
        for (const tab of await page.locator(".demo-tab").all()) {
          await tab.click();
          await page.mouse.move(0, 0);
          // Colors change over 0.2 seconds.
          await page.waitForTimeout(250);
          assert.deepEqual(await page.evaluate(lowContrast), [], `${where} ${await tab.innerText()}`);
        }
        for (const fold of await page.locator("details").all()) await fold.evaluate((el) => { el.open = true; });
        assert.deepEqual(await page.evaluate(lowContrast), [], `${where} unfolded`);
        const wide = await page.evaluate(() => [
          ...(document.documentElement.scrollWidth > innerWidth ? ["page"] : []),
          ...[...document.querySelectorAll("pre")].filter((pre) => pre.scrollWidth > pre.clientWidth + 1).map((pre) => pre.innerText),
        ]);
        assert.deepEqual(wide, [], where);
        const stops = await tabStops(page);
        assert.deepEqual(stops.filter((stop) => stop.ring < 3), [], where);
        await page.context().close();
      }
    }
  });
}

test("the example has a color of its own for each part", async () => {
  const page = await site.page("/");
  const colors = await page.evaluate(() => {
    const color = (selector, property) => getComputedStyle(document.querySelector(selector))[property];
    return {
      text: color(".sentence", "color"),
      odd: color(".sentence:nth-of-type(odd)", "borderLeftColor"),
      even: color(".sentence:nth-of-type(even)", "borderLeftColor"),
      code: color(".diff-view", "color"),
      label: color(".scenario-label", "color"),
    };
  });
  assert.equal(new Set([colors.text, colors.odd, colors.even]).size, 3, JSON.stringify(colors));
  assert.notEqual(colors.label, colors.code);
  await page.context().close();
});

test("the example puts one sentence below the other without blank lines", async () => {
  const page = await site.page("/");
  const gaps = await page.evaluate(() => {
    const boxes = [...document.querySelectorAll(".sentence")].map((el) => el.getBoundingClientRect());
    return boxes.slice(1).map((box, i) => box.top - boxes[i].bottom);
  });
  assert.equal(gaps.length, 2);
  for (const gap of gaps) assert.ok(gap < 12, String(gaps));
  await page.context().close();
});

test("a link in the guide stays in its sentence", async () => {
  const page = await site.page("/community/");
  const displays = await page.locator("#join ol a").evaluateAll((links) => links.map((link) => getComputedStyle(link).display));
  assert.ok(displays.length >= 3);
  assert.deepEqual([...new Set(displays)], ["inline"]);
  await page.context().close();
});

test("the views of the example are tabs, with one stop for all of them", async () => {
  const page = await site.page("/");
  const names = ["Before & After", "Git Diff", "Sentence Diff"];
  const labels = (await tabStops(page)).map((stop) => stop.label);
  assert.deepEqual(labels.filter((label) => names.includes(label)), names.slice(0, 1));
  await page.getByRole("tab", { name: names[0] }).focus();
  const shown = [];
  for (const key of ["ArrowRight", "ArrowRight", "ArrowRight", "End", "Home"]) {
    await page.keyboard.press(key);
    const tab = page.getByRole("tab", { selected: true });
    assert.equal(await tab.evaluate((el) => el === document.activeElement), true);
    assert.equal(await page.getByRole("tabpanel", { name: await tab.innerText() }).isVisible(), true);
    shown.push(await tab.innerText());
  }
  assert.deepEqual(shown, [names[1], names[2], names[0], names[2], names[0]]);
  await page.context().close();
});

test("each page has one main part, and the first stop leads to it", async () => {
  for (const address of addresses) {
    const page = await site.page(address);
    assert.equal(await page.locator("main").count(), 1, address);
    if (address !== "/no-such-page") {
      await page.keyboard.press("Tab");
      const target = await page.evaluate(() => document.activeElement.getAttribute("href"));
      assert.match(target, /^#/, address);
      assert.equal(await page.locator(`main ${target}, main${target}`).count(), 1, `${address} ${target}`);
    }
    await page.context().close();
  }
});

test("a jump to a section ends right below the header", async () => {
  for (const width of widths) {
    for (const target of ["#directory", "#install", "#badge", "#join"]) {
      const page = await site.page(`/community/${target}`, { width });
      await page.waitForSelector("html[data-sembr-active-engine]");
      await page.waitForTimeout(200);
      const gap = await page.evaluate((id) => {
        const header = document.querySelector(".masthead");
        const bar = getComputedStyle(header).position === "sticky" ? header.getBoundingClientRect().bottom : 0;
        return document.querySelector(`${id} h2`).getBoundingClientRect().top - bar;
      }, target);
      await page.context().close();
      assert.ok(gap >= 8 && gap <= 48, `${width} ${target}: ${gap}`);
    }
  }
});

test("a jump from another page ends right below the header too", async () => {
  const page = await site.page("/", { width: 390 });
  await page.waitForSelector("html[data-sembr-active-engine]");
  await page.locator('a[href="/community/#badge"]').click();
  await page.waitForURL("**/community/#badge");
  await page.waitForTimeout(500);
  const gap = await page.locator("#badge h2").evaluate((heading) => heading.getBoundingClientRect().top);
  assert.ok(gap >= 8 && gap <= 48, String(gap));
  // A visitor who scrolls on is left alone.
  await page.mouse.wheel(0, 400);
  await page.waitForTimeout(200);
  const top = await page.evaluate(() => scrollY);
  await page.evaluate(() => { document.querySelector("main").append(document.createElement("hr")); });
  await page.waitForTimeout(200);
  assert.equal(await page.evaluate(() => scrollY), top);
  await page.context().close();
});

test("the sample leaves no blank line in either state", async () => {
  for (const width of widths) {
    const page = await site.page("/community/", { width });
    const blank = () => page.locator("#sample").evaluate((sample) => {
      const range = document.createRange();
      range.selectNodeContents(sample);
      const lines = [...range.getClientRects()];
      const text = Math.max(...lines.map((line) => line.bottom)) - Math.min(...lines.map((line) => line.top));
      return sample.getBoundingClientRect().height - text;
    });
    const line = await page.locator("#sample").evaluate((el) => parseFloat(getComputedStyle(el).lineHeight));
    for (const state of ["flowing", "one sentence per line", "flowing again"]) {
      assert.ok(await blank() < line * 0.6, `${width} ${state}: ${await blank()}`);
      await page.locator(".switch").click();
    }
    await page.context().close();
  }
});

test("the chosen language is painted before the scripts of the page run", async () => {
  const cases = [
    { system: "light", lang: null, label: "EN", background: "rgb(0, 77, 64)", color: "rgb(255, 255, 255)" },
    { system: "light", lang: "is", label: "IS", background: "rgb(0, 77, 64)", color: "rgb(255, 255, 255)" },
    { system: "dark", lang: "pl", label: "PL", background: "rgb(38, 166, 154)", color: "rgb(10, 20, 14)" },
  ];
  for (const item of cases) {
    const page = await site.page(null, { width: 390, system: item.system });
    await page.route("**/_app/**/*.js", (route) => route.abort());
    if (item.lang) await page.context().addInitScript((code) => localStorage.setItem("snapper-lang", code), item.lang);
    await page.goto(site.base + "/");
    const buttons = await page.locator(".lang-btn").evaluateAll((els) => els.map((el) => {
      const style = getComputedStyle(el);
      return {
        label: el.textContent.trim(),
        active: el.classList.contains("active"),
        background: style.backgroundColor,
        color: style.color,
        transition: style.transitionDuration,
      };
    }));
    const chosen = buttons.find((button) => button.label === item.label);
    assert.ok(chosen, item.label);
    assert.equal(chosen.active, false, item.label);
    assert.equal(chosen.background, item.background, `${item.label} ${JSON.stringify(buttons)}`);
    assert.equal(chosen.color, item.color, item.label);
    assert.equal(chosen.transition, "0s", item.label);
    for (const other of buttons.filter((button) => button !== chosen)) {
      assert.notEqual(other.background, item.background, other.label);
    }
    await page.context().close();
  }
});

test("each page names the language of its own text", async () => {
  const page = await site.page(null, { system: "light" });
  await page.context().addInitScript(() => localStorage.setItem("snapper-lang", "is"));
  const named = () => page.evaluate(() => document.documentElement.lang);
  await page.goto(site.base + "/");
  await page.waitForFunction(() => document.documentElement.lang === "is");
  for (const address of ["/community/", "/no-such-page"]) {
    await page.goto(site.base + address);
    await page.waitForFunction(() => document.readyState === "complete");
    assert.equal(await named(), "en", `${address} has no translation`);
  }
  await page.context().close();
});

test("the chosen colors are there before the scripts of the page run", async () => {
  for (const address of ["/", "/no-such-page"]) {
    const page = await site.page(null, { system: "light", chosen: "dark" });
    await page.route("**/_app/**/*.js", (route) => route.abort());
    await page.goto(site.base + address);
    const dark = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    assert.equal(dark, "rgb(13, 26, 18)", address);
    await page.context().close();
  }
});
