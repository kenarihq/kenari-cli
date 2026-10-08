# Factory Droid smoke

Manual evidence for `crates/kenari-harnesses/src/droid.rs`, 2026-10-07. Droid **0.235.0** (linux x64), kenari built from this branch. Strategy: Overlay (`droid --settings <temp file>`).

## Install (throwaway prefix, no root)

The official installer (`curl -fsSL https://app.factory.ai/cli | sh`) was read and not run: it copies into `~/.local/bin` and runs `pkill -KILL -x droid`, which would kill other droid processes on a shared host. The same binary and checksum it uses were fetched into a prefix instead:

```sh
PREFIX=/tmp/m3c/inst/droid; mkdir -p $PREFIX/bin
VER=$(curl -fsSL https://downloads.factory.ai/factory-cli/LATEST)        # 0.235.0
U=https://downloads.factory.ai/factory-cli/releases/$VER/linux/x64/droid
nice -n 19 ionice -c3 curl -fsSL -o $PREFIX/bin/droid $U
curl -fsSL $U.sha256            # 1192805313eda4570005e16263858c5f8e05257ff315ac20e681c83391b337be
sha256sum $PREFIX/bin/droid     # the same
chmod +x $PREFIX/bin/droid
```

## The world

Nothing global is touched. Everything lives under `$SMOKE` (`/tmp/m3c/smoke/<harness>` here), and the harness binary is run from a throwaway prefix `$PREFIX`.

```sh
ROOT=<repo checkout>                       # branch m3/droid-qwen-goose
nice -n 19 ionice -c3 cargo build -j 4 -p kenari -p kenari-fakegw
SMOKE=/tmp/m3c/smoke/droid; mkdir -p $SMOKE/{home,khome,work}

# the fake gateway: serves the catalog fixture, records every request (credentials masked)
$ROOT/target/debug/kenari-fakegw --port 33301 \
    --fixture $ROOT/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
    --record $SMOKE/record.jsonl --script 'text:hello from fakegw' &

# kenari, in a fake HOME and KENARI_HOME, against the fake gateway
cd $SMOKE/work
env -i PATH="$PREFIX/bin:/usr/local/bin:/usr/bin:/bin" HOME=$SMOKE/home KENARI_HOME=$SMOKE/khome \
    KENARI_BASE_URL=http://127.0.0.1:33301 KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
    KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef0123456789abcdef \
    $ROOT/target/debug/kenari run droid <kenari flags> -- <droid arguments>
```

The key is the fake `kn-` key above, given as `KENARI_API_KEY` (which beats the credential store, so `KENARI_CREDENTIAL_STORE=file` only pins where a login would go). The fake gateway answers 401 to a request without a `kn-` key, so a recorded status of 200 means the key reached it. Its record masks the value (`kn-****`), which is also why no assertion can read the key back. Each scenario below was run with a fresh gateway and a fresh `$SMOKE`; the listing is the record the gateway kept (`method path status`, then the headers that matter, then the request body without its long fields). `$SMOKE` and `$PREFIX` stand for the paths above. The outputs are pasted from the run, not rewritten.

Not part of `cargo test`: these need a network install of the harness.

## Scenarios

### Chat Completions (`generic-chat-completion-api`)

`kenari run droid --model glm-5-2 -- exec "say hi"`

Asserted: `POST /v1/chat/completions`, model `glm-5-2`, `Authorization` present (key accepted), `X-Kenari-Client: kenari/0.1.0 droid/0.235.0`.

```
listening on http://127.0.0.1:33301
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'factory-cli/0.235.0'], ['x-kenari-client', 'kenari/0.1.0 droid/0.235.0']]
   {'messages': '...', 'model': 'glm-5-2', 'tools': '...', 'stream': True, 'stream_options': {'include_usage': True}, 'max_tokens': 32000, 'temperature': 1}
```

### Messages (`anthropic`), with an effort

`kenari run droid --model claude-sonnet-5 --effort high -- exec "say hi"`

Asserted: `POST /v1/messages` (the base URL is the root, Droid adds `/v1/messages`), `x-api-key` plus `anthropic-version`, `X-Kenari-Client`, and the effort arrives as `output_config.effort: high` from the `reasoningEffort` in the settings file.

```
listening on http://127.0.0.1:33302
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/messages 200
   [['user-agent', 'factory-cli/0.235.0'], ['x-kenari-client', 'kenari/0.1.0 droid/0.235.0'], ['anthropic-version', '2023-06-01'], ['x-api-key', 'kn-****']]
   {'model': 'claude-sonnet-5', 'max_tokens': 128000, 'messages': '...', 'tools': '...', 'system': '...', 'thinking': {'type': 'adaptive', 'display': 'summarized'}, 'output_config': {'effort': 'high'}, 'stream': True}
```

### Responses (`openai`)

`kenari run droid --model gpt-5-4-mini -- exec "say hi"`

Asserted: `POST /v1/responses` (base URL `/v1`), model `gpt-5-4-mini`, `X-Kenari-Client`.

```
listening on http://127.0.0.1:33303
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/responses 200
   [['authorization', 'kn-****'], ['user-agent', 'factory-cli/0.235.0'], ['x-kenari-client', 'kenari/0.1.0 droid/0.235.0']]
   {'model': 'gpt-5-4-mini', 'input': '...', 'store': False, 'tools': '...', 'instructions': '...', 'stream': True, 'tool_choice': 'auto', 'parallel_tool_calls': True, 'include': ['reasoning.encrypted_content'], 'reasoning': {'effort': 'high', 'summary': 'auto'}, 'prompt_cache_key': '92270600-7eda-47a0-8d5c-712d4f290dc2', 'text': {'verbosity': 'low'}, 'safety_identifier': '92270600-7eda-47a0-8d5c-712d4f290dc2'}
```

With `--effort low` the same run sends `reasoning.effort: low` (Droid's own default for this model, seen above, is high):

`kenari run droid --model gpt-5-4-mini --effort low -- exec "say hi"`

```
listening on http://127.0.0.1:33411
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/responses 200
   [['authorization', 'kn-****'], ['user-agent', 'factory-cli/0.235.0'], ['x-kenari-client', 'kenari/0.1.0 droid/0.235.0']]
   {'model': 'gpt-5-4-mini', 'input': '...', 'store': False, 'tools': '...', 'instructions': '...', 'stream': True, 'tool_choice': 'auto', 'parallel_tool_calls': True, 'include': ['reasoning.encrypted_content'], 'reasoning': {'effort': 'low', 'summary': 'auto'}, 'prompt_cache_key': 'e94b6981-31e2-44ed-84ce-047698e3f2c3', 'text': {'verbosity': 'low'}, 'safety_identifier': 'e94b6981-31e2-44ed-84ce-047698e3f2c3'}
```

### A published output limit becomes `maxOutputTokens`

With the `rich` fixture, `agnes-2-0-flash:free` publishes `output_limit: 16384`. Droid's own default for a Chat model is 32000 (seen above).

`FIXTURE=rich.json`, `kenari run droid --model agnes-2-0-flash:free -- exec "say hi"`

```
listening on http://127.0.0.1:33381
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'factory-cli/0.235.0'], ['x-kenari-client', 'kenari/0.1.0 droid/0.235.0']]
   {'messages': '...', 'model': 'agnes-2-0-flash:free', 'tools': '...', 'stream': True, 'stream_options': {'include_usage': True}, 'max_tokens': 16384, 'temperature': 1}
```

### Attribution off

`$KENARI_HOME/config/config.toml` holding `version = 3`, `[defaults]`, `attribution = false`: no `x-kenari-client` header.

```
listening on http://127.0.0.1:33361
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'factory-cli/0.235.0']]
   {'messages': '...', 'model': 'glm-5-2', 'tools': '...', 'stream': True, 'stream_options': {'include_usage': True}, 'max_tokens': 32000, 'temperature': 1}
```

### What the plan hands over (a stand-in `droid` that reports what it was given)

The stand-in is a shell script on `PATH` that prints its arguments and inspects the settings file and environment.

```
listening on http://127.0.0.1:33346
argv: --settings $SMOKE/khome/run/<pid>-<id>/settings.json exec say hi
settings file mode: 600  owner-only dir mode: 700
KENARI_API_KEY in env: yes
key text in settings file: 0
apiKey fields: 72
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
```

The settings file is mode 600 in a 700 directory, holds no `kn-` text, and names the key only as `${KENARI_API_KEY}` (72 model entries here), which Droid expands from its environment. The key is in the child's environment under that one name.

## Findings checked against the real binary

- `droid --settings <file> exec ...` works: `--settings` is accepted in front of a subcommand, so the plan always puts it first and leaves the user's words after it.
- The file is merged over the user's settings: with a `~/.factory/settings.json` that had its own `customModels` and `"model": "custom:user-model"`, the user's model was still selectable (`-m custom:user-model`) and the overlay's `"model"` replaced the user's default for the session. This is why the plan always writes `model`.
- A custom model is selected as `custom:<model>` where `<model>` is the `model` field, not the display name, also for ids with a colon (`custom:agnes-2-0-flash:free`).
- `"apiKey": "${KENARI_API_KEY}"` is expanded from the process environment (a request carried a key that was in no file).
- Provider mapping and URLs: `anthropic` sends `x-api-key` to `<root>/v1/messages`, `openai` posts `<root>/v1/responses`, `generic-chat-completion-api` posts `<root>/v1/chat/completions`. `extraHeaders` are sent on all three. `maxOutputTokens` becomes the request's token limit. `reasoningEffort` becomes `output_config.effort` (Messages) and `reasoning.effort` (Responses).
- `droid exec` runs on custom models with no Factory login. The interactive app does not: run in a pseudo-terminal (`script -qec "droid --settings f"`) it prints "Please login with your Factory account to continue." and offers Login / Sign in to a Factory Private deployment / Exit. That is Factory's requirement; the plan prints a one-line note for any launch whose first argument is not `exec`, and the guide says so.

## Not verified

- The interactive model picker (needs a Factory login, which was not made): that the `Kenari <name>` entries show up in `/model`, and `noImageSupport` taking effect (a headless text prompt cannot attach an image).
- Whether the real gateway accepts `x-api-key` (Droid's default for `anthropic`) as well as `Authorization: Bearer` on `/v1/messages`. The fake gateway accepts both, as its documentation says the real one does; DESIGN.md section 16 still lists it. `authMode: "bearer"` is available if it turns out otherwise.
- Windows and macOS.
