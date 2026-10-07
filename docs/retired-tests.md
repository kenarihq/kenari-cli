# Retired and re-homed JS test cases

DESIGN.md §11.2: every case of the Node CLI's suite is ported under its own name (in
snake_case, with its lesson comment) or listed here with the reason. This file is
organised by Rust crate; each milestone branch adds its own section.

## kenari-router (`crates/kenari-router`)

Ported in `tests/v2_router.rs` (all 20 behavioural cases of `test/v2-router.test.js`),
`tests/contract.rs` (the three router cases of `test/contract.test.js`) and the unit
tests in `src/claude/tests.rs` and `src/hooks/tests.rs` (`claudeRoutesEverySlot needs
every slot, not just one` and `grokRoutesEverySlot` from
`test/v2-runtime-supervisor.test.js`).

| JS case | Status | Why |
|---|---|---|
| `router isolates native and Kenari model, auth, headers, and token rewrites` | ported, one assertion retired | The case also asserted that `max_tokens` 32000 became 128000 through a `compatibility` rule. `src/cli.js` never passed `compatibility` to `startRouter` (it is not in `routerOptions`), so the rule never ran outside this test. It is not ported; the Rust case asserts the Kenari body keeps `max_tokens` untouched. If the gateway ever needs the raise, it is a hook, not a router option. |
| `router child exits when wrapper parent IPC closes` | retired | There is no child process: the router runs on a thread of the `kenari` process. Its lifetime is the `RouterHandle`'s. Replaced by `dropping_the_handle_stops_the_router` and `shutdown_closes_open_connections_including_a_stream_in_flight` in `tests/transport.rs`. |
| `router child strips eval-only parent arguments` | retired | It tested `sanitizeForkExecArgv`, which exists only to fork a Node child. Nothing to port. |
| `Claude adapter only detects installation and never edits settings` (`test/claude.test.js`) | not a router case | Harness detection. Belongs to `kenari-harnesses` (`Harness::detect`), where the M3 port covers it. |
| `Grok adapter only detects installation and never edits config` (`test/grok.test.js`) | not a router case | Same. |
| `Codex adapter only detects installation and never edits config`, `Codex catalog uses gateway reasoning options, including explicit empty options` (`test/codex.test.js`) | not router cases | Detection and the rewrite of Codex's `model_catalog_json` are harness plan work (`kenari-harnesses`, `LaunchPlan::temp_files`). The router only serves the Grok model list. |

`test/claude.test.js`, `test/grok.test.js` and `test/codex.test.js` contain no remap
cases. The Claude remap matrix lives in `test/v2-router.test.js` and is ported in full,
at two levels: through the real proxy (`tests/v2_router.rs`) and as pure functions
(`src/claude/tests.rs`, which adds every request class, `best`, `opusplan`, the `[1m]`
marker and the all-Kenari family map).
