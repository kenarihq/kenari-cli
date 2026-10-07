# M1 review: decisions and fix list

Review of `m1/integrate` by six lenses on 2026-10-07: Fable and Astra, each over core, edit, and exec+fakegw. The raw reports are local only (`.review/`, git-ignored). Below are the orchestrator's decisions, which are authoritative for the fix round. Every finding is either addressed here or refuted with a reason.

## Design decisions taken from the review

| # | Decision | Why |
|---|---|---|
| R1 | **The key never goes on argv or into a URL**, including in `Op::Run`, `undo` and `Op::OpenUrl`. The executor rejects `KEY_PLACEHOLDER` there at validation time. Harnesses whose CLI only takes the key as a flag (Cline `auth -k`) use PatchedFile instead. | `ps` and browser history exposure (Astra exec 1, 11; Fable exec 7) |
| R2 | **The manifest stores values with `KEY_PLACEHOLDER`, never the key.** Drift and revert substitute the current key at compare time. Backups of files listed in `secret_copies` are recorded as secret copies of kind `backup`. `kenari remove` and `kenari logout` purge them. | Astra exec 13 |
| R3 | **The persistent editor's contract is narrowed to what the plans need.** Ownership is per object key. Arrays are addressed only by `Edit::Upsert`, with identity = the `key` field's value (never an index or content). Index pointers and `-` are rejected in `apply`. `Edit::Remove` is rejected by `apply`; it is allowed only in `ShadowContent::Merge` (temporary copies). Parents kenari creates carry an explicit `created_parent` flag. TOML `Set` over an existing table kenari did not create is refused with a clear error. Edits under dotted-key tables are refused. | Removes whole bug classes instead of patching them (Astra edit F2–F5, F7, F8, F10; Fable edit 2) |
| R4 | **One safe-write module in core, `kenari_core::fsx`**, used by core and exec: unique `create_new` temp files with random suffixes, refuses symlinked destinations, private mode or keeps the existing mode per call, a Windows retry on PermissionDenied and raw errors 32/33, and tightens directories kenari owns to 0700 (never arbitrary ancestors). All other atomic writers are deleted. | Fable core 1, 7; Astra core I1, I2, R2, T1; Astra exec 4 |
| R5 | **Key-shaped text is redacted** (`kn-` plus 8 or more chars → `kn-****`) by `kenari_core::redact`, applied: in `Error` construction for gateway and edit messages, in the CLI's error printer, in `--json` error output, and on fakegw recorded headers. TOML parse errors are built from span and message, never from `TomlError`'s Display. | Fable edit 1; Astra edit F1; Astra core I3; Astra exec 19 |
| R6 | **`kenari logout` clears every store** (`credentials::clear_all` reports per store). `default_store` is only the login write target. | Astra core D1 |
| R7 | **Login cancellation is checked after the token exchange**, and a cancelled login never returns `Ok`. The Ctrl-C handler only sets the flag; there is no `process::exit` in a process-wide handler. | Astra core R3; Fable core adjacent |
| R8 | The embedded snapshot is used **whenever no usable cache exists** (labelled). DESIGN §6.2 is updated to say so. | Astra core S2 (policy clarified, not code) |
| R9 | `rust-version = "1.88"` (keyring 4.2 requires it). | Astra core S1 |
| R10 | **Shadow writeback never deletes user data.** Conflict files get unique names (`<name>.kenari-conflict-<utc>`). A failed writeback moves the run dir to `<state>/recovery/<id>/` (never swept) and prints its path. | Astra exec 6, 7 |
| R11 | **Run dirs are created under a temporary name, locked, then renamed into place.** The sweeper holds the lock through deletion. | Astra exec 9 |
| R12 | **Rollback compares the current file with the recorded post-image hash before restoring.** On divergence it reports a conflict and leaves the file alone. Stale cleanups are in the rollback journal. The manifest destination is preflighted before any mutation. | Astra exec 5, 10 |
| R13 | **One `run_with_timeout(SpawnTarget, Duration)` in `probe.rs`**, with one deadline covering exit and pipe drain, and bounded output. It is used by probe and install. | Astra exec 14; Fable C5 |
| R14 | **Windows `.cmd`/`.bat` are spawned through std `Command` directly** (Rust std escapes batch arguments and refuses unsafe ones). There is no hand-built `cmd.exe` line. Install `Run` resolves programs through the same resolver, with own-shim exclusion. | Fable exec 1, 2; Astra exec 2 |

## Fix list by owner

### FX-core (`crates/kenari-core`, plus CLI call sites if signatures change)
1. R4: add `fsx` and delete `paths::write_private_atomic` and `create_private_dir` and the credentials copies. Config, catalog cache and credentials use `fsx`. Fix the test that pinned symlink following.
2. R5: add `redact` with tests. Gateway `check` and `exchange_cli_code` errors are capped at 200 chars, redacted, and end with a fix hint.
3. R6: `credentials::clear_all`, plus a vault round-trip test that verifies the written secret (Astra V1). Keychain errors other than "unavailable" get recovery guidance (Astra K2).
4. R7: login cancellation after exchange, the ctrlc handler only sets a flag, and io errors in login get context.
5. Delete `config::migrate_v2` (keep `read_v2`, `archive_legacy`). Grok v2 compatibility compares mode and model only, not effort, matching `/root/repo/kenarihq/cli/src/config.js:95-96` (Astra K1).
6. Widen `ApiKey::parse` to `[A-Za-z0-9_-]{8,}` after `kn-` (Fable core 4: refuted for today's keys, which are 48 hex chars per `engine/src/auth/keys.rs`, kept as hardening).
7. `login::current_os` → `RealEnv.os()`. Move the test modules of config.rs, login.rs and catalog.rs to sibling `tests.rs` files. `EMBEDDED_BUILT_AT` comes from one const shared with the `include_str!` path.
8. R8 doc and R9 manifest.

### FX-edit (`crates/kenari-edit`)
1. R3 in full, with tests for every refused shape (index pointer, `-`, Remove, Set over a foreign TOML table, dotted-key parent) and for `created_parent` drift. Delete the code made dead by R3 (array index ownership, remove-trivia restoration, table raw restoration).
2. R5: TOML errors from span plus message.
3. `Applied::merge` carries every field of the later change (Fable edit 3), with a test.
4. Make `pointer` public, and add `pub fn apply_value(&mut serde_json::Value, &[Edit]) -> Result<(), EditError>` with ShadowHome semantics (Set, Merge, Remove, Upsert on a plain value, strict pointer parsing) for exec to reuse.
5. C5: drop the `kenari-core` dependency, the dead branch at syntax.rs:219-221, the `is_removal` helper, and the toml `raw()` clone. Mixed EOL in JSONC uses the dominant ending like TOML (Astra F9). A literal `-` object key is no longer special for objects (Astra F10). Property tests cover replacements and upserts (Astra F11).

### FX-exec (`crates/kenari-exec`, `crates/kenari-fakegw`, `crates/kenari` CLI)
Runs after FX-core and FX-edit land.
1. R1, R2, R10, R11, R12, R13, R14 in full.
2. Secret paths are forced to 0600 after every write, including into an existing 0644 file (Fable exec 3, Astra exec 3).
3. Ownership is checked before the identical-content shortcut (Fable exec 8, Astra exec 8). Secret copies of retained ops are kept (Astra exec 12).
4. SIGINT and SIGHUP are not forwarded when they originate from the controlling terminal (Fable exec 6).
5. Use `fsx` (R4) everywhere. Delete store's own atomic writer. Shadow merges use `kenari_edit::apply_value`, and the shadow pointer engine is deleted. Derive `Deserialize` on `kenari_plan::Format` and delete `FormatRecord`. One `file_err`, one `process_env`. Delete `Action::Skipped`, `OpRecord::path`, `FileLock::target` and the stale slice comments. Split test modules out of shadow.rs and launch.rs.
6. Non-Unicode env values are kept (`OsString`) (Astra exec 18). Launch and store io errors name a next step (Fable exec 9, Astra exec 17).
7. Install tests through the real `KenariEdit`: one per public function, with JSONC containing comments, a nested Merge, an Upsert, drift, rollback and a manifest reload (Fable exec 4, Astra exec 15). Shadow merge tests through the real codec for JSON and TOML.
8. fakegw redacts `authorization` and `x-api-key` in recorded headers (Astra exec 19).
9. The CLI uses `clear_all` for logout and `redact` in its error printer and `--json` errors.
