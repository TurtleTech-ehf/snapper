#!/usr/bin/env bash

set -o xtrace -o nounset -o pipefail -o errexit

export CARGO_PROFILE_RELEASE_STRIP=symbols
export CARGO_PROFILE_RELEASE_LTO=fat

cargo-bundle-licenses \
    --format yaml \
    --output THIRDPARTY.yml

# snapper-fmt is the alias for hosts that already own openSUSE's
# /usr/bin/snapper.
cargo install --locked --no-track \
    --bin snapper --bin snapper-fmt \
    --root "${PREFIX}" --path .
