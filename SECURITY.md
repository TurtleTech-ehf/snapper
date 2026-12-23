# Security Policy

TurtleTech ehf takes security vulnerabilities seriously across all libraries, hosted services, and infrastructure repositories.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately via email to:

- **Primary:** `security@turtletech.us`
- **Fallback:** `info@turtletech.us`

Include as much of the following as you can:
- Affected repository, service URL, or version/tag (`vX.Y.Z` or commit SHA)
- Clear reproduction steps or minimal proof of concept
- Observed impact and any suggested mitigation

## Response Targets

- **Acknowledgment:** within **2 business days**
- **Initial triage & severity assessment:** within **5 business days**
- **Critical / High vulnerabilities:** patched, tagged (`security(...)`), and deployed as a top priority
- **Medium / Low vulnerabilities:** scheduled into the next maintenance release and documented in `CHANGELOG.md`

## Supported Versions

Security fixes are released on the latest `vX.Y.Z` tag on `main`. Please upgrade to the latest release before reporting issues already addressed in `CHANGELOG.md`.

## What the program does with files

- It reads the files you name, and `.snapperrc.toml` from the directory of the file or one above it.
- It prints the result.
  It writes to a file only with `--in-place`, `--output`, `snapper watch` or `snapper init`.
  `init` also adds a Git hook and a Git filter to the project.
- It calls `git` when it compares versions or looks for changed files.
- With `--format-code` it runs the formatters that `.snapperrc.toml` names.
- With `--use-pandoc`, or `use_pandoc = true` in `.snapperrc.toml`, it runs `pandoc` or loads the library `libsnapper_pandoc`.

The last two points mean that a project can choose what runs on your computer.
Use `--format-code` and pandoc only in projects you trust.
`--native` keeps pandoc off, whatever `.snapperrc.toml` says.

## What the program does with the network

- It connects to the network for one thing: `--neural` downloads a language model of about 4 MB from `raw.githubusercontent.com` when it is used for the first time.
  The program knows the SHA-256 of each model and uses no other file.
  The model stays in the cache directory of your user account.
- With `--model-path` it uses your own model file and downloads nothing.
- Your text is never sent anywhere.
- `snapper lsp` and `snapper mcp` talk to the program that started them through standard input and output.
  They open no port.

## Safe Harbor

Good-faith security research that avoids degrading service availability, exfiltrating other users' data, or violating privacy will not face legal action from TurtleTech ehf.
