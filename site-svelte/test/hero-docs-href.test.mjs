import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

test("hero Documentation button uses /docs/ with reload opt-in", async () => {
  const page = await readFile(new URL("../src/routes/+page.svelte", import.meta.url), "utf8");
  assert.match(page, /secondaryCta=\{\{[^}]*href:\s*'\/docs\/'[^}]*reload:\s*true[^}]*\}\}/);

  const builtUrl = new URL("../build/index.html", import.meta.url);
  assert.ok(existsSync(builtUrl), "build/index.html is required");
  const html = await readFile(builtUrl, "utf8");

  const secondary = html.match(/<a[^>]*class="[^"]*hero-cta secondary[^"]*"[^>]*>/);
  assert.ok(secondary, "built index.html must contain the secondary hero CTA link");
  assert.match(secondary[0], /href="\/docs\/"/);
  assert.match(secondary[0], /data-sveltekit-reload/);
  assert.doesNotMatch(secondary[0], /href="#"/);

  const primary = html.match(/<a[^>]*class="[^"]*hero-cta primary[^"]*"[^>]*>/);
  assert.ok(primary, "built index.html must contain the primary hero CTA link");
  assert.doesNotMatch(primary[0], /data-sveltekit-reload/);
});
