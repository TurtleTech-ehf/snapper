import path from "node:path";

/** Machine-level snapper binary. Workspace values are never consulted. */
export interface SnapperPathInspection {
    globalValue?: string;
    workspaceValue?: string;
    workspaceFolderValue?: string;
}

export function resolveSnapperPath(inspected: SnapperPathInspection | undefined): string {
    const globalValue = inspected?.globalValue;
    if (typeof globalValue === "string") {
        const trimmed = globalValue.trim();
        if (trimmed !== "") {
            return trimmed;
        }
    }
    return "snapper";
}

export interface SearchContext {
    platform: string;
    /** The PATH of the editor. */
    searchPath: string;
    isFile: (candidate: string) => boolean;
}

/**
 * The absolute path of the program, or undefined.
 *
 * The program runs in the opened folder. Windows looks for a bare name there
 * before it reads PATH, and every system resolves a relative path or a relative
 * PATH entry there. A repository could then supply the program, so only an
 * absolute setting or an absolute PATH entry counts.
 */
export function locateSnapper(command: string, context: SearchContext): string | undefined {
    const windows = context.platform === "win32";
    const system = windows ? path.win32 : path.posix;
    if (system.isAbsolute(command)) {
        return command;
    }
    if (command !== system.basename(command)) {
        return undefined;
    }
    const names = windows && !/\.(?:exe|com)$/i.test(command)
        ? [`${command}.exe`, `${command}.com`]
        : [command];
    for (const entry of context.searchPath.split(system.delimiter)) {
        const folder = windows ? entry.replace(/^"(.*)"$/, "$1") : entry;
        if (!system.isAbsolute(folder)) {
            continue;
        }
        for (const name of names) {
            const candidate = system.join(folder, name);
            if (context.isFile(candidate)) {
                return candidate;
            }
        }
    }
    return undefined;
}
