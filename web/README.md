# Browser

A static page that runs snapper in the browser.
Text you type or open stays in the browser.
The page does not upload it.

## Build

Install Rust 1.88, the `wasm32-unknown-unknown` target, and wasm-pack 0.15.0.
From the repository root:

    bash web/build.sh

The script compiles two WebAssembly builds.
The first uses the `wasm` feature and is the default splitter.
The second uses the `wasm` and `wasm-neural` features and is the neural splitter.
It also downloads the English, German, and French nnsplit models from commit `12d648ff9d48224c42b9e62400b934f042f77160` and checks the sha256 sums in `web/model-pins.txt`.
That commit is the tree named by the model list in the nnsplit 0.5.9 crate, which is the crate this repository links.
The script writes `web/dist/`.
That directory is gitignored, as are `web/pkg/`, `web/pkg-neural/`, and `web/models/`.
Do not commit the wasm files or the model files.

The model files are the only downloaded bytes copied into `web/dist/`.
The wasm files are compiled from this repository.

## Test

Build first, and have a debug `snapper` binary at `target/debug/snapper`.
Then:

    cd web && npm ci && npx playwright install chromium && npm test

`npm test` checks the page source, checks both WebAssembly packages against the CLI on fixtures, and runs a headless browser.
The browser test blocks every request that is not a same-origin GET of a page file.
Formatting sample text makes no requests.
Turning on neural mode may GET the neural wasm file and the model from this origin.
Formatting after that model is loaded makes no requests, including while offline.

## What the page uses

The page calls the same `format_text` path as the command line, through the `wasm` feature and wasm-bindgen.
This repository has no Cap'n Proto schema, so capnp-ts is not used.
A JavaScript reimplementation would not stay identical to the command line.

The default build is the deterministic splitter: Unicode sentence boundaries and the abbreviation tables.
The page has clause breaks, lowercase starts, max width, language, a line range, and extra abbreviations.
The language menu selects the abbreviation table (`en`, `de`, `fr`, `is`, `pl`), matching the command line when neural mode is off.

Neural mode uses the same tract runtime as the command line neural option, compiled to a second wasm file.
The page loads that file and the ONNX model from its own origin when you turn neural mode on.
The default page does not include them, so the first load stays smaller.
onnxruntime for the web is a different runtime and a much larger download, so the page does not use it.
Published nnsplit models exist for `en`, `de`, and `fr`.
`is` and `pl` keep the abbreviation tables, and neural mode tells you no model is published for them.

Pandoc and code formatting are not on the page. Both need other programs.

## Content security policy

`web/csp.txt` is the policy. `web/build.sh` copies it into the meta tag in `index.html`.
The same policy is written to `web/dist/_headers` with one extra directive, `frame-ancestors 'none'` (browsers ignore that directive in a meta tag).
`web/dist/nginx.conf.snippet` sets the same header.

```
default-src 'self'
script-src 'self' 'wasm-unsafe-eval' https://antics-api.turtletech.us
script-src-attr 'none'
style-src 'self'
style-src-attr 'none'
img-src 'self'
font-src 'self'
connect-src 'self' https://antics-api.turtletech.us
worker-src 'self'
manifest-src 'self'
object-src 'none'
base-uri 'none'
form-action 'none'
frame-src 'none'
```

`connect-src 'self'` allows the wasm-bindgen glue to load its `.wasm` file, and it allows neural mode to load the model.
Those requests are GETs of files produced by the build.
`https://antics-api.turtletech.us` is allowed in `script-src`.
`connect-src` allows that host for cookieless first-party telemetry.
The telemetry includes pageviews and script error reports.
The same script also posts leave, dwell, outbound, and vitals events.
`data-errors="true"` on `antics.js` sends those error reports.
An error report carries the kind, the message, and the source path.
The report also carries the line, the column, and the page URL.
The kind is `error` or `unhandledrejection`.
Message and source path each stop at 160 characters.
The script posts at most five error reports.
Formatted text is never sent.
`script-src` includes `'wasm-unsafe-eval'` because Chromium will not compile WebAssembly under a policy that lacks it.
That keyword does not allow `eval` of JavaScript. The page uses no inline script, and styles live in `app.css`.

`web/build.sh` downloads Atkinson Hyperlegible Next 2.001 and JetBrains Mono 2.304, checks the sums in `web/fonts-pins.txt`, and writes latin and latin-ext woff2 files for the weights the page sets.
That step uses Python 3 and installs fonttools 4.61.0 and brotli 1.1.0.
The page requests those files from this origin, with `font-display: swap`, and keeps the system UI and monospace stacks as fallbacks.
`font-src 'self'` allows those same-origin font files.

The service worker caches the page shell (`index.html`, `app.css`, `app.js`, the font files, and the default WebAssembly assets) when it installs.
It caches the neural wasm file and the model when those are requested.
It handles only same-origin GET requests.
After the first load, formatting still works with the network off.
After the neural model has been loaded once, a later visit can turn neural mode on with the network off.
Reloading while offline uses the cache.

## Host the files

Serve `web/dist/` as static files over HTTPS from the target host.
Send the headers in `_headers` (Cloudflare Pages reads that file) or the nginx snippet.
GitHub Pages serves the files from the artifact and applies the policy in the meta tag. It does not read `_headers`.
Set the `Content-Type` header for `.wasm` files to `application/wasm`.
Keep scripts and fonts off third-party hosts, and omit accounts and form endpoints.
The built page already loads the Antics script described above.
Do not add another analytics host.
Relative links and a directory-scoped service worker allow serving `web/dist/` from a subpath.

`.github/workflows/pages.yml` builds and verifies this directory on pull requests and on pushes to `develop` and `main`.
Only a push to `main` deploys it.
`main` is the branch the other workflows treat as the release branch.
A push to `develop` builds and verifies the bundle without deploying.
So `develop` cannot overwrite a release.
Deployment uses `cloudflare/wrangler-action` with repository secrets `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` targeting Cloudflare Pages project `snapper-app` (`--branch=main`).
For the hostname `app.snapper.turtletech.us`, the custom domain is attached to `snapper-app` with a proxied DNS CNAME pointing at `snapper-app.pages.dev`.
The build also writes that hostname into `web/dist/CNAME`.

Deploying this page copies `web/dist/` onto a static host with the headers above.
No server process is required.
