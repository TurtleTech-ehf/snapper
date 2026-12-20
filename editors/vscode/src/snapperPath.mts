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
