# M4 review: decisions and fix list

Lenses on `m4/integrate` (ad2a4ff): Fable (`.review4/fable.md`, F1 to F9), Opus on the platform half (`.review4/opus-plat.md`, P1 to P13) and on the targets half (`.review4/opus-targets.md`, T1 to T12), Astra on a6api, platform (`.review4/astra-plat.md`, A1, A2) and targets (`.review4/astra-targets.md`, AT1). The reports live in the integrate worktree, not in the repo. Every earlier decision still binds.

## Keys and consent

| # | Decision (sources) |
|---|---|
| M4-8 | **A key is printed only to a terminal, at one choke point** (F1). `show_paste_key` itself refuses when stdout is not a terminal, whatever path reached it (setup, sync after logout and login, any later caller), and says to run the command on a terminal. Test: logout, login, `sync` of a paste-placed target with stdout piped prints no key. |
| M4-9 | **Sync never widens consent** (P1). The record keeps the placement chosen and the consent given even when the plan wrote nothing (empty catalog). Sync uses the recorded placement; a record with none asks on a terminal and otherwise stops with the flag to pass. Nothing defaults to `Literal`. Test: setup with an empty catalog, decline the copy, then sync with models: no plain-text copy. |
| M4-10 | **Sync never carries the login key forward** (P2). A `KeyKind::Login` target, synced after a browser login, gets a child key minted for it (with the copy consent it already gave); if no child can be minted, sync stops and gives the same advice as `doctor`. The login key is written by `--use-login-key` at setup only. |
| M4-11 | **Child-key bookkeeping never loses a key** (F2, P3, A1). (a) A mint whose recording fails is revoked; a revoke that fails goes to `pending_revoke` with the child id; the message says which happened. (b) A pending revoke needs the parent login key, so an offline `logout` keeps the login key in a separate "retiring" slot used only to finish pending revokes, says so plainly, and deletes it when the last revoke succeeds; `kenari logout --forget-now` drops it at once and lists the children by label to revoke from the dashboard (revoking the login key there cascades to them). (c) `forget` deletes the stored secret first and the manifest record last; a failed secret delete leaves the record marked `forget_pending`, retried by the next command and listed by `doctor`. |
| M4-12 | **One store per child secret** (P4, A2). The manifest records which store holds each child's secret; reads go only there; writing clears the other store; `remove` and `logout` purge both. The unit test that pins "the keychain wins" is replaced. |
| M4-13 | **A key the user already had in a slot kenari replaces is a secret** (T7). R20's restore value is kept in the credential store (referenced from the manifest by id), never in `manifest.json` in plain text; `doctor` lists it as the user's own key held for restore; `remove` restores and then deletes it; `logout` keeps it and says where. The Cline fixture gets a realistic key so the test can see it. |
| M4-14 | **A key in kenari's slot that is not kenari's child is the user's** (T8). The recorded child fingerprint tells a rotation (our previous child) from a value the user pasted: the latter is drift, so `sync` and `remove` stop and say so, never overwrite or delete it. |

## Targets

| # | Decision (sources) |
|---|---|
| M4-15 | **Kilo uses the child key and nothing else** (T1). The persistent provider entry names no environment variable (`env: []`) and replaces an existing `options.apiKey` (restored by `remove`), in both placements (amended by M4-44: the paste placement is refused when an `options.apiKey` exists; extended by M4-43: every global config file is looked at). The precedence of `auth.json`, `options.apiKey` and env in Kilo 7.8.x is verified on the real CLI and written in the module doc, with a test for each. A `kenari kilo` launch after a persistent setup is verified on the real CLI to reach the router with the stand-in (R90 still holds). |
| M4-16 | **A persistent target writes only where its app is present** (T2). Copilot: only VS Code builds where the Copilot Chat extension is installed; Kilo: the CLI or the extension present, not leftover files. A build without it is skipped with a note. |
| M4-17 | **Goose's paste step leaves sync and remove working** (T3). Find exactly what Goose rewrites when the key is pasted (real Goose 1.54); make those fields volatile if they are kenari's, or change the flow so Goose does not rewrite kenari's file; the plan says what will happen. Test: the documented paste step, then `sync` and `remove` succeed and `remove` revokes. |
| M4-18 | **Guides never send a persistent target to the login key** (AT1, T10). The Goose guide points at `kenari setup --persist goose` and `KENARI_GOOSE_KEY` holding the Goose child key; the Kilo module doc describes what persistent setup writes. A registry test: no persistent guide tells the user to put `KENARI_API_KEY` or the login key into a tool. |
| M4-19 | **Limits are written only when published and positive** (T4, T5). A zero or missing context or output limit is not written (Junie, Zed, Copilot, OpenClaw, Goose); where a target requires one, it uses its documented default with a notice (as Zed and Copilot do today). A kenari-owned limit field that no longer applies is removed, not left from the previous model (Cline). |
| M4-20 | **No advice that copies the key** (T9). Verify on real OpenClaw 2026.9 what `openclaw models set kenari/<id>` does to the `$include`; if it inlines the provider (and so the key), the advice changes to something that does not (kenari sets the default model itself, recorded and removed like the rest). |
| M4-21 | **CCR needs a version that handles the link** (T11). Detect the CCR version from its installed package; an older or unknown one goes to "needs a manual step" and no key is minted. |
| M4-22 | **A GUI target's path does not depend on the shell** (T12). Relative XDG values are ignored (the XDG spec requires absolute paths); a shell-only override (`CLINE_DIR`, `CONTINUE_GLOBAL_DIR`) is honoured only where the extension itself reads it, which the module doc cites; otherwise the default location is used and a differing override is warned about. No "bug in the harness module" error for user input. |
| M4-23 | **Smoke key searches cover the apps' own files** (T6). The drivers search every file the app may write (its logs, sessions, databases), binary files included (`grep -a`), and the module docs claim only what was searched. |

## Platform

| # | Decision (sources) |
|---|---|
| M4-24 | **Unrecorded children are visible** (P5). `doctor` lists server children labelled for this host that no record knows; `kenari doctor --revoke-unrecorded` revokes them after a confirmation listing their labels. |
| M4-25 | **Sync does not spread copies silently** (P6). New files inside a directory the setup consent named (a new Junie model) are written with a notice; a new app install (a new VS Code build) needs `setup` and its consent, and sync says so. |
| M4-26 | **Logout revokes with the parent key** (P7): the stored login key, whatever `KENARI_API_KEY` says. |
| M4-27 | **A failed install leaves no directories it made** (P8). |
| M4-28 | **Manifest version is bumped** (P9) and a manifest newer than this binary is read-only to it, with a message to update kenari. |
| M4-29 | **Windows shims are `.cmd` only** (P10); the `.ps1` is dropped (PowerShell runs `.cmd`; a `.ps1` beside it fails under the Restricted policy). |
| M4-30 | **No network on the launch path** (P11). The pending-revoke and forget-pending retries run in `setup`, `sync`, `remove`, `doctor`, `login`, `logout` and `status`, never in a launch or a shim. |
| M4-31 | **Key copy modes are checked** (F3). `doctor` warns when a recorded key copy is readable by others; `sync` restores the mode. |
| M4-32 | **One kenari at a time per target** (F4). Mint, install and record for one target run under a per-target lock (the R75 lock machinery). Test: two concurrent setups of one target end with one live child, recorded and in the file. |
| M4-33 | **Volatile pointers are leaves** (F5): a registry test requires every volatile pointer to address a scalar in the value kenari writes. |
| M4-34 | **Messages** (F7, F8): after sync re-mints an `Env`-placed child it prints the re-export command; the logout warning lists login-key copies separately as still-valid whole-account keys. |
| M4-35 | **Docs and hardening** (F6, F9, P12, P13). `docs/m4-spec.md` D3 and D4 match the code; DESIGN §8 matches the child-key design; the Junie smoke note is updated; a registry test: a launch-capable harness never offers an `Env` placement. The fake login key in the smoke drivers stays (it is the fake gateway's) with a comment saying so. |

## Verification round (Astra on m4/fix-merged)

Reports: `/root/wt/m4v2/.rv/astra-v-plat.md` (findings 1 to 6 and notes), `/root/wt/m4v2/.rv/astra-v-targ.md` (findings 1 to 4).

| # | Decision (source) |
|---|---|
| M4-36 | **A held key stays tracked until it is deleted** (plat 1). Releasing a held key that fails (in `remove` or in a rollback) records it as `held_pending_release`, retried like a pending forget and listed by `doctor`; nothing discards the error. |
| M4-37 | **Every child-lifecycle change is identity-safe and serialised per target** (plat 2 and the notes on remove and logout). Pending-forget retries, `remove`, `logout` and `sync` take the target lock, re-read the record under it, and act only on the child id they meant to act on: a record whose child id changed is left alone. Test: a forget retry interleaved with a setup that installs a new child keeps the new child recorded. |
| M4-38 | **Retiring login keys are kept per parent** (plat 3). Each retiring key is stored under its fingerprint, each pending revoke records its parent's fingerprint, and a retiring key is deleted when its own last revoke succeeds. Test: two offline logouts of different parents, then both sets of revokes complete. |
| M4-39 | **A newer manifest stops cleanup before any side effect** (plat 4). The version check runs before any retry, revoke or delete; with a newer manifest no command mutates credentials, the server or the manifest. |
| M4-40 | **An unavailable keychain is not a successful delete** (plat 5) when the record says the secret is in the keychain: the delete fails, the record is marked `forget_pending`, and the retry happens when the keychain is back. |
| M4-41 | **A restored secret keeps its record consistent** (plat 6): restoration after a failed recording writes the old key back to the store its record names (or updates the record), and a restoration failure is reported, never discarded. |
| M4-42 | **A volatile pointer must exist and be a scalar kenari writes** (plat note on M4-33); an absent pointer is refused like an object. |
| M4-43 | **Kilo looks at every global config file it merges** (targ 1, 3). Detection reads every file in Kilo's global config directory that Kilo loads; one that sets `provider.kenari.options.apiKey`, a string or an explicit `null`, other than the file kenari writes, refuses the setup naming that file (kenari does not edit a second file of the person's); an explicit `null` in the written file is replaced like a string. Project-level config is the person's repository and out of scope for a persistent target, which is not a kenari launch; the module doc says so. |
| M4-44 | **Approved deviation:** Kilo refuses the paste placement when the person's own `options.apiKey` would beat a pasted key (targ 4); the plan says how to go on. M4-15's "both placements" is amended to this. |
| M4-45 | **Copilot means the extension is installed** (targ 2): an `extensions.json` entry or a bundled Copilot package in the build; leftover `globalStorage` or `chatLanguageModels.json` alone does not count. |
