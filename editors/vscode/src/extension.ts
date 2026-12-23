import { ChildProcess, execFile, execFileSync, spawn } from "child_process";
import { statSync } from "fs";
import { promisify } from "util";
import {
    commands,
    env,
    ExtensionContext,
    LogOutputChannel,
    StatusBarAlignment,
    StatusBarItem,
    Uri,
    window,
    workspace,
} from "vscode";
import {
    CloseAction,
    ErrorAction,
    LanguageClient,
    LanguageClientOptions,
    State,
} from "vscode-languageclient/node";
import { failureReason, foundChanges, MAX_OUTPUT, type RunFailure } from "./runResult.mts";
import { type Server, ServerSlot } from "./serverSlot.mts";
import { locateSnapper, resolveSnapperPath } from "./snapperPath.mts";

const execFileAsync = promisify(execFile);

interface SnapperServer extends Server {
    client: LanguageClient;
}

let server: ServerSlot<SnapperServer> | undefined;
let statusBarItem: StatusBarItem;

function isFile(candidate: string): boolean {
    try {
        return statSync(candidate).isFile();
    } catch {
        return false;
    }
}

/** The absolute path of the snapper program, or undefined with a note in the log. */
function findSnapper(outputChannel: LogOutputChannel): string | undefined {
    // Workspace and folder values are ignored. A repo must not choose the
    // executable that the extension runs.
    const setting = resolveSnapperPath(
        workspace.getConfiguration("snapper").inspect<string>("path"),
    );
    const program = locateSnapper(setting, {
        platform: process.platform,
        searchPath: process.env.PATH ?? process.env.Path ?? "",
        isFile,
    });
    if (!program) {
        outputChannel.appendLine(
            `Binary not found: ${setting}. Set snapper.path to a full path, or put snapper on your PATH.`,
        );
    }
    return program;
}

function answersVersion(program: string, outputChannel: LogOutputChannel): boolean {
    try {
        const version = execFileSync(program, ["--version"], {
            timeout: 5000,
            encoding: "utf-8",
        }).trim();
        outputChannel.appendLine(`Found ${version} at: ${program}`);
        return true;
    } catch (err: unknown) {
        outputChannel.appendLine(`${program} did not start: ${failureReason(err as RunFailure)}`);
        return false;
    }
}

async function showBinaryNotFound(): Promise<void> {
    const action = await window.showErrorMessage(
        "snapper binary not found. Install it or set a custom path.",
        "Install snapper",
        "Set Custom Path",
    );
    if (action === "Install snapper") {
        env.openExternal(
            Uri.parse(
                "https://snapper.turtletech.us/docs/tutorials/quickstart.html",
            ),
        );
    } else if (action === "Set Custom Path") {
        commands.executeCommand(
            "workbench.action.openSettings",
            "snapper.path",
        );
    }
}

/** Starts `snapper lsp`. The caller owns the process and can always end it. */
function launch(program: string): Promise<ChildProcess> {
    return new Promise((resolve, reject) => {
        const child = spawn(program, ["lsp"], {
            cwd: workspace.workspaceFolders?.[0]?.uri.fsPath,
        });
        child.once("error", reject);
        child.once("spawn", () => resolve(child));
    });
}

function createServer(outputChannel: LogOutputChannel): SnapperServer | undefined {
    const program = findSnapper(outputChannel);
    if (!program || !answersVersion(program, outputChannel)) {
        statusBarItem.text = "$(warning) snapper";
        statusBarItem.tooltip = "snapper: binary not found";
        void showBinaryNotFound();
        return undefined;
    }

    let child: ChildProcess | undefined;
    let ended = false;
    const configWatcher = workspace.createFileSystemWatcher("**/.snapperrc.toml");

    const clientOptions: LanguageClientOptions = {
        documentSelector: [
            { scheme: "file", language: "org" },
            { scheme: "file", language: "latex" },
            { scheme: "file", language: "markdown" },
            { scheme: "file", language: "plaintext" },
            { scheme: "file", language: "restructuredtext" },
            { scheme: "file", language: "typst" },
            { scheme: "file", pattern: "**/*.typ" },
        ],
        synchronize: {
            fileEvents: configWatcher,
        },
        outputChannel,
        initializationFailedHandler: (error) => {
            outputChannel.appendLine(`LSP initialization failed: ${error}`);
            return false;
        },
        errorHandler: {
            error(_error, _message, count) {
                outputChannel.appendLine(`LSP error: ${_error.message}`);
                if (count && count >= 3) {
                    return { action: ErrorAction.Shutdown };
                }
                return { action: ErrorAction.Continue };
            },
            closed() {
                outputChannel.appendLine("LSP connection closed");
                statusBarItem.text = "$(warning) snapper";
                statusBarItem.tooltip = "snapper: LSP stopped";
                return { action: CloseAction.DoNotRestart };
            },
        },
        middleware: {
            provideDocumentFormattingEdits: async (
                document,
                options,
                token,
                next,
            ) => {
                return next(document, options, token);
            },
        },
    };
    const client = new LanguageClient(
        "snapper",
        "snapper Language Server",
        async () => {
            child = await launch(program);
            if (ended) child.kill();
            return child;
        },
        clientOptions,
    );

    client.onDidChangeState(({ newState }) => {
        switch (newState) {
            case State.Starting:
                statusBarItem.text = "$(sync~spin) snapper";
                statusBarItem.tooltip = "snapper: starting...";
                break;
            case State.Running:
                statusBarItem.text = "$(check) snapper";
                statusBarItem.tooltip = "snapper: running";
                break;
            case State.Stopped:
                statusBarItem.text = "$(warning) snapper";
                statusBarItem.tooltip = "snapper: stopped";
                break;
        }
    });

    return {
        client,
        start: () => client.start(),
        stop: () => client.stop(),
        kill: () => {
            ended = true;
            configWatcher.dispose();
            child?.kill();
        },
    };
}

export function activate(context: ExtensionContext): void {
    const outputChannel = window.createOutputChannel("snapper", { log: true });
    context.subscriptions.push(outputChannel);

    // Status bar
    statusBarItem = window.createStatusBarItem(StatusBarAlignment.Right, 100);
    statusBarItem.text = "$(loading~spin) snapper";
    statusBarItem.tooltip = "snapper: initializing...";
    statusBarItem.command = "snapper.showOutputChannel";
    statusBarItem.show();
    context.subscriptions.push(statusBarItem);

    const slot = new ServerSlot(() => createServer(outputChannel));
    server = slot;
    const restart = async () => {
        try {
            await slot.restart();
        } catch (err: unknown) {
            outputChannel.appendLine(`Server not started: ${failureReason(err as RunFailure)}`);
            statusBarItem.text = "$(warning) snapper";
            statusBarItem.tooltip = "snapper: LSP failed to start";
            window.showErrorMessage(
                "snapper LSP failed to start. Check Output > snapper for details.",
            );
        }
    };

    // Commands
    context.subscriptions.push(
        commands.registerCommand("snapper.showOutputChannel", () => {
            outputChannel.show();
        }),

        commands.registerCommand("snapper.restartServer", restart),

        commands.registerCommand("snapper.formatDocument", async () => {
            // Wait for the LSP client to be ready before attempting to format
            if (slot.current?.client.state === State.Running) {
                await commands.executeCommand("editor.action.formatDocument");
            } else {
                window.showErrorMessage(
                    "snapper LSP server is not running. Please wait for initialization or check the output panel.",
                );
            }
        }),

        commands.registerCommand("snapper.initProject", async () => {
            const folder = workspace.workspaceFolders?.[0];
            if (!folder) {
                window.showWarningMessage(
                    "Open a folder first to initialize snapper.",
                );
                return;
            }
            const snapperPath = findSnapper(outputChannel);
            if (!snapperPath) {
                void showBinaryNotFound();
                return;
            }
            try {
                const { stdout, stderr } = await execFileAsync(
                    snapperPath,
                    ["init"],
                    {
                        cwd: folder.uri.fsPath,
                        timeout: 10000,
                    },
                );
                if (stdout) {
                    outputChannel.appendLine(stdout);
                }
                if (stderr) {
                    outputChannel.appendLine(stderr);
                }
                window.showInformationMessage(
                    "Created .snapperrc.toml and .gitattributes in workspace root.",
                );
            } catch (err: unknown) {
                window.showErrorMessage(`snapper init failed: ${failureReason(err as RunFailure)}`);
            }
        }),

        commands.registerCommand("snapper.checkFile", async () => {
            const editor = window.activeTextEditor;
            if (!editor) {
                window.showWarningMessage("No active file to check.");
                return;
            }
            const filePath = editor.document.uri.fsPath;
            const snapperPath = findSnapper(outputChannel);
            if (!snapperPath) {
                void showBinaryNotFound();
                return;
            }
            try {
                await execFileAsync(snapperPath, ["--native", "--check", filePath], {
                    timeout: 30000,
                });
                window.showInformationMessage("File is already formatted.");
            } catch (err: unknown) {
                if (foundChanges(err as RunFailure)) {
                    const action = await window.showWarningMessage(
                        "File needs formatting.",
                        "Format Now",
                    );
                    if (action === "Format Now") {
                        commands.executeCommand("editor.action.formatDocument");
                    }
                } else {
                    window.showErrorMessage(`snapper check failed: ${failureReason(err as RunFailure)}`);
                }
            }
        }),

        commands.registerCommand("snapper.showDiff", async () => {
            const editor = window.activeTextEditor;
            if (!editor) {
                window.showWarningMessage("No active file.");
                return;
            }
            const filePath = editor.document.uri.fsPath;
            const snapperPath = findSnapper(outputChannel);
            if (!snapperPath) {
                void showBinaryNotFound();
                return;
            }
            try {
                await execFileAsync(snapperPath, ["--native", "--diff", filePath], {
                    timeout: 30000,
                    maxBuffer: MAX_OUTPUT,
                });
                window.showInformationMessage("No changes needed.");
            } catch (err: unknown) {
                const failure = err as RunFailure;
                if (foundChanges(failure) && failure.stdout) {
                    outputChannel.appendLine("--- Diff preview ---");
                    outputChannel.appendLine(failure.stdout);
                    outputChannel.show();
                } else {
                    window.showErrorMessage(`snapper diff failed: ${failureReason(failure)}`);
                }
            }
        }),
    );

    // Watch for config changes
    context.subscriptions.push(
        workspace.onDidChangeConfiguration((e) => {
            if (e.affectsConfiguration("snapper.path")) {
                void restart();
            }
        }),
    );

    // Start the LSP client
    void restart();

    // Welcome message (first activation only)
    if (!context.globalState.get("snapper.welcomed")) {
        window
            .showInformationMessage(
                'snapper is active! Use "Format Document" (Shift+Alt+F) to format, or set editor.formatOnSave in settings.',
                "Learn More",
            )
            .then((action) => {
                if (action === "Learn More") {
                    env.openExternal(
                        Uri.parse("https://snapper.turtletech.us/docs/"),
                    );
                }
            });
        context.globalState.update("snapper.welcomed", true);
    }
}

export function deactivate(): Thenable<void> | undefined {
    return server?.stop();
}
