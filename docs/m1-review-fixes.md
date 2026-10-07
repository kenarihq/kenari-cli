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

## Round 2 (after the Astra verification pass, `.review/verify.astra.md`)

20 of the 34 Important findings were verified fixed. The rest, plus 4 new ones (N1 to N4), are decided here.

| # | Decision |
|---|---|
| R15 | **MSRV 1.89** (`aes` 0.9.3 and `uuid` 1.27 need it on the default Linux keychain path). The parked CI gains a job on exactly 1.89 (A1). |
| R16 | **Logout tries every store, always**, including the keychain when the file store is forced. `KENARI_CREDENTIAL_STORE=file` only selects where login writes and where resolution starts. Tests isolate the keychain with `KENARI_KEYCHAIN_SERVICE` (test-only override of the service name) (A2). |
| R17 | **Credential migration retries on its own.** It runs whenever a legacy `credentials.json` exists and no key is stored, regardless of `config.toml`. A CLI-level test covers a failing save to prove archival never precedes persistence (A3). |
| R18 | **kenari never chmods through a symlink.** `ensure_private_dir` on a symlinked dir checks the target's mode and warns instead of changing it (N1). |
| R19 | **Shadow writeback follows destination symlinks, deliberately.** It mirrors what the harness would do saving natively (dotfile managers symlink these files). This is documented in DESIGN §5.4 and the module doc. The test pins it as intended (A8, policy). |
| R20 | **The manifest may keep the user's own pre-existing values verbatim** (exact revert needs them). It is a private file (0600 in 0700). But **kenari's current key is replaced by `KEY_PLACEHOLDER` everywhere in the manifest**: `written`, `previous`, `previous_raw` and element ids. Any backup whose content holds a key-shaped string is tracked as `SecretKind::Backup`, declared or not. A backup that fails to purge stays recorded (`pending_purge`) even after the harness record goes, and `logout` and `remove` retry it (A12). |
| R21 | **Rotation tolerance applies only at locations whose recorded `written` contained `KEY_PLACEHOLDER`.** Any other key-shaped change is real drift (N3). |
| R22 | **The executor refuses the literal key or any key-shaped string** (`kn-` plus 8 or more `[A-Za-z0-9_-]`) in `Run` args, `undo` and `OpenUrl`, not only the placeholder (A6). |
| R23 | **Rollback treats a deleted file as divergence** (never recreates it), and keeps every key-bearing backup that a conflicted rollback still points the user to (A9). |
| R24 | **A run dir is never deleted once preservation was attempted.** `kept` is set before the rename. If the rename fails, the dir stays in place and its path is printed. A failed enumeration during writeback also preserves the run dir (A10). |
| R25 | **Conflict names are reserved exclusively** (`create_new` for files, `create_dir` for dirs, retry with the next suffix on `AlreadyExists`) and content is written into the reserved path, never by rename-over (A11). |
| R26 | **`remove` is write-ahead.** The harness record is marked `removing` and saved before any undo. Each completed undo is checkpointed. A re-run resumes idempotently. A final-save failure leaves a consistent "removing" record, not a stale "installed" one (N4). |
| R27 | **fakegw redacts the whole value of any credential header**, and any key-shaped string anywhere in recorded headers, path and `body_json` (recursively) (N2). |
| R28 | `Applied::merge` replaces a matching record in place **and drops superseded descendant records** under a re-written parent (A4). |
| R29 | **JSONC inserts into an empty container record the container's original raw text**, and revert restores it byte for byte (`{\r\n}` stays `{\r\n}`). The test that pinned the normalization is changed to assert identity (A5). |
| R30 | The Windows batch test asserts a successful launch and exact argument readback, including an empty argument, `&`, `>`, `%` and spaces in the path. It is still `cfg(windows)`, and CI runs it once the workflows are enabled (A7). |

## Round 3 (open, blocks the 1.0 release)

Astra's round-2 verification (`.review/verify2.astra.md`): A3, A5, A6, A7, A9, A11, N1, N2 and N3 are verified fixed, and A8 is accepted by R19. Still open, each a release blocker for 1.0 (nothing is released yet, so M1 merges to `main` with these tracked here):

1. A10: a failed preservation can still end with a sweep deleting the only session copy. Fixed in `kenari-exec` (R31).
2. G1: writing the preservation marker can truncate a symlink target. Fixed in `kenari-exec` (R31).
3. A12, G2: the current key can remain in manifest member names, or in a backup left untracked after a checkpoint failure. Fixed in `kenari-exec` (R32, R33).
4. N4: a resumed `remove` can repeat a non-idempotent undo or reject an already-completed patch. Fixed in `kenari-exec` (R33).
5. G4: key rotation rewrites the user's historical before-image. Fixed in `kenari-exec` (R32).
6. G3: key-only `Upsert` identities block normal removal. Fixed in `kenari-exec` (R32).
7. G5: the new directory warnings print unredacted text on stderr.
8. A4: overlapping child-after-parent histories in `Applied::merge` still give false drift.
9. A2 (test only): the forced-file logout regression must go through `clear_all` with `KENARI_CREDENTIAL_STORE=file` set.
10. A1 (test only): the MSRV CI job must read `rust-version` from `Cargo.toml` and fail on a mismatch.

### Round 3 decisions (`kenari-exec`)

| # | Decision |
|---|---|
| R31 | **Keeping a run directory is durable and never writes through a link** (A10, G1). `keep` marks the directory while it still holds the lock: first by renaming its own lock file to `<id>.keep` beside the directory (a rename needs no new inode and no data block, so it works on a full disk), then, if that fails, by making `.kenari-keep` inside it with `create_new`, which neither follows nor truncates a link at that name. Any entry at either path, a dangling link included, counts as a mark. The sweep looks for a mark before the lock and again once it holds it. When nothing could be marked and the rename failed too, the warning says a later kenari may delete the directory. A `.keep` whose directory is gone is removed by the sweep. |
| R32 | **The key is hidden in object member names, and the key a revert puts back is the one the file holds** (A12, G3, G4). `placeholderize` and `restorable` map member names like values, and rotation matching understands a placeholder in a name. A revert restores the user's own values with the key found in the file where kenari wrote it, and only without one with the key it was given, so a sync under a new key does not rewrite the before-image. When the key is only an upserted element's identity, it is found from the element whose identity and shape match. After a sync under a new key the manifest holds the user's old value with the old key in it verbatim, which R20 allows (it is the user's value and no longer kenari's current key). |
| R33 | **`remove` resumes without repeating or rejecting its own work** (N4, G2). The record gains `undo_started`, saved before an undo command runs and cleared when the op is popped or the command failed. A re-run that finds it set does not run the command again and says so (at most once, since whether it finished is not knowable). An undo command is not run at all when that record cannot be saved. A patch is recognised as already reverted when the file equals the recorded pre-image, or when every key kenari set is back to the user's value or absent, whatever else was edited in the file. A key-bearing backup taken by an undo whose checkpoint cannot be saved is deleted (the file is already reverted, and `remove` purges these anyway), and one that cannot be deleted is named in the error. |
