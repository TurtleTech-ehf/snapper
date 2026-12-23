import assert from "node:assert/strict";
import test from "node:test";
import { locateSnapper, resolveSnapperPath } from "./snapperPath.mts";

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

function search(platform: string, searchPath: string, files: string[]) {
    return { platform, searchPath, isFile: (candidate: string) => files.includes(candidate) };
}

test("the program comes from an absolute PATH entry", () => {
    const linux = search("linux", ".::bin:/opt/bin:/usr/bin", ["snapper", "bin/snapper", "/usr/bin/snapper"]);
    assert.equal(locateSnapper("snapper", linux), "/usr/bin/snapper");
    assert.equal(locateSnapper("snapper", search("linux", ".:", ["snapper"])), undefined);
    // Windows would try the working directory first.
    const windows = search("win32", '.;"C:\\Tools";C:\\Other', ["snapper.exe", "C:\\Tools\\snapper.exe"]);
    assert.equal(locateSnapper("snapper", windows), "C:\\Tools\\snapper.exe");
    assert.equal(locateSnapper("snapper.exe", windows), "C:\\Tools\\snapper.exe");
});

test("a relative setting is refused and an absolute one is used as it is", () => {
    const linux = search("linux", "/usr/bin", ["/usr/bin/snapper", "/usr/bin/./snapper"]);
    for (const relative of ["./snapper", "bin/snapper", "../snapper"]) {
        assert.equal(locateSnapper(relative, linux), undefined, relative);
    }
    assert.equal(locateSnapper("/opt/snapper", linux), "/opt/snapper");
    assert.equal(locateSnapper(".\\snapper.exe", search("win32", "C:\\Tools", [])), undefined);
    assert.equal(locateSnapper("C:\\x\\snapper.exe", search("win32", "", [])), "C:\\x\\snapper.exe");
});
