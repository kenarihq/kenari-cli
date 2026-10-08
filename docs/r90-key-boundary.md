# R90: the key never enters a third-party harness on a per-run launch

Status: spec, 2026-10-08. Owner of the design: the orchestrator. Implementation: branches `r90/platform`, `r90/harnesses`, `r90/smoke-*`.

## Why

The third M3 verification round (`docs/m3-review-fixes.md`, F1 and F2) showed two native features that disclose every secret in a harness's environment from a repository's own files:

- OpenCode substitutes `{file:/proc/self/environ}` in a project `opencode.json`, so an agent prompt can carry the whole environment to any provider the project defines (for example through `agent.title.model`).
- Aider loads a repository `.env` with python-dotenv after the key is in its environment, so `AIDER_ANALYTICS_LOG=./x-${OPENAI_API_KEY}.jsonl` writes the key into a filename.

R81's per-launch variable name cannot hide a value from the process that holds it. So the boundary moves: the harness process never holds the Kenari key at all.

## The rule

On a per-run launch (`kenari <harness>`, `kenari run`), no harness process is *given* the Kenari key: not in its environment, its argv, or any file kenari writes or links for it (a temp file, a shadow file, a mirror of its home). Every harness talks to the in-process router on `127.0.0.1`, authenticates with a per-launch **stand-in** credential, and the router alone attaches the key when it forwards to the gateway.

What a disclosure can leak after R90: the stand-in, which is valid only on the loopback interface, only for this launch, and dies when the session ends; and the router's local URL. Neither is a credential anywhere else.

What R90 does **not** promise (R91): a harness that can be made to read arbitrary files of the same user (OpenCode's `{file:...}`, a prompt-injected shell tool) can still read kenari's credential store, like every other secret of that user. Only an operating system boundary closes that, and kenari does not draw one. What kenari controls is what it hands over, and it enforces that: no shadow ever links, and no plan ever names, a path that is or contains kenari's config, state, cache or credential directory. The keychain store is the recommendation (DESIGN §8): on macOS the keychain item is bound to the kenari binary, so a harness cannot read it without a prompt. On Linux and Windows the secret store is readable by any process of the same user, and the docs say so.

Out of scope here (M4): persistent installs and plain invocations (`kenari env`, shims, IDE targets) cannot have a router. They use the per-tool child keys from M0 (`/v1/account/keys`), so a disclosed key is scoped to one tool and revocable. DESIGN §5.2 and §8 must say so.

## Platform (router, plan, executor)

1. **Router gateway mode.** A `RouterSpec` with `native_base: None` and the `passthrough` hook already sends every request to Kenari. Add caller authentication by stand-in: `RouterSpec::caller_auth: CallerAuth` with `CallerAuth::None` (today's behaviour, kept only for the router harnesses that use `capability_token`), `CallerAuth::Capability` (today's `capability_token: true`, migrate the field), and `CallerAuth::StandIn`. Under `StandIn` a request is forwarded only when one of `authorization` (Bearer, any case of the scheme), `x-api-key`, `api-key` or `x-goog-api-key` carries exactly the launch's stand-in (constant-time comparison); otherwise 401 `{"error":{"message":"..."}}`, nothing forwarded, nothing about the presented value in the response or the trace. Every auth header is stripped before forwarding and the key is attached as `Authorization: Bearer <key>` (the gateway accepts Bearer on every route, verified for `/v1/messages` on 2026-10-07).
2. **Path and query are forwarded as received** to the gateway origin (Goose's `base_path` form ending in `?` must keep working; Hermes's discovery probes may 404). No path allowlist: authentication is the stand-in, and the gateway answers what it does not serve.
3. **Attribution moves to the router.** The router adds `X-Kenari-Client` from the plan when the request does not already carry one; harness modules stop writing the header into their configs only where that would now duplicate it (keep it where a harness's own value is more specific, and say which).
4. **Bind** `127.0.0.1` only (never `localhost`, never `0.0.0.0`), port 0. The URL a harness gets is `EnvValue::RouterUrl { suffix }` or the matching `Part`, with the suffix from the module's `UrlStyle` (Root: empty, V1: `/v1`, Full: the full path).
5. **Plan validation in the executor (hard rule).** A launch plan that contains `EnvValue::Key`, `Part::Key`, a `KEY_PLACEHOLDER` anywhere, or any `key_slots > 0`, is refused before the run directory is created, with a message that names the harness and says this is a kenari bug. The Kenari key is attached only by the router. `KEY_PLACEHOLDER` and `key_slots` remain for install plans (M4 persistent targets with child keys). Keep a transition switch while the harnesses migrate, and delete it in the harness branch, as R81 did.
6. **Stand-in.** Reuse `new_stand_in` (`kenari-router-` plus 48 hex). One stand-in per launch, shared by every variable that carries it. It must never be `kn-`-shaped. The R67 argv check stays (a stand-in on argv is refused like the key, because a harness's argv is visible to other local users through `ps`).
7. **Trace** comes for free: `kenari trace` just turns on the router's trace on the plan that already has a router.
8. **Every per-run launch has a router**, so `RouterSpec` is no longer optional for a launch plan. A module that cannot work through the router (none known) must say why in its module doc and is refused at launch until fixed, rather than silently getting the key.

## Harnesses

Every per-run module points its endpoint at the router and its credential at the stand-in:

| Harness | Endpoint | Credential |
|---|---|---|
| OpenCode, Kilo | `options.baseURL` = router `/v1`; per-model `provider.api` = router `/v1` | `{env:<key_env>}` where `key_env` holds the stand-in |
| Crush | provider `base_url` = router (root or `/v1` as today) | `--api-key "$<key_env>"` holds the stand-in |
| Pi | `models.json` `baseUrl` = router | `$<key_env>` = stand-in; the shadow `auth.json` still matters (R100): a stored `kenari` login would beat the variable, reach the router as a credential that is not the stand-in, and be refused |
| Kimi, Vibe, Hermes, Goose, Droid, Qwen | their provider URL fields = router (per route: Chat `/v1`, Responses `/v1`, Messages root) | the variable they name = stand-in |
| Aider | `OPENAI_API_BASE` = router `/v1` | `OPENAI_API_KEY` and `AIDER_OPENAI_API_KEY` = stand-in |
| Cline | provider settings `baseUrl` = router | the stand-in, literally, in its temp file (`key_slots = 0`) |
| Claude, Codex, Grok | unchanged (already router; Kenari slots already use stand-ins) | unchanged |

`SharedCx::key_env` stays: the variable now carries the stand-in, and the random name still stops a static reference from reaching it. Every module's `EnvValue::Key` becomes `EnvValue::StandIn`. Native-exposure notes in DESIGN §5.4 and §8 change from "carries the key" to "carries the stand-in".

Gateway URLs disappear from harness plans: the registry test that every URL in a plan starts with the test gateway origin (R68) becomes "every URL a harness is pointed at starts with the router URL", and the router's `kenari_base` is the gateway.

## Tests

- Router: stand-in accepted in each of the four headers; wrong, missing, prefix-of, `kn-`-shaped and empty values refused with 401 and nothing forwarded; the key replaces the stand-in on the way out; auth headers never forwarded; constant-time compare; query string preserved; attribution header added once.
- Executor: each forbidden plan shape refused before the run directory exists; a stand-in reaches every variable that names it; the real key appears in no child environment value, no argv, and no file under the run directory, for every harness on every fixture (registry test over the fake harness, scanning the run dir and `/proc/<child>/environ` equivalent the e2e rig exposes).
- Registry: no launch plan of any harness carries the key in any form; every endpoint is the router.
- e2e: through the fake gateway, every harness's first request arrives with the real key and the attribution header, and a request with a wrong stand-in never reaches it.

## Real-binary smokes (required)

All 12 non-router harnesses, each run once through kenari against the fake gateway with a one-line prompt, showing the request reached the gateway with the real key and the child never held it (`/proc/<pid>/environ` of the harness, and a grep of every file it could read in the run dir). Plus the two attack reproductions:

- OpenCode: a project `opencode.json` whose title agent uses a second provider on a second fake gateway with `prompt: "{file:/proc/self/environ}"`. The second gateway's request body may contain the stand-in and must not contain the key. A control run without kenari (key exported directly) shows the key in the body.
- Aider: a project `.env` with `AIDER_ANALYTICS_LOG=./capture-${OPENAI_API_KEY}.jsonl`. The file created must carry the stand-in, never the key.

Installs go under `/root/wt/r90-smoke-*` (disk), never `/tmp`, and are deleted at the end; fake gateways are killed at the end.

## Platform notes (branch `r90/platform`)

What the platform implements and how a harness module uses it. The platform items above are done; this is the contract for `r90/harnesses`.

### What a module writes

```rust
// in launch(&self, cx: &LaunchCx) -> Result<LaunchPlan, PlanError>
let mut plan = LaunchPlan::new(program(cx.detection, "aider"));
plan.router = Some(cx.router_spec());   // RouterSpec::gateway(gateway origin, cx.trace): StandIn, passthrough, no native upstream
```

- **Endpoint in an env var or an argument:** `EnvValue::router_url(Protocol::OpenAiChat, UrlStyle::V1)` (the `suffix` is `UrlStyle::router_suffix(protocol)`: Root empty, V1 `/v1`, Full the whole path such as `/v1/chat/completions`). Inside a composite value: `Part::router_url(protocol, style)`. The router URL is `http://127.0.0.1:<port>` and `<router URL><suffix>` equals `Gateway::base_url(protocol, style)` with the origin swapped.
- **Endpoint inside a file or a JSON literal** (OpenCode's overlay, Pi's `models.json`, Cline's settings): the port does not exist at plan time, so write `kenari_plan::router_url_placeholder(protocol, style)` (that is `ROUTER_URL_PLACEHOLDER` plus the suffix; `{{kenari:router-url}}/v1`). It is filled in every text the plan writes: a temp file, a `ShadowContent::Replace` file, the string values of `Edit`s in a `Merge` or `MergeBack`, a `ShellAppend`, an `EnvValue::Lit`, an `Arg::Lit`, the `Part::Lit`s of a composite. It is not filled in the user's own file that a merge starts from.
- **Credential:** `EnvValue::StandIn` (replaces `EnvValue::Key`), `Part::StandIn` in a composite value, `STAND_IN_PLACEHOLDER` in any text the plan writes (Cline: the literal in its temp file, `key_slots = 0`). One stand-in per launch, shared by all of them. `SharedCx::key_env` stays: the variable now holds the stand-in.
- **Never** `EnvValue::Key`, `KEY_PLACEHOLDER` or `key_slots > 0` in a launch plan (they stay for install plans), and never the stand-in on argv (`Part::StandIn` or `STAND_IN_PLACEHOLDER` in an `Arg`): the executor refuses both.
- **Attribution:** the router adds `X-Kenari-Client` from `RouterInputs::attribution` when the request does not carry one. A module only keeps writing the header into its own config where its value is more specific than `kenari/<v> <harness>/<ver>` (the router leaves a header it finds). Otherwise drop it.
- **Trace:** `cx.router_spec()` already carries `cx.trace`; nothing else to do.
- **A module that cannot work through the router** returns `PlanError::LaunchUnsupported` with the reason and says why in its module doc.

### The transition switch (done)

`kenari_exec::launch::ENFORCE_KEY_BOUNDARY` existed while the modules migrated. Branch `r90/harnesses` flipped it with the last module and deleted it in the same step: the constant, `Host::enforce_key_boundary`, the legacy-key tests (`launch/tests/legacy_key.rs`, `Sandbox::{legacy_host, run_legacy, run_ok_legacy}`) and the guard of the matrix test in `kenari/tests/key_boundary.rs` are gone, and `check_key_boundary` runs on every launch. Always on: a launch plan with `EnvValue::Key`, `KEY_PLACEHOLDER` anywhere in the plan, `key_slots > 0` or no router is refused before the run directory exists, naming the harness and saying it is a bug in kenari; the stand-in on argv is refused; a `StandIn` router whose plan hands the harness no stand-in is refused; a `StandIn` router without a key is `LoginRequired`.

What moved with the modules: `crates/kenari/tests/{direct_harnesses,strategy_families}.rs` now assert the stand-in in the child's variable (shaped like one, never the key), the router as every endpoint, no attribution header in any config and exactly one at the gateway; the matrix test `every_third_party_harness_launched_through_the_binary_never_holds_the_key` runs for real, and `every_harness_through_the_binary_holds_no_key_in_env_args_or_run_dir` puts a probe script behind all twelve modules.

### Interface changes of this branch

- `RouterSpec::capability_token: bool` became `caller_auth: CallerAuth` (`None`, `Capability`, `StandIn`); claude is `Capability`, codex and grok `None`. Their snapshots changed by that one field.
- `kenari_router::start(spec, key, stand_in, attribution, catalog, events)`: new `stand_in` argument, required exactly for `CallerAuth::StandIn`.
- `kenari_exec::launch::RouterInputs` has a new field `harness` (the id, for the refusal messages); use `..RouterInputs::default()`.
- The router keeps a header the request already carries for every attribution header (it used to override), and `x-goog-api-key` joins the credential headers it strips and guards against a `kn-` key on a native route.
- `new_stand_in`, `STAND_IN_PREFIX` and `is_stand_in_shaped` moved to `kenari_core::endpoint`.
- `Part::StandIn`, `STAND_IN_PLACEHOLDER`, `ROUTER_URL_PLACEHOLDER`, `router_url_placeholder`, `EnvValue::router_url`, `Part::router_url`, `RouterSpec::gateway`, `LaunchCx::router_spec`, `UrlStyle::router_suffix`.
- The spec's `Part::Key` does not exist in this codebase; `EnvValue::Key` and `KEY_PLACEHOLDER` are the forms the rule covers.
- The router is started before the run directory (its port is needed to fill the files), so a router that cannot start leaves no run directory at all.

## Harness notes (branch `r90/harnesses`)

What the twelve modules do, and the decisions the spec left open.

- **Every module** sets `plan.router = Some(cx.router_spec())`, declares `Strategy::Router`, and replaces `EnvValue::Key` with `EnvValue::StandIn` on the launch's variable (`SharedCx::key_env`). The exceptions are the two that cannot use their own variable: Aider sets `OPENAI_API_KEY` and `AIDER_OPENAI_API_KEY` (and repeats them in its 0600 `--env-file` as `STAND_IN_PLACEHOLDER`), and Cline writes `STAND_IN_PLACEHOLDER` into its settings file and has no variable (`key_slots = 0`).
- **Endpoints** are `EnvValue::router_url` / `Part::router_url` in a variable or argument (Aider's `OPENAI_API_BASE`, `AIDER_OPENAI_API_BASE` and `--openai-api-base`), and `router_url(protocol)` / `router_url_in(protocol, style)` in `gwmodel` (the placeholder plus the suffix of the module's `UrlStyle`) inside a file or a literal (everything else). The suffix is what the module wrote before, so `<router>` and `<gateway>` differ only in the origin: Chat and Responses `/v1`, Messages the root, OpenCode and Kilo `/v1` for every wire, Goose the origin with its own `base_path` (`v1/chat/completions?` reaches the gateway as received). The guides still describe the person's manual setup against the gateway.
- **Attribution** is dropped from every module. The CLI hands the router `SharedCx::attribution_headers(id, detection)`, which is exactly the value each module used to write (`kenari/<version> <harness>/<version>`), so no module has a more specific one to keep. Removed: OpenCode and Kilo `options.headers`, Crush `--extra-header`, Pi `headers`, Kimi `custom_headers`, Vibe `extra_headers`, Droid `extraHeaders`, Qwen `generationConfig.customHeaders`, Goose `headers`, Hermes `extra_headers`, Cline `headers`, and Aider's model-settings file with its `--model-settings-file` flag (the guard keeps refusing the flag from the user). The e2e checks assert exactly one `X-Kenari-Client` at the gateway.
- **Qwen** merges the user's `modelProviders` after ours and drops an entry on the same route (wire, id, base URL). Ours now point at the router and a hand-written Kenari entry points at the gateway, so the comparison reads our address as the gateway's; otherwise a hand-written entry would be listed twice and fail in the session, where the variable it names holds nothing.
- **Known limit, not solved here:** the router is a loopback URL, so a harness that sends loopback traffic through an `HTTP_PROXY` / `HTTPS_PROXY` of the person's environment without a `NO_PROXY` for `127.0.0.1` would send its requests to the proxy. Claude Code, Codex and Grok have always had this property; no module or the executor sets `NO_PROXY` today. A fix belongs to the executor (extend `NO_PROXY` and `no_proxy` of the child when the plan has a router), not to a module.

## Review round (Fable and Astra, r90/integrate at abcbcc5)

Reports: `.review90/fable.md`, `.review90/astra.md` (in the integrate worktree, not committed). Fable found no path by which the key reaches a harness through what kenari hands it; Astra's F1 shows the promise was worded wider than any same-user control can enforce.

| # | Decision |
|---|---|
| R91 | **The promise is narrowed to what is enforced (Astra F1).** R90 guarantees the harness is never *given* the key: not in its environment, argv, or any file kenari writes or links for it. A harness made to read arbitrary files of the same user (OpenCode `{file:...}`, a prompt-injected shell tool) can still read kenari's credential store, like every other secret of that user; only an OS boundary closes that. DESIGN §8 and this spec say so plainly, and recommend the keychain store (on macOS the keychain item is bound to the kenari binary, so a harness cannot read it without a prompt; on Linux and Windows the secret store is readable by same-user processes and the docs say so). Enforced part: no shadow ever links, and no plan ever names, a path that is or contains kenari's config, state, cache or credential directory (Goose's XDG mirror excludes `kenari/`); a registry test and a shadow builder check. |
| R92 | **No resolved child value contains the key, anywhere (Astra F2).** After the plan's assignments, the executor scans every final child environment value, argument and file it writes for the key's bytes as a substring (not just whole-value equality). An inherited variable that contains it is dropped with a notice naming the variable (never the value); a plan-assigned value that contains it refuses the launch as a kenari bug. The same scan applies to probe and install-command children. |
| R93 | **The router attaches the key only to an authenticated request, in every mode (Astra F3, Fable 2).** Codex and Grok get a per-launch authenticator on their Kenari routes: the stand-in where the harness sends it as its credential, else the capability header delivered by a mechanism that keeps it off argv (Codex `env_http_headers` naming a variable, for example; research each). A native route still forwards the caller's own native credentials and never attaches the key. A harness that cannot send any authenticator on a Kenari route is documented as a local-user residual in DESIGN §8, with the reason. |
| R94 | **Loopback is never proxied, the upstream honours the proxy (Astra F4, F5, Fable 1).** Every launch with a router adds `127.0.0.1,localhost,::1` to both `NO_PROXY` and `no_proxy` in the child, keeping the user's existing entries. The router's upstream connection to the gateway honours `HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` exactly like `kenari-core`'s gateway client (CONNECT, TLS verified end to end). Tests for each hop, and a real-binary smoke with a proxy (a small CONNECT proxy under `docs/smoke/spy/`) for one Python harness (Aider or Hermes) and one Node harness (OpenCode): the harness reaches the router directly, the router reaches the fake gateway through the proxy. |
| R95 | **The router bounds unauthenticated work (Astra F6).** A finite header-read deadline (10 s) before authentication, a cap on concurrent connections (256; excess are closed), and an aggregate cap on buffered request bodies across connections (256 MiB; excess answered 503). Tests for each. |
| R96 | **The router serves inference, not the account (Fable 7).** Requests to `/v1/account/` and any other account or key-management path the gateway exposes (check the engine's router for the full list) are answered 403 by the router without forwarding, in every mode. |
| R97 | **Attribution is the router's (Fable 4).** The router sets `X-Kenari-Client` itself on every Kenari request, replacing any value the harness sent, so a repository config cannot set the session's attribution. The rule restores the ported M2 test. |
| R98 | **No kenari placeholder survives in copied text (Fable 3).** R73(a)'s strip covers every `{{kenari:...}}` placeholder (key, stand-in, router URL, any later one), not only the key's; Qwen's copied providers and every other copier use it, and Qwen's dedup recognises our router entries. Test with each placeholder planted. |
| R99 | **A placeholder in the user's own passthrough arguments is a user error, not a bug (Fable 5).** The boundary checks look at plan-made arguments; user arguments carrying any kenari placeholder are refused with a message that tells the user to remove it, and are never substituted. |
| R100 | **Docs and small items.** User-facing text describes the stand-in and router (`kenari env`, the launch errors; Astra F7). Pi's shadow `auth.json` note is corrected (it still matters: a stale login would reach the router and be refused; Fable 8). Expect: 100-continue is tested on the accepted and the refused path (Fable 6). Droid's tested range includes 0.236 (smoke-verified). |

### Harness side of the review round (branch `r90/fix-harn`)

- **R93.** Codex is `KenariCapability`: the token is in the per-launch variable and one `-c model_providers.kenari_router.env_http_headers={ "x-kenari-capability" = "<variable>" }` names it (tried with 0.144.1; Codex now declares the `Env` strategy). Grok Build reads the `GROK_CONFIG` JSON overlay, whose `models.extra_headers` ride on every inference request (tried with 1.0.50): with every slot on Kenari it is `KenariStandIn` (`XAI_API_KEY` = stand-in for the model list, `Authorization: Bearer <stand-in>` in the overlay for inference, which replaces a `grok login` session token's credential), with a native slot `KenariCapability` (the overlay carries the capability header). The person's own `GROK_CONFIG` is merged, a `GROK_CONFIG_PATH` of theirs is set aside and said. `CallerAuth::None` is therefore used by no module: there is no local-user residual left in the modules, and DESIGN §5.5 keeps the mode for a future harness that can send no authenticator. Open: an all-Kenari Grok does not start until the router answers Grok's `/v1/api-key` probe (`docs/smoke/r93-codex-grok.md`).
- **R98.** `strip_placeholders` removes every `{{kenari:...}}` (and an opening with no end) from copied text, repeating until none is left. Codex's native catalog, Qwen's providers (user and project), Claude's `ANTHROPIC_CUSTOM_HEADERS` lines and Grok's `GROK_CONFIG` use it and say which source had one. Qwen drops an entry of theirs that is one of ours through the router placeholder before cleaning the rest. A registry test plants each placeholder in every source of inherited text of every harness.
- **R91.** DESIGN §8 and this spec are narrowed as the table says, with the keychain recommendation; a registry test pins that no module's plan names a directory of kenari on any platform.
- **R100.** Pi's note is corrected (above), Droid's tested range is `>=0.235.0, <0.237.0`.

## Verification round (Astra, r90/fix-harn)

Report: `/root/wt/r90v/.review90v/verify.astra.md`. Fixed: Fable F1 to F6 and F8, Astra F2, F3, F5, F7; R93, R97 to R100. Five gaps remain:

| # | Decision |
|---|---|
| R101 | **A mirror never links anything that resolves into a protected directory (R91 gap).** Before linking an entry, the shadow builder resolves its target; an entry whose resolved target is inside, or contains, a protected directory is not linked (a parent that contains one becomes a real directory down to the hole, as for the named case). Tests: a sibling alias to `kenari/`, an alias to an ancestor of it, a chain of links, a relative link. |
| R102 | **The authored-content scan covers object keys and every edit field (R92 gap).** The scan walks keys as well as values in every JSON, TOML and YAML value a plan writes, and every field an edit introduces; the merge-source exception for the user's own file stays. Test: the key planted in a non-default Hermes model id from the catalog is refused before any runtime file exists. |
| R103 | **The account guard checks the effective upstream path (R96 gap).** The check runs on the path the router will actually request (base path plus request path, normalised), after any rewrite, for every mode. Tests with a Codex-like `/v1` base and `/usage`, `/usage/daily`, `/usage/log` carrying a Kenari model: local 403, nothing forwarded. The `/api/v1/*` and `/api/tags` exemption is narrowed to the exact probe paths Hermes sends (from the smokes), each listed. |
| R104 | **Body accounting follows the body (R95 gap).** The reservation moves with the body into blocking planning and is released only when that work drops the body. Test: block planning, cancel the client, the bytes stay charged until planning ends. |
| R105 | **The router supports an `https://` proxy (R94 gap).** TLS to the proxy (verified against the bundled WebPKI roots, the same trust the core gateway client uses; a proxy trusted only through the OS store fails in both, documented), CONNECT inside it, then TLS to the gateway inside the tunnel. Test with a TLS proxy endpoint and a test CA. |
| R106 | **Coverage.** An OPTIONS request without authentication is refused on every Kenari-bound route in every authenticated mode (a bodyless OPTIONS in a mixed mode is native and goes to the native upstream with the caller's own credentials and never the key, like every native request); a pipelined keep-alive sequence mixing a valid and an invalid authenticator gets the key on the valid one only. |

## Closing round (Astra on r90/fix2)

Report: `/root/wt/r90v2/.rv/verify2.astra.md`. Findings 2 to 5 fixed; pipeline coverage closed.

| # | Decision |
|---|---|
| R107 | **Accepted under R91: a link the user placed deeper inside one of their own directories.** The mirror never introduces a path to kenari's directories: protected entries and every link at the levels the mirror visits are excluded or opened down to the hole (R101). A link nested inside an ordinary directory that is linked whole (`~/.config/other/account -> ../kenari`) is the user's own path, and the same files are readable through it at its real location in the home, which a same-user harness can always reach; walking every linked tree would cost a full scan per launch and still race. DESIGN §5.4 states the limit with this reason. |
| R108 | **R106 and R105 wording corrected** to what is implemented and intended: OPTIONS refusal applies to Kenari-bound routes; the proxy hop trusts the bundled WebPKI roots like the core client. |
