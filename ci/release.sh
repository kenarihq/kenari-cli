#!/bin/sh
# Builds and verifies the kenari release artifact set on the kenari worker hub using
# cargo-dist, cargo-zigbuild (Linux musl, or macOS when SDKROOT is set) and cargo-xwin
# (Windows MSVC).
#
# Usage:
#   sh ci/release.sh [options] [tag]
#
# Options:
#   --macos-only           Build only the macOS targets (intended for `kw run --os macos`).
#   --macos-dir <dir>      Use prebuilt macOS local artifacts from <dir> (produced by
#                          --macos-only) before running `dist build --artifacts=global`.
#   --allow-missing-macos  Explicitly allow Linux-only build without macOS targets when
#                          no macOS runner or SDKROOT is available (warns loudly; never
#                          the default).
#
# Examples:
#   # Full 6-target release (two hub jobs when macOS runner is online):
#   kw run --os macos --with rust --artifact 'dist/**' --out kw-artifacts/macos -- sh ci/release.sh --macos-only v1.0.0-beta.1
#   kw run --os linux --artifact 'dist/**' --out kw-artifacts/release -- sh ci/release.sh --macos-dir <dir> v1.0.0-beta.1
#
#   # Linux + Windows (4 targets) + global installers when macOS runner is offline:
#   kw run --os linux --artifact 'dist/**' --out kw-artifacts/release -- sh ci/release.sh --allow-missing-macos v1.0.0-beta.1
set -eu
. ci/common.sh
use_target_dir release

# Pinned tool versions. Keep DIST_VERSION equal to dist-workspace.toml and ci/lint.sh.
DIST_VERSION=0.33.0
ZIG_VERSION=0.15.2
ZIGBUILD_VERSION=0.24.1
XWIN_VERSION=0.23.1

macos_only=0
macos_dir=""
allow_missing_macos=0
tag=""

while [ $# -gt 0 ]; do
    case "$1" in
        --macos-only)
            macos_only=1
            shift
            ;;
        --macos-dir)
            if [ $# -lt 2 ]; then
                echo "ci/release.sh: --macos-dir requires a directory argument" >&2
                exit 2
            fi
            macos_dir="$2"
            shift 2
            ;;
        --allow-missing-macos)
            allow_missing_macos=1
            shift
            ;;
        -h | --help)
            sed -n '2,23p' "$0"
            exit 0
            ;;
        -*)
            echo "ci/release.sh: unknown option '$1'" >&2
            exit 2
            ;;
        *)
            if [ -n "$tag" ]; then
                echo "ci/release.sh: unexpected extra argument '$1'" >&2
                exit 2
            fi
            tag="$1"
            shift
            ;;
    esac
done

declared=$(sed -n 's/^cargo-dist-version = "\(.*\)"$/\1/p' dist-workspace.toml)
if [ "$declared" != "$DIST_VERSION" ]; then
    echo "ci/release.sh pins cargo-dist $DIST_VERSION, dist-workspace.toml says '$declared': change both together" >&2
    exit 1
fi

version=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version = "\(.*\)"$/\1/p;}' Cargo.toml | head -n 1)
if [ -z "$version" ]; then
    echo "ci/release.sh: cannot read [workspace.package] version from Cargo.toml" >&2
    exit 1
fi

if [ -z "$tag" ]; then
    tag="v$version"
fi
if [ "$tag" != "v$version" ]; then
    echo "ci/release.sh: tag '$tag' does not match Cargo.toml version '$version' (expected 'v$version')" >&2
    exit 1
fi

host_os=$(uname -s)
host_arch=$(uname -m)
echo "release: building kenari $version (tag $tag) on $host_os/$host_arch"

cache="$(cache_root)"
mkdir -p "$cache"

tmp=$(mktemp -d)
server_pid=""
cleanup() {
    if [ -n "$server_pid" ]; then
        kill "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT

# 1. Install pinned cargo-dist (shared cache with ci/lint.sh).
dist_dir="$cache/cargo-dist-$DIST_VERSION"
if [ -x "$dist_dir/dist" ] && "$dist_dir/dist" --version 2>/dev/null | grep -q " $DIST_VERSION\$"; then
    echo "release: cargo-dist $DIST_VERSION already in $dist_dir"
else
    case "$host_os:$host_arch" in
        Linux:x86_64)  dist_triple="x86_64-unknown-linux-gnu" ;;
        Linux:aarch64) dist_triple="aarch64-unknown-linux-gnu" ;;
        Darwin:arm64)  dist_triple="aarch64-apple-darwin" ;;
        Darwin:x86_64) dist_triple="x86_64-apple-darwin" ;;
        *)
            echo "release: unsupported host $host_os/$host_arch for cargo-dist install" >&2
            exit 1
            ;;
    esac
    url="https://github.com/axodotdev/cargo-dist/releases/download/v$DIST_VERSION/cargo-dist-$dist_triple.tar.xz"
    dl="$tmp/dist-dl"
    mkdir -p "$dl"
    curl -fsSL --retry 5 --retry-all-errors -o "$dl/dist.tar.xz" "$url"
    curl -fsSL --retry 5 --retry-all-errors -o "$dl/dist.sha256" "$url.sha256"
    expected=$(cut -d ' ' -f 1 "$dl/dist.sha256")
    actual=$(sha256sum "$dl/dist.tar.xz" 2>/dev/null | cut -d ' ' -f 1 || shasum -a 256 "$dl/dist.tar.xz" | cut -d ' ' -f 1)
    if [ "$expected" != "$actual" ]; then
        echo "cargo-dist $DIST_VERSION: checksum mismatch (expected $expected, got $actual)" >&2
        exit 1
    fi
    tar -xJf "$dl/dist.tar.xz" -C "$dl"
    mkdir -p "$dist_dir"
    cp "$(find "$dl" -type f -name dist | head -n 1)" "$dist_dir/dist"
    chmod 755 "$dist_dir/dist"
    echo "release: installed cargo-dist $DIST_VERSION into $dist_dir"
fi
PATH="$dist_dir:$PATH"
export PATH
dist --version

distrib_dir="target/distrib"
rm -rf "$distrib_dir" dist
mkdir -p "$distrib_dir"

manifests_dir="$tmp/manifests"
mkdir -p "$manifests_dir"

# Helper: check `file` output on an extracted binary.
verify_dir="$tmp/verify"
mkdir -p "$verify_dir"

check_binary() {
    target="$1"
    archive="$2"
    exe="$3"
    expect1="$4"
    expect2="$5"
    expect3="${6:-}"
    outdir="$verify_dir/$target"
    mkdir -p "$outdir"
    case "$archive" in
        *.tar.xz) tar -xJf "dist/$archive" -C "$outdir" ;;
        *.zip) python3 -I -m zipfile -e "dist/$archive" "$outdir" ;;
        *) echo "release: unknown archive format $archive" >&2; exit 1 ;;
    esac
    bin=$(find "$outdir" -type f -name "$exe" | head -n 1)
    if [ -z "$bin" ]; then
        echo "release: $exe not found inside $archive" >&2
        exit 1
    fi
    info=$(file "$bin")
    echo "verify[file]: $target -> $info"
    printf '%s\n' "$info" | grep -Eq "$expect1" || {
        echo "release: $target binary did not match '$expect1': $info" >&2
        exit 1
    }
    printf '%s\n' "$info" | grep -Eq "$expect2" || {
        echo "release: $target binary did not match '$expect2': $info" >&2
        exit 1
    }
    if [ -n "$expect3" ]; then
        printf '%s\n' "$info" | grep -Eq "$expect3" || {
            echo "release: $target binary did not match '$expect3': $info" >&2
            exit 1
        }
    fi
}

# ---- macOS-only mode (runs natively on `kw run --os macos --with rust`) ----
if [ "$macos_only" = 1 ]; then
    if [ "$host_os" != "Darwin" ]; then
        echo "ci/release.sh: --macos-only must run on macOS (host is $host_os)" >&2
        exit 1
    fi
    macos_targets="aarch64-apple-darwin x86_64-apple-darwin"
    # shellcheck disable=SC2086
    rustup target add $macos_targets >/dev/null
    mkdir -p dist
    for t in $macos_targets; do
        echo "release: building native macOS local artifacts for $t via dist build"
        dist build --tag="$tag" --output-format=json --artifacts=local --target="$t" \
            </dev/null > "$manifests_dir/$t-dist-manifest.json"
        cp "$manifests_dir/$t-dist-manifest.json" "dist/$t-dist-manifest.json"
        for f in $(dist print-upload-files-from-manifest --manifest "$manifests_dir/$t-dist-manifest.json"); do
            cp "$f" "dist/$(basename "$f")"
        done
    done
    check_binary aarch64-apple-darwin kenari-aarch64-apple-darwin.tar.xz kenari "Mach-O 64-bit" "arm64"
    check_binary x86_64-apple-darwin kenari-x86_64-apple-darwin.tar.xz kenari "Mach-O 64-bit" "x86_64"
    ls -la dist
    exit 0
fi

# ---- Linux release build (4 targets natively via dist build, plus macOS if provided) ----
if [ "$host_os" != "Linux" ]; then
    echo "ci/release.sh: full release build runs on Linux (use --macos-only on macOS)" >&2
    exit 1
fi

# 2. Install pinned ziglang, cargo-zigbuild and cargo-xwin wheels into cache.
py_tools="$cache/cross-tools-zig$ZIG_VERSION-zb$ZIGBUILD_VERSION-xw$XWIN_VERSION"
if [ -f "$py_tools/.ready" ] && [ -x "$py_tools/ziglang/zig" ]; then
    echo "release: cross tools already in $py_tools"
else
    rm -rf "$py_tools"
    mkdir -p "$py_tools"
    python3 -m pip install --quiet --no-input --disable-pip-version-check \
        --log "$tmp/pip.log" \
        --target "$py_tools" \
        "ziglang==$ZIG_VERSION" \
        "cargo-zigbuild==$ZIGBUILD_VERSION" \
        "cargo-xwin==$XWIN_VERSION"
    : > "$py_tools/.ready"
    echo "release: installed zig $ZIG_VERSION, cargo-zigbuild $ZIGBUILD_VERSION, cargo-xwin $XWIN_VERSION into $py_tools"
fi

PYTHONPATH="$py_tools"
CARGO_ZIGBUILD_ZIG_PATH="$py_tools/ziglang/zig"
# Zig defaults to macOS 13; 11.0 is Rust's floor for Apple Silicon.
MACOSX_DEPLOYMENT_TARGET=11.0
# kenari-cli is GPL-3.0-or-later (OSI-approved open source), covered by the Microsoft
# Visual Studio Community / Build Tools open-source clause for building OSS with the
# MSVC CRT and Windows SDK downloaded by cargo-xwin.
XWIN_ACCEPT_LICENSE=1
XWIN_ARCH=x86_64,aarch64
XWIN_CACHE_DIR="$cache/xwin-cache"
PATH="$py_tools/bin:$PATH"
export PYTHONPATH CARGO_ZIGBUILD_ZIG_PATH MACOSX_DEPLOYMENT_TARGET XWIN_ACCEPT_LICENSE XWIN_ARCH XWIN_CACHE_DIR PATH

# 3. Ensure LLVM tools (clang-cl, clang, lld-link, llvm-lib) are on PATH for cargo-xwin.
rustup component add llvm-tools >/dev/null
host_triple=$(rustc -vV | sed -n 's/^host: //p')
llvm_bin="$(rustc --print sysroot)/lib/rustlib/$host_triple/bin"
xwin_bin="$tmp/xwin-bin"
mkdir -p "$xwin_bin"

clang_path=$(command -v clang || true)
if [ -z "$clang_path" ]; then
    echo "release: clang is required for cargo-xwin (clang-cl) but was not found on PATH" >&2
    exit 1
fi

if ! command -v clang-cl >/dev/null 2>&1; then
    cat > "$xwin_bin/clang-cl" <<EOF
#!/bin/sh
exec "$clang_path" --driver-mode=cl "\$@"
EOF
    chmod 755 "$xwin_bin/clang-cl"
fi

# ring 0.17 invokes GNU-driver `clang` on aarch64-pc-windows-msvc with cargo-xwin's
# CFLAGS containing `/imsvc`, which GNU clang rejects. Translate `/imsvc` to `-isystem`.
# If cargo-xwin symlinks clang-cl to this wrapper, dispatch to --driver-mode=cl.
rm -f "$XWIN_CACHE_DIR/clang-cl"
cat > "$xwin_bin/clang" <<EOF
#!/bin/sh
case "\$(basename "\$0")" in
    *clang-cl*) exec "$clang_path" --driver-mode=cl "\$@" ;;
esac
i=1
n=\$#
while [ "\$i" -le "\$n" ]; do
    arg="\$1"
    shift
    if [ "\$arg" = "/imsvc" ]; then
        set -- "\$@" "-isystem"
    else
        set -- "\$@" "\$arg"
    fi
    i=\$((i + 1))
done
exec "$clang_path" "\$@"
EOF
chmod 755 "$xwin_bin/clang"

if ! command -v lld-link >/dev/null 2>&1; then
    if [ -x "$llvm_bin/lld-link" ]; then
        ln -s "$llvm_bin/lld-link" "$xwin_bin/lld-link"
    elif [ -x "$llvm_bin/rust-lld" ]; then
        cat > "$xwin_bin/lld-link" <<EOF
#!/bin/sh
if [ "\${1:-}" = "-flavor" ]; then
    exec "$llvm_bin/rust-lld" "\$@"
fi
exec "$llvm_bin/rust-lld" -flavor link "\$@"
EOF
        chmod 755 "$xwin_bin/lld-link"
    else
        echo "release: neither lld-link nor rust-lld was found in $llvm_bin" >&2
        exit 1
    fi
fi

if ! command -v llvm-lib >/dev/null 2>&1; then
    if [ -x "$llvm_bin/llvm-lib" ]; then
        ln -s "$llvm_bin/llvm-lib" "$xwin_bin/llvm-lib"
    elif [ -x "$llvm_bin/llvm-ar" ]; then
        ln -s "$llvm_bin/llvm-ar" "$xwin_bin/llvm-lib"
    else
        echo "release: neither llvm-lib nor llvm-ar was found in $llvm_bin" >&2
        exit 1
    fi
fi

if ! command -v llvm-dlltool >/dev/null 2>&1 && [ -x "$llvm_bin/llvm-ar" ]; then
    ln -s "$llvm_bin/llvm-ar" "$xwin_bin/llvm-dlltool"
fi

PATH="$xwin_bin:$PATH"
export PATH

echo "release: tool versions:"
cargo-zigbuild --version
cargo-xwin --version
"$CARGO_ZIGBUILD_ZIG_PATH" version
clang-cl --version | head -n 1

# 4. Read the target list from dist-workspace.toml.
targets=$(python3 -I -c '
import tomllib
with open("dist-workspace.toml", "rb") as f:
    cfg = tomllib.load(f)
ts = cfg["dist"]["targets"]
def rank(t):
    if "linux" in t: return (0, t)
    if "windows" in t: return (1, t)
    return (2, t)
for t in sorted(ts, key=rank):
    print(t)
')
if [ -z "$targets" ]; then
    echo "release: no targets found in dist-workspace.toml" >&2
    exit 1
fi

# Check early whether macOS targets can be satisfied before spending time compiling.
have_macos=0
if [ -n "$macos_dir" ]; then
    have_macos=1
elif [ -n "${SDKROOT:-}" ] && [ -d "${SDKROOT:-}" ]; then
    have_macos=1
elif [ "$allow_missing_macos" = 1 ]; then
    echo "release: WARNING: --allow-missing-macos is set; skipping aarch64-apple-darwin and x86_64-apple-darwin" >&2
    echo "release: WARNING: macOS targets link -lobjc, Foundation, Security and CoreFoundation (keyring/ctrlc)," >&2
    echo "release: WARNING: which require Apple's macOS SDK on a macOS runner (sh ci/release.sh --macos-only $tag)." >&2
else
    echo "release: ERROR: cannot build aarch64-apple-darwin and x86_64-apple-darwin on Linux without a macOS SDK." >&2
    echo "release: kenari links -lobjc, Foundation, Security (Keychain via keyring) and CoreFoundation," >&2
    echo "release: which Zig does not bundle for licensing reasons, and cargo-dist refuses Linux->macOS cross." >&2
    echo "release: Either:" >&2
    echo "release:   1. Build macOS natively on a macOS runner ('kw run --os macos --with rust -- sh ci/release.sh --macos-only $tag') and pass --macos-dir <dir>." >&2
    echo "release:   2. Pass --allow-missing-macos to produce and verify the 4 Linux/Windows targets only." >&2
    exit 1
fi

# Install rustup stdlibs for targets we will compile here.
compile_targets=""
for t in $targets; do
    case "$t" in
        *-apple-darwin)
            if [ -z "$macos_dir" ] && [ -n "${SDKROOT:-}" ]; then
                compile_targets="$compile_targets $t"
            fi
            ;;
        *)
            compile_targets="$compile_targets $t"
            ;;
    esac
done
# shellcheck disable=SC2086
rustup target add $compile_targets >/dev/null

# 5. Prepare cargo shim so `dist build --artifacts=local --target=x86_64-unknown-linux-musl`
# uses cargo-zigbuild (avoiding a system musl-tools requirement), while cargo-dist's own
# `cargo zigbuild` / `cargo xwin build` / `cargo metadata` invocations pass straight through.
real_cargo=$(command -v cargo)
real_path="$PATH"
shim_dir="$tmp/cargo-shim"
mkdir -p "$shim_dir"
cat > "$shim_dir/cargo" <<'EOF'
#!/bin/sh
set -eu
real_cargo="$KENARI_REAL_CARGO"
PATH="$KENARI_REAL_PATH"
CARGO="$real_cargo"
export PATH CARGO
if [ "${1:-}" = "build" ]; then
    shift
    case "${KENARI_BUILD_TOOL:-}" in
        zigbuild) exec "$real_cargo" zigbuild "$@" ;;
        xwin)     exec "$real_cargo" xwin build "$@" ;;
        *)        exec "$real_cargo" build "$@" ;;
    esac
fi
exec "$real_cargo" "$@"
EOF
chmod 755 "$shim_dir/cargo"

echo "release: dist plan --tag=$tag"
dist plan --tag="$tag"

# 6. Build local artifacts for every target.
: > "$tmp/extra-upload-files.txt"

pack_macos_with_sdk() {
    t="$1"
    echo "release: cross-building $t via cargo-zigbuild with SDKROOT=$SDKROOT"
    "$real_cargo" zigbuild --locked --profile dist --package kenari --bin kenari --target "$t"
    built_bin="$CARGO_TARGET_DIR/$t/dist/kenari"
    stage_root="$tmp/stage-$t"
    pkg_dir="$stage_root/kenari-$t"
    rm -rf "$stage_root"
    mkdir -p "$pkg_dir"
    cp "$built_bin" "$pkg_dir/kenari"
    chmod 755 "$pkg_dir/kenari"
    cp LICENSE README.md "$pkg_dir/"
    archive="kenari-$t.tar.xz"
    tar -cJf "$distrib_dir/$archive" -C "$stage_root" "kenari-$t"
    (
        cd "$distrib_dir"
        sha256sum "$archive" > "$archive.sha256"
    )
    printf '%s\n%s\n' "$distrib_dir/$archive" "$distrib_dir/$archive.sha256" >> "$tmp/extra-upload-files.txt"
}

built_targets=""
for t in $targets; do
    case "$t" in
        *-unknown-linux-musl)
            build_tool=zigbuild
            echo "release: building local artifacts for $t via dist build ($build_tool)"
            KENARI_BUILD_TOOL="$build_tool" \
            KENARI_REAL_CARGO="$real_cargo" \
            KENARI_REAL_PATH="$real_path" \
            CARGO="$shim_dir/cargo" \
            PATH="$shim_dir:$real_path" \
            dist build --tag="$tag" --output-format=json --artifacts=local --target="$t" \
                </dev/null > "$manifests_dir/$t-dist-manifest.json"
            cp "$manifests_dir/$t-dist-manifest.json" "$distrib_dir/$t-dist-manifest.json"
            built_targets="$built_targets $t"
            ;;
        *-pc-windows-msvc)
            build_tool=xwin
            echo "release: building local artifacts for $t via dist build ($build_tool)"
            KENARI_BUILD_TOOL="$build_tool" \
            KENARI_REAL_CARGO="$real_cargo" \
            KENARI_REAL_PATH="$real_path" \
            CARGO="$shim_dir/cargo" \
            PATH="$shim_dir:$real_path" \
            dist build --tag="$tag" --output-format=json --artifacts=local --target="$t" \
                </dev/null > "$manifests_dir/$t-dist-manifest.json"
            cp "$manifests_dir/$t-dist-manifest.json" "$distrib_dir/$t-dist-manifest.json"
            built_targets="$built_targets $t"
            ;;
        *-apple-darwin)
            if [ -n "$macos_dir" ]; then
                echo "release: importing prebuilt macOS artifacts for $t from $macos_dir"
                for f in "kenari-$t.tar.xz" "kenari-$t.tar.xz.sha256" "kenari-$t-update"; do
                    if [ ! -f "$macos_dir/$f" ]; then
                        echo "release: missing $macos_dir/$f" >&2
                        exit 1
                    fi
                    cp "$macos_dir/$f" "$distrib_dir/$f"
                    printf '%s\n' "$distrib_dir/$f" >> "$tmp/extra-upload-files.txt"
                done
                if [ -f "$macos_dir/$t-dist-manifest.json" ]; then
                    cp "$macos_dir/$t-dist-manifest.json" "$manifests_dir/$t-dist-manifest.json"
                    cp "$macos_dir/$t-dist-manifest.json" "$distrib_dir/$t-dist-manifest.json"
                fi
                built_targets="$built_targets $t"
            elif [ -n "${SDKROOT:-}" ]; then
                pack_macos_with_sdk "$t"
                built_targets="$built_targets $t"
            else
                echo "release: skipping $t (--allow-missing-macos)"
            fi
            ;;
        *)
            echo "release: unsupported target '$t' in dist-workspace.toml" >&2
            exit 1
            ;;
    esac
done

echo "release: target/distrib after local builds:"
ls -la "$distrib_dir"

# 7. Build global artifacts (installers, Homebrew formula, npm package, sha256.sum, source tarball).
echo "release: building global artifacts"
if [ "$have_macos" = 1 ]; then
    dist build --tag="$tag" --output-format=json --artifacts=global \
        </dev/null > "$manifests_dir/global-dist-manifest.json"
else
    # Homebrew formula requires macOS archive checksums; build the other global installers
    # (shell, powershell, npm) when macOS archives are absent, or try all first.
    if ! dist build --tag="$tag" --output-format=json --artifacts=global \
        </dev/null > "$manifests_dir/global-dist-manifest.json"; then
        echo "release: retrying global artifacts without homebrew (macOS archives missing)" >&2
        dist build --tag="$tag" --output-format=json --artifacts=global \
            --installer=shell --installer=powershell --installer=npm \
            </dev/null > "$manifests_dir/global-dist-manifest.json"
    fi
fi
cp "$manifests_dir/global-dist-manifest.json" "$distrib_dir/global-dist-manifest.json"

# 8. Produce unified dist-manifest.json (no local paths, merged checksums) and collect dist/.
dist manifest --tag="$tag" --artifacts=all --no-local-paths --output-format=json \
    </dev/null > "$tmp/unified-manifest.json"

mkdir -p dist

python3 -I - "$manifests_dir" "$tmp/unified-manifest.json" "$distrib_dir" "$tmp/extra-upload-files.txt" "dist" <<'PY'
import glob
import hashlib
import json
import os
import shutil
import sys

manifests_dir, unified_path, distrib_dir, extra_path, out_dir = sys.argv[1:6]

with open(unified_path, "r", encoding="utf-8") as f:
    unified = json.load(f)

upload_files = []
seen = set()

for mpath in sorted(glob.glob(os.path.join(manifests_dir, "*-dist-manifest.json"))):
    with open(mpath, "r", encoding="utf-8") as f:
        m = json.load(f)
    for rel in m.get("upload_files", []):
        if rel not in seen:
            seen.add(rel)
            upload_files.append(rel)
    for name, art in m.get("artifacts", {}).items():
        if name in unified.get("artifacts", {}) and art.get("checksums"):
            unified["artifacts"][name]["checksums"] = art["checksums"]

with open(extra_path, "r", encoding="utf-8") as f:
    for line in f:
        rel = line.strip()
        if rel and rel not in seen:
            seen.add(rel)
            upload_files.append(rel)

if not upload_files:
    raise SystemExit("release: no upload_files reported by dist build")

for path in upload_files:
    # target/distrib first, by name: a manifest imported with --macos-dir lists the absolute
    # paths of the Mac's own job dir, and its files were copied here.
    src = os.path.join(distrib_dir, os.path.basename(path))
    if not os.path.isfile(src):
        src = path
    if not os.path.isfile(src):
        raise SystemExit(f"release: missing upload file {path} (checked {src})")
    dst = os.path.join(out_dir, os.path.basename(src))
    shutil.copy2(src, dst)

# Ensure every artifact present in dist/ has its sha256 recorded in dist-manifest.json.
for name, art in unified.get("artifacts", {}).items():
    p = os.path.join(out_dir, name)
    if os.path.isfile(p):
        h = hashlib.sha256()
        with open(p, "rb") as f:
            for chunk in iter(lambda: f.read(65536), b""):
                h.update(chunk)
        art.setdefault("checksums", {})["sha256"] = h.hexdigest()

unified["upload_files"] = []

with open(os.path.join(out_dir, "dist-manifest.json"), "w", encoding="utf-8") as f:
    json.dump(unified, f, indent=2)
    f.write("\n")

print(f"release: collected {len(upload_files)} files plus dist-manifest.json into {out_dir}/")
PY

echo "release: dist/ contents:"
ls -la dist

# 9. Verify the release artifacts.
echo "release: verifying artifacts"

if ls dist/kenari-fakegw* >/dev/null 2>&1; then
    echo "release: unexpected kenari-fakegw artifacts in dist/" >&2
    exit 1
fi

for f in \
    kenari-installer.sh \
    kenari-installer.ps1 \
    dist-manifest.json \
    sha256.sum \
    kenari-npm-package.tar.gz \
    source.tar.gz \
    source.tar.gz.sha256 \
    kenari-aarch64-unknown-linux-musl.tar.xz \
    kenari-aarch64-unknown-linux-musl.tar.xz.sha256 \
    kenari-x86_64-unknown-linux-musl.tar.xz \
    kenari-x86_64-unknown-linux-musl.tar.xz.sha256 \
    kenari-aarch64-pc-windows-msvc.zip \
    kenari-aarch64-pc-windows-msvc.zip.sha256 \
    kenari-x86_64-pc-windows-msvc.zip \
    kenari-x86_64-pc-windows-msvc.zip.sha256
do
    if [ ! -f "dist/$f" ]; then
        echo "release: missing expected artifact dist/$f" >&2
        exit 1
    fi
done

if [ "$have_macos" = 1 ]; then
    for f in \
        kenari.rb \
        kenari-aarch64-apple-darwin.tar.xz \
        kenari-aarch64-apple-darwin.tar.xz.sha256 \
        kenari-x86_64-apple-darwin.tar.xz \
        kenari-x86_64-apple-darwin.tar.xz.sha256
    do
        if [ ! -f "dist/$f" ]; then
            echo "release: missing expected macOS artifact dist/$f" >&2
            exit 1
        fi
    done
fi

(
    cd dist
    sha256sum -c sha256.sum
    for c in *.sha256; do
        sha256sum -c "$c"
    done
)

# 9c. Verify installer download URLs point to kenarihq/kenari-cli releases for this tag.
expected_path="/kenarihq/kenari-cli/releases/download/$tag"
grep -Fq "$expected_path" dist/kenari-installer.sh || {
    echo "release: kenari-installer.sh missing expected path $expected_path" >&2
    exit 1
}
grep -Fq "https://github.com" dist/kenari-installer.sh || {
    echo "release: kenari-installer.sh missing https://github.com" >&2
    exit 1
}
grep -Fq "$expected_path" dist/kenari-installer.ps1 || {
    echo "release: kenari-installer.ps1 missing expected path $expected_path" >&2
    exit 1
}
grep -Fq "https://github.com" dist/kenari-installer.ps1 || {
    echo "release: kenari-installer.ps1 missing https://github.com" >&2
    exit 1
}

# 9d. Extract every built archive, check `file` on every binary, and check `kenari --version` on Linux x86_64.
check_binary x86_64-unknown-linux-musl kenari-x86_64-unknown-linux-musl.tar.xz kenari "ELF 64-bit LSB" "x86-64" "statically linked"
check_binary aarch64-unknown-linux-musl kenari-aarch64-unknown-linux-musl.tar.xz kenari "ELF 64-bit LSB" "ARM aarch64" "statically linked"
check_binary x86_64-pc-windows-msvc kenari-x86_64-pc-windows-msvc.zip kenari.exe "PE32\+" "x86-64"
check_binary aarch64-pc-windows-msvc kenari-aarch64-pc-windows-msvc.zip kenari.exe "PE32\+" "Aarch64|ARM64"
if [ "$have_macos" = 1 ]; then
    check_binary x86_64-apple-darwin kenari-x86_64-apple-darwin.tar.xz kenari "Mach-O 64-bit" "x86_64"
    check_binary aarch64-apple-darwin kenari-aarch64-apple-darwin.tar.xz kenari "Mach-O 64-bit" "arm64"
fi

linux_bin=$(find "$verify_dir/x86_64-unknown-linux-musl" -type f -name kenari | head -n 1)
got_ver=$("$linux_bin" --version)
echo "verify[version]: $got_ver"
if [ "$got_ver" != "kenari $version" ]; then
    echo "release: expected 'kenari $version', got '$got_ver'" >&2
    exit 1
fi

# 9e. Run kenari-installer.sh against a local HTTP server mirroring GitHub Releases URL layout.
srv_root="$tmp/srv"
mkdir -p "$srv_root/kenarihq/kenari-cli/releases/download/$tag"
cp dist/* "$srv_root/kenarihq/kenari-cli/releases/download/$tag/"
mkdir -p "$srv_root/api"
printf '[{"tag_name":"v99.0.0","prerelease":false,"draft":false}]\n' > "$srv_root/api/latest"

port_file="$tmp/srv.port"
python3 -I - "$srv_root" "$port_file" <<'PY' &
import functools
import http.server
import sys

root, port_file = sys.argv[1], sys.argv[2]
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=root)
httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
port = httpd.server_address[1]
with open(port_file, "w", encoding="utf-8") as f:
    f.write(str(port))
httpd.serve_forever()
PY
server_pid=$!

tries=0
while [ ! -s "$port_file" ]; do
    tries=$((tries + 1))
    if [ "$tries" -gt 50 ]; then
        echo "release: local HTTP server did not start" >&2
        exit 1
    fi
    sleep 0.1
done
port=$(cat "$port_file")
echo "verify[installer]: local release mirror running on http://127.0.0.1:$port"

inst_home="$tmp/inst-home"
mkdir -p "$inst_home/.config" "$inst_home/.cargo"

HOME="$inst_home" \
XDG_CONFIG_HOME="$inst_home/.config" \
CARGO_HOME="$inst_home/.cargo" \
KENARI_NO_MODIFY_PATH=1 \
KENARI_INSTALLER_GITHUB_BASE_URL="http://127.0.0.1:$port" \
sh dist/kenari-installer.sh

installed_bin="$inst_home/.cargo/bin/kenari"
installed_updater="$inst_home/.cargo/bin/kenari-update"
receipt="$inst_home/.config/kenari/kenari-receipt.json"

if [ ! -x "$installed_bin" ]; then
    echo "release: installer did not install executable $installed_bin" >&2
    exit 1
fi
if [ ! -f "$receipt" ]; then
    echo "release: installer did not write receipt $receipt" >&2
    exit 1
fi
if [ ! -x "$installed_updater" ]; then
    echo "release: installer did not install updater $installed_updater" >&2
    exit 1
fi

inst_ver=$("$installed_bin" --version)
echo "verify[installer]: installed version -> $inst_ver"
if [ "$inst_ver" != "kenari $version" ]; then
    echo "release: installed binary reported '$inst_ver', expected 'kenari $version'" >&2
    exit 1
fi

echo "verify[receipt]: $(cat "$receipt")"
python3 -I - "$receipt" "$version" <<'PY'
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    r = json.load(f)
if r.get("version") != sys.argv[2]:
    raise SystemExit(f"receipt version mismatch: {r}")
PY

# Verify `kenari update --check` recognises the receipt against local mock API.
upd_ok=$(HOME="$inst_home" XDG_CONFIG_HOME="$inst_home/.config" KENARI_NO_KEYCHAIN=1 \
    KENARI_UPDATE_URL="http://127.0.0.1:$port/api/latest" \
    "$installed_bin" update --check)
echo "verify[update --check local]:"
printf '%s\n' "$upd_ok"
printf '%s\n' "$upd_ok" | grep -Fq "current  $version" || {
    echo "release: update --check did not report current $version" >&2
    exit 1
}
printf '%s\n' "$upd_ok" | grep -Fq "installer" || {
    echo "release: update --check did not recognise installer receipt" >&2
    exit 1
}

# Verify `kenari update --check` does not crash when GitHub/network is unreachable.
upd_rc=0
upd_err=$(HOME="$inst_home" XDG_CONFIG_HOME="$inst_home/.config" KENARI_NO_KEYCHAIN=1 \
    KENARI_UPDATE_URL="http://127.0.0.1:1/unreachable" \
    "$installed_bin" update --check 2>&1) || upd_rc=$?
echo "verify[update --check offline]: rc=$upd_rc msg=$upd_err"
if [ "$upd_rc" -gt 125 ]; then
    echo "release: kenari update --check crashed with signal (rc=$upd_rc)" >&2
    exit 1
fi

echo "release: all verifications passed for $tag (built targets:$built_targets)"
