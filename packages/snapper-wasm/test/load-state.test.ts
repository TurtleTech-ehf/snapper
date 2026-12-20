import assert from "node:assert/strict";
import test from "node:test";
import { loadOnce, type WasmLoad } from "../src/load-state.js";

test("module stays unpublished until init resolves and callers share one attempt", async () => {
  let release: (value: { id: number }) => void = () => {};
  const gate = new Promise<{ id: number }>((resolve) => {
    release = resolve;
  });
  const state: WasmLoad<{ id: number }> = { ready: null, pending: null };
  let calls = 0;
  const first = loadOnce(state, () => {
    calls += 1;
    return gate;
  });
  const second = loadOnce(state, () => {
    calls += 1;
    return Promise.resolve({ id: 2 });
  });
  assert.equal(calls, 1);
  assert.equal(state.ready, null);
  await Promise.resolve();
  assert.equal(state.ready, null);
  release({ id: 7 });
  const [a, b] = await Promise.all([first, second]);
  assert.deepEqual(a, { id: 7 });
  assert.deepEqual(b, { id: 7 });
  assert.deepEqual(state.ready, { id: 7 });
  const third = await loadOnce(state, () => {
    calls += 1;
    return Promise.resolve({ id: 9 });
  });
  assert.deepEqual(third, { id: 7 });
  assert.equal(calls, 1);
});

test("a rejected init is cleared so the next call retries", async () => {
  const state: WasmLoad<string> = { ready: null, pending: null };
  let calls = 0;
  const failed = loadOnce(state, async () => {
    calls += 1;
    throw new Error("init failed");
  });
  const overlapped = loadOnce(state, async () => {
    calls += 1;
    return "ignored";
  });
  await assert.rejects(failed);
  await assert.rejects(overlapped);
  assert.equal(state.ready, null);
  assert.equal(state.pending, null);
  assert.equal(calls, 1);
  const loaded = await loadOnce(state, async () => {
    calls += 1;
    return "ok";
  });
  assert.equal(loaded, "ok");
  assert.equal(state.ready, "ok");
  assert.equal(calls, 2);
});

test("a synchronous init throw can be retried", async () => {
  const state: WasmLoad<string> = { ready: null, pending: null };
  let calls = 0;
  await assert.rejects(
    loadOnce(state, () => {
      calls += 1;
      throw new Error("sync");
    }),
  );
  assert.equal(state.pending, null);
  assert.equal(state.ready, null);
  const loaded = await loadOnce(state, async () => {
    calls += 1;
    return "later";
  });
  assert.equal(loaded, "later");
  assert.equal(calls, 2);
});
