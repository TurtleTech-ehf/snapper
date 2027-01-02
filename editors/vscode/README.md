# Semantic line breaks for VS Code

Requires the **snapper** / **snapper-fmt** CLI **0.15.0+** on your PATH (or set `snapper.path`).
The crate is `snapper-fmt`; installers provide both names.
If [openSUSE snapper](https://github.com/openSUSE/snapper) already owns `/usr/bin/snapper`, call `snapper-fmt` or set `snapper.path`.
Install: `cargo install snapper-fmt` or the [release installer](https://github.com/TurtleTech-ehf/snapper/releases/tag/v0.15.0).

Once the `snapper` CLI is installed, snapper formats prose so each sentence occupies its own line, producing clean git diffs for collaborative writing.
Implements the [semantic line breaks](https://sembr.org/) convention for LaTeX, Org-mode, Markdown, reStructuredText, Typst, and plaintext.

## Quick start

1. **Install the `snapper` binary** (see [Requirements](#requirements) below)
2. **Install this extension** from the VS Code Marketplace
3. Open a Markdown, LaTeX, Org, reStructuredText, or plain text file
4. Run **snapper: Format Document** from the command palette (`Shift+Alt+F`)

To format on save, add to your `settings.json`:

```json
{
  "editor.formatOnSave": true,
  "[markdown]": { "editor.defaultFormatter": "TurtleTech.snapper" },
  "[latex]": { "editor.defaultFormatter": "TurtleTech.snapper" },
  "[org]": { "editor.defaultFormatter": "TurtleTech.snapper" }
}
```

## Features

| Feature | Behavior |
|---|---|
| Format on save | Uses the built-in Language Server Protocol (LSP) server with native line parsers, independent of the CLI pandoc default. |
| Check and diff | Runs `snapper --native` so editor output stays consistent regardless of CLI defaults. |
| Range formatting | Formats only the selected text. |
| Diagnostics | Flags lines with multiple sentences as hints. |
| Quick fixes | Provides code actions to split multi-sentence lines. |
| Project config | Reads `.snapperrc.toml` for abbreviations, max width, and per-format overrides. |
| Format-aware | Understands Org-mode, LaTeX, Markdown, reStructuredText, Typst, and plaintext. |
| Abbreviation-aware | Handles Dr., Fig., Eq., e.g., i.e., et al., and 80+ more. |
| Status bar | Shows whether the LSP server is running. |
| Output channel | Opens logs and diagnostics under Output > snapper. |

## How it works

Given a paragraph like this:

```
This is the first sentence. It continues with more details about the topic. See Fig. 3 for the results.
```

snapper produces:

```
This is the first sentence.
It continues with more details about the topic.
See Fig. 3 for the results.
```

Each sentence on its own line. A one-word edit produces a one-line diff instead of reflowing the entire paragraph.

Format Document sends one edit for the whole buffer, including a trailing newline, and the replacement is the same text the `snapper` CLI would write.
A file that already ends with one newline keeps that single trailing newline on repeated formatting runs.

During formatting, math environments (`\begin{equation}` through `\end{equation}`, `\[` through `\]`), tables, drawers, front matter, and export snippets pass through unchanged. Source blocks keep fences and open-close lines fixed; comment lines reflow when `[code.<lang>]` is configured in `.snapperrc.toml` (with optional CLI `--format-code` for external formatters).

Built-in abbreviations like Dr., Fig., Eq., e.g., i.e., and et al. (80+ across English, German, French, Icelandic, and Polish) stay intact during formatting instead of splitting sentences.
Punctuation inside quotes or parentheses, such as `"wow!"` or `(really?)`, stays intact when the sentence continues.

## Requirements

The `snapper` binary must be installed and on your PATH.

```bash
# Pre-built binary (fastest)
cargo binstall snapper-fmt

# Shell installer (Linux/macOS)
curl -LsSf https://github.com/TurtleTech-ehf/snapper/releases/latest/download/snapper-fmt-installer.sh | sh

# pip
pip install snapper-fmt

# conda-forge
conda install -c conda-forge snapper-fmt

# Homebrew
brew install TurtleTech-ehf/tap/snapper-fmt

# Nix
nix build github:TurtleTech-ehf/snapper

# Compile from source
cargo install snapper-fmt
```

The crate is `snapper-fmt`; the binary it installs is `snapper`.

If the binary is not on your PATH, the extension will show an error with a link to the install guide. Set a custom path via the `snapper.path` setting when needed.

## Commands

| Command | Description |
|---------|-------------|
| `snapper: Format Document with snapper` | Format the active document |
| `snapper: Check Current File` | Check if the file needs formatting |
| `snapper: Preview Formatting Changes` | Show a diff of what would change |
| `snapper: Initialize Project` | Create `.snapperrc.toml` and `.gitattributes` |
| `snapper: Restart Language Server` | Restart the snapper LSP server |
| `snapper: Show Output` | Open the snapper output channel |

## Configuration

| Setting | Default | Description |
|---------|---------|-------------|
| `snapper.path` | `snapper` | Full path to the snapper binary, or a name to look up on your PATH. Only your user settings count. |
| `snapper.trace.server` | `off` | Trace LSP communication (`off`, `messages`, `verbose`) |

## Project configuration

The LSP server reads `.snapperrc.toml` from your workspace root (or any parent directory).
Run **snapper: Initialize Project** to generate one.
Changes to `.snapperrc.toml` apply automatically with no restart needed.

```toml
extra_abbreviations = ["GROMACS", "LAMMPS", "DFT"]
ignore = ["*.bib", "*.cls"]
format = "org"
max_width = 80

[latex]
extra_abbreviations = ["Thm", "Lem"]
max_width = 100
```

See the [configuration reference](https://snapper.turtletech.us/docs/reference/config.html) for all options.

## Supported languages

- Org-mode (`.org`)
- LaTeX (`.tex`)
- Markdown (`.md`)
- reStructuredText (`.rst`)
- Plaintext (`.txt`)

## Alternative builds (VSCodium and code-oss)

This extension is published to the Microsoft Marketplace. If you use
VSCodium, code-oss (Arch Linux), or another open-source build without
Marketplace access, install the packaged Visual Studio Extension (VSIX) file
directly:

1. Download the `.vsix` file from
   [GitHub Releases](https://github.com/TurtleTech-ehf/snapper/releases).
2. Install the `.vsix` package manually:
   ```bash
   codium --install-extension snapper-VERSION.vsix
   # or for Arch code-oss:
   code-oss --install-extension snapper-VERSION.vsix
   ```
3. Alternatively, open the Extensions view, open the overflow menu,
   select "Install from VSIX", and pick the downloaded file.

## Troubleshooting

**"snapper binary not found"**

The extension needs the `snapper` CLI on your PATH.
Run `snapper --version` in a terminal to verify.
If installed to a non-standard location, set `snapper.path` to its full path in your user settings.
Workspace settings and relative paths are ignored to prevent untrusted repositories from executing a local binary.

**No formatting in Restricted Mode**

The extension starts after you trust the workspace.

**Extension seems inactive / no formatting**

1. Check the status bar (bottom-right) for the snapper indicator
2. Open the Output panel (`View > Output`) and select "snapper" from the dropdown
3. Run "snapper: Restart Language Server" from the command palette

**Formatting skipped on save**

VS Code requires both `editor.formatOnSave: true` and the default formatter
set to `TurtleTech.snapper` for the relevant language.
See the [Quick start](#quick-start) section above.

## Links

- [Documentation](https://snapper.turtletech.us/docs/)
- [GitHub](https://github.com/TurtleTech-ehf/snapper)
- [crates.io](https://crates.io/crates/snapper-fmt)
- [PyPI](https://pypi.org/project/snapper-fmt/)
