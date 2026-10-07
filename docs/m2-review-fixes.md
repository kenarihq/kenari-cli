# M2 review: decisions and fix list

M2 (router, Claude/Codex/Grok modules, launch and CLI wiring) was reviewed by six lenses on 2026-10-07: Fable and Astra over router, harness and wire. The raw reports are in `.review2/` (git-ignored, local). Every finding is addressed below or refuted with a reason. R1 to R33 (docs/m1-review-fixes.md) still bind.

## Decisions

| # | Decision |
|---|---|
| R34 | **Native-route credential guard (Critical).** On a native route the router answers 401 without forwarding if any header value contains the current Kenari key (exact match, any header) or any auth header (`authorization`, `x-api-key`, `api-key`, `anthropic-api-key`, including repeated values) carries a `kn-` key-shaped token. The message names the harness and the fix: log the harness in with its own provider credential, or route that slot to Kenari (`kenari configure <id>`). Guides never suggest logging a harness in with a Kenari key while slots stay native. |
| R35 | **No ambient key in children.** The executor removes `KENARI_API_KEY`, and any variable whose value equals the current key, from every child environment: launch, probe and install commands. The key is added only by an explicit `EnvValue::Key`. |
| R36 | **One redaction boundary for output.** `describe_launch`, `describe_install`, every `--json` document and every human line the CLI prints pass through `kenari_core::redact`. The router redacts `requested` and `gated` in effort events, and `status` redacts effort records on display. |
| R37 | **Invalid JSON is a 400, not a native route.** A request with a non-empty body that fails to parse as JSON (including serde's depth limit) is answered 400 `request body is not valid JSON` when its content type is JSON or absent. |
| R38 | **Effort change gate and publication are atomic.** The event is sent while holding the per-model gate lock (`try_send` never blocks). |
| R39 | `KENARI_ALLOW_HTTP=1` is honoured by the router with the same rule as `Gateway::parse`. Without it the error names the flag. `RouterError` hints are per variant. |
| R40 | Router hardening: trace records the path without its query. 502 bodies hint at proxies or firewalls and `--trace`. The accept loop backs off 50 ms on error. The upstream pool idle timeout is 90 s. The `/api/hello` narrowing is documented in `docs/retired-tests.md`. The twelve JS `Claude remap: *` cases are ported under their names, with the capitalised `Plan` header. |
| R41 | **Grok slots compare mode and model only.** When main and subagents pin different efforts on the same model, main's effort is the pin, and a notice names the dropped subagents effort. `configure grok --subagents-effort` applies to main when main has none, else it is refused with a message. |
| R42 | Codex fails closed when nothing routes and no native catalog exists, with the JS error. The unsafe-override guard also matches `-c=...` and `--config=...` in every spelling. |
| R43 | **Unknown `[harness.<id>]` keys are errors** (DESIGN §9), validated against `Harness::options()` before any plan is built. The error names the key and lists the accepted ones. |
| R44 | **`Harness::tested()` returns `Option<VersionReq>`.** `None` means not yet verified, and launch warns "not yet verified by the canary". Ranges have an upper bound (below the next minor) and say "initial range, widened by the canary (DESIGN §10)". |
| R45 | **Detection depth.** `Harness::detect(probe, Depth::Quick | Depth::Full)`. Quick is binary plus version (status, harnesses, configure picker). Full also fills `Detection.extra` (launch only). `Probe::output` takes a byte limit. Codex's catalog probe uses 16 MiB and reports truncation as an error instead of "no catalog". |
| R46 | `hooks_config.effort_pins` is removed. The router derives pins from roles only. |
| R47 | Run validates `[defaults] model` and `small_model` only for harnesses whose plan uses them and that route to Kenari. An all-native launch ignores them. |
| R48 | Manifest pointers are placeholderized like member names (R20), so a key in a member name never reaches `Change.pointer`. |
| R49 | **CLI polish.** Config warnings are printed once per command. The trace file is created after the router starts. `status --check` restores the router self-test and native reachability probes for configured native slots (3 s each), human and JSON. Drain-thread warnings are collected and printed after the harness exits, never into its terminal. `configure` surfaces catalog source warnings and labels the embedded snapshot, `run` labels it too, and the picker uses the resolved preset. |
| R50 | **Test infrastructure.** The `script(1)` tests run only with util-linux `script`. The fake harness is rebuilt when its source is newer than the binary. |
