# Changelog
All notable changes to this project will be documented in this file. See [conventional commits](https://www.conventionalcommits.org/) for commit guidelines.

- - -
## v0.16.0 - 2027-01-02

Both `snapper.turtletech.us` and `app.snapper.turtletech.us` enforce hash-pinned script Content-Security-Policy without `'unsafe-inline'`, attach Subresource Integrity (`sha384-`) hashes to local scripts, serve self-hosted webfonts, and publish OpenPGP clearsigned `/.well-known/security.txt` documents plus `/llms-full.txt`.
The browser app builds as static files without Cloudflare Pages Functions, upgrades the site toolchain to SvelteKit 3.7.0, Vite 8, and `@turtletech/ui` v0.20.1, restores Icelandic and Polish glyph coverage in web pages, and adds `uv` fallback handling when fetching webfonts.

Co-linked Pandoc filter builds gate Linux linker flags on `!shared` and align roundtrip tests and clippy checks with Rust 1.100.

- - -
## v0.15.0 - 2026-12-31

Both `snapper.turtletech.us` and `app.snapper.turtletech.us` publish Agent Skills v0.2.0 metadata at `/.well-known/agent-skills/index.json` with SHA-256 digests for each `SKILL.md`.
Both sites also publish `/.well-known/api-catalog` and `/.well-known/security.txt`.

On both sites, requests with `Accept: text/markdown` return `/llms.txt` or `/docs/llms.txt` with `Vary: Accept` and `x-markdown-tokens`, and unknown paths under `/.well-known/` return HTTP 404 instead of an HTML page.
Scoped `_routes.json` rules keep static files off the Cloudflare Pages Function, while public files (`sembr.js`, SVG badges, and `.well-known` documents) override `Cross-Origin-Resource-Policy` to `cross-origin`.
When a browser exposes `navigator.modelContext`, the landing site registers three read-only metadata tools and the browser app registers local WebAssembly tools (`reflow_semantic_linebreaks`, `list_snapper_formats`, and `load_snapper_sample`) with no server upload.

Git now tracks `site-svelte/package-lock.json` against the pinned `ttech-ui` commit (`0.17.1`), so the site build checks the lockfile cleanly.

- - -
## v0.14.4 - 2026-12-30

The website build script and documentation workflow pin the shared UI repository to an explicit commit instead of tracking its default branch.
The site package test verifies that the lockfile matches the pinned revision.

- - -
## v0.14.3 - 2026-12-28

On a Shibuya page with a table of contents, scroll to the footer and then back up one line.
Back to top stays in the article column.
You can click the reading switch and the citation links without jumping to the title.

If the server is busy (HTTP 503) on the first run of `--neural`, Snapper can try twice more.
All attempts share the two-minute limit.

- - -
## v0.14.2 - 2026-12-24

A large LaTeX chapter finishes in about a second, and a display that closes before the end of its line ends there. 907 real files were formatted with this version and with v0.14.1. None of the 889 that both programs finished come out differently. Ten chapters of the HoTT book that did not finish in 60 seconds finish in 1 to 3 seconds, and none of their text is lost.

What behaves differently than in v0.14.1:

- **LaTeX.** A display that opens with `$$` and closes before the end of the line ends at that pair. The words after it are body text. A dollar inside `\text` or `\mbox` stays in that command (`9aaee632`).
- **The web page.** The language button is painted before the first frame when the choice is already known, and the page names the language of its text (`2824f243`).
- **Badges.** The community page has a badge for sites that give out papers from a Ridley library (`e0ae028e`).
- **The reader package.** It is 0.2.0. The community page and the assembled archive use that name, and the first published address redirects to the archive (`bcaa4fc7`).

### Performance

- A large LaTeX chapter is read from the lines a rewrite touches. `formal.tex` in the HoTT book took 40 s and takes 1 s. Ten chapters that did not finish in 60 s finish in 1 to 3 s (`28e61b81`, `20f92501`).
- A long Typst list reads each raw span once (`7e00b7ae`).
- Plain text does not split its words to look for a block it cannot open. A novel of a few megabytes takes a little less time than in v0.14.1 (`8f6c6081`).

- - -
## v0.14.1 - 2026-12-23

A paragraph with thousands of marker words no longer takes seconds to wrap, and three readings that changed a text are repaired. 64,653 real files were formatted with this version and with v0.14.0. 30 of them come out differently: 28 render the same, and two LaTeX listings are right only now.

What behaves differently than in v0.14.0:

- **LaTeX.** `\begin {name}`, `\end {name}` and `\section {title}` with a space before the brace are commands, as TeX reads them. The title and the environment stay as they are, and the sentences around them are split. A display that opens and closes with `$$` on one line ends there. The preamble goes on past a `\begin{document}` in a comment or inside `filecontents` (`b4256ecd`).
- **Markdown.** A space in front of a `\` line break stays. It used to disappear with the break (`e53fc394`).

### Fixed

- A display that ends with `\\\]` ends there, and it goes on past a `\]` in a comment (`b4256ecd`).
- Text that contains one of the marks snapper uses for protected words comes back unchanged. The mark was replaced by another word of the text, or the program ended with a panic (`f4bae055`).

### Performance

- A paragraph of marker words takes time in proportion to its length. It took time with the square of it: 100,000 words that start with `__` took 2.9 s and take 0.16 s (`bf7a669f`).
- A LaTeX line with many environments is read once, not once per environment (`b4256ecd`).

- - -
## v0.14.0 - 2026-12-23

Typst, AsciiDoc, reStructuredText and Org have new parsers that follow the rules of their own tools. They were compared on 6,456 real files: each one renders after formatting as it did before.

What behaves differently than in v0.13.7:

- **Typst.** Lines of code, of math and of list items are no longer joined. Of the real files that older versions changed, about one in eight came out with another meaning or did not compile. A line that ends next to Chinese or Japanese text stays as it is (`1385daf4`, `a3fe8187`). A list item of more than 1,000 lines stays as it is (`3d51bbe1`).
- **AsciiDoc.** Listings, tables, verses and the lines below the document title stay as they are. A wrapped sentence below a list item is put together (`c054b967`).
- **reStructuredText.** Code behind `::` or a tab, tables in lists and `parsed-literal` stay as they are. Text below a comment with `std::vector` in it is formatted. In about one of sixteen real files older versions changed code, tables or lists (`eb0a56d5`).
- **Org.** Text below a block inside a list item stays in the item, and the line with `CLOSED:` or `SCHEDULED:` stays alone (`707316df`).
- **Ranges.** `--range`, `--changed` and the range format of the language server read the whole document and rewrite only the lines they name. They used to cut the lines out, which split code and tables like prose (`f576f2b0`).
- **Neural mode.** snapper downloads the language model itself and compares it with a checksum. A damaged or unfinished file in the cache is replaced; it used to break every later run. `--model-path` refuses a model of the wrong kind and says why; it used to end with a panic (`ee6f2b46`, `2f0a8740`).
- **Pandoc in the library.** `regions_from_pandoc` returns pandoc's Markdown, so a program that writes the regions keeps links, images, footnotes, emphasis, heading levels and list styles. It used to return the words alone. Characters that Markdown would read as markup have a backslash now. The module page says what Markdown cannot carry (`9ad15a8d`).
- **MCP server.** A request for `prompts/list` gets "method not found". It used to get an empty list (`c0f6a92d`).

### Security

- The five advisories that were open in v0.13.7 are closed. They were about the TLS library behind the download of the language model, which came with a package that gets no repairs any more (`ee6f2b46`, `342c3e1f`).
- `SECURITY.md` names the files that snapper writes, the programs it starts and its only download (`8aec7128`).
- Each change of a dependency, and a weekly run, checks for advisories, licenses and packages without a maintainer (`7cd33391`).

### Fixed

- `#+END_ café` in an Org file ended the program with a panic, and `#+BEGIN_SRCX` swallowed the text up to the next `#+END_SRC` (`707316df`).
- A Markdown line that starts with `:` below text stays as it is when a second sentence would open a quote for some readers (`fbb8787a`).
- A no-break space or a wide space at the end of a sentence is kept in all formats (`a3fe8187`, `cd046758`).

### Performance

- Typst, reStructuredText and Org take time in proportion to the length of the file. Files with thousands of blank lines, rules or open blocks took time with the square of it. A usual Typst file takes about a fifth longer than before, 1.4 ms for 170 kB (`1385daf4`, `eb0a56d5`, `707316df`).

- - -
## v0.13.7 - 2026-12-23

What behaves differently than in v0.13.6:

- **Files that change meanwhile.** `--in-place` and `snapper watch` compare a file with what they read right before they replace it. A file that an editor saved in between stays as it is: `--in-place` reports an error, and `watch` formats it again. Before, the newer text was lost (`312696c5`).
- **Symbolic links.** `--in-place` leaves a link alone and names the file to format in its place. It used to replace the link by a formatted copy (`312696c5`).
- **Pandoc.** Version 2.15 or newer is needed. The library is loaded from an absolute `SNAPPER_PANDOC_LIB` or `SNAPPER_PANDOC_LIB_DIR`, from the installation, or from `snapper/` in your data directory, and no longer from the directory you work in. A text that pandoc would shorten, such as one with `\input{...}` in the middle of a line, is an error and stays as it was; `--native` formats it (`090522fe`, `5a0c089e`, `34b2f094`, `ca1d8e8f`).
- **Which format a text has.** A mention no longer decides it: `[cite:` needs a key, two dots and LaTeX commands count at the start of a line, and a rule of `----` counts below a line of text. Many more Typst files are recognized (`1475d515`).
- **VS Code.** The extension starts in a trusted workspace only. `snapper.path` is a full path or the name of a program on your `PATH`, and only your user settings count (`73378b77`).
- **Pre-commit hook.** Run `snapper init` again to get the new one. It leaves files alone that Git LFS, git-crypt or another filter takes care of, stages nothing but the files it formatted, and no longer skips a renamed file (`2145815a`, `22dcc322`).

### Security

- A repository could run its own code with the rights of whoever formatted a file in it, through a pandoc library in the working directory or, in VS Code, through a `snapper` program in the opened folder (`090522fe`, `73378b77`).
- A file name with a line break could add headers of its own to a diff, so that applying the diff changed another file (`5bc75f92`).
- Files that git-crypt encrypts lost their filter to the rules of `snapper init` and were committed as plain text. Look at `git check-attr filter` for such files when you ran `snapper init` with an older version (`2145815a`).
- Newer versions of pulldown-cmark, serde_json, tokio, url, rustix and notify close nine advisories against the packages that snapper is built from. For eight more, `deny.toml` says why snapper never calls the code they are about (`5480b757`, `cc649783`, `b0d4cfb0`, `df0574bb`, `36ff6dc5`, `db5c2d06`, `7257f65e`, `60a3602c`).
- Five advisories stay open. They are about the TLS library that downloads the language model when `--neural` is used for the first time: RUSTSEC-2026-0098, RUSTSEC-2026-0099, RUSTSEC-2026-0349, RUSTSEC-2026-0381 and RUSTSEC-2026-0382. A model given with `--model-path` needs no download.

### Fixed

- `--changed` and `git-diff` find a file whatever its name is, also below a linked directory, when git speaks another language, and with a `-diff` or `textconv` attribute (`f3b1f38c`).
- `--diff` marks a file without a newline at its end, so `patch` accepts the output. A SARIF report names a file outside the working directory by a `file:` address (`5bc75f92`).
- On Linux and macOS a backslash is a letter of a file name, also in an `ignore` pattern (`5bc75f92`, `9b7dfb47`).
- `--output` writes the new text completely before it replaces the old file (`312696c5`).
- `snapper init` does not follow links out of the project, and an interrupted run no longer leaves half a `.gitattributes` or hook (`2145815a`).
- The language server goes on when a parser fails on one document (`d4aa4188`).
- VS Code shows why a command failed, shows diffs of up to 64 MB, and keeps one server after several restarts (`73378b77`).
- Obsidian follows the format-on-save setting without a reload, and reads a note with an unknown suffix as Markdown (`0df89b93`).
- In the web app two files that are opened quickly no longer swap their texts, and a download that the browser cannot store is used all the same (`84d5777c`).
- The site, the documentation and the web app have readable colors, tabs for the keyboard, jumps that end at their heading, and a page for an unknown address (`ab5d3aae`, `651e5de2`, `0e6d4a32`, `26368827`).

### Performance

- The first visit to the front page loads 169 kB in place of 1048 kB (`26368827`).
- Released with v0.13.6 and missing in its notes: the format of a text is found faster, because each line is searched only for what it can hold (`3b9c63b9`).

- - -
## v0.13.6 - 2026-12-23

Some documents come out differently than with v0.13.5, because older versions changed their meaning or left them alone:

- **Markdown lists and quotes.** A sentence stays in its item or quote at any depth, also behind a nested list or a code block. It used to move to the margin and leave the item. A sentence that runs over several quoted lines is joined, and a later paragraph of an item keeps the indentation it has (`6889b4ec`).
- **LaTeX comments.** A `%` at the end of a line is read the way TeX reads it. `One word %` with `next` on the following line gives `One word next`; it gave `One wordnext`. Paragraphs with a comment behind the text are formatted instead of left alone with a warning (`8c270234`, `35aa56f8`).
- **No-break and wide spaces.** U+00A0, U+202F, U+3000 and the other wide spaces are text: they stay, and no line is broken at them. Two sentences with only such a space between them stay on one line (`ef6b7a12`).
- **Sentences that would open a block.** A sentence that begins with `|`, `$$`, `[^1]:`, `<!--` or the like stays behind the sentence in front of it, and the rest of its paragraph is formatted (`6e0f64a0`).
- **Block comments in code.** A comment stays as written when code follows its closing marker, when it never closes, and when each of its lines already holds one sentence (`9facb3a5`).

### Changed

- `snapper-gen-docs` is no longer installed. From a checkout, `cargo run --example gen-docs` writes the command-line reference (`f5cd585d`).
- An `ignore` entry that is not a valid glob is an error when the configuration is loaded. It matched nothing before, so `--in-place` rewrote the files it was meant to protect (`2a617196`).

### Fixed

- Markdown keeps a table that starts right below a line of text, code that follows a number below a kept line, a heading with a line that starts with `:`, and a tag below a quote or an item (`a15dc6f6`, `8ee0082d`, `5b2187d1`, `4b98c407`).
- `~5 GB` at the start of a line is text, not a definition (`e8cd5a3b`).
- A sentence ends at a full stop before an escaped `\*` or `\_` (`3740695a`), and the blank before a `*`, `_`, `~` or backtick that stands alone is kept (`e4c99612`).
- Code behind the closing marker of a block comment is no longer lost (`9facb3a5`).
- The render check compares code that was read as text, and takes only the configured marker for a comment (`15d7b183`, `62d318b3`).
- A path rule follows a symlink before it leaves it with `..` (`8a486dec`), and a glob with many stars is matched in one pass (`a162f25b`).
- A code formatter that runs past its time limit is stopped, and its output pipe no longer holds snapper up (`878827fc`).
- `sembr.js` keeps text that the page changes or adds to after its sentences were split (`b616b1b6`, `9cf95adb`).

### Performance

- A long paragraph is split without recursion, which took time with the square of its length and could overflow the stack (`0d464cfb`).
- A paragraph with very many code spans, links or emphasised words is split in linear time (`731b14d8`).
- When the render check refuses a file, the refused sentences are looked for by halves and no longer one by one (`14b5cb1d`).

### Security

- `SECURITY.md` says how to report a vulnerability (`d81343b6`).

## v0.13.5 - 2026-12-21

### Fixed

- Harden sentence splitting, reflow, and parser edge cases across Org, Markdown, LaTeX, and Typst (bare carriage returns, line endings, tabbed bullets, inline enumerators, definition markers, Org spans and strikes, Typst escapes, control bytes, and quote probing).
- Compare Linux inode generation safely and zero the generation field before the ioctl (`4e161bf9`, `60d562f9`).
- Count lines in `--check` consistently with the parser (`79c6aaeb`).
- Pin the Meerkat workflow action to a full commit SHA (`dea6f67a`) and remove production `.expect()` calls in the Unicode sentence splitter (`7221b73f`).

### Performance

- Skip redundant quote planning, blank-line tail scans, repeated wrapped-word tail joins, and extra protected-text copies in sentence splitting and reflow (`ce66cafe`, `93fb327e`, `25b597f9`, `1ff57a3c`, `5a8bcc76`).

## v0.13.4 - 2026-12-20

### Fixed

- Keep a line-start word on the previous line when reflowing (`9ff0e88e`).
- Point the Documentation hero button at `/docs/` and make it reload the page (`966578c0`).
- Enable Antics client error tracking on the site (`77c5dbfc`).

## 0.13.3 - 2026-12-20

### Security & Fixed

- Sandbox Pandoc includes and Lua execution, harden AST cache symlink handling, and guard WASM init, Word preservation, and COFF archive parsing (`1e4779de`).

## v0.13.2 - 2026-12-19
#### Bug Fixes
- (**git_diff**) parse `git diff -z` NUL-delimited records safely instead of skipping quoted or renamed paths
- (**vscode**) reject workspace-scoped `snapper.path` overrides to prevent untrusted workspace command execution

- - -
## v0.13.1 - 2026-12-17
#### Bug Fixes
- (**release**) align the Word add-in, WASM and editor lockfiles, conda recipe, and public version pins with crate `0.13.1`

- - -
## v0.13.0 - 2026-12-17
#### Features
- (**web**) publish the static in-browser Snapper formatter (`app.snapper.turtletech.us`) with neural sentence splitting, self-hosted fonts, TurtleTech workbench UI, and Cloudflare Pages deployment
- (**wasm**) forward clause and lowercase options to the WebAssembly package and optimize bundle size with edge cache and MIME headers
- (**site**) host canonical `sembr.js` drop-in reader script with CORS headers, link the localized footer to product feedback, and add community site directory, submission template, and reader badge showcase
- (**reader**) package the hosted reading switch for npm with verified downloadable archive, OIDC publishing, and paired Snapper/Antics/Ridley badges
- (**stats**) add Meerkat adoption statistics page and weekly automated stats refresh workflow (#553, #554)
- (**web**) wire Antics analytics on `app.snapper.turtletech.us` (#552)
#### Bug Fixes
- (**cli**) write every input into `--output`, name the stdin path in check and diff output, and name unreadable config files
- (**detect**) score Org and Markdown ahead of embedded LaTeX, keep Org notes with LaTeX environments as Org, preserve leading BOMs, and keep star lists, thematic breaks, emails, and Typst refs out of Org/Markdown detection
- (**init**) skip build and lockfile `.txt` names in pre-commit hooks and guard hook paths
- (**lsp**) keep column-zero range ends off the next line
- (**neural**) fall back to the rules splitter when neural inference fails
- (**output**) write RFC 8089 file URIs for Windows drive and UNC paths
- (**reader** / **sembr**) hide nonbreaking spaces inside active line breaks, split inline questions, honor saved choices with optional WASM, and reset bare button styles against host CSS frameworks
- (**web** / **site**) guard blocked storage, fix neural WASM feature gating and build-digest cache naming, drop incompatible `wasm-opt` pass, publish directory index at canonical URL, improve live search and contrast, and link directly to assembled npm archive
#### Documentation & Maintenance
- (**docs**) add MCP desktop client configs, `sembr.js` toggle guide, reader installation docs, and SEO metadata (OG card, JSON-LD, `robots.txt`, `sitemap.xml`, `llms.txt`)
- (**ci**) build `aarch64-apple-darwin` on `macos-15`, refresh conda source checksum, and add installer, action glob, and pre-commit hook regression tests
- (**release**) synchronize version `0.13.0` across workspace crate, npm/WASM/editor packages, docs, and lockfile

- - -
## v0.12.0 - 2026-12-08
#### Features
- (**cli** / **check**) `--changed` limits check, diff, and reflow to paragraphs that contain a line added or modified since a git ref
- (**config**) `[[path]]` rules set width, breaks, abbreviations, format, and ignore for the first matching glob
- (**asciidoc**) native reflow for `.adoc` and `.asciidoc`, including lists, admonitions, and example interiors
- (**site**) unify the landing page on SvelteKit (`site-svelte`) and list editors and the Snapper Android app on Google Play
#### Bug Fixes
- (**cli** / **check**) `--changed` creates its replacement with a private name and the file's permission bits, and does not follow a symlink planted at the temporary path
- (**cli** / **check**) a hard-linked file is left unchanged and the command exits non-zero; `--break-hardlinks` replaces that path only, and the other names keep the previous text
- (**cli** / **check**) a replacement is synced before rename, permissions and owner are set on the file descriptor, and a path that changes between stat and open is left unwritten
- (**cli** / **check**) a Unix replacement opens the parent directory once and creates, writes, and renames the temporary file through that descriptor; it protects races on the target's own name and its parent directory entry, and does not defend against an attacker who controls an ancestor above that parent
- (**cli** / **check**) a hard-link count that cannot be read is refused unless `--break-hardlinks` is set; Windows still replaces by path and is best-effort
- (**cli** / **check**) `--in-place` uses that same writer without `--changed`
- (**cli** / **check**) a path `--changed` cannot resolve is a resolve error, not an outside-repository warning
- (**cli** / **check**) `--changed` skips a symlink whose target is outside the repository, still checks the other files, and replaces the resolved file so a swapped link is not followed
- (**cli** / **check**) a ranged reflow keeps the ending of a line that splits into several sentences, including a mix of LF and CRLF
- (**cli** / **check**) a mixed LF and CRLF range is formatted once; the formatted text is reused for the per-line endings
- (**cli** / **check**) a mixed-ending range keeps each line's ending only when that line's own sentence count matches, and a width or clause-break reflow does not use the one-pass count
- (**cli** / **check**) `--changed` rejects a file outside this repository or in a different git repository
- (**lsp**) `.asc` stays unformatted when the language id is plaintext
- (**wasm**) the package accepts `path` and `ignore`, and `detectFormat` is null for `.asc`
- (**mcp**) a malformed `.snapperrc.toml` is an error instead of being ignored
- (**build**) the MSRV is 1.88, matching darling 0.23, and CI installs that toolchain
- (**cli** / **check**) `--changed` diffs the merge base, literal pathspecs, and keeps CRLF
- (**cli** / **check**) `--changed` keeps each line's ending, checks a paragraph that only lost a line, accepts a repository with no commits, and prints repo-relative paths
- (**config**) `[[path]]` globs match from the config file, a broken config is an error, and ignore covers stdin and the language server
- (**config**) unknown keys and a `[[path]]` rule with no glob are errors; `./` and a trailing `/` are normalized; symlinks match; MCP and WASM use the same ignore matcher
- (**asciidoc**) keep `+` continuations, hard breaks, styled paragraphs, numbered lists, and exact listing closers; `.asc` is not AsciiDoc
- (**asciidoc**) `[%hardbreaks]`, `[source]` on an open block, a tab hard break, and `link:…[a. b]` stay intact; `.asc` is not plaintext in the language server or WASM
- (**lsp**) document formatting covers a trailing newline, so a second format no longer appends another one (#537)
- (**check**) the render check accepts a list item or blockquote that ends the file without a final newline (#538)
- (**core**) a multibyte character before a reported offset no longer panics the line lookup (#547)
- (**markdown**) a long paragraph is reflowed in a single linear pass
- (**mcp**) the server builds without the `lsp` feature
- (**cli**) format, config, output, git-diff, files, and init argument handling reject inconsistent input instead of guessing
- (**lsp** / **watch** / **mcp**) align project config discovery, ignore rules, CRLF preservation, and atomic file replacement across server and watch modes
- (**build**) gate `tempfile` off `wasm32`, drop unused WASM dependencies, and split the `snapper-fmt` binary entry point
- (**docs**) translated pages publish canonical, hreflang, and sitemap URLs that match their deployed paths
- (**docs**) clear Sphinx build warnings across English, Icelandic, and Polish locales and switch analytics to Antics
- (**site**) the deployed site serves the custom 404 page
- (**word**) `icon-32.png` is 32x32

- - -
## v0.11.10 - 2026-10-11
#### Bug Fixes
- (**sentence**) keep journal title abbreviations inside the sentence - (4904216) - *HaoZeke*
- default to native parsers, fix markdown sentence splits and binstall assets (#524) - (d57a91d) - *HaoZeke*
- keep filled labels readable in dark themes - (b71af34) - *HaoZeke*
- keep link hover off filled buttons - (15c336b) - *HaoZeke*
#### Documentation
- describe the release archives and journal title abbreviations - (12f8f41) - *HaoZeke*
- record the section padding as 6rem 0 - (c5fd704) - *HaoZeke*
- record the page radii and section padding - (bcc9722) - *HaoZeke*
- record the product and the shipping design - (1bacd33) - *HaoZeke*
#### Miscellaneous Chores
- turn on the design detector hook - (202286b) - *HaoZeke*
#### Style
- keep the scroll hint still when motion is reduced - (c9b079c) - *HaoZeke*
- lead the feature list with one proof - (872900e) - *HaoZeke*
- share one face across the TurtleTech sites - (7e39642) - *HaoZeke*

## v0.11.9 - 2026-10-04
#### Bug Fixes
- (**pandoc**) keep org file keywords and add no heading drawers - (18520c0) - *HaoZeke*
- (**site**) pin the homepage to v0.11.8 - (783e674) - *HaoZeke*

## v0.11.8 - 2026-10-03
#### Tests
- (**markdown**) accept the line-block terminator on the structure span - (6f3cd8c) - *HaoZeke*
- (**markdown**) keep the paragraph after an unclosed bracket - (037c3de) - *HaoZeke*
- (**markdown**) unclosed bracket math must not swallow the next line - (9223256) - *HaoZeke*
- restore the 42 CLI tests the consolidated binary overwrote - (df6b271) - *HaoZeke*
- the fancyvrb VerbatimInput test is named for what it checks - (9d043bb) - *HaoZeke*
- a nested test runs at the top level, and the clippy lints in the consolidated tests are cleared - (eeb13b4) - *HaoZeke*
#### Buildsystem
- (**release**) the bump moves every pre-commit rev pin, which now live under docs/orgmode - (ed8847a) - *HaoZeke*
- (**release**) a bump moves only the workspace crates in the lockfile - (439519a) - *HaoZeke*
- (**tests**) one integration test binary links the library once - (f0c1e75) - *HaoZeke*
#### Documentation
- (**org**) hang the vale item description under its tag - (9bda344) - *HaoZeke*
- cli reference reflowed where a sentence opens with a number - (918162e) - *HaoZeke*
- keep the 0.11.7 changelog on the released notes - (1029ef1) - *HaoZeke*
#### Bug Fixes
- (**build**) use thin LTO for the release profile - (bf92050) - *HaoZeke*
- (**latex**) keep letter-delimited verb and url spans whole - (dee2151) - *HaoZeke*
- (**latex**) keep pgfplots group and special axes whole - (c8fb922) - *HaoZeke*
- (**latex**) keep breqn dgroup and darray whole - (4ca94ae) - *HaoZeke*
- (**latex**) keep more math and verbatim environments whole - (1e41fb9) - *HaoZeke*
- (**latex**) keep leftover math and filecontents bodies whole - (2af7677) - *HaoZeke*
- (**markdown**) keep mid-line bracket display math whole - (3633660) - *HaoZeke*
- (**markdown**) hang the second sentence of a pandoc example item - (d1a833f) - *HaoZeke*
- (**markdown**) match shortcut labels without lookahead - (45405fd) - *HaoZeke*
- (**markdown**) keep shortcut labels, citations, and dollar math whole - (25d078f) - *HaoZeke*
- (**markdown**) keep pandoc line blocks and example lists whole - (37f3086) - *HaoZeke*
- (**markdown**) keep LaTeX non-prose environments whole - (c22f021) - *HaoZeke*
- (**markdown**) end a bracket math search at a blank line - (3b1e7bd) - *HaoZeke*
- (**markdown**) do not treat a div fence as a definition marker - (c124ffa) - *HaoZeke*
- (**markdown**) keep bracket math and div fences out of prose - (2a93456) - *HaoZeke*
- (**org**) take the item tag through the last separator - (ad67258) - *HaoZeke*
- (**org**) keep list item tags on the item line - (7a13061) - *HaoZeke*
- (**org,rst**) keep continued tags and titles whole - (711f7a8) - *HaoZeke*
- (**pandoc**) shield alltt, BVerbatim, and luacode - (3e207aa) - *HaoZeke*
- (**pandoc**) shield starred verbatim, lstlisting, and minted - (ceb11e5) - *HaoZeke*
- (**plaintext**) do not split a balanced quote on a period - (7a87430) - *HaoZeke*
- (**rst**) hang the indented line after a same-line title - (66651ec) - *HaoZeke*
- (**rst**) keep csv-table title continuations as structure - (2547a67) - *HaoZeke*
- (**rst**) keep directive title arguments on the directive line - (389e864) - *HaoZeke*
- (**sentence**) lowercase academic abbreviations rejoin a number after them - (67b0547) - *HaoZeke*
- (**sentence**) a number opens a sentence, and a lowercase start can be asked for - (e0a7df2) - *HaoZeke*
#### Style
- (**latex**) sort imports with the edition 2024 formatter - (b5de4ca) - *HaoZeke*
- (**org,rst**) wrap the lines rustfmt rejected - (3356281) - *HaoZeke*
- (**pandoc**) wrap the starred-verbatim test input - (1aefe7d) - *HaoZeke*
- (**rst**) keep the title-body fixture on one line - (c325926) - *HaoZeke*
- unwrap_or_else with panic! over expect(&format!) in tests, and two needless borrows - (db7b015) - *HaoZeke*
- clear the clippy lints Rust 1.98 raises in tests and the LaTeX parser - (ee1f49e) - *HaoZeke*

- - -

## v0.11.7 - 2026-09-23
#### Bug Fixes
- generated pre-commit hook runs under bash so the format loop runs on Ubuntu
- leftover LaTeX yquant body stays non-prose
- leftover LaTeX quantikz body stays non-prose
- leftover LaTeX numcases body stays non-prose
- leftover LaTeX intertext argument stays prose
- leftover LaTeX empheq body stays non-prose
- leftover LaTeX prooftree body stays non-prose
- leftover LaTeX CD diagram body stays non-prose
- leftover LaTeX subarray body stays non-prose
- leftover LaTeX xalignat body stays non-prose
- leftover LaTeX smallmatrix body stays non-prose
- leftover markdown hang-plus-four line stays in an open list paragraph
- leftover org nested item returns to the parent list
- leftover org item ends at the bullet column
- leftover LaTeX verb with an internal space stays one wrap token
- leftover markdown HTML type 6 and 7 blocks run to a blank line
- leftover markdown footnote continuation keeps an ATX heading
- leftover markdown list marker remainder stays blocks
- leftover org plain list ends on two blanks
- leftover RST anonymous target keeps its indented link block
- leftover bare colon paragraph opens an RST literal block
- leftover org ordered marker past nine digits skip-cut
- leftover short markdown setext underline is escaped
- leftover wrap-created LaTeX sectioning command skip-cut
- leftover org item bullet allows a tab
- leftover markdown closing fence with a non-space tail stays inside the code block
- leftover wrap-created RST plus-fragment skip-cut
- leftover wrap-created RST jinja statement and anonymous target skip-cut
- leftover wrap-created RST grid-table top skip-cut
- leftover type-6 void HTML (`param`/`track`) does not swallow following prose
- leftover wrap-created RST simple-table border skip-cut
- leftover org bibtex/eshell/w3m plain links hang and wrap

- - -

## v0.11.6 - 2026-09-20
#### Bug Fixes
- leftover wrap-created RST section adornment skip-cut (snapper-7xd3)
- leftover type-6 void HTML (`hr`/`col`/`link`/`base`) does not swallow following prose (snapper-56tj)
- leftover RST include/raw/literalinclude same-line hang
- leftover wrap-created org/md markers and extra-compact DL hang
- site 404 page instead of the landing page

- - -

## v0.11.5 - 2026-09-15
#### Bug Fixes
- leftover native-parser walkers vs Docutils pulldown org-element and TeX (#482)

- - -

## v0.11.4 - 2026-09-13
#### Bug Fixes
- (**latex**) tokenize leftover moreverb listingcont as one walker (#477)
- (**latex**) tokenize leftover fancyvrb DefineShortVerb as one walker (#474)
- (**latex**) tokenize leftover moreverb verbatimwrite as one walker (#472)
- (**latex**) tokenize leftover fvextra buffer cmds as one walker (#469)
- (**latex**) tokenize leftover moreverb verbatimtabinput as one walker (#466)
- (**latex**) tokenize leftover CatchFileDef CatchFileEdef as one walker (#464)

- - -

## v0.11.3 - 2026-09-13
#### Bug Fixes
- (**org**) do not slice #+CAPTION prefix inside a UTF-8 char (#460)
- (**latex**) tokenize leftover UseVerb Verb EscVerb as one walker (#458)
- (**latex**) tokenize leftover verb-span cmds as one walker (#456)
- (**latex**) tokenize scontents leftover cmds as one walker (#455)
- (**latex**) tokenize pythonhighlight leftover pyth as one walker (#454)
- (**latex**) tokenize pythontex leftover pythontexcustomc as one walker (#453)
- (**latex**) tokenize sagetex leftover inline cmds as one walker (#448)
- (**latex**) tokenize pythontex usefamily leftover inlines as one walker (#447)
- (**latex**) tokenize pythonhighlight leftover file-input as one walker (#444)
- (**latex**) tokenize pythontex leftover inline cmds as one walker (#442)
- (**latex**) tokenize leftover filename-input cmds as one walker (#440)
- (**latex**) tokenize scontents inputsc like lstinputlisting (#437) (#438)
- (**rst**) hang and split same-line meta field body (#434) (#435)
- (**latex**) tokenize pythontex inputpylab inputsympy like inputpy (#436)
- (**rst**) hang and split same-line line-block body (#432)
- (**latex**) tokenize sagetex sageinput like lstinputlisting (#428) (#431)
- (**rst**) hang and split same-line parsed-literal body (#426) (#429)
- (**latex**) tokenize moreverb listinginput like lstinputlisting (#427)
- (**rst**) hang and split same-line header footer body (#422) (#425)
- (**latex**) tokenize pythontex inputpy like lstinputlisting (#419) (#423)
- (**rst**) hang and split same-line substitution replace body (#417) (#421)
- (**org**) leftover object-lex steals src_ after word-underscore (#420)
- (**latex**) tokenize piton PitonInputFile like lstinputlisting (#418)
- (**latex**) tokenize tcolorbox tcbinputlisting like lstinputlisting (#401)
- (**md**) treat footnote definition body as leftover prose (#415)
- (**rst**) do not swallow flush prose after line-block (#409) (#414)
- (**latex**) tokenize fancyvrb VerbatimInput like lstinputlisting (#403)
- (**latex**) tokenize verbatim verbatiminput like lstinputlisting (#402)
- (**latex**) tokenize minted inputminted like mintinline (#397)
- (**org**) treat verse-block body as leftover structure (#395) (#396)
- (**latex**) tokenize listings lstinputlisting like lstinline (#393)
- (**rst**) hang and reflow parsed-literal bodies (#392)
- (**latex**) treat luacode leftover luaexec as code (#390)
- (**rst**) hang leftover container directive bodies (#389)
- (**latex**) treat pythontex option-family envs as code (#388)
- (**latex**) treat sverb leftover write and demo envs as code (#387)
- (**rst**) hang and split same-line note body after :: (#349) (#384)
- (**sentence**) do not split markup closers inside an open quote (#374) (#383)
- (**latex**) treat codehigh leftover envs as code (#382)
- (**latex**) treat luamplib mplibcode as code (#381)
- (**rst**) treat unmatched simple-table top as structure (#347) (#380)
- (**md**) keep mid-paragraph link-reference definitions in prose (#357) (#379)
- (**org**) treat unmatched begin blocks as paragraphs (#355) (#378)
- (**latex**) treat pyluatex pythonq and pythonrepl as code (#377)
- (**rst**) do not swallow flush prose after compact note (#344) (#376)
- (**md**) end closed type-7 HTML blocks at the matching close (#373)
- (**latex**) treat showexpl LTXexample as code (#375)
- (**org**) keep export-snippet trailing prose and Emacs backends (#354) (#372)
- (**rst**) treat lone .. as empty comment not section underline (#343) (#371)
- (**latex**) treat texments/pygmentex pygmented as code (#342) (#370)
- (**md**) do not join unquoted prose onto quoted HTML blocks (#369)
- (**rst**) treat interior-colon field names as field markers (#368)
- (**md**) treat quoted empty list markers as Structure (#339) (#367)
- (**org**) keep brace subscript wrap atomic across interior punct (#366)
- (**org**) keep latex-fragments atomic across interior punctuation (#365)
- (**org**) keep angular links atomic across interior punctuation (#335) (#364)
- (**md**) treat padded empty CommonMark list markers as Structure (#337) (#363)
- (**latex**) treat leftover tcolorbox write and listing envs as code (#362)
- (**md**) end closed type-6 HTML blocks at the matching close (#332) (#360)
- (**latex**) treat leftover pythontex default-family envs as code (#361)
- (**rst**) treat empty doctest opener as Structure (#331) (#359)
- (**rst**) treat empty field-list markers at EOL as Structure (#330) (#358)
- (**md**) treat empty CommonMark list markers as Structure (#326) (#329)
- (**md**) treat empty ATX headings as Structure (#327) (#328)
- (**rst**) treat empty and unicode Docutils bullets as Structure (#324) (#325)
- (**org**) treat empty list bullets at EOL as Structure (#320) (#323)
- (**org**) treat Emacs word-char drawer names as structure (#318) (#322)
- (**org**) treat mixed-case planning and clock as Structure (#321)
- (**latex**) treat verbments pyglist as code (#316)
- (**org**) treat table-rule lines as structure (#310) (#317)
- (**org**) treat column-0 diary-sexp as Structure (#315)
- (**latex**) treat pythonhighlight python as code (#314)
- (**latex**) treat piton.sty Piton env and piton pipe as code (#312)
- (**latex**) treat moreverb verbatimwrite as code (#313)
- (**latex**) treat scontents and verbatimsc as code (#311)

## v0.11.2 - 2026-09-11
#### Bug Fixes
- (**latex**) treat sagetex sageverbatim family as code (#301)
- (**latex**) treat filecontentsdef leftover sibling envs as code (#300)
- (**latex**) treat fvextra VerbatimBuffer as code (#296)
- (**latex**) treat fvextra VerbEnv as code (#293) (#297)
- (**latex**) treat filecontentsdef env as code (#295)
- (**latex**) treat tcolorbox verbatim write envs as code (#290)
- (**latex**) treat pythontex pylab envs as verbatim (#278) (#289)
- (**latex**) treat moreverb listing envs as code (#288)
- (**latex**) treat pythontex sympy envs as verbatim (#277) (#287)
- (**latex**) treat pythontex starred py envs as verbatim (#276) (#286)
- (**latex**) treat minted-star env as code (#284)
- (**latex**) tokenize fancyvrb SaveVerb like Verb (#275) (#283)
- (**latex**) treat pythontex pygments env as verbatim (#282)
- (**latex**) treat pythontex pyblock pyverbatim pyconsole as code (#257)
- (**latex**) treat moreverb verbatimtab as code (#256)
- (**latex**) treat fvextra VerbatimWrite as code (#255)
- (**latex**) treat tcolorbox tcblisting-star as code (#254)
- (**latex**) tokenize fancyvrb Verb and Verb* like verb (#253)
- (**latex**) tokenize minted mintinline and mint like lstinline (#252)
- (**latex**) treat fancyvrb Verbatim-star envs as code (#251)
- (**latex**) treat spverbatim and spverb as verbatim (#242)
- (**latex**) treat listings lstlisting* as code (#238)
- (**latex**) treat alltt as code so listing bodies do not reflow as prose (#236)
- (**latex**) treat fancyvrb SaveVerbatim and VerbatimOut as code (#224)
- (**latex**) treat fancyvrb BVerbatim and LVerbatim as code (#223)
- (**latex**) treat IEEEeqnarray xltabular and math-star as structure (#187)
- (**latex**) treat NiceTabular listabla and spreadtab as structure (#188)
- (**latex**) reflow figure and table caption long arguments (#156)
- (**latex**) treat tikzcd axis and pgfpicture as structure (#152)
- (**latex**) treat optional section short title as Structure (#150)
- (**latex**) treat Verbatim boxedverbatim and tcblisting as code (#147)
- (**latex**) treat mid-line display math opener as Structure (#124)
- (**latex**) keep comment env and iffalse as raw (#116)
- (**latex**) treat dollar-dollar display math as Structure (#115)
- (**latex**) treat tree-sitter and latexindent math/table envs as structure (#114)
- (**latex**) treat filecontents and trivia envs as code (#113)
- (**latex**) hang enumerate item continuation sentences (#78)
- (**markdown**) treat dest-on-next-line link references as Structure (#202)
- (**markdown**) treat link-reference and footnote definitions as Structure (#190)
- (**markdown**) treat 0-3 space ATX headings as Structure (#189)
- (**markdown**) treat CommonMark > with optional space as a quote (#155)
- (**markdown**) treat CommonMark thematic breaks as Structure (#149)
- (**markdown**) keep GFM tables without flanking pipes as structure (#140)
- (**markdown**) keep list items open across blank indent (#137)
- (**markdown**) treat $$ display math as Structure (#123)
- (**markdown**) treat CommonMark HTML blocks as Structure (#122)
- (**markdown**) treat CommonMark indented code as Code (#121)
- (**markdown**) treat quoted fences as Code (#119)
- (**md**) treat ordered start != 1 as setext title text (#271)
- (**md**) reject list setext underlines shallower than the open item hang (#270)
- (**md**) count every quote marker so matching >  > setext promotes (#269)
- (**md**) do not treat 4-space > - as a quoted list opener (#268)
- (**md**) count nested quote markers after 0-3 spaces (#267)
- (**md**) reject list setext underlines shallower than the item hang (#265)
- (**md**) promote only the open paragraph for setext titles (#228)
- (**md**) keep definition list terms and : markers as structure (#225)
- (**md**) keep GFM alert type markers as structure (#222)
- (**md**) close YAML front matter on ... and keep blank --- as a break (#217)
- (**md**) cap ordered list markers at 9 digits (#191)
- (**md**) keep same-line 0. A. opener with its sentence (#184)
- (**md**) keep sentence break after punct inside link tails (#201)
- (**org**) keep two-sentence verse lines as one physical line (#285)
- (**org**) keep timestamps atomic across interior punctuation (#264)
- (**org**) keep inline src_ and call_ atomic (#240)
- (**org**) treat \\ at EOL as an org-element line break (#239)
- (**org**) keep inline footnote references atomic (#237)
- (**org**) keep macros atomic across interior punctuation (#229)
- (**org**) keep radio and angle targets atomic (#226)
- (**org**) hang and reflow #+CAPTION values (#221)
- (**org**) treat footnote definitions as hung prose (#199)
- (**org**) reflow special-block interiors as prose (#197)
- (**org**) stop file: token swallowing sentence punct (#185)
- (**org**) treat #+BEGIN: dynamic blocks as Structure (#178) (#195)
- (**org**) require space or EOL after hash comments (#194)
- (**org**) treat [cite...] as an atomic inline token (#153)
- (**org**) treat indented star lists as list items (#148)
- (**org**) treat planning and clock lines as Structure (#145)
- (**org**) classify same-line display math and latex env (#141)
- (**org**) treat quote/verse/center as structure plus inner prose (#139)
- (**org**) classify drawers, fixed-width, and rules (#128)
- (**org**) treat $$ display math as Structure (#120)
- (**org**) close greater blocks by matching NAME (#117)
- (**reflow**) hang RST enumerated item continuations (#74)
- (**rst**) keep substitution references atomic (#241)
- (**rst**) hang and reflow admonition and figure bodies (#219)
- (**rst**) keep substitution references out of leftover table rows (#218)
- (**rst**) keep consecutive Jinja statements on their own lines (#216)
- (**rst**) treat footnotes and citations as hung prose (#193)
- (**rst**) keep two-space list hang inside open inline literals (#164)
- (**rst**) keep line blocks out of the grid-table arm (#192)
- (**rst**) keep two-space list hang inside open quotes (#160)
- (**rst**) blank closes comments so later indent is a hung quote (#198)
- (**rst**) treat suffix role closer as sentence end (#183)
- (**rst**) keep compact list-like prose as one paragraph (#163)
- (**rst**) keep two-space bullet marker hang width (#162)
- (**rst**) keep definition hang after nested directives (#165)
- (**rst**) keep two-space list hang inside open parentheses (#161)
- (**rst**) keep nested list continuation hang at inner width (#154)
- (**rst**) keep two-space list hang after abbreviations (#158)
- (**rst**) keep over-indented list continuation as a definition (#159)
- (**rst**) hang list sentences after a :role:` continuation (#157)
- (**rst**) treat full Docutils adornment charset as section underline (#151)
- (**rst**) scan simple tables to the matching-width closer (#146)
- (**rst**) treat anonymous hyperlink targets as structure (#144)
- (**rst**) treat quoted literal blocks as structure (#142)
- (**rst**) treat doctest blocks as structure (#138)
- (**rst**) hang alpha, roman, and paren enumerators (#136)
- (**rst**) treat option lists as structure plus hung prose (#127)
- (**rst**) treat role closer as sentence end (#76)
- (**rst**) keep block quote indent (#75)
- (**rst**) keep section adornments on their own line (#73)
- (**rst**) keep two-space code-block bodies indented (#72)
- (**sentence**) peel shortest closer before quote-capital (#272)
- (**sentence**) keep markdown reference links atomic (#227)
- (**sentence**) split same-line lowercase proper noun after period (#186)
- (**sentence**) do not split bang inside markdown code (#118)
- (**sentence**) keep break before lowercase proper noun (#77)
#### Continuous Integration
- (**docs**) do not serialize PR builds on the pages lock (#200)

## v0.11.1 - 2026-09-09
#### Features
- (**cli**) default to pandoc when a writer is available (#68)
- (**pandoc**) keep RST comments and snapper pragmas on write (#67)
- (**pandoc**) write reflowed AST through pandoc writer (#56)
#### Bug Fixes
- (**ci**) install cargo-dist on Windows and macOS ARM (#42)
- (**markdown**) keep indented inner fences as code body (#55)
- (**pandoc**) write in-process when FFI exports a writer (#63)
- (**pandoc**) refuse comments and snapper pragmas instead of dropping them (#62)
- (**rst**) join compact list hangs into one prose region (#66)
- (**rst**) keep two-space directive bodies as structure (#54)
- (**rst**) keep comment bodies as structure (#52)
- (**rst**) keep list continuation paragraph hang (#51)
- (**rst**) keep definition lists as structure (#50)
- (**rst**) keep simple tables as structure (#49)
- (**sentence**) markup closer-split needs a real next sentence (#53)
#### Documentation
- (**i18n**) regenerate gettext catalogs for v0.11 docs (#69)
#### Tests
- (**pandoc**) keep wasm and editors on native parsers (#64)

## v0.11.0 - 2026-09-08
#### Bug Fixes
- (**mcp**) `#[tool_handler]` implements `list_tools` / `call_tool`; `initialize` advertises tools and names the server `snapper` instead of the empty `rmcp` default
- (**vscode**) `vscode-languageclient` is a runtime dependency only, so `vsce package` ships the module the extension `require`s
- (**vscode**) `out/extension.js` is an esbuild bundle (`vscode` stays external); the VSIX no longer needs `node_modules` at runtime
- (**ci**) release and nvim workflows install cargo-dist from a sha256-pinned archive and Rust via `dtolnay/rust-toolchain`; they no longer pipe rustup.sh or cargo-dist-installer.sh into `sh`
- (**sentence**) a period immediately before Markdown/Org closers (`**`, `*`, backticks, `](url)`) is a sentence end, so `**Bold sentence.** Next` splits and a hand break survives the next run
- (**latex**) `% snapper:no-preamble` and chapter files with no `\\begin{document}` / `\\documentclass` are body; class and package files stay preamble
- (**rst**) adjacent `*`, `-`, `+`, `1.`, and `#.` list items stay separate regions, so compact lists are not glued onto one line

- - -

## v0.10.0 - 2026-08-10
#### Features
- (**latex**) `[latex].verbatim_envs` / `structure_envs` / `verbatim_commands` in `.snapperrc.toml` add names to the built-in lists (minted/lstlisting/verbatim, `NON_PROSE_ENVS`, `\\verb`/`\\lstinline`); missing keys keep today's defaults. Extra command names are tokenized like `\\verb` before split. No regex `other:` key
- (**reflow**) `--clause-breaks` / `clause_breaks` with `max_width = 0` inserts a newline after every independent-clause mark (`,`, `;`, `:`, em dash, `--`) that is already followed by whitespace; a one-clause sentence stays one line; `max_width > 0` keeps wrap-prefer-clause. Tokens such as `1,000`, URLs, `--flags`, and unspaced dashes never split. `--check` uses the same mode
- (**cli** / **check**) `--check --output-format json|sarif` emits 1-indexed `fused` / `wrap` / `long` diagnostics with excerpts; `long` is advisory unless `--strict-long`; stdin `--check` honors the same JSON/SARIF and exit codes; SARIF URIs are repo-relative (or `file:` plus `invocations[0].workingDirectory`)
- (**mcp**) `mcp` is a default feature, so published `snapper` / `snapper-fmt` binaries include the stdio server; agents should call it (or the CLI) instead of applying sembr/skills by hand
- (**mcp**) `format_text` accepts `clause_breaks`, `range` (`start`/`end`, 1-indexed inclusive), and `max_width` (default 0)
- (**mcp**) `check_formatting` accepts `clause_breaks` (default false) and returns `would_reformat` identical to CLI `--check`, plus the same line diagnostics
- (**safety**) native parsers record source byte ranges and splice reflowed prose into the original document; Structure/Code/Blank are input slices
- (**safety**) `format_text` runs to a byte fixpoint (cap 4, including A/B cycles) or returns the original; a format-local oracle (region-kind + slice tree; Markdown HTML plus a code-byte check) mismatch also returns the original
- (**safety**) `format_bytes` refuses invalid UTF-8 with `InvalidUtf8Error`; `--use-pandoc` refuses (`PandocCannotSplice`) because the AST has no source offsets
- (**safety**) property tests and a `cargo fuzz` target (fixture corpus) drive `format_text` per format with the backstops off
- (**code-block**) comment reflow copies non-comment lines as original slices; only comment spans are rewritten
#### Bug Fixes
- (**latex**) render oracle and `--check` payloads honor `[latex]` extras, so a configured `\\Verb!%!` is not a comment and production backstops no longer revert the file
- (**latex**) tokenize `\\verb` / `\\lstinline` (optional `[...]`) before split so inner `%` is not a comment and inner `.!?` do not split; unmatched `\\verb` runs to EOL; unlisted `\\begin` / `\\end` are region bounds (optional `[...]` stays on the begin token); mid-line `\\begin{equation}` leaves leading words as prose; nested same-name envs (including verbatim/lstlisting) close on matching depth, so `\\end{python}` inside lstlisting does not steal the closer; listing body scans raw `\\begin`/`\\end` (no `%` stop, no `\\verb` skip) so `print(1) % \\end{lstlisting}` and `print(\"%\")` still close
- (**check**) fused and long run on the parser prose payload, so `1. Hello world.` and `See Fig. 1. % TODO cite` are not false fused
- (**reflow**) splice keeps the trailing space before a mid-line TeX `%` comment so that line stays one source line
- (**reflow**) `--max-width` keeps links, images, inline code, autolinks, `$math$`, and Org `[[...]]` on one line (overlong token may sit alone; no hyphen splits); wrap-created lines that the format grammar would read as a new block (fences, thematic breaks, `[ref]:`, HTML, `>foo`, LaTeX `%`/`\begin`/`\section`, RST `..`, Org `|`, lists) are backslash-escaped in Markdown or skip-cut (loop) elsewhere; `<https://...>` / `<user@host>` are autolinks, not HTML openers, so wrap does not inject `\\<`; skip-cut wins when a `\\` would corrupt an inline token; wrap measures hanging indent and tests interrupt after it; no NBSP; first line of a list item stays a list; second pass does not accumulate backslashes; the render oracle treats wrap-created Markdown escapes (`\-`, `1\\.`) as the source words so splice does not return the original
- (**reflow**) list continuation sentences hang at the marker width so Org rejoins the item on reparse; Markdown quotes repeat the `>` prefix (`> One.` / `> Two.`, nested `> >`)
- (**latex**) a trailing `%` eats the newline (TeX nospace join), so `foo%\\nbar` is no longer emitted as `foo% bar` (which comments out `bar`); mid-line `%` comments leave prose
- (**sentence**) `w.r.t.` is a multi-word abbreviation; `\\(...\\)` and `$$...$$` stay atomic like `$...$`
- (**cli**) unknown source extensions (`.rs`, `.py`, no extension) are refused unless `--format` is explicit; `.txt` remains plaintext
- (**org** / **sentence**) verbatim and inline-code spans pair to the first closer that satisfies Org's border and post rules, so an `=` or `~` inside the span no longer orphans the real closer onto the next line
- (**sentence**) CommonMark `*`/`**` and GFM `~~` pair by flanking rules, so `**the end. Still bold**` stays one sentence while `**complex**. Equity` may split after the closer
- (**markdown**) `>` is kept on each reflowed content line (including `max_width` wraps; prefix counts toward width); two-space and backslash hard breaks are not joined with a space; a quote hard break does not leave a stray `>` on the next non-quote line; multiline `<!-- ... -->` is structure (`<!-- snapper:off -->` still works)
#### Documentation
- README distinguishes snapper from admk/sembr and sembr/skills; crate keywords include `sembr` and `markdown`
- (**markdown** / **sentence**) inline code delimited by two or more backticks can contain a shorter backtick run
- (**code-block**) a block-comment closer inside a string no longer ends the comment; quote-sequence closers (`"""`) still match naively so Python docstrings reflow
- (**sentence**) abbreviation merge does not invent a space before LaTeX `~` (so `Eq.~\ref{}` stays attached once org `~code~` pairing no longer swallows that tilde)
- (**sentence**) restore wrapped placeholders from the outside in, so a markdown-link regex match that contains a paired-span token cannot leak `\x00PHn\x00` into output
#### Notes
- Native `format_text` refuses `--use-pandoc` (`PandocCannotSplice`); splice needs source offsets the AST does not carry
- `--clause-breaks` with the default `max_width = 0` is SemBr rule 5 (break at existing whitespace after clause punct); `max_width > 0` still wrap-prefers
- Published binaries include the MCP server (`mcp` is a default feature)

- - -

## v0.9.1 - 2026-08-04
#### Bug Fixes
- (**reflow**) clause breaks only engage when a sentence exceeds `max_width` and only at whitespace after the punctuation; v0.9.0 split at every clause mark, including inside tokens (`1,000`, `10:30`, URLs, `--flags`, unspaced em dashes), which inserted spaces into rendered output
- (**cli**) `--color auto` honors the `NO_COLOR` environment variable
- (**neural**) nnsplit model loads are serialized process-wide; concurrent first-use construction could read a partially downloaded model
#### Notes
- v0.9.1 supersedes v0.9.0 on every channel; do not use v0.9.0 with `--clause-breaks`
- `RELEASING.md` documents the release channels and recovery rules; `scripts/check_release_ready.sh` gates version parity, tag hygiene, and the conda sha256

- - -

## v0.9.0 - 2026-08-04
#### Features
- (**cli** / **diff**) global `--color auto|always|never` for top-level `--diff`, `sdiff`, and `git-diff`; shared ANSI styling for headers, hunks, additions, and removals (closes #6)
- (**reflow**) `--clause-breaks` / `clause_breaks` config: prefer soft breaks after independent-clause punctuation (comma, semicolon, colon, em dash) under `max_width` (closes #7)
#### Notes
- Subcommand `--no-color` remains as an alias for `--color never`
- `--color auto` honors the `NO_COLOR` environment variable
- Clause breaks only apply to sentences that exceed `max_width`, and only at whitespace after the punctuation; tokens such as `1,000`, `10:30`, URLs, and `--flags` never split

- - -

## v0.8.1 - 2026-07-20
#### Bug Fixes
- (**pre-commit**) ship a real `id: snapper` hook (`snapper --in-place`) with extension-based `files` matching; drop leftover SemBr `id`/`entry` and invalid identify type `org`
- (**lockfile**) CI asserts `Cargo.toml` package version equals the `snapper-fmt` entry in `Cargo.lock` and that `cargo metadata --locked` succeeds (catches the 0.7.9 tag skew)
#### Features
- (**cli**) install `snapper-fmt` as a second binary name (same program as `snapper`) so hosts that already own openSUSE's `snapper` can call the formatter without PATH surgery
#### Documentation
- Installation: name collision with openSUSE snapper; prefer `snapper-fmt` on those systems
- Pre-commit section: which extensions the hook matches and that Rust is required to build it

- - -

## v0.8.0 - 2026-07-20
#### Features
- (**pandoc**) optional `--use-pandoc` path: parse with pandoc (CLI JSON or in-process FFI), classify regions from AST node kinds, reflow only prose (`Para`/`Plain`); structure (headers, code fences, tables, lists, math islands) preserved
- (**pandoc**) `--pandoc-backend auto|ffi|cli` (default auto: prefer warm FFI when available, else CLI); explicit `ffi` fails closed if the library is missing
- (**pandoc**) content-addressed AST cache (`SNAPPER_PANDOC_CACHE` / `SNAPPER_PANDOC_CACHE_DIR`)
- (**pandoc-colink**) opt-in Cargo feature: absorb `libsnapper_pandoc.a` from `native/snapper-pandoc/build-static.sh` (`ghc -staticlib`) into one `snapper` binary — no `SNAPPER_PANDOC_LIB` discovery, no `libHS*` RUNPATH graph; **not** enabled by default (default/cargo-dist remain GHC-free)
#### Bug Fixes
- (**org** / **latex**) keep full headline and sectioning lines as Structure (do not reflow multi-sentence titles; no orphan title lines without stars / mid-brace splits)
- (**markdown**) keep setext headings (title + `=`/`-` underline) as Structure so multi-sentence titles do not reflow and underlines are not glued onto title text
- (**ci**) exclude `pandoc-colink` from WASM feature matrix (`--all-features` panic without static archive); colink still fail-closed in main CI
#### Documentation
- Native flib README: static archive vs shared dlopen; howto orgmode pandoc backend; UPX is optional packer only (not used in release)
- Formats reference: Org headlines, LaTeX sectioning, Markdown ATX and setext headings are full Structure lines
#### Tests / CI
- AST fixture tests (JSON on disk) run without pandoc binary; live CLI/FFI parity tests skip cleanly when neither is installed; CI asserts colink without `.a` fails with archive message; default `cargo test` stays green without GHC
- Unit and format_text coverage for multi-sentence Org headlines, LaTeX `\section{...}` titles, and Markdown setext
#### Notes
- Plain release binaries stay ~16 MiB class; static-colink builds are larger (~64 MiB class on linux) and optional for multi-format in-process use

- - -

## v0.7.9 - 2026-07-07
#### Bug Fixes
- (**markdown**) keep ATX headings as a single Structure line (do not reflow titles after `### 1.` or mid-heading periods; fixes orphan `### N.` lines, snapper-25kc)
#### Tests
- Unit and integration coverage for numbered ATX headings with inline code

- - -

## v0.7.8 - 2026-06-27
#### Features
- (**wasm** / **word**) local `wasm-pack` build of `packages/snapper-wasm` and Word add-in `dist/` for sideload; VS Code extension published **0.7.8** to Marketplace
- (**parser**) `Region::Code` for Org/Markdown/LaTeX/RST source blocks; `[code.<lang>]` comment reflow and optional `--format-code`
- (**sentence**) delimiter-span post-pipeline (quotes, parens, brackets); shared by rules and `--neural`
- (**sentence**) neural path protects inline tokens (links, emphasis, …) before the model, then restores and refines
- (**cli**) multi-file splitter reuse (one build per format/lang/neural/extras key); parallel multi-file always
- (**reflow**) parallel region reflow for large documents (`cli` feature, ≥32 regions)
#### Bug Fixes
- (**org** / **sentence**) trailing `>` on headings; org emphasis not pseudo-headlines; space-safe segment glue after neural cuts
#### Documentation
- Span policy in formats reference; README/pre-commit pin **v0.7.8**; MCP/site/VS Code code-block accuracy
#### Tests / CI
- `sentence_delim_props` matrix + proptest; multi-format and code-comment span tests; CI dogfood `snapper --check` on docs/examples

- - -

## v0.7.7 - 2026-04-11
#### Bug Fixes
- (**config**) honor project config across cli and watch - (5f5179d) - *HaoZeke*

- - -

## v0.7.6 - 2026-04-09
#### Bug Fixes
- (**markdown**) join list-item continuation lines before sentence splitting - (8e45528) - *HaoZeke*
