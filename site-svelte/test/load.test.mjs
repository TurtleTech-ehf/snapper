import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { open } from "./serve.mjs";

let site;
before(async () => { site = await open(); });
after(() => site.close());

test("a first visit loads no second formatter and no large picture", async () => {
  for (const address of ["/", "/community/", "/community/sites/"]) {
    const page = await site.page();
    const sizes = new Map();
    page.on("response", async (response) => {
      const body = await response.body().catch(() => null);
      if (body) sizes.set(new URL(response.url()).pathname, body.length);
    });
    const other = [];
    page.on("request", (request) => {
      const host = new URL(request.url()).host;
      if (host !== new URL(site.base).host) other.push(host);
    });
    await page.goto(site.base + address, { waitUntil: "networkidle" });
    assert.ok(!other.includes("app.snapper.turtletech.us"), address);
    // The badges come from this site, not from its published copy.
    assert.ok(!other.includes("snapper.turtletech.us"), address);
    const pictures = [...sizes].filter(([path, size]) => /\.(?:png|webp|svg)$/.test(path) && size > 60_000);
    assert.deepEqual(pictures, [], address);
    await page.context().close();
  }
});
