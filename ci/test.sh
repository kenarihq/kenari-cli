#!/bin/sh
# The `test` job on Linux, macOS and Windows (.github/workflows/ci.yml).
set -eu
. ci/common.sh
use_target_dir test

# The tests set this for every kenari they start; set here too, so no test in the process
# itself can open a real user keychain (for example on the macOS runner).
KENARI_NO_KEYCHAIN=1
export KENARI_NO_KEYCHAIN
cargo test --workspace --no-fail-fast
