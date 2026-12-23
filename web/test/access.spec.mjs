import { expect, test } from "@playwright/test";
import { lowContrast, tabStops } from "./contrast.mjs";

test.use({ serviceWorkers: "block", contextOptions: { reducedMotion: "reduce" } });

test.beforeEach(async ({ page }) => {
  await page.route("https://antics-api.turtletech.us/**", (route) => route.abort());
});

const modes = [
  { system: "light" },
  { system: "dark" },
  { system: "light", chosen: "dark" },
  { system: "dark", chosen: "light" },
];

for (const { system, chosen } of modes) {
  const label = chosen ? `${chosen} chosen by hand on a ${system} system` : `${system} system`;
  test(`text, controls and focus rings stand out: ${label}`, async ({ page }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: system });
    if (chosen) await page.addInitScript((theme) => localStorage.setItem("snapper-theme", theme), chosen);
    for (const width of [390, 835, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await page.goto("/");
      await expect(page.locator("#status")).toContainText("Ready");
      expect(await page.evaluate(lowContrast), `${width} empty`).toEqual([]);
      await page.getByRole("tab", { name: "Diff" }).click();
      await page.mouse.move(0, 0);
      expect(await page.evaluate(lowContrast), `${width} empty diff`).toEqual([]);
      await page.locator("#source").fill("One sentence. Two sentences.\n\nThree. Four.");
      await expect(page.locator("#preview-diff .diff-add").first()).toBeVisible();
      for (const view of ["Diff", "Sentences", "Text"]) {
        await page.getByRole("tab", { name: view }).click();
        await page.mouse.move(0, 0);
        // Colors change over 0.15 seconds.
        await expect.poll(() => page.evaluate(lowContrast), { message: `${width} ${view}` }).toEqual([]);
      }
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      const stops = await tabStops(page);
      expect(stops.filter((stop) => stop.ring < 3)).toEqual([]);
    }
  });
}

test("the output views are one stop, and the arrow keys move between them", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#status")).toContainText("Ready");
  await page.locator("#source").fill("One. Two.");
  const labels = (await tabStops(page)).map((stop) => stop.label);
  expect(labels.filter((label) => ["Text", "Sentences", "Diff"].includes(label))).toEqual(["Text"]);

  await page.getByRole("tab", { name: "Text" }).focus();
  const shown = [];
  for (const key of ["ArrowRight", "ArrowRight", "ArrowRight", "ArrowLeft", "Home", "End"]) {
    await page.keyboard.press(key);
    const tab = page.locator('[role=tab][aria-selected="true"]');
    await expect(tab).toBeFocused();
    await expect(page.locator(`#${await tab.getAttribute("aria-controls")}`)).toBeVisible();
    shown.push(await tab.innerText());
  }
  expect(shown).toEqual(["Sentences", "Diff", "Text", "Diff", "Text", "Diff"]);
});

test("an unknown address answers with status 404 and a way back", async ({ page }) => {
  for (const colorScheme of ["light", "dark"]) {
    await page.emulateMedia({ colorScheme });
    const response = await page.goto("/no/such/page");
    expect(response.status()).toBe(404);
    expect(await page.evaluate(lowContrast)).toEqual([]);
    expect((await tabStops(page)).filter((stop) => stop.ring < 3)).toEqual([]);
  }
  await page.getByRole("link", { name: "Open the formatter" }).click();
  await expect(page.locator("#status")).toContainText("Ready");
});
