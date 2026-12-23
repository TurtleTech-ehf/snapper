/** What `execFile` rejects with. */
export interface RunFailure {
    code?: unknown;
    signal?: unknown;
    stdout?: string;
    stderr?: string;
    message?: string;
}

/** Room for the diff of a long document. Node stops at one megabyte by default. */
export const MAX_OUTPUT = 64 * 1024 * 1024;

/**
 * snapper exits with 1 when it finds a change, and also after an error.
 * An error has a line of its own on stderr. A program that was stopped, or
 * whose output was cut off, has no exit code of 1.
 */
export function foundChanges(failure: RunFailure): boolean {
    return failure.code === 1 && !failure.signal && !/^error: /m.test(failure.stderr ?? "");
}

export function failureReason(failure: RunFailure): string {
    const detail = failure.stderr?.trim();
    return detail || failure.message || "the program stopped without a message";
}
