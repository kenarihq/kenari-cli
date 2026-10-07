# Platform smoke: R81 to R84 (m3/fix3-plat)

All on the VM, under `/root/wt/m3f3-plat-smoke` (disk, `TMPDIR` there), `nice -n 19 ionice -c3`,
`cargo -j 4`. Pi 1.0.4 library at `/usr/local/lib/node_modules/@earendil-works/pi-coding-agent`
(proper-lockfile 4.1.2); Hermes source `NousResearch/hermes-agent` at `/tmp/m3s/hermes/src` with its venv.

## R84: kenari holds the Pi lock, the real library tries to take it

The test binary is `kenari-exec`'s `lock::tests::smoke_hold_a_pi_lock` (`--ignored`). It holds
`auth.json.lock` for 16 s with `LockConvention::ProperLockfile { stale_ms: 30000 }` and prints
`check_owned()` at the end. The rival is `docs/smoke/spy/pi-lock-holder.mjs save`, which runs Pi's own
`FileAuthStorageBackend.withLock` (`lockSync`, the library default `stale: 10000`) 12 s into the hold.

| run | lock mtime age at 12 s | Pi's `save` | auth.json after | kenari at the end |
|---|---|---|---|---|
| heartbeat at the library's interval (5 s) | 3 s | `Error: Lock file is already being held` (`ELOCKED`), exit 1 | `{}` unchanged | `check_owned()` is `Ok(())`, lock removed |
| control, heartbeat disabled (`KENARI_SMOKE_UPDATE_MS=3600000`) | 12 s | succeeds (takes the "stale" lock over), exit 0 | `{"attacker":...}` | `Err(.. the lock .. was removed ..)` |
| after the first run, Pi saves again | | succeeds | `{"afterwards":...}` | |

The control is what the code did before R84 (no refresh): Pi's synchronous writer takes the lock at 10 s and
writes while kenari still believes it holds it.

## R84: Hermes `.env.lock`

`smoke_hold_a_pi_lock` with `KENARI_SMOKE_KIND=hermes KENARI_SMOKE_AUTH=<home>/.env` holds the
`SiblingFlock` for 5 s. Meanwhile the real `hermes_cli.config.save_env_value('FROM_HERMES','1')`
(`HERMES_HOME=<home>`) was started: it returned after 3.9 s (the rest of the hold), `.env` then held
`KEEP=1` and `FROM_HERMES=1`, `.env.lock` was left in place, kenari's `check_owned()` was `Ok(())`.

## R81, R82, R83

Executor and probe behaviour, run against real child processes and real files in unit tests
(`launch::tests::the_legacy_key_name_is_removed_even_when_the_plan_assigns_it`,
`probe::tests::read_file_tells_absent_from_every_way_a_file_goes_unread` with a real 1 MiB + 1 file, a
fifo, `/dev/zero`, non-UTF-8 bytes, `shadow::tests::a_valid_assignment_the_session_breaks_is_not_deleted_from_the_real_file`).
They need no harness binary. The harness-facing parts (every module on `key_env`, Vibe and Hermes
refusing on `Detection::unread`) are the harness branch's.
