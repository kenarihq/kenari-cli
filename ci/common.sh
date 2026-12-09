# Sourced by the other ci/ scripts. POSIX sh.

# A directory that outlives the job: the runner's cache directory on a Linux CI runner (the
# runner cleans the checkout between jobs), else the user's cache.
cache_root() {
    if [ -d /work/cache ]; then
        printf '%s\n' /work/cache/kenari-cli
    else
        printf '%s\n' "${XDG_CACHE_HOME:-$HOME/.cache}/kenari-ci"
    fi
}

# Build into `<cache root>/target-<name>` unless CARGO_TARGET_DIR is already set (the
# workflows in .github/workflows set one in the checkout, where rust-cache keeps it).
use_target_dir() {
    if [ -z "${CARGO_TARGET_DIR:-}" ]; then
        CARGO_TARGET_DIR="$(cache_root)/target-$1"
        export CARGO_TARGET_DIR
    fi
    echo "ci: CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
}
