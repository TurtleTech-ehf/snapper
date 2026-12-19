# Command-Line Help for `snapper`

This document contains the help content for the `snapper` command-line program.

**Command Overview:**

* [`snapper`↴](#snapper)
* [`snapper init`↴](#snapper-init)
* [`snapper sdiff`↴](#snapper-sdiff)
* [`snapper git-diff`↴](#snapper-git-diff)
* [`snapper lsp`↴](#snapper-lsp)
* [`snapper mcp`↴](#snapper-mcp)
* [`snapper watch`↴](#snapper-watch)

## `snapper`

Semantic line break formatter

**Usage:** `snapper [OPTIONS] [FILES]... [COMMAND]`

###### **Subcommands:**

* `init` — Initialize snapper for a project (generate config, pre-commit, gitattributes)
* `sdiff` — Sentence-level diff between two files
* `git-diff` — Sentence-level diff against a git ref
* `lsp` — Start the LSP server (stdin/stdout)
* `mcp` — Start the MCP server (stdin/stdout)
* `watch` — Watch files and reformat on change

###### **Arguments:**

* `<FILES>` — Input files. Reads stdin if omitted

###### **Options:**

* `-f`, `--format <FORMAT>` — Input format (auto-detected from extension if omitted)

  Possible values: `org`, `latex`, `markdown`, `rst`, `plaintext`, `typst`, `asciidoc`

* `--stdin-filepath <STDIN_FILEPATH>` — Assume this filename when reading stdin (for format auto-detection)
* `-o`, `--output <OUTPUT>` — Output file (stdout if omitted)
* `-i`, `--in-place` — Modify files in place
* `--break-hardlinks` — Replace one name of a hard-linked file, instead of refusing it.

   Without this flag, `--in-place` leaves a hard-linked file unchanged and exits non-zero. The error names that file. With this flag, the new text is synced to a temporary file in the same directory and renamed onto this path. The other names keep the previous text. On Unix the parent directory is opened once and the replacement uses that directory descriptor. Snapper protects against races on the target's own name and its parent directory entry. It does not defend against an attacker who controls ancestor directories above the parent. On Windows the replacement is best-effort and does not hold the parent directory open. A hard-link count that cannot be read is refused unless this flag is set.
* `-w`, `--max-width <MAX_WIDTH>` — Maximum line width (0 = unlimited)

  Default value: `0`
* `--clause-breaks` — Prefer soft breaks after independent-clause punctuation (comma, semicolon, colon, em dash). With `--max-width 0` (the default), insert a newline after every such mark that is already followed by whitespace. With `--max-width` set, prefer those marks when wrapping an overflowing sentence

  Default value: `false`
* `--lowercase-starts` — Open a sentence at a lowercase word after a terminator and a space. Abbreviations such as `e.g.` and `vs.` still join. Off by default (UAX #29 SB8). Also set with `lowercase_starts` in `.snapperrc.toml` (top level, or per format)

  Default value: `false`
* `--neural` — Use neural sentence detection (nnsplit LSTM model)
* `--lang <LANG>` — Language for neural sentence detection (default: en). Available: en, de, fr, no, sv, zh, tr, ru, uk
* `--model-path <MODEL_PATH>` — Path to custom ONNX model file for neural detection
* `--use-pandoc` — Force the pandoc path (auto FFI then CLI). Errors if FFI and `pandoc` on PATH are both missing (no silent all-prose). The default is the native line parsers. This flag, or `use_pandoc = true` in `.snapperrc.toml`, opts into pandoc. Markdown is read and written as `gfm`. A render mismatch leaves the input unchanged and warns on stderr. A list item or blockquote at the end of the file still splits when the final newline is missing. RST `..` comments and `snapper:off` / `snapper:on` are written through so the output still contains that text. Parse may use in-process FFI; the writer still needs `pandoc` on PATH (`libsnapper_pandoc` is reader-only) unless that library exports a writer
* `--native` — Accepted for compatibility. The default is already the native line parsers (markdown/org/rst/latex/typst/asciidoc/plaintext). Editors, wasm, and LSP stay native. Conflicts with `--use-pandoc`
* `-q`, `--quiet` — Do not print render-check warnings on stderr. Without this flag, a failed render check warns in one line and names the lines it left unchanged. Stdout, the files written, and the exit code stay the same
* `--no-salvage-window` — Check every region against the whole file when the render check fails. By default an isolated paragraph outside a block is checked on a window around it, which is faster on large files. The output is meant to be the same either way
* `--pandoc-backend <BACKEND>` — Pandoc AST source when the pandoc path is used: `auto` (prefer in-process FFI, else CLI), `ffi` (`libsnapper_pandoc`), or `cli` (`pandoc` subprocess). Default: `auto`. `ffi` fails explicitly if the library is missing. The writer still needs `pandoc` on PATH (no silent spawn surprise)

  Default value: `auto`
* `--check` — Exit with code 1 if any file would change
* `--changed` — Limit `--check`, `--diff`, and reflow to paragraphs that contain a line added or modified since the `--changed-from` ref.

   With no file arguments, the paths come from `git diff` and from untracked prose files. A file that does not exist at the base ref is checked in full. Paragraphs with no added or modified line stay as they are, including ones that would fail a whole-file check.
* `--changed-from <REV>` — Git ref `--changed` compares against. Defaults to `HEAD`.

   The diff is taken against the merge base of this ref and `HEAD`, so a commit that exists only on the ref is not a local edit. Ignored unless `--changed` is set.

  Default value: `HEAD`
* `--diff` — Show a unified diff of what would change
* `--color <WHEN>` — Control when colored output is used.

   Possible values: - auto:   Display colors if the output goes to an interactive terminal and the `NO_COLOR` environment variable is unset - always: Always display colors - never:  Never display colors

  Default value: `auto`

  Possible values:
  - `auto`:
    Display colors if the output goes to an interactive terminal
  - `always`:
    Always display colors
  - `never`:
    Never display colors

* `--config <CONFIG>` — Path to config file (default: .snapperrc.toml in current or parent dirs)
* `--range <RANGE>` — Only format lines in this range (1-indexed, inclusive). Format: START:END
* `--output-format <OUTPUT_FORMAT>` — Output format for --check mode

  Default value: `text`

  Possible values: `text`, `json`, `sarif`

* `--strict-long` — Treat advisory `long` diagnostics as `--check` failures.

   `long` never fails the check on its own unless this flag is set.

  Default value: `false`
* `--format-code` — Pipe each code block's body through the per-language formatter configured under `[code.<lang>.formatter]` in `.snapperrc.toml`. The formatter runs after the in-block comment reflow. Missing binaries, non-zero exits, and timeouts surface as stderr diagnostics; snapper still exits 0

  Default value: `false`



## `snapper init`

Initialize snapper for a project (generate config, pre-commit, gitattributes)

**Usage:** `snapper init [OPTIONS]`

###### **Options:**

* `--dry-run` — Preview what would be generated without writing files



## `snapper sdiff`

Sentence-level diff between two files

**Usage:** `snapper sdiff [OPTIONS] <OLD> <NEW>`

###### **Arguments:**

* `<OLD>` — Original file
* `<NEW>` — Modified file

###### **Options:**

* `-f`, `--format <FORMAT>` — Input format (auto-detected from extension if omitted)

  Possible values: `org`, `latex`, `markdown`, `rst`, `plaintext`, `typst`, `asciidoc`

* `--no-color` — Disable colored output (alias for `--color never`)



## `snapper git-diff`

Sentence-level diff against a git ref

**Usage:** `snapper git-diff [OPTIONS] [GIT_REF] [FILES]...`

###### **Arguments:**

* `<GIT_REF>` — Git ref to compare against (default: HEAD)

  Default value: `HEAD`
* `<FILES>` — Files to diff. If omitted, diffs all changed prose files

###### **Options:**

* `-f`, `--format <FORMAT>` — Input format (auto-detected from extension if omitted)

  Possible values: `org`, `latex`, `markdown`, `rst`, `plaintext`, `typst`, `asciidoc`

* `--no-color` — Disable colored output (alias for `--color never`)



## `snapper lsp`

Start the LSP server (stdin/stdout)

**Usage:** `snapper lsp`



## `snapper mcp`

Start the MCP server (stdin/stdout)

**Usage:** `snapper mcp`



## `snapper watch`

Watch files and reformat on change

**Usage:** `snapper watch [OPTIONS] <PATTERNS>...`

###### **Arguments:**

* `<PATTERNS>` — Files or glob patterns to watch

###### **Options:**

* `-f`, `--format <FORMAT>` — Input format (auto-detected from extension if omitted)

  Possible values: `org`, `latex`, `markdown`, `rst`, `plaintext`, `typst`, `asciidoc`




<hr/>

<small><i>
    This document was generated automatically by
    <a href="https://crates.io/crates/clap-markdown"><code>clap-markdown</code></a>.
</i></small>
