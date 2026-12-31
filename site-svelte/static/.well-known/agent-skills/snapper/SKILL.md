---
name: snapper
description: Format prose with semantic line breaks using the Snapper command-line tool, WebAssembly formatter, or web reader toggle.
---

# Snapper

Snapper puts one sentence on each line so version-control diffs stay focused on the sentences that changed. Supported formats include Org-mode, LaTeX, Markdown, reStructuredText, Typst, AsciiDoc, and plain text.

## Primary resources

- Product home: https://snapper.turtletech.us/
- In-browser WebAssembly formatter: https://app.snapper.turtletech.us/
- English documentation: https://snapper.turtletech.us/docs/
- Icelandic documentation: https://snapper.turtletech.us/docs/is/
- Polish documentation: https://snapper.turtletech.us/docs/pl/
- Concise guide: https://snapper.turtletech.us/llms.txt
- Application Programming Interface catalog: https://snapper.turtletech.us/.well-known/api-catalog

## Installation and tooling

- Rust package: `cargo install snapper-fmt`
- Drop-in reader toggle script: `https://snapper.turtletech.us/sembr.js`
- Source repository: https://github.com/TurtleTech-ehf/snapper
- Visual Studio Code extension: https://marketplace.visualstudio.com/items?itemName=TurtleTech.snapper
- Android application: https://play.google.com/store/apps/details?id=us.turtletech.snapper

## Agent guidance

- Request pages with `Accept: text/markdown` to retrieve Markdown summaries directly.
- Use the browser formatter at `https://app.snapper.turtletech.us/` for zero-upload client-side WebAssembly reflow, including its live browser model context tools (`reflow_semantic_linebreaks`, `list_snapper_formats`, `load_snapper_sample`).
- All formatting stays local to the user machine or browser; no prose is uploaded to a remote server.
