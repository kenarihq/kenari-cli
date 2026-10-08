# Goose smoke

Manual evidence for `crates/kenari-harnesses/src/goose.rs`, 2026-10-07. Goose **1.53.0** (linux x86_64), kenari built from this branch. Strategy: ShadowHome with an owned `custom_providers/kenari.json`.

## Install (throwaway prefix, no root)

The release tarball the official `download_cli.sh` fetches, into a prefix (the script was read, not run: it installs under `~/.local/bin`):

```sh
PREFIX=/tmp/m3c/inst/goose; mkdir -p $PREFIX/bin; cd $(mktemp -d)
TAG=$(curl -s https://api.github.com/repos/aaif-goose/goose/releases/latest | python3 -c 'import json,sys;print(json.load(sys.stdin)["tag_name"])')   # v1.53.0
nice -n 19 ionice -c3 curl -sLf https://github.com/aaif-goose/goose/releases/download/$TAG/goose-x86_64-unknown-linux-gnu.tar.bz2 -o goose.tar.bz2
nice -n 19 tar -xjf goose.tar.bz2 && mv goose $PREFIX/bin/goose
$PREFIX/bin/goose --version                   # 1.53.0
```

## The world

Nothing global is touched. Everything lives under `$SMOKE` (`/tmp/m3c/smoke/<harness>` here), and the harness binary is run from a throwaway prefix `$PREFIX`.

```sh
ROOT=<repo checkout>                       # branch m3/droid-qwen-goose
nice -n 19 ionice -c3 cargo build -j 4 -p kenari -p kenari-fakegw
SMOKE=/tmp/m3c/smoke/goose; mkdir -p $SMOKE/{home,khome,work}

# the fake gateway: serves the catalog fixture, records every request (credentials masked)
$ROOT/target/debug/kenari-fakegw --port 33301 \
    --fixture $ROOT/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
    --record $SMOKE/record.jsonl --script 'text:hello from fakegw' &

# kenari, in a fake HOME and KENARI_HOME, against the fake gateway
cd $SMOKE/work
env -i PATH="$PREFIX/bin:/usr/local/bin:/usr/bin:/bin" HOME=$SMOKE/home KENARI_HOME=$SMOKE/khome \
    KENARI_BASE_URL=http://127.0.0.1:33301 KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
    KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef0123456789abcdef \
    $ROOT/target/debug/kenari run goose <kenari flags> -- <goose arguments>
```

The key is the fake `kn-` key above, given as `KENARI_API_KEY` (which beats the credential store, so `KENARI_CREDENTIAL_STORE=file` only pins where a login would go). The fake gateway answers 401 to a request without a `kn-` key, so a recorded status of 200 means the key reached it. Its record masks the value (`kn-****`), which is also why no assertion can read the key back. Each scenario below was run with a fresh gateway and a fresh `$SMOKE`; the listing is the record the gateway kept (`method path status`, then the headers that matter, then the request body without its long fields). `$SMOKE` and `$PREFIX` stand for the paths above. The outputs are pasted from the run, not rewritten.

Not part of `cargo test`: these need a network install of the harness.

Goose is driven headless with `run -t "say hi" --no-session --no-profile` (no extensions, no session file).

## Where the shadow goes (a gap, see the module docs)

`GOOSE_PATH_ROOT` moves Goose's config, data and state together as `<root>/config`, `<root>/data`, `<root>/state`. Checked with `goose info`:

```
HOME=h                      Config dir h/.config/goose           Sessions h/.local/share/goose/sessions   Logs h/.local/state/goose/logs
HOME=h XDG_CONFIG_HOME=x    Config dir x/goose                   Sessions h/.local/share/goose/sessions   (data and logs unchanged)
HOME=h GOOSE_PATH_ROOT=r    Config dir r/config                  Sessions r/data/sessions                 Logs r/state/logs
```

`ShadowSpec::real` mirrors one directory, and without a user-set `GOOSE_PATH_ROOT` the three are unrelated directories, so a `GOOSE_PATH_ROOT` shadow would start Goose with no sessions and no history. On Linux and macOS the plan therefore moves only the config, through `XDG_CONFIG_HOME` (Goose's `etcetera` strategy is XDG on both; the macOS part is from its source, not run), and mirrors the real `$XDG_CONFIG_HOME`. With the user's own `GOOSE_PATH_ROOT` the whole root is mirrored. On Windows the layout is `%APPDATA%\Block\goose\{config,data}`, which `GOOSE_PATH_ROOT` can mirror (not run, no Windows host). R63 (several shadows per launch) does not change this: shadows are separate directories, never siblings under one root, so they cannot stand in for `GOOSE_PATH_ROOT`'s three; and since each of Goose's three directories has its own XDG variable (`strings` of the 1.53.0 binary lists `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`), only the config home needs a shadow and sessions stay in the user's data directory, as the runs below show.

## Scenarios

### Chat provider with a real config directory to preserve

Before the run, `$SMOKE/home/.config` held `goose/config.yaml` (`GOOSE_MODE: auto` and a stale `GOOSE_PROVIDER: openai` / `GOOSE_MODEL: gpt-4o`), `goose/custom_providers/mine.json` (the user's own provider) and `other/x.txt`.

`kenari run goose --model glm-5-2 -- run -t "say hi" --no-session --no-profile`

Asserted: `POST /v1/chat/completions`, model `glm-5-2`, `Authorization` present, `X-Kenari-Client: kenari/0.1.0 goose/1.53.0`; the real `~/.config` is byte for byte what it was (`diff -r` printed "identical": the owned files exist only in the shadow, and nothing was written back); the session database went to the real `~/.local/share/goose`; the user's `GOOSE_PROVIDER`/`GOOSE_MODEL` from `config.yaml` lost to the plan's variables.

```
listening on http://127.0.0.1:33401

    goose banner: new session, kenari glm-5-2
hello from fakegw
exit=0
--- real ~/.config after the run (diff against before):
identical
--- real data dir:
$SMOKE/home/.local
$SMOKE/home/.local/share
$SMOKE/home/.local/share/goose
$SMOKE/home/.local/share/goose/model_catalog
$SMOKE/home/.local/share/goose/sessions
$SMOKE/home/.local/state
$SMOKE/home/.local/state/goose
$SMOKE/home/.local/state/goose/logs
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
```

### A full session with Goose's default extensions

The same, without `--no-session --no-profile`: `kenari run goose --model glm-5-2 -- run -t "say hi"` starts the default extensions and writes a session. The real `~/.config` is again identical afterwards.

```
listening on http://127.0.0.1:33403

    goose banner: new session, kenari glm-5-2
hello from fakegw
exit=0
--- real ~/.config after the run (diff against before):
identical
--- real data dir:
$SMOKE/home/.local
$SMOKE/home/.local/share
$SMOKE/home/.local/share/goose
$SMOKE/home/.local/share/goose/apps
$SMOKE/home/.local/share/goose/model_catalog
$SMOKE/home/.local/share/goose/sessions
$SMOKE/home/.local/state
$SMOKE/home/.local/state/goose
$SMOKE/home/.local/state/goose/logs
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'glm-5-2', 'messages': '...', 'tools': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
```

### Messages provider

`kenari run goose --model claude-sonnet-5 -- run -t "say hi" --no-session --no-profile`: the default model is Anthropic's, so `GOOSE_PROVIDER=kenari-messages` (engine `anthropic`).

Asserted: `POST /v1/messages` (root base URL), `x-api-key`, `anthropic-version`, `X-Kenari-Client`.

```
listening on http://127.0.0.1:33342

    goose banner: new session, kenari-messages claude-sonnet-5
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/messages 200
   [['x-api-key', 'kn-****'], ['anthropic-version', '2023-06-01'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'claude-sonnet-5', 'messages': '...', 'max_tokens': 128000, 'system': '...', 'thinking': {'type': 'disabled'}, 'stream': True}
POST /v1/messages 200
   [['x-api-key', 'kn-****'], ['anthropic-version', '2023-06-01'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'claude-sonnet-5', 'messages': '...', 'max_tokens': 128000, 'system': '...', 'thinking': {'type': 'disabled'}, 'stream': True}
```

### A GPT model, with an effort

`kenari run goose --model gpt-5-4-mini --effort high -- run -t "say hi" --no-session --no-profile`

Goose's OpenAI engine picks Responses by itself for `gpt-5` names (taken before the plan set the wire; see "Chat or Responses" below for what the plan does now), so this went to `POST /v1/responses`; `GOOSE_THINKING_EFFORT=high` shows as `reasoning.effort: high` (the first request is Goose's title request, which uses `none`).

```
listening on http://127.0.0.1:33343

    goose banner: new session, kenari gpt-5-4-mini
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/responses 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'gpt-5-4-mini', 'input': '...', 'store': False, 'reasoning': {'effort': 'none', 'summary': 'auto'}, 'max_output_tokens': 128000, 'stream': True}
POST /v1/responses 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'gpt-5-4-mini', 'input': '...', 'store': False, 'reasoning': {'effort': 'high', 'summary': 'auto'}, 'max_output_tokens': 128000, 'stream': True}
```

### Chat or Responses: the wire is set by the plan (gc F3)

Taken 2026-10-07 on the same Goose 1.53.0 (copied to the prefix `/tmp/m3fgcd`), with the kenari binary built before and after the change. The first table is Goose's `openai` engine on a hand-written `custom_providers/kenari.json` (`base_url` the fake gateway's origin plus `/v1`, no kenari), one `goose run -t "say hi" --no-session --no-profile` per row, listing the path the gateway recorded:

```text
no base_path                  glm-5-2 gpt-4o gpt-4-1 gpt-oss-* codex-mini-latest claude-sonnet-5 kimi-k2   POST /v1/chat/completions
no base_path                  o1 o3 o3-mini o4-mini gpt-5 gpt-5-chat gpt-5-codex gpt-5-4-mini gpt-5-5 gpt-6-sol    POST /v1/responses
base_path v1/chat/completions (the default, any leading slash)    gpt-5-4-mini    POST /v1/responses   the name still decides
base_path "v1/chat/completions?"                                  gpt-5-4-mini    POST /v1/chat/completions, body {messages, max_completion_tokens, reasoning_effort}
base_path "v1/responses"                                          glm-5-2, gpt-5-4-mini    POST /v1/responses, body {input, max_output_tokens}
base_path "chat/completions" or "responses", base_url ending /v1  POST /chat/completions or /responses       a base_path replaces the URL's path
```

So Goose chooses Responses by model name, unless `base_path` is set to something else than the default; a `base_path` replaces the path of `base_url` (a prefix such as `/pre/v1` is dropped), and a path ending in `responses` makes the engine speak Responses for every model of that provider. The plan therefore writes the origin as `base_url` and a `base_path` in every `openai` provider file: `v1/chat/completions?` for `kenari` (the same request, with an empty query, so it is not the default) and `v1/responses` for `kenari-responses`.

Run: `docs/smoke/fixture-extra.json` (the `rich` catalog plus `resp-only-1`, served over `openai-responses` only, and `gpt-5-chat-only`, a GPT-named model served over `openai-chat` only). `kenari run goose --model <id> -- run -t "say hi" --no-session --no-profile`, the live catalog for the last row:

```text
                                   before the change                          after
gpt-5-chat-only                    POST /v1/responses   (not served so)       POST /v1/chat/completions {'model': 'gpt-5-chat-only', 'messages': ..., 'reasoning_effort': 'low'}
resp-only-1                        error: model `resp-only-1` cannot be used   kenari-responses: POST /v1/responses {'model': 'resp-only-1', 'input': ...}
                                   with Goose: it is served over openai-responses
agnes-2-0-flash:free (Chat)        POST /v1/chat/completions                    POST /v1/chat/completions
claude-fable-5 (Messages)          POST /v1/messages                            POST /v1/messages
gpt-5-4-mini --effort high (live)  POST /v1/responses, reasoning.effort high    kenari-responses: POST /v1/responses, {'reasoning': {'effort': 'high', 'summary': 'auto'}, 'max_output_tokens': 128000}
```

Every request carried `kn-****` and `X-Kenari-Client: kenari/0.1.0 goose/1.53.0`. The module sends the OpenAI families Goose itself would send over Responses (`o1`.., `gpt-5*`, `gpt-6*`) over Responses when the gateway lists it, so the GPT row behaves as before; `gpt-oss-*` and older models stay on Chat. A family missed by that rule goes over Chat, which `base_path` now makes certain.

### The user's own `GOOSE_PATH_ROOT`

The user's root (`config/config.yaml`, empty `data/` and `state/`) is mirrored and handed back as `GOOSE_PATH_ROOT`; sessions and logs land in their `data/` and `state/` through the links; `config/custom_providers/` stays empty (the owned files are not written back).

`GOOSE_PATH_ROOT=$SMOKE/groot kenari run goose --model glm-5-2 -- run -t "say hi" --no-session --no-profile`

```
listening on http://127.0.0.1:33402

    goose banner: new session, kenari glm-5-2
hello from fakegw
exit=0
--- user's GOOSE_PATH_ROOT after the run:
$SMOKE/groot
$SMOKE/groot/config
$SMOKE/groot/config/config.yaml
$SMOKE/groot/config/custom_providers
$SMOKE/groot/data
$SMOKE/groot/data/model_catalog
$SMOKE/groot/data/model_catalog/models_dev_api.etag
$SMOKE/groot/data/model_catalog/models_dev_api.json
$SMOKE/groot/data/sessions
$SMOKE/groot/data/sessions/sessions.db
$SMOKE/groot/data/sessions/sessions.db-shm
$SMOKE/groot/data/sessions/sessions.db-wal
$SMOKE/groot/state
$SMOKE/groot/state/logs
$SMOKE/groot/state/logs/cli
$SMOKE/groot/state/logs/llm_request.0.jsonl
$SMOKE/groot/state/logs/llm_request.1.jsonl
Only in $SMOKE/groot/data: model_catalog
Only in $SMOKE/groot/data: sessions
Only in $SMOKE/groot/state: logs
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 goose/1.53.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
```

### Attribution off

```
listening on http://127.0.0.1:33363

    goose banner: new session, kenari glm-5-2
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
POST /v1/chat/completions 200
   [['authorization', 'kn-****']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 131072, 'stream': True, 'stream_options': {'include_usage': True}}
```

### What the plan hands over (a stand-in `goose` that reports what it was given)

The shadow's `goose/` directory has `config.yaml` and `mine.json` as links to the real files, `custom_providers/` as a real directory holding the owned `kenari.json` and `kenari-messages.json` (mode 600), and the rest of `~/.config` is visible through the mirror.

```
listening on http://127.0.0.1:33345
argv: run -t hi
GOOSE_PROVIDER=kenari GOOSE_MODEL=glm-5-2
XDG_CONFIG_HOME=$SMOKE/khome/run/<pid>/home GOOSE_PATH_ROOT=unset
KENARI_API_KEY in env: yes
shadow config dir:
  $SMOKE/khome/run/<pid>-<id>/home/goose:
  total 0
  drwx------ 3 root root  80 Oct  7 16:49 .
  drwx------ 3 root root  80 Oct  7 16:49 ..
  lrwxrwxrwx 1 root root  51 Oct  7 16:49 config.yaml -> $SMOKE/home/.config/goose/config.yaml
  drwx------ 2 root root 100 Oct  7 16:49 custom_providers
  
  $SMOKE/khome/run/<pid>-<id>/home/goose/custom_providers:
  total 12
  drwx------ 2 root root  100 Oct  7 16:49 .
  drwx------ 3 root root   80 Oct  7 16:49 ..
  -rw------- 1 root root 1151 Oct  7 16:49 kenari-messages.json
  -rw------- 1 root root 6651 Oct  7 16:49 kenari.json
  lrwxrwxrwx 1 root root   66 Oct  7 16:49 mine.json -> $SMOKE/home/.config/goose/custom_providers/mine.json
other ~/.config entries visible through the mirror: goose
other
key text in provider files: 0
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
```

## Findings checked against the real binary

- A `custom_providers/*.json` with `engine: openai`, `api_key_env`, `base_url` the origin with a `base_path` (earlier runs of this page: `base_url` ending in `/v1` and no path), `dynamic_models: false` and a `models` list holding only `name`, `context_limit` and `reasoning` is accepted; `GOOSE_PROVIDER=kenari GOOSE_MODEL=<id>` selects it with no config file. `engine: anthropic` with the root URL posts to `/v1/messages`. A hyphen in the provider id (`kenari-messages`) is accepted.
- The key is read from `KENARI_API_KEY` through `api_key_env` (the environment wins over the keyring, so no keyring was needed).
- `headers` become request headers (`X-Kenari-Client`).
- Goose has no per-model field for images, output limit, tools or documents. The output limit is its own default (`max_tokens` 131072 on Chat, `max_tokens` 128000 on Messages, `max_output_tokens` 128000 on Responses in the runs above).
- Env-only fallback, no files, no model list (the guide documents it): `GOOSE_PROVIDER=openai GOOSE_MODEL=glm-5-2 OPENAI_BASE_URL=http://127.0.0.1:PORT/v1 OPENAI_API_KEY=$KENARI_API_KEY goose run -t "say hi"` posted `GET /v1/models` then `POST /v1/chat/completions` with the right model. It is not a plan variant because `OPENAI_API_KEY` is the one place the key would have to be an environment value under a name that is not `KENARI_API_KEY`.

## Not verified

- Windows (the `%APPDATA%\Block\goose` mirror and its `.agents` warning) and macOS; both are from Goose's and `etcetera`'s source.
- The desktop app and the interactive `goose session` (only `goose run` was driven).
- That Goose's own canonical catalog knows nothing of a `kenari` provider's images: it decides vision by model name, so an image attached in a session may or may not be sent for a given model.


## R90: the harness holds a stand-in, never the key (2026-10-08, branch `r90/smoke-b`)

Taken 2026-10-08 on branch `r90/smoke-b` (base `origin/r90/harnesses`, `315f494`): R90, the harness holds only a per-launch stand-in and talks to kenari's loopback router, which alone attaches the real key. Driver: [`r90-smoke-b.sh`](r90-smoke-b.sh) (`P=$P REPO=<checkout> FAKEGW=<unique copy of kenari-fakegw> docs/smoke/r90-smoke-b.sh goose`), with the spy [`spy/r90-wrap`](spy/r90-wrap) first on `PATH` under the harness's name, [`r90-environ.py`](r90-environ.py) and [`r90-record.py`](r90-record.py). `$P` is the throwaway prefix on disk (`/root/wt/r90-sb-smoke`), `$T` the run's scratch tree below it; the fake `kn-` key is only in a file (`$T/keyfile`) and in kenari's credential store, never in an environment variable of the driver.

What the driver does, and what each line of the evidence means:

- `exe=` and `/proc/<pid>/environ`: the spy records the harness's pid and copies `/proc/$$/environ` just before it `exec`s the real program; a poller copies `/proc/<pid>/environ` again every 0.15 s while the real program runs (`environ.live`, the same pid after the `exec`). Both are searched for the key (as a value, as a name, shaped like `kn-` plus hex) and the variables holding a stand-in are listed with the stand-in masked.
- The poller also searches the `environ` and `cmdline` of every process on the host, and the run directory, for the key text, every 0.15 s while the session runs.
- At launch the spy copies the run directory (the shadow home, temp files) and searches it, the fake `HOME` and the launch directory for the key; afterwards the whole scratch tree is searched. The only file allowed to hold the key is kenari's own credential store (`kenari/config/credentials`); it is listed on purpose, to show the search finds a key when there is one.
- The gateway record is the fake gateway's, which masks credentials as `kn-****` and answers 401 to a request without a `kn-` key, so `status 200` with a masked credential header is the real key arriving, and `x-kenari-client x1` is exactly one attribution header.

Goose **1.53.0** (the release tarball into `$P/inst/goose`). The provider file `custom_providers/kenari.json` points at the router and keeps `base_path` `v1/chat/completions?`, so the request target ends in `?`: both POSTs were answered 200, which is the evidence that the router forwards that form as received. The credential is the stand-in in the launch variable named by `api_key_env`.

`kenari run` with one fake gateway, a fresh `HOME` and `KENARI_HOME` per run (output of `r90-smoke-b.sh goose`, paths shortened):

```text
## goose: version
 1.53.0
## command: kenari run goose --model glm-5-2 -- run -t say hi --no-session --no-profile
exit=0
## harness output (tail)

    __( O)>  ● new session · kenari glm-5-2
   \____)    20261008_1 · $T/work
     L L     goose is ready
pong
## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)
GET /v1/models status 200
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 goose/1.53.0'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "max_tokens": 131072}
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 goose/1.53.0'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "max_tokens": 131072}
## spied process 3862581: exe=$P/inst/goose/bin/goose cwd=$T/work
   argv (preexec): /bin/sh $T/spy/goose run -t say hi --no-session --no-profile 
$T/r90/3862581/environ.preexec: 59 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('KENARI_KEY_061825027AA92249', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME', 'KENARI_KEY_061825027AA92249']
  proxy variables: none
$T/r90/3862581/environ.live: 59 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('KENARI_KEY_061825027AA92249', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME', 'KENARI_KEY_061825027AA92249']
  proxy variables: none
   files under run dir at launch: 4
     kenari/run/<pid>-<id>/shadow-home/goose/custom_providers/kenari-responses.json
     kenari/run/<pid>-<id>/shadow-home/goose/custom_providers/kenari-messages.json
     kenari/run/<pid>-<id>/shadow-home/goose/custom_providers/kenari.json
     kenari/run/<pid>-<id>.lock
   files of the run dir holding a stand-in: 
   files holding the key (run dir, HOME, launch dir) at launch: 0
   key in the argv: 0
## poller: processes on the host whose environ or cmdline held the key: 0
## poller: run-dir files holding the key while the session ran: 0
## after the run: every file under the scratch tree holding the key (only kenari's own credential store is expected; it proves the grep finds a key)
     kenari/config/credentials
   (end of list)
## after the run: files under the scratch tree holding the stand-in (inert after exit): 
## run dir left behind: 0
## scratch: $T
```
