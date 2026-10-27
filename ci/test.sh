#!/bin/sh
# The `test-linux` and `test-macos` jobs (test-windows runs the same command from
# .kw/ci.toml).
set -eu
. ci/common.sh
use_target_dir test

# The tests set this for every kenari they start; set here too, so no test in the process
# itself can open the account's real keychain either (on the hub's Mac it is the owner's).
KENARI_NO_KEYCHAIN=1
export KENARI_NO_KEYCHAIN
cargo test --workspace --no-fail-fast
