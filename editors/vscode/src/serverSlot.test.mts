import assert from "node:assert/strict";
import test from "node:test";
import { ServerSlot } from "./serverSlot.mts";

test("a server that never answers is ended and makes room for the next", async () => {
    const killed: number[] = [];
    let made = 0;
    const slot = new ServerSlot(() => {
        const id = ++made;
        return {
            start: () => (id === 1 ? new Promise<void>(() => {}) : Promise.resolve()),
            stop: () => Promise.resolve(),
            kill: () => killed.push(id),
        };
    }, 20);
    const first = slot.restart();
    await Promise.resolve();
    await assert.rejects(first, /no answer/);
    assert.deepEqual(killed, [1]);
    await slot.restart();
    assert.equal(made, 2);
    assert.ok(slot.current);
    await slot.stop();
    assert.deepEqual(killed, [1, 2]);
    assert.equal(slot.current, undefined);
});

test("a request that is overtaken starts nothing", async () => {
    let made = 0;
    const slot = new ServerSlot(() => {
        made++;
        return { start: async () => {}, stop: async () => {}, kill() {} };
    });
    await Promise.all([slot.restart(), slot.restart(), slot.restart()]);
    assert.equal(made, 1);
    await Promise.all([slot.restart(), slot.stop()]);
    assert.equal(made, 1);
    assert.equal(slot.current, undefined);
});
