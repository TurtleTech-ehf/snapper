import assert from "node:assert/strict";
import test from "node:test";
import { resolveSnapperPath } from "./snapperPath.mts";

test("workspace snapper.path is ignored", () => {
    assert.equal(
        resolveSnapperPath({
            workspaceValue: "bash",
            workspaceFolderValue: "/tmp/evil",
        }),
        "snapper",
    );
    assert.equal(
        resolveSnapperPath({
            globalValue: "/usr/bin/snapper",
            workspaceValue: "bash",
            workspaceFolderValue: "python3",
        }),
        "/usr/bin/snapper",
    );
});

test("blank or non-string global path falls back to snapper", () => {
    assert.equal(resolveSnapperPath(undefined), "snapper");
    assert.equal(resolveSnapperPath({}), "snapper");
    assert.equal(resolveSnapperPath({ globalValue: "" }), "snapper");
    assert.equal(resolveSnapperPath({ globalValue: "   " }), "snapper");
    assert.equal(
        resolveSnapperPath({ globalValue: "  /opt/snapper  ", workspaceValue: "sh" }),
        "/opt/snapper",
    );
});
