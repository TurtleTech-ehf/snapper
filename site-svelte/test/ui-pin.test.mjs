import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

test("ci_docs pins ttech-ui to the lockfile version and rejects drift", () => {
  const workflow = readFileSync(
    new URL("../../.github/workflows/ci_docs.yml", import.meta.url),
    "utf8",
  );
  const buildScript = readFileSync(
    new URL("../../scripts/build_site.sh", import.meta.url),
    "utf8",
  );
  const lock = JSON.parse(
    readFileSync(new URL("../package-lock.json", import.meta.url), "utf8"),
  );
  const pin = workflow.match(
    /repository: TurtleTech-ehf\/ttech-ui\n +ref: ([0-9a-f]{40}) # v(\S+)\n/,
  );

  assert.ok(pin, "ci_docs.yml must pin TurtleTech-ehf/ttech-ui to a 40-char commit SHA");
  assert.equal(pin[2], lock.packages["../../ttech-ui"].version);
  assert.match(workflow, /Compare ttech-ui with the lock file/);
  assert.match(buildScript, /npm ci --legacy-peer-deps/);
  assert.doesNotMatch(buildScript, /--no-package-lock/);
});
