# R90: the key never enters a third-party harness on a per-run launch

Status: spec, 2026-10-08. Owner of the design: the orchestrator. Implementation: branches `r90/platform`, `r90/harnesses`, `r90/smoke-*`.

## Why

The third M3 verification round (`docs/m3-review-fixes.md`, F1 and F2) showed two native features that disclose every secret in a harness's environment from a repository's own files:

- OpenCode substitutes `{file:/proc/self/environ}` in a project `opencode.json`, so an agent prompt can carry the whole environment to any provider the project defines (for example through `agent.title.model`).
- Aider loads a repository `.env` with python-dotenv after the key is in its environment, so `AIDER_ANALYTICS_LOG=./x-${OPENAI_API_KEY}.jsonl` writes the key into a filename.

R81's per-launch variable name cannot hide a value from the process that holds it. So the boundary moves: the harness process never holds the Kenari key at all.

## The rule

On a per-run launch (`kenari <harness>`, `kenari run`), no harness process receives the Kenari key: not in its environment, its argv, a temp file, a shadow file or anything it can read. Every harness talks to the in-process router on `127.0.0.1`, authenticates with a per-launch **stand-in** credential, and the router alone attaches the key when it forwards to the gateway.

What a disclosure can leak after R90: the stand-in, which is valid only on the loopback interface, only for this launch, and dies when the session ends; and the router's local URL. Neither is a credential anywhere else.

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
| Pi | `models.json` `baseUrl` = router | `$<key_env>` = stand-in; the shadow `auth.json` no longer matters for Kenari |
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
