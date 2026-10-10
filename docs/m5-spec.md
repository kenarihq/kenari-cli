# M5: tier 3, trace, Bahasa Indonesia, generated docs, canary

Status: spec, 2026-10-10. Owner of the design: the orchestrator. Builds on main at d3d69b5 (M1 to M4, R90). Every earlier decision binds.

Exit criterion (DESIGN §14): 1.0.0 is releasable once the operator actions in `docs/release.md` are done.

## D1. Tier 3 and unsupported tools are in the registry

- **Manual targets:** Cursor, JetBrains AI Assistant, Warp, Amp (DESIGN §13 rows) become `Manual`-strategy modules. Each has: detect (where the app or its config is visible), a guide with the exact current steps (verified against current docs, cited in the module doc with the date), the endpoint and protocol it needs, and its key placement: a child key minted for that tool and shown once on a terminal (M4-8 rules), never the login key. `setup` lists them under "needs a manual step" and prints the steps; `doctor` cannot see inside them and says so.
- **Unsupported entries:** Gemini CLI, Cursor CLI, Windsurf / Devin Desktop, Roo Code, iFlow CLI, OpenHands CLI get registry entries with no strategy, so `kenari <id>`, `kenari setup <id>` and `kenari harnesses` explain why in one line and suggest the supported alternative from §13. No key is ever minted for them.
- Registry tests: every manual module has a guide naming the tool's current settings path and the gateway URL; no unsupported entry can be launched or installed; no guide tells the user to put `KENARI_API_KEY` or the login key into a tool (M4-18 rule extended).

## D2. `kenari trace`

- `kenari trace <h> [args...]` is `kenari run <h> --trace -- args...`. The router's redacted trace (R90: no headers, no bodies, no key, no stand-in) goes to `<state>/traces/<utc timestamp>-<h>.jsonl`, mode 0600, and its path is printed when the session ends. Traces older than 14 days, or beyond the 20 newest, are deleted on the next trace.
- `kenari trace --bundle [file]` writes a support bundle: the newest trace, `kenari doctor --json`, `kenari harnesses --json`, kenari's version and OS, all redacted again on the way in, as one tar.gz at mode 0600, and prints what it contains. Nothing is uploaded.
- Tests: no key, stand-in or `kn-`-shaped text in a trace or bundle, across every harness through the fake gateway; rotation; mode.

## D3. Bahasa Indonesia

- One string catalog in the CLI crate (`crates/kenari/src/i18n/`), English and Bahasa Indonesia, keyed by stable ids, with named placeholders. Language: `KENARI_LANG` (`en`, `id`), else `LC_ALL`, `LC_MESSAGES`, `LANG` starting with `id`, else English.
- Scope for 1.0: everything the CLI crate prints itself. That includes the setup wizard and its grouped plan, consent prompts, status, whoami, harnesses, models, doctor, sync, remove, shim, env, trace, login and logout, the common errors, and the first line of every refusal. Harness module notices and guides stay English for 1.0; DESIGN says so, and the catalog has a key for the sentence that tells Indonesian users that.
- Indonesian is neutral and polite (no slang), with technical terms kept in English where Indonesian developers use them (API key, endpoint, token, config). The orchestrator reviews the translation.
- Tests: both catalogs have exactly the same keys and the same placeholders per key; no string printed by the CLI crate bypasses the catalog (a test lists the remaining literal `say!`/`warn` sites, and the list is empty or each entry is justified); a snapshot of `setup --plan` and `doctor` in both languages.

## D4. Generated docs

- `cargo xtask docs --site <path to kenarihq/docs>` writes the integration pages of the docs site from the registry, in both languages (`src/content/docs/docs/integrations.md`, Indonesian, and `src/content/docs/en/docs/integrations.md`, English): per tool, what kenari does (launch, configure in place, manual, unsupported), the command, the protocols, the key handling (stand-in for launches, per-tool key for persistent targets), and the manual steps for tier 3. Hand-written prose around the generated part is kept between markers.
- The CLI page (`cli.md`, both languages) is rewritten by hand for the new CLI: install, login, `kenari <tool>`, `setup`, `sync`, `remove`, `doctor`, `shim`, `trace`, the key model in one paragraph, and the migration from `@kenarihq/cli`.
- `cargo xtask docs --site <path> --check` exits non-zero when the site is stale, for a later docs-repo CI job.
- The agent prepares a branch in kenarihq/docs and pushes it; the orchestrator opens the PR.

## D5. Canary

- `cargo xtask canary [--harness h...] [--prefix dir] [--json out]` installs each launch-capable harness's latest release into a prefix on disk, runs the R90 smoke against a uniquely named fake gateway (one-line prompt; the gateway sees the real key, the harness's process tree and run dir hold none), checks persistent targets that run headless (Kilo, Junie, OpenClaw, Goose) with `setup --persist`, plain run, `remove`, and reports per harness: version, inside or outside the tested range, pass or fail with the failing step. It deletes its prefix unless `--keep`. Installers that write outside the prefix (Grok, Junie) are cleaned up and reported.
- `.github-pending/workflows/canary.yml`: nightly on Linux and macOS, a summary issue on failure. It is enabled when the operator grants the workflow scope.
- Run it once on this host for every harness, throttled, and commit the report as `docs/canary/2026-10-<day>.md`.

## D6. Release checklist

- `docs/release.md`: what blocks 1.0.0, in order. It covers the operator actions (the gh workflow scope, `kenarihq/homebrew-tap`, `NPM_TOKEN` and `HOMEBREW_TAP_TOKEN`, the `kenari.id/install.sh` and `install.ps1` redirects), the cargo-dist configuration check, version numbering (`1.0.0-beta.1` first), the Node CLI 0.7.0 sunset notice (DESIGN §14), and the canary green for 7 days.

## Not in M5

- models.dev automation (DESIGN §12.2) is server work in doedja/kenari, done through kenari-flow as its own PR.
- The real-gateway checks that are still open: `output_config.effort` on the real gateway, and the Anthropic base URL questions of §16. These go in the first canary run against production with a throwaway key, and need the operator's go.

## Work split

1. In parallel: `m5/tier3` (D1, D2), `m5/docsgen` (D4), `m5/canary` (D5, D6).
2. Then `m5/i18n` (D3) on top of the merge of the three, because it touches every CLI string.
3. Lenses, fixes, verification, merge.
