# M4: persistent installs, setup, sync, remove, doctor, shims

Status: spec, 2026-10-08. Owner of the design: the orchestrator. Builds on R90 (`docs/r90-key-boundary.md`): per-run launches never hand a harness the Kenari key. M4 covers everything that cannot have a router: persistent configs, IDEs and editors, and plain invocations.

Exit criterion (DESIGN §14): `setup` then `remove` restores byte-identical files on every canary HOME, and every tier-2 target passes its file-level canary.

## D1. Per-tool child keys

A persistent target never holds the login key. It holds a **child key** minted for that target from the login key, through the M0 endpoints (`POST /v1/account/keys` with `{"tool", "host"}`, `GET /v1/account/keys`, `DELETE /v1/account/keys/:id`; only a `cli-login` key may call them; 30 active children per login; label `kenari-cli · <tool> · <host>`).

- `tool` is the harness id (`kilo`, `cline-vscode`, `zed`, ...); `host` is the machine's hostname reduced to `[A-Za-z0-9._-]`, at most 64 characters (`unknown-host` when nothing is left).
- One child per (harness id, host). Minted the first time an install needs a key, reused by `sync`, revoked by `remove`.
- Stored in the credential store (keychain, or the 0600 file) under `child/<harness id>`, with the server id and prefix recorded in state (never the key) so `remove` and `doctor` can find it.
- `kenari-core` gets a `childkeys` module: `mint(tool, host)`, `list()`, `revoke(id)`, typed errors for `cli_login_key_required` (the user logged in with `--api-key` using a dashboard key: say that persistent installs need `kenari login` through the browser, and offer the explicit fallback below), `child_key_cap` (say how many exist and how to revoke with `kenari remove` or the dashboard), rate limit, network.
- **Fallback when no child can be minted** (dashboard key, offline): the install stops and says why. `--use-login-key` stores the login key itself after an explicit consent prompt that names every file it will be written to; non-interactive runs need the flag and `--yes`. Recorded as `KeyKind::Login` so `doctor` keeps flagging it.
- `logout` revokes every recorded child with the stored login key, whatever `KENARI_API_KEY` says (best effort, then forgets them locally; the server also cascades when the login key is revoked). `login` with a different login key marks recorded children orphaned; `sync` re-mints and rewrites every copy. Sync never writes a login key: a target that holds one (`--use-login-key`) is given a child of its own, and when none can be made `sync` stops and says what `doctor` says.
- An offline `remove` or `logout` records the child id as `pending_revoke` with the fingerprint of the login that made it. A command that may use the network (`setup`, `sync`, `remove`, `doctor`, `login`, `logout`, `status`, never a launch or a shim) retries it quietly. An offline `logout` keeps the login key in a separate slot, used only to finish those revokes and deleted when the last one is done; `logout --forget-now` drops it at once and lists the children by label. A key that cannot be deleted from the credential store leaves the child's record marked `forget_pending`, retried the same way. `doctor` lists what is pending, and the server's children labelled for this host that no record knows (`doctor --revoke-unrecorded` revokes them after a confirmation).
- The manifest names which store holds each child's secret: a read goes only there, a write clears the other, `remove` and `logout` purge both. Mint, install and record for one target run under a per-target lock, so two kenari processes end with one live child.

## D2. Key placement in a persistent target

In order of preference, per target:

1. **The target reads a variable at run time** and kenari can set it where the app will see it: not generally possible for GUI apps, so this is only used for CLIs started from a shell (and then a shim, D5, is better).
2. **A literal copy** of the child key in the target's own file: the common case for IDEs. Each copy is a `SecretCopy` in the manifest (DESIGN §8), shown in the plan, and needs consent once per target ("this stores a Kenari key for <target> in plain text at <path>; it is a separate key you can revoke at any time"). `--yes` gives the consent in non-interactive runs.
3. **The user pastes it** into the app's UI: the plan prints the key once on the terminal after consent and says where to paste it; nothing is written.

The child key is never on argv, in a URL, in a log, a trace, a backup that is not tracked as a secret copy, or the manifest (DESIGN §8 rules carry over). A key is printed (case 3) only to a terminal, at one place that checks it. The placement the person chose and the consent they gave are recorded even when the plan wrote nothing; `sync` uses the recorded placement and never defaults to a plain-text copy. A Kenari key the person already had in a slot kenari replaces is kept in the credential store, not in the manifest, and a key in kenari's slot that kenari did not write is theirs (drift).

## D3. Targets

The tier-2 rows of DESIGN §13, plus the persistent column of tier-1 rows. Each needs an `install` plan, a `detect`, and a canary fixture (a realistic before-state of the files, from `research/B-ide.md` and current docs, verified against the current release when the app can be installed headless).

| Target | Strategy | Key placement |
|---|---|---|
| Kilo CLI and Kilo Code (VS Code, JetBrains) | PatchedFile `provider.kenari` in the config file Kilo itself writes, gateway URLs | a literal copy of the child key in `auth.json` (in the option instead, replacing it, where the file kenari patches already has a `provider.kenari.options.apiKey`), or a paste with `kilo providers login -p kenari` (refused when such an option exists, since a pasted key could not beat it; a key option in any other global config file refuses the setup) |
| Cline (VS Code) | PatchedFile `providers.json` (`providers.kenari`; `updatedAt` volatile) | literal |
| Zoo Code | OwnedFile import JSON + PatchedFile VS Code `settings.json` key `zoo-code.autoImportSettingsPath` | literal in the owned file |
| Zed | PatchedFile `settings.json` `language_models.openai_compatible.kenari-zed` (+ `anthropic_compatible.kenari-zed-messages`) | paste only: the key goes in Zed's keychain, `settings.json` cannot hold one |
| Copilot in VS Code | PatchedFile `chatLanguageModels.json` of every VS Code build that has the Copilot Chat extension installed (vendor `customendpoint`, group `Kenari CLI`) | literal `Authorization` header with consent (offered first), or a paste |
| Junie CLI | OwnedFile `$JUNIE_HOME/models/kenari-<model>.json` | literal in each profile with consent, or `${KENARI_JUNIE_KEY}` from the environment |
| OpenClaw | PatchedFile `openclaw.json` (`models.providers.kenari = { "$include": ... }`) + OwnedFile `kenari-provider.json`; JSON5 is refused | literal in the provider file with consent, or `${KENARI_OPENCLAW_KEY}` from the environment |
| Goose (desktop) | OwnedFile `custom_providers/kenari*.json` in the real config directory | literal `Authorization` header with consent, or a paste into the app (its keyring, `KENARI_GOOSE_KEY`) |
| Continue (frozen) | OwnedFile `~/.continue/models/kenari-cli.yaml` (`config.yaml` is never edited) | literal |
| Claude Code Router | DeepLink `ccr://provider?manifest=...` (the M0 well-known manifest) | paste in CCR; no key in the link |

This table is the plan as it shipped; DESIGN §13 has the detail and the version each target was read or run against.

"Verify" items are checked against the current release by the target's implementing agent; the answer goes into the target's module doc and its smoke page. A target whose model list is static gets the catalog rendered at install time and refreshed by `sync`.

## D4. Commands

- `kenari setup [h...] [--persist] [--yes] [--plan] [--use-login-key]`: log in if needed, detect, choose harnesses and models, show the grouped plan (DESIGN §7: "will run through kenari", "will be configured in place", "needs a manual step"), then apply. For launch-capable CLIs, setup saves `configure` choices and offers a shim (D5); `--persist` instead installs the persistent target where one exists. Every write is shown before it happens; `--plan` stops there.
- `kenari sync [h...|--all] [--plan] [--force] [--yes]`: re-render every installed target from the live catalog; three-way drift detection (DESIGN §5.6): a target the user edited inside kenari's keys stops with a diff, never overwrites. Re-mints and rewrites copies for orphaned or revoked children. New plain-text copies are written, with a notice, only in a directory a recorded copy is in; a new place (a new VS Code build) needs `setup` and its consent, and sync says so. `--yes` answers the consent question of a setup that recorded no placement.
- `kenari remove <h...|--all> [--plan] [--force]`: the manifest-driven write-ahead undo that exists (R26), then revoke the child key, then forget it. Byte-identical restoration is the exit criterion.
- `kenari doctor [h] [--json]`: each check is a line with ok, warn or fail, and an exit code that is non-zero on any fail. Checks: logged in and the key valid; gateway reachable per protocol (a `GET /v1/models` and a tiny free-model request only with `--probe`); catalog cache fresh; each installed target present, unchanged since kenari wrote it or drifted (with what to do), its key copies private, its child key active on the server, and the keys of the person's own that it holds for restore; pending revokes and pending forgets; keys the server lists for this machine that no record knows (`--revoke-unrecorded` revokes them after a confirmation listing their labels); shims installed and ahead of the real binary on PATH; each detected harness's version against its tested range; keychain usable; the router self-test.
- `kenari env [--harness h] [--shell ...]`: unchanged without `--harness` (no secrets). With `--harness`, for a launch-capable harness it refuses and recommends `kenari shim install h` (R90: a shell export would hand the harness a real key); for a target of D2 case 1 it prints the export of that target's child key. It asks nothing: the consent was the `Apply this?` of `setup`, and the record has to say the target reads that variable.
- Bare `kenari` with no config: runs `setup` on a terminal, prints `status` otherwise.

## D5. Shims

`kenari shim install <h...>` writes `~/.kenari/bin/<binary>` (POSIX `sh` script, a `.cmd` on Windows: PowerShell runs it, and a `.ps1` beside it would be found first and refused under the Restricted execution policy) that runs `kenari run <h> -- "$@"`, so a plain `opencode` goes through the router. `kenari shim remove` deletes them. Rules:

- Only for launch-capable harnesses. Recorded in the manifest as owned files.
- The launcher resolves the real binary with every shim directory removed from PATH, and the shim sets `KENARI_SHIM=1`; a launch that finds `KENARI_SHIM` already set in its own environment while resolving to a shim refuses with a clear loop message.
- kenari never edits shell profiles in M4. `shim install` prints the one line to add for the detected shell, and `doctor` checks PATH order.

## D6. Fake gateway and tests

- `kenari-fakegw` implements the three `/v1/account/keys` endpoints with the server's rules (cli-login only, the cap, the label, 404 for foreign ids), with a flag to start the login key as a dashboard key.
- Every target gets: plan snapshots on fixtures (rich, sparse, empty catalog), `setup` then `remove` byte-identical on its canary HOME fixtures (including a HOME where the user already has their own providers and comments), drift tests (user edited inside and outside kenari's keys), and the secret-copy rules (no key outside recorded copies; `remove` and `logout` purge).
- e2e: `setup --persist` then `sync` then `remove` through the binary against the fake gateway, asserting the server-side child lifecycle.
- Real-app smokes where an app runs headless on Linux (Kilo CLI, Junie CLI, OpenClaw, Goose CLI reading the desktop provider): after `setup --persist`, a plain invocation reaches the fake gateway with the child key. GUI-only targets get the file-level canary only.

## Work split

1. `m4/platform`: D1, D2 machinery (consent, secret copies with child keys), D4 commands, D5, D6 fake gateway and e2e.
2. `m4/targets-a`: Kilo (CLI and IDE), Cline VS Code, Zoo Code, Continue, CCR.
3. `m4/targets-b`: Zed, Copilot VS Code, Junie, OpenClaw, Goose desktop.
4. Lenses, fix round, verification, merge.

## Integration decisions (after the platform and both target groups)

| # | Decision |
|---|---|
| M4-1 | **Volatile owned keys.** `Op::Patch` can mark an owned key volatile: the app itself rewrites it in normal use (Cline's `providers.kenari.updatedAt`). A change to a volatile key is not drift: `sync` rewrites it, `remove` removes it with the rest of kenari's keys, and neither stops. Any other change inside kenari's keys still stops with the diff. Cline (VS Code) marks `updatedAt`; each target module reviews whether its app re-stamps anything else. Tests: Cline re-stamps then `sync` and `remove` succeed byte-identical to the before-state; a non-volatile edit still stops. |
| M4-2 | **An unnamed `setup` skips a target whose plan fails** and says why on its own line ("skipped Zoo Code: ..."), then carries on with the others; the exit code is 0 only when nothing was skipped for an error (a target skipped because the user declined is not an error). A target the user named fails the command as today. |
| M4-3 | **The consent prompt and plan collapse many files in one directory** into one line ("72 files under ~/.junie/models/, kenari-*.json"), with `--plan` and `--json` still listing every path. |
| M4-4 | **A harness found without its program is grouped "will be configured in place"** when it has a persistent target, and "needs a manual step" when it has neither a program nor a target; `kenari <h>` for it says there is no program to start. One rule in `setup.rs` covers Kilo, Goose desktop and every later case. |
| M4-5 | **Persistent files carry no attribution header.** The child key's label already names the tool and host, and a version in the file would make every kenari upgrade rewrite it. Targets-a's Kilo, Cline, Zoo and Continue stop writing `X-Kenari-Client`. |
| M4-6 | **Structural merges are one pass.** `kenari-edit`'s `Edit::Merge` applies a whole object in one parse-and-render, not one re-read per leaf; a test pins a 500-model merge under one second in debug. Kilo may go back to merging instead of `Set` where that preserves more of the user's file. |
| M4-7 | **Small items.** `docs/m4-platform.md` §9 no longer says Kilo has no persistent setup. The router test `requests_on_a_kept_alive_connection_count_as_one_connection` is made deterministic (it flaked once under load). |
