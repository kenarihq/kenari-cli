# R93: Codex and Grok Build send the router an authenticator

Taken 2026-10-08, branch `r90/fix-harn`, with the real binaries: **Codex 0.144.1** (npm
`@openai/codex@0.144.1`, the version the module is tested against) and **Grok Build 1.0.50**
(`https://x.ai/cli/install.sh` run with `HOME` in the scratch prefix). The `kenari` binary built
from this branch, `kenari-fakegw` as the Kenari gateway, a small capture server
([`spy/r90fh-capture.py`](spy/r90fh-capture.py)) as the native upstream. Driver:
[`r90fh-codex-grok-smoke.sh`](r90fh-codex-grok-smoke.sh). Installs went under a prefix on disk and
were deleted afterwards.

## How each harness can send an authenticator without argv

### Codex: `env_http_headers` on the provider

`model_providers.<id>.env_http_headers = { "<header>" = "<variable>" }` exists on a custom
provider in 0.144.1 and makes Codex send the header, with the variable's value, on every request
of that provider. Tried before any module code, against a capturing server:

```text
$ CAPKEY=k CAPTOK=tok-secret-123 codex exec ... \
    -c 'model_providers.kr.base_url="http://127.0.0.1:18991"' -c 'model_providers.kr.env_key="CAPKEY"' \
    -c 'model_providers.kr.env_http_headers={ "x-kenari-capability" = "CAPTOK" }' "say hi"
POST /responses  {"x-kenari-capability": "tok-secret-123", "authorization": "Bearer k", ...}
```

The module puts the token in the per-launch variable (`SharedCx::key_env`, `EnvValue::RouterToken`)
and names that variable in one `-c` override, so the token is never on a command line.

### Grok Build: the `GROK_CONFIG` overlay

Grok 1.0.50 ships its user guide inside the binary (`strings grok`). Relevant, and tried:

- `GROK_CONFIG` is an inline JSON overlay, deep-merged over `config.toml`, confined to an
  allowlist that includes the `models` table. `models.extra_headers` is sent on every inference
  request. The per-model `env_http_headers` of `[model.<id>]` is **not** in the allowlist.
- The model-list request and the `/v1/api-key` probe do not carry those headers; they use
  `XAI_API_KEY` only (`Authorization: Bearer`).
- A header named `Authorization` in `extra_headers` **replaces** the credential inference would
  have used:

```text
$ XAI_API_KEY=xai-native-login GROK_CONFIG='{"models":{"extra_headers":{"Authorization":"Bearer kenari-router-standin","x-kenari-capability":"c"}}}' grok -p "say hi"
GET  /v1/models      Bearer xai-native-login
GET  /v1/api-key     Bearer xai-native-login
POST /v1/responses   Bearer kenari-router-standin      <- replaced, and x-kenari-capability: c
```

- The docs rank a `grok login` session token above `XAI_API_KEY` for inference ("Auth
  Precedence"). That is why the stand-in is sent as `Authorization` in the overlay as well as in
  `XAI_API_KEY`: a logged-in person's inference would otherwise carry the xAI token, not the
  stand-in. **Not run:** a real session token needs a grok.com account; the replacement above was
  shown for the API-key credential only.

So Grok is `KenariStandIn` with every slot on Kenari (`XAI_API_KEY` = stand-in for the model
list, the overlay's `Authorization` for inference) and `KenariCapability` with a native slot (the
overlay carries `x-kenari-capability`; the router strips it from native requests).

## Codex through kenari (all three runs)

`kenari configure codex --main kenari/glm-5-2 ...`, `codex login --with-api-key` (a fake OpenAI
key), `KENARI_CODEX_NATIVE_BASE_URL` pointing at the capture server. Codex's stdin is held open so
the router is up while a local program talks to it.

```text
$ r90fh-codex-grok-smoke.sh codex
router on 127.0.0.1:32989
-- no authenticator:      403 {"error":{"message":"invalid router capability"}}
-- wrong capability:      403 {"error":{"message":"invalid router capability"}}
kenari exit=0                                    (Codex answered "pong")
== fake gateway (Kenari side), masked
  GET   /v1/models               status=200 credential=[('authorization', 'kn-****')] capability-forwarded=False
  POST  /v1/responses            status=200 credential=[('authorization', 'kn-****')] capability-forwarded=False
== native upstream                                (nothing: no native request was made)
```

A Kenari request from Codex reached the gateway with the real key and without the capability
header; a local program with no token (or a wrong one) got 403 and nothing was forwarded.

A native request from the same session (`-m gpt-5`, the model name has no `kenari/` prefix),
`r90fh-codex-grok-smoke.sh codex-native`:

```text
== native upstream
  POST  /responses   authorization=Bearer sk-nati... capability-header=False     (x30: the capture server answers 500 and Codex retries)
```

Codex's own credential went to its native upstream untouched, the capability header was
stripped, and no Kenari key is anywhere in it.

## Grok through kenari

```text
$ r90fh-codex-grok-smoke.sh grok          (every slot on Kenari, the router as built on this branch)
router on 127.0.0.1:33883
-- no authenticator:      401 {"error":{"message":"This request did not carry the credential kenari gave the tool for this run, ...
-- wrong stand-in:        401 {"error":{"message":"This request did not carry the credential kenari gave the tool for this run, ...
kenari exit=1                                    Error: Not signed in. To authenticate without a browser, run: grok login ...
== fake gateway (Kenari side), masked
  GET   /v1/models               status=200 credential=[('authorization', 'kn-****')] capability-forwarded=False
  GET   /v1/models               status=200 credential=[('authorization', 'kn-****')] capability-forwarded=False
```

Authentication works: the model list authenticated with the stand-in (`XAI_API_KEY`), the key was
attached by the router, and a local program without the stand-in got 401. **But the launch does
not start**, for a reason that is not R93's and is not fixable in a harness module:

> Grok 1.0.50 probes `XAI_API_KEY` with `GET <GROK_XAI_API_BASE_URL>/api-key` before it starts
> ("auth: first-party API key probe", in `~/.grok/logs`), and a key the probe finds `Unusable`
> is "Not signed in". The probe names no model, so with every slot on Kenari the router sends it
> to its native upstream (`api.x.ai`), and the router refuses a native request that carries the
> stand-in. Before R93 the probe was forwarded to the real api.x.ai with the stand-in, which
> answers 401: also `Unusable`. **All-Kenari Grok has therefore never started with Grok Build
> 1.0.50** (the module was written without the binary, `GUARD` says so); the real binary
> showed it for the first time here.

A probe answered with a 200 is `Usable` (tried against a capture server, bodies `{}` and a full
xAI shape). With a throwaway local patch to the router (not committed, below), the same run
goes through:

```text
router patch (experiment): proxy.rs, in route(), after `authenticated` is known:
    if authenticated && hooks.serve_kenari_catalog() && path_only == "/v1/api-key" && GET { return 200 {} }
$ r90fh-codex-grok-smoke.sh grok
kenari exit=0                                    (Grok answered "pong")
  GET   /v1/models               status=200 credential=[('authorization', 'kn-****')]
  GET   /v1/models               status=200 credential=[('authorization', 'kn-****')]
  POST  /v1/chat/completions     status=200 credential=[('authorization', 'kn-****')]
  POST  /v1/chat/completions     status=200 credential=[('authorization', 'kn-****')]
```

**The router change is for the platform branch** (`kenari-router` is not this branch's): answer an
authenticated `GET /v1/api-key` on a Grok router that serves the Kenari catalog (every slot on
Kenari) with 200 and an empty JSON object, locally. Until then, `kenari grok` with every slot on
Kenari ends in "Not signed in".

## Not run

- Grok with a native slot through the router: a Kenari request needs the session to use
  `cli-chat-proxy`, i.e. a `grok login` session, and an API-key native login sends its inference
  to `GROK_XAI_API_BASE_URL`, which is the real `api.x.ai` unless overridden. The module's plan and
  the router's behaviour for that mode are covered by tests (`grok::tests::r93_*`,
  `kenari-router` `caller_auth.rs`); the overlay header on an API-key login's inference was seen
  on the wire (above).
- Grok with a `grok login` session: no account.
