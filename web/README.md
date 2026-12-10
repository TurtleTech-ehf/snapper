# Browser

A static page that runs snapper in the browser.
Text you type or open stays in the browser.
The page does not upload it.

## Build

Install Rust 1.88, the `wasm32-unknown-unknown` target, and wasm-pack 0.15.0.
From the repository root:

    bash web/build.sh

The script compiles the library with `--no-default-features --features wasm` and writes `web/dist/`.
That directory is gitignored, as is `web/pkg/`.
Do not commit the `.wasm` file.
Nothing in `web/dist/` is fetched from a third party at build time beyond compiling this repository.

## Test

Build first, and have a debug `snapper` binary at `target/debug/snapper` (`cargo build --bin snapper`).
Then:

    cd web && npm ci && npx playwright install chromium && npm test

`npm test` checks the page source, checks the WebAssembly package against the CLI on fixtures, and runs a headless browser.
The browser test blocks every request that is not a same-origin GET of a page file, and it formats sample text while offline.

## What the page uses

The page calls the same `format_text` path as the CLI, through the `wasm` feature and wasm-bindgen.
There is no Cap'n Proto schema in this repository, so capnp-ts is not used.
A JavaScript reimplementation would not stay identical to the CLI.

The `wasm` build is deterministic: Unicode sentence boundaries and the abbreviation tables.
`--clause-breaks`, `--lowercase-starts`, `--max-width`, `--lang`, `--range`, and `extra_abbreviations` are on the page.
`--lang` selects the abbreviation table (`en`, `de`, `fr`, `is`, `pl`), which is what the CLI does when `--neural` is off.

Neural mode is not on the page.
`--neural` loads an nnsplit model through `tract`.
`NNSplit::load` downloads that model into `~/.cache/nnsplit/` on first use.
The page is only allowed to read files from its own origin, and this repository does not publish that model as a static file.
The loader also needs a filesystem cache, which `wasm32-unknown-unknown` does not have.
A second engine such as onnxruntime-web would not be guaranteed to match the CLI, and it would mean shipping a weight file.
The CLI default is already the deterministic splitter. The page matches that default.

Pandoc and `--format-code` are not on the page. Both need other programs.

## Content security policy

`web/csp.txt` is the policy. `web/build.sh` copies it into the meta tag in `index.html`.
The same policy is written to `web/dist/_headers` with one extra directive, `frame-ancestors 'none'` (browsers ignore that directive in a meta tag).
`web/dist/nginx.conf.snippet` sets the same header.

```
default-src 'self'
script-src 'self' 'wasm-unsafe-eval'
script-src-attr 'none'
style-src 'self'
style-src-attr 'none'
img-src 'self'
font-src 'none'
connect-src 'self'
worker-src 'self'
manifest-src 'self'
object-src 'none'
base-uri 'none'
form-action 'none'
frame-src 'none'
```

`connect-src 'self'` is there because the wasm-bindgen glue loads `snapper_fmt_bg.wasm` with `fetch`.
That request is a GET of a file the build just wrote. `connect-src 'none'` would stop the page from starting.
No other connection is made.

`script-src` includes `'wasm-unsafe-eval'` because Chromium will not compile WebAssembly under a policy that lacks it.
The keyword does not allow `eval` of JavaScript. There is no inline script. Styles live in `app.css`.

The service worker caches those same files and only handles same-origin GETs.
After the first load, formatting still works with the network off.
Reloading while offline uses the cache.

## Host the files

Serve `web/dist/` as static files over HTTPS, from the host that should answer for the site.
Send the headers in `_headers` (Cloudflare Pages reads that file) or the nginx snippet.
Set the MIME type of `.wasm` to `application/wasm`.
Do not put the files on a third-party script or font host.
Do not add an account, a form endpoint, or analytics.
The directory can be served from a subpath: links in the page are relative, and the service worker's scope is the directory it is in.

A deploy of this page is a copy of `web/dist/` onto that static host, plus the headers above.
It does not need a server process.
