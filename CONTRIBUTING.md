# Contributing

Read [DESIGN.md](DESIGN.md) first, at least §0, §4, §5 and §6. It is the contract; this file is the short version of how to work in the repo.

## Workspace layout

| Crate | Responsibility | Depends on |
|---|---|---|
| `kenari-core` | paths, errors, credentials, config v3 plus migration from `~/.kenari` v2, gateway client, catalog → `ModelSpec`, `Endpoint`/`UrlStyle` | none |
| `kenari-edit` | format-preserving editors (JSONC, JSON, TOML, env files, YAML read/write), ownership markers, three-way drift detection | core |
| `kenari-plan` | `LaunchPlan`/`InstallPlan`/`Op` types, the `Harness` trait, `Context`. No I/O. | core |
| `kenari-exec` | executor: dry-run, diffs, temp and shadow homes, backups, manifest, rollback, spawning (starting and stopping the router of a launch), signal forwarding, Windows shims | plan, edit, router |
| `kenari-router` | local proxy (hyper), a `RouterHooks` trait, effort pins, catalog rewriting, attribution header, local trace | core |
| `kenari-harnesses` | one module per harness, plus the registry | plan, router (hooks only) |
| `kenari` (bin) | clap commands, prompts, `--json` output, update | all |
| `xtask` | docs generation, canary runner, fixture refresh, schema drift watch | all |

`kenari-fakegw` is the fake gateway the tests and the nightly canary talk to.

## The no-I/O rule

`kenari-plan` and `kenari-harnesses` never touch the filesystem, the network, the environment or the clock. A harness receives a `Context` and returns data (a `LaunchPlan` or `InstallPlan`); `kenari-exec` is the only place that runs it. Detection is the one thing that has to look at the machine, so it goes through the `Probe` object the executor provides, which tests replace with a fake.

In practice: no `std::fs`, `std::process`, `std::env`, `std::time` or network crates in those two crates, and no new dependency that does I/O. A harness that "just needs to read one file" is a missing `Probe` method or a missing `Op`, and the fix is there, not in the harness. Reviewers will reject the shortcut.

## Building

CI runs on GitHub Actions (`.github/workflows/ci.yml`) for every pull request and every push to main (`lint`: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `dist plan` and `dist generate --check`; `msrv`; `cargo test --workspace` on Linux, macOS and Windows). Each job runs a script from `ci/`. Run the same before you push:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The toolchain is pinned to stable with rustfmt and clippy in `rust-toolchain.toml`.

**Throttle your builds on shared machines.** If you build on a host that is also doing real work (a server, a shared dev box), run cargo at the lowest priority with two jobs:

```sh
nice -n 19 ionice -c3 cargo test -j 2
```

`ionice` is Linux only; on macOS use `nice -n 19` alone. Never run builds in parallel on such a host, and keep `target/` inside your checkout.

The skeleton still has `todo!()` markers, so CI runs clippy with `-A clippy::todo` for now (see the TODO in `ci/lint.sh`). Do not add new `todo!()` outside the crate you are implementing.

## Adding a harness

Not open yet: the first harnesses land in milestone M3 (DESIGN.md §14), after the executor and the Claude Code, Codex and Grok parity work in M2. This section is a stub that will be filled in with a worked example then. The shape, so you can plan ahead:

1. Pick the delivery strategy from the taxonomy in DESIGN.md §5 (launch-time options first, persistent edits only where launching is impossible).
2. Add one module under `crates/kenari-harnesses/src/` that implements `kenari_plan::Harness` (§6.3): `meta`, `detect`, `tested`, `protocols`, `strategies`, `options`, `launch` and/or `install`, and `guide`. It turns the typed context into a plan and renders `ModelSpec`s into the harness's own schema. It does no I/O.
3. Register it in `all()` in `crates/kenari-harnesses/src/lib.rs` (one line), then run `cargo xtask docs` and commit `docs/harnesses.md`: a test fails while the table is stale. The registry tests in `crates/kenari-harnesses/src/registry_tests.rs` hold every harness to the shared rules (id shape, meta, how the key may reach the child) without being asked.
4. Add plan snapshot fixtures (rich, sparse and empty catalogs, for launch and install), DESIGN.md §11.1.
5. Declare the version range it was tested with in `tested()`, so the canary can widen it.

## Strings and languages

Every sentence the `kenari` crate prints is in the catalog, `crates/kenari/src/i18n/en.cat` and `id.cat` (English and Bahasa Indonesia, DESIGN.md §7). One line per entry, `key = text`, with `{name}` placeholders; print it with `t!("key", name = value)` (`tn!` for a singular and a plural: the entries `key.one` and `key.other`). A sentence written in a `say!`, a `warn` or an `Error::msg` instead fails `nothing_the_cli_prints_goes_around_the_catalog`; both files must have the same keys and placeholders; a key nobody uses fails too. The help of a new command or flag goes in as `help.*` entries (the test names the key it wants). A `--json` document and the words of the harness modules are English, always.

After a change to the catalog run `cargo xtask i18n-review` and commit `docs/i18n-review.md`, the two languages side by side: a test fails while it is stale. `KENARI_LANG=id kenari <command>` shows a sentence in context.

## Releases

Releases are built by [cargo-dist](https://axodotdev.github.io/cargo-dist/) from `dist-workspace.toml`. `.github/workflows/release.yml` is generated: change the config, run `dist generate`, and commit both. CI (the `lint` job) fails if they drift. Nothing is built or published except when a version tag (`v1.2.3`) is pushed. Pushing the tag runs the Release workflow, which builds every target and publishes the GitHub release. `ci/release.sh` is the manual fallback (see `docs/release.md`).

## Commits

Conventional style (`feat(core): …`, `fix(exec): …`). Keep commits focused.
