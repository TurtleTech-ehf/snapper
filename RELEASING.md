# Releasing snapper

A release fans out across the channels listed below. Some fire automatically
from the tag, while others are manual. Every release must either complete
**all** channels or **none**; the recovery rules below exist so a
half-published version never lingers.

## Channel inventory

| Channel | Trigger | Workflow / step |
|---|---|---|
| GitHub Release (binaries, shell/powershell installers) | tag `v*` push | `Release` (cargo-dist) |
| Homebrew tap `TurtleTech-ehf/homebrew-tap` | tag `v*` push | `Release` publish-homebrew-formula job |
| PyPI `snapper-fmt` (sdist + wheels) | tag `v*` push | `Python wheels` publish job (trusted publishing) |
| crates.io `snapper-fmt` | tag `v*` push | `crates.io` publish job (trusted publishing) |
| Docs site (Cloudflare Pages) | push to `main` or tag | `Build and Deploy` |
| Web app `app.snapper.turtletech.us` (Cloudflare Pages) | push to `main` | `Pages` |
| npm reader `@turtletech/sembr` | tag `sembr-v*` push, with a version of its own | `Publish the Snapper reader` |
| conda recipe mirror (`conda/recipe.yaml`) | manual, **after** the tag exists | see "After the tag" |
| VS Code extension (`TurtleTech.snapper`) | manual marketplace publish | `editors/vscode` |
| Obsidian plugin / Word add-in | not published (development preview) | built by `WASM` workflow only |
| npm wrapper (`npm/`) | not published (`"private": true`) | none |

crates.io carries the CLI because `cargo install snapper-fmt` is the install
path the README, the quickstart, the npm wrapper README and the VS Code
extension all hand to users. A release that skips it leaves that path serving
an older CLI than the docs describe.

### Trusted publishing on crates.io

No registry credential is stored in this repository. The publish job
authenticates with a GitHub OpenID Connect (OIDC) token, which crates.io
accepts only for the exact triple it has on file:

| Field | Value |
|---|---|
| repository | `TurtleTech-ehf/snapper` |
| workflow filename | `crates.yml` |
| environment | `crates-io` |

Renaming the workflow file, moving the job to another workflow, or dropping
the `environment:` key breaks publishing until the configuration on
<https://crates.io/crates/snapper-fmt/settings> is updated to match. The job
also needs `permissions: id-token: write`; without it the token exchange
fails with no usable diagnostic.

To exercise the exchange without consuming a version number:

```sh
gh workflow run crates.yml --ref main -f dry_run=true
```

## Before the tag

1. Branch `release/vX.Y.Z` off `main`. Write the version everywhere it is
   pinned; `scripts/check_release_ready.sh` enumerates every file and fails on
   any mismatch:

   ```sh
   scripts/set-version.sh X.Y.Z
   scripts/check_release_ready.sh
   ```

   Leave `conda/recipe.yaml`'s `sha256` untouched; compute it after the tag
   exists (see below). Never write a sha by hand.
2. Add the `## vX.Y.Z` CHANGELOG section.
3. Run the full CI matrix locally-equivalent suite:

   ```sh
   cargo test --features "cli,neural,lsp,watch,pandoc,mcp,wasm"
   cargo test --no-default-features --lib
   ```

4. After the local test suite passes, open the release PR. `main` is
   branch-protected with `enforce_admins`: `gh pr merge` waits until the
   required checks are green (not pending).
   Required on every PR: `check (ubuntu-latest)`, `check (macos-latest)`,
   `Public availability contract`, `Link check`.
   Those include the dogfood `--check` on docs and examples.
   `build-deploy` runs the docs site on `main` and tags as an advisory
   workflow, since a single `pages` lock serializes builds across open PR
   heads.
   Path-filtered jobs (WASM, wheels, crates) run only when their watched paths
   change; wait for them whenever they trigger.
   Use `gh pr merge --auto` to queue the merge until every required check
   finishes.

   Without a pull request, the release commit itself must carry the required
   checks before `main` accepts it. A push to a `release/` branch triggers the
   required runs, while manual workflow dispatch skips that check context.
   Start the remaining workflows by hand, and push the exact same commit to
   `main` once all of them are green:

   ```sh
   git push origin release/vX.Y.Z
   for w in ci_docs wasm web; do
     gh workflow run "$w.yml" --ref release/vX.Y.Z
   done
   git push origin release/vX.Y.Z:main
   ```

## The tag

Wait until all `main` workflows pass, then tag the tip of `main`:

```sh
git switch main && git pull
scripts/check_release_ready.sh   # must pass on the exact commit being tagged
git tag -a vX.Y.Z -m "vX.Y.Z"
git push origin vX.Y.Z
```

Never tag a release branch head, and wait for `main` CI to finish before
pushing the tag: three workflows consume the tag immediately and treat it as
immutable.

## After the tag

Watch **all four** tag-triggered workflows to completion; a release is still
open while any of them is running or red:

```sh
gh run list --branch vX.Y.Z
```

Then verify each channel:

```sh
gh release view vX.Y.Z                                  # assets + installers
curl -s https://pypi.org/pypi/snapper-fmt/json | jq -r .info.version
curl -s https://crates.io/api/v1/crates/snapper-fmt | jq -r .crate.max_version
gh api repos/TurtleTech-ehf/homebrew-tap/commits --jq '.[0].commit.message'
```

Refresh the conda recipe from the real tarball and verify:

```sh
curl -fsSL -o /tmp/snapper.tar.gz \
  https://github.com/TurtleTech-ehf/snapper/archive/refs/tags/vX.Y.Z.tar.gz
sha256sum /tmp/snapper.tar.gz     # paste into conda/recipe.yaml
scripts/check_release_ready.sh --post-tag
```

Commit that as `chore(conda): refresh source sha256 for vX.Y.Z archive` on
`main`, then update the conda-forge feedstock with the same sha. Finally
publish the VS Code extension from `editors/vscode` at the same version.

## When something fails mid-release

The decision rule is: **has any channel published?**

- **No channel published yet** (workflows failed or were cancelled before
  their publish steps): cancel the remaining tag runs, delete the tag
  (`git push origin :refs/tags/vX.Y.Z`), fix on a branch, merge, and re-tag
  the same version. A tag no consumer has seen may be recreated; a consumed
  one may not.
- **Any channel published** (a GitHub Release exists, PyPI has the version,
  or the tap formula moved): the version number is burned. Keep the tag intact.
  Fix forward, bump to `vX.Y.(Z+1)`, and run the full release again so every
  channel converges on the new version. PyPI in particular can never re-accept
  a version, which is how a partial release becomes permanent skew.

Never re-run a publish job against a moved tag, and never leave a release
with some channels on the new version and others on the old one overnight;
either finish it or roll forward.
