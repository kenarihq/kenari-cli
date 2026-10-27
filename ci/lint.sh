#!/bin/sh
# The `lint` job: formatting, clippy, and the cargo-dist plan with the check that
# .github/workflows/release.yml is what `dist generate` would write. Nothing is built for
# release or published here.
set -eu
. ci/common.sh
use_target_dir lint

cargo fmt --all --check
# TODO(M1): drop `-A clippy::todo` once the skeleton's todo!() markers are gone. The
# workspace lint stays at `warn` so it is visible locally.
cargo clippy --workspace --all-targets -- -D warnings -A clippy::todo

# cargo-dist, pinned. Keep it equal to cargo-dist-version in dist-workspace.toml.
DIST_VERSION=0.33.0
declared=$(sed -n 's/^cargo-dist-version = "\(.*\)"$/\1/p' dist-workspace.toml)
if [ "$declared" != "$DIST_VERSION" ]; then
    echo "ci/lint.sh pins cargo-dist $DIST_VERSION, dist-workspace.toml says '$declared': change both together" >&2
    exit 1
fi
tools="$(cache_root)/cargo-dist-$DIST_VERSION"
if [ -x "$tools/dist" ] && "$tools/dist" --version 2>/dev/null | grep -q " $DIST_VERSION\$"; then
    echo "ci: cargo-dist $DIST_VERSION already in $tools"
else
    triple="$(uname -m)-unknown-linux-gnu"
    url="https://github.com/axodotdev/cargo-dist/releases/download/v$DIST_VERSION/cargo-dist-$triple.tar.xz"
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    curl -fsSL --retry 5 --retry-all-errors -o "$tmp/dist.tar.xz" "$url"
    curl -fsSL --retry 5 --retry-all-errors -o "$tmp/dist.sha256" "$url.sha256"
    expected=$(cut -d ' ' -f 1 "$tmp/dist.sha256")
    actual=$(sha256sum "$tmp/dist.tar.xz" | cut -d ' ' -f 1)
    if [ "$expected" != "$actual" ]; then
        echo "cargo-dist $DIST_VERSION: checksum mismatch (expected $expected, got $actual)" >&2
        exit 1
    fi
    tar -xJf "$tmp/dist.tar.xz" -C "$tmp"
    mkdir -p "$tools"
    cp "$(find "$tmp" -type f -name dist | head -n 1)" "$tools/dist"
    chmod 755 "$tools/dist"
    echo "ci: installed cargo-dist $DIST_VERSION into $tools"
fi
PATH="$tools:$PATH"
dist --version
dist plan
dist generate --check
