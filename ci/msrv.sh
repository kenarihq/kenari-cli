#!/bin/sh
# The `msrv` job: build and test on the advertised minimum supported Rust version. The
# toolchain is not written here: it is read from `rust-version` in Cargo.toml, so lowering
# the declaration without lowering what the dependencies need fails this job (a toolchain
# older than a dependency's own rust-version is refused by cargo), and raising it moves the
# job with it. --locked builds the dependency versions in Cargo.lock, the ones a release ships.
set -eu
. ci/common.sh
use_target_dir msrv

versions=$(cargo metadata --no-deps --format-version 1 | python3 -I -c '
import json, sys
found = {p["rust_version"] for p in json.load(sys.stdin)["packages"] if p.get("rust_version")}
print("\n".join(sorted(found)))
')
if [ "$(printf '%s\n' "$versions" | grep -c .)" -ne 1 ]; then
    echo "expected one rust-version across the workspace, found: ${versions:-none}" >&2
    exit 1
fi
if ! printf '%s' "$versions" | grep -Eq '^[0-9]+\.[0-9]+(\.[0-9]+)?$'; then
    echo "rust-version '$versions' is not a plain version number" >&2
    exit 1
fi
msrv=$versions
rustup toolchain install "$msrv" --profile minimal
# rust-toolchain.toml pins `stable` and would win over the default toolchain, so the job
# would silently build on stable. RUSTUP_TOOLCHAIN overrides it.
RUSTUP_TOOLCHAIN=$msrv
export RUSTUP_TOOLCHAIN
actual=$(rustc --version)
echo "$actual"
case "$actual" in
    "rustc $msrv."* | "rustc $msrv "*) ;;
    *) echo "building with '$actual', not the declared $msrv" >&2; exit 1 ;;
esac

# Never open the account's real keychain (crates/kenari-core/src/credentials.rs).
KENARI_NO_KEYCHAIN=1
export KENARI_NO_KEYCHAIN
cargo build --workspace --all-targets --locked
cargo test --workspace --locked
