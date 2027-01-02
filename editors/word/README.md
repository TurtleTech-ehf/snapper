# Word add-in for snapper

Office add-in that formats document prose with **semantic line breaks** (one sentence per line) using the **snapper WASM** build (`@snapper/wasm`). Useful when drafting in Word and exporting to Org, Markdown, or LaTeX for git-friendly diffs.

**Version:** 0.15.0 (tracks snapper-fmt)

Development preview; not published in AppSource.

## Features

| Feature | Behavior |
|---|---|
| Format document | Rewrites each non-empty paragraph through snapper (plaintext mode). |
| Format selection | Formats only the current selection. |
| Max width | Optional soft wrap (`0` means unlimited). |
| Language | Abbreviation sets (`en`, `de`, `fr`, `is`, `pl`) plus optional extra abbreviations. |
| Local runtime | Runs inside the add-in via WebAssembly (WASM) with no local `snapper` binary required. |

## Development (sideload)

Prerequisites: Node 20+, Word desktop or Word on the web with sideloading enabled.

```bash
# From repo root: build WASM package (wasm-pack or CI artifact in packages/snapper-wasm/pkg)
cd packages/snapper-wasm && npm install && npm run build && cd -

cd editors/word
npm install
npm run dev
# Serves taskpane on https://localhost:3000 (see webpack.config.js)
```

Sideload `manifest.xml` in Word by opening Insert, then Add-ins, then My Add-ins, and choosing Upload My Add-in. For production, point manifest URLs at an HTTPS host serving webpack `dist/`.

CI builds the Word add-in in `.github/workflows/wasm.yml` (`build-word` job).

## Relationship to the CLI

Word uses the **plaintext** format path in WASM. For Org/LaTeX fidelity, prefer the CLI or VS Code extension (LSP). Delimiter-span and abbreviation behavior matches the current WASM API (requires snapper **0.15.0+**).

## License

Licensed under the Massachusetts Institute of Technology (MIT) License, TurtleTech ehf.
