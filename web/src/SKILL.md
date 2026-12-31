---
name: snapper-web
description: Format prose with semantic line breaks directly inside the browser using Snapper WebAssembly and browser model context tools.
---

# Snapper browser formatter

Snapper Web compiles the Rust semantic line break formatter to WebAssembly so prose stays inside the browser with no server upload.

## Resources

- Web formatter: https://app.snapper.turtletech.us/
- Snapper home: https://snapper.turtletech.us/
- Documentation: https://snapper.turtletech.us/docs/
- Concise guide: https://app.snapper.turtletech.us/llms.txt

## Browser model context tools

When opened in a browser exposing `navigator.modelContext`, Snapper Web registers three local-only tools backed by WebAssembly:

- `reflow_semantic_linebreaks`: formats input prose across supported formats and languages without network traffic.
- `list_snapper_formats`: returns supported formats, languages, sample names, and the loaded formatter version.
- `load_snapper_sample`: loads and formats a built-in example inside the editor.
