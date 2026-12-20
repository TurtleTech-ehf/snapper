import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

test("hero Documentation button uses /docs/ with reload opt-in", async () => {
  const page = await readFile(new URL("../src/routes/+page.svelte", import.meta.url), "utf8");
  assert.match(page, /secondaryCta=\{\{[^}]*href:\s*'\/docs\/'[^}]*reload:\s*true[^}]*\}\}/);

  const builtUrl = new URL("../build/index.html", import.meta.url);
  if (existsSync(builtUrl)) {
    const html = await readFile(builtUrl, "utf8");
    const match = html.match(/<a[^>]*class="[^"]*hero-cta secondary[^"]*"[^>]*>/);
    assert.ok(match, "built index.html must contain the secondary hero CTA link");
    assert.match(match[0], /href="\/docs\/"/);
    assert.match(match[0], /data-sveltekit-reload/);
    assert.doesNotMatch(match[0], /href="#"/);
  }
});
