# Qwen Code smoke

Manual evidence for `crates/kenari-harnesses/src/qwen.rs`, 2026-10-07. Qwen Code **0.25.0**, kenari built from this branch. Strategy: Overlay (`QWEN_CODE_SYSTEM_SETTINGS_PATH`) plus Env (`KENARI_API_KEY`).

## Install (throwaway prefix, no root, nothing global)

```sh
PREFIX=/tmp/m3c/inst/qwen; mkdir -p $PREFIX
nice -n 19 ionice -c3 npm i --prefix $PREFIX @qwen-code/qwen-code@0.25.0 --no-audit --no-fund --ignore-scripts
$PREFIX/node_modules/.bin/qwen --version      # 0.25.0
```

## The world

Nothing global is touched. Everything lives under `$SMOKE` (`/tmp/m3c/smoke/<harness>` here), and the harness binary is run from a throwaway prefix `$PREFIX`.

```sh
ROOT=<repo checkout>                       # branch m3/droid-qwen-goose
nice -n 19 ionice -c3 cargo build -j 4 -p kenari -p kenari-fakegw
SMOKE=/tmp/m3c/smoke/qwen; mkdir -p $SMOKE/{home,khome,work}

# the fake gateway: serves the catalog fixture, records every request (credentials masked)
$ROOT/target/debug/kenari-fakegw --port 33301 \
    --fixture $ROOT/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
    --record $SMOKE/record.jsonl --script 'text:hello from fakegw' &

# kenari, in a fake HOME and KENARI_HOME, against the fake gateway
cd $SMOKE/work
env -i PATH="$PREFIX/node_modules/.bin:/usr/local/bin:/usr/bin:/bin" HOME=$SMOKE/home KENARI_HOME=$SMOKE/khome \
    KENARI_BASE_URL=http://127.0.0.1:33301 KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
    KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef0123456789abcdef \
    $ROOT/target/debug/kenari run qwen <kenari flags> -- <qwen arguments>
```

The key is the fake `kn-` key above, given as `KENARI_API_KEY` (which beats the credential store, so `KENARI_CREDENTIAL_STORE=file` only pins where a login would go). The fake gateway answers 401 to a request without a `kn-` key, so a recorded status of 200 means the key reached it. Its record masks the value (`kn-****`), which is also why no assertion can read the key back. Each scenario below was run with a fresh gateway and a fresh `$SMOKE`; the listing is the record the gateway kept (`method path status`, then the headers that matter, then the request body without its long fields). `$SMOKE` and `$PREFIX` stand for the paths above. The outputs are pasted from the run, not rewritten.

Not part of `cargo test`: these need a network install of the harness.

## Scenarios

### Chat Completions (the `openai` group)

`kenari run qwen --model glm-5-2 -- -p "say hi"`

Asserted: `POST /v1/chat/completions`, model `glm-5-2`, `Authorization` present (key accepted), `X-Kenari-Client: kenari/0.1.0 qwen/0.25.0` (from `generationConfig.customHeaders`). No `--auth-type` and no `--model` flag was passed: the settings file selects both. The second request is Qwen's own side request.

```
listening on http://127.0.0.1:33311
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 64000, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 64000, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
```

### Messages (the `anthropic` group)

`kenari run qwen --model claude-sonnet-5 -- -p "say hi"`

Asserted: `POST /v1/messages` (base URL is the root), model `claude-sonnet-5`, `anthropic-version`, `X-Kenari-Client`. Qwen sends the key as `Authorization` on this route (not `x-api-key`).

```
listening on http://127.0.0.1:33312
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/messages 200
   [['user-agent', 'claude-cli/0.25.0 (external, cli)'], ['authorization', 'kn-****'], ['anthropic-version', '2023-06-01'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0'], ['anthropic-beta', 'interleaved-thinking-2025-05-14']]
   {'model': 'claude-sonnet-5', 'system': '...', 'messages': '...', 'tools': '...', 'max_tokens': 64000, 'thinking': {'type': 'adaptive', 'display': 'summarized'}, 'stream': True}
POST /v1/messages 200
   [['user-agent', 'claude-cli/0.25.0 (external, cli)'], ['authorization', 'kn-****'], ['anthropic-version', '2023-06-01'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0'], ['anthropic-beta', 'interleaved-thinking-2025-05-14']]
   {'model': 'claude-sonnet-5', 'system': '...', 'messages': '...', 'tools': '...', 'max_tokens': 64000, 'thinking': {'type': 'adaptive', 'display': 'summarized'}, 'stream': True}
```

### Messages with a published reasoning declaration and a pinned effort

The `rich` fixture publishes `reasoning_options` and `reasoning_default` for `claude-fable-5`, so the entry carries `capabilities.reasoning` (profile `anthropic-adaptive`).

`FIXTURE=rich.json`, `kenari run qwen --model claude-fable-5 --effort max -- -p "say hi"`

Asserted: `output_config.effort: max`. `max_tokens` is 65536 although the entry says 128000: for Qwen a configured `max_tokens` is a ceiling (`reconcileMaxTokens` and the output limit it knows for Claude model names clamp it further), not an exact value.

```
listening on http://127.0.0.1:33314
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/messages 200
   [['user-agent', 'claude-cli/0.25.0 (external, cli)'], ['authorization', 'kn-****'], ['anthropic-version', '2023-06-01'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0'], ['anthropic-beta', 'interleaved-thinking-2025-05-14,effort-2025-11-24']]
   {'model': 'claude-fable-5', 'system': '...', 'messages': '...', 'tools': '...', 'max_tokens': 65536, 'thinking': {'type': 'adaptive', 'display': 'summarized'}, 'output_config': {'effort': 'max'}, 'stream': True}
POST /v1/messages 200
   [['user-agent', 'claude-cli/0.25.0 (external, cli)'], ['authorization', 'kn-****'], ['anthropic-version', '2023-06-01'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0'], ['anthropic-beta', 'interleaved-thinking-2025-05-14,effort-2025-11-24']]
   {'model': 'claude-fable-5', 'system': '...', 'messages': '...', 'tools': '...', 'max_tokens': 65536, 'thinking': {'type': 'adaptive', 'display': 'summarized'}, 'output_config': {'effort': 'max'}, 'stream': True}
```

### Responses (`wireApi: responses`)

`docs/smoke/fixture-extra.json` is the `rich` catalog plus `resp-only-1`, a model that publishes only `openai-responses` (and `gpt-5-chat-only`, which publishes only `openai-chat`, used by the Goose and Cline pages).

`FIXTURE=docs/smoke/fixture-extra.json`, `kenari run qwen --model resp-only-1 --effort high -- -p "say hi"`

Asserted: `POST /v1/responses`, `reasoning.effort: high`, `max_output_tokens: 32000`.

```
listening on http://127.0.0.1:33313
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/responses 200
   [['user-agent', 'QwenCode/0.25.0 (linux; x64)'], ['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0']]
   {'model': 'resp-only-1', 'input': '...', 'instructions': '...', 'tools': '...', 'stream': True, 'prompt_cache_key': 'qwen-code:59dde847-2e1f-466c-bf27-265ade0e3ba9', 'store': False, 'tool_choice': 'auto', 'parallel_tool_calls': True, 'reasoning': {'effort': 'high', 'summary': 'auto'}, 'include': ['reasoning.encrypted_content'], 'max_output_tokens': 32000}
POST /v1/responses 200
   [['user-agent', 'QwenCode/0.25.0 (linux; x64)'], ['authorization', 'kn-****'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0']]
   {'model': 'resp-only-1', 'input': '...', 'instructions': '...', 'tools': '...', 'stream': True, 'prompt_cache_key': 'qwen-code:59dde847-2e1f-466c-bf27-265ade0e3ba9', 'store': False, 'tool_choice': 'auto', 'parallel_tool_calls': True, 'reasoning': {'effort': 'high', 'summary': 'auto'}, 'include': ['reasoning.encrypted_content'], 'max_output_tokens': 32000}
```

### A published output limit becomes `samplingParams.max_tokens`

`FIXTURE=rich.json`, `kenari run qwen --model agnes-2-0-flash:free -- -p "say hi"`: `max_tokens` is 16384 (Qwen's default is 32000 or 64000).

```
listening on http://127.0.0.1:33382
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0']]
   {'model': 'agnes-2-0-flash:free', 'messages': '...', 'max_tokens': 16384, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)'], ['x-kenari-client', 'kenari/0.1.0 qwen/0.25.0']]
   {'model': 'agnes-2-0-flash:free', 'messages': '...', 'max_tokens': 16384, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
```

### The user's own providers survive

`~/.qwen/settings.json` had a commented `modelProviders.openai` entry `my-own-model` (envKey `MINE_KEY`). `modelProviders` is a replace-merge key in Qwen, so without kenari's merge the system layer would hide it. `kenari run qwen --model glm-5-2 -- -m my-own-model -p "say hi"` reaches it: the request carries model `my-own-model` (the fake gateway answers 400 because that id is not in its catalog, which is the evidence that the entry was used) and no `X-Kenari-Client`, since it is their entry. The settings file differs afterwards because Qwen itself migrates it to its schema version 4 on startup (reformat plus `"$version": 4`); the same diff appears running Qwen alone with no kenari.

```
listening on http://127.0.0.1:33371
Warning: Theme "dark" not found.
[API Error: 400 model `my-own-model` does not exist or you cannot use it; pick an id from GET /v1/models]
exit=1
--- user's settings.json after the run:
8c8,11
<   "ui": {"theme": "dark"}
---
>   "ui": {
>     "theme": "dark"
>   },
>   "$version": 4
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 400
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)']]
   {'model': 'my-own-model', 'messages': '...', 'max_tokens': 32000, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
```

### Attribution off

```
listening on http://127.0.0.1:33362
hello from fakegw
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 64000, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
POST /v1/chat/completions 200
   [['authorization', 'kn-****'], ['user-agent', 'QwenCode/0.25.0 (linux; x64)']]
   {'model': 'glm-5-2', 'messages': '...', 'max_tokens': 64000, 'stream': True, 'stream_options': {'include_usage': True}, 'tools': '...'}
```

### What the plan hands over (a stand-in `qwen` that reports what it was given)

```
listening on http://127.0.0.1:33347
argv: -p say hi
QWEN_CODE_SYSTEM_SETTINGS_PATH=settings.json mode: 600
KENARI_API_KEY in env: yes
key text in settings file: 0
envKey fields: 72
exit=0
GET /v1/models 200
   [['user-agent', 'kenari/0.1.0 (linux; x86_64)'], ['authorization', 'kn-****']]
   {}
```

The settings file is mode 600, holds no `kn-` text, and names the key only as `envKey: "KENARI_API_KEY"` on each entry (72 here). The key is in the child's environment under that one name.

## Inherited settings do not beat the plan (R65)

Taken 2026-10-07 on Qwen Code 0.25.0 with a second fake gateway B standing for "another service", the same install copied to a prefix (`/tmp/m3fgcd`), and the kenari binary built before the fix (`pre`) and after it (`post`) from this branch. Each scenario has a fresh `$HOME`, `KENARI_HOME` and fake gateways; the driver is `qwen-pre.sh` of that prefix, which uses the preamble of this directory's README. A is the gateway kenari points at; the line lists what each gateway recorded (`method path status`, auth and attribution headers, the request fields that matter).

**1. A same-id provider of the user's at another address.** `~/.qwen/settings.json` holds an `openai` entry `glm-5-2` with `baseUrl` B and `envKey` `OTHER_KEY`, plus `model.name = glm-5-2` and `model.baseUrl` = B (what Qwen's `/model` persists after a pick). `kenari run qwen --model glm-5-2 -- -p "say hi"`.

```text
pre   A: (nothing)       B: POST /v1/chat/completions 401 ... {'model': 'glm-5-2', 'max_tokens': 64000}
post  A: POST /v1/chat/completions 200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 qwen/0.25.0'} {'model': 'glm-5-2', ...}   B: (nothing)
```

Before the fix the session went to the user's other service with their other key (B answers 401 only because it is a fake gateway that accepts nothing but `kn-` keys). The plan now writes `model.baseUrl` (the default model's route) beside `model.name`.

**2. `/effort` saved as `model.reasoningEffort`.** `~/.qwen/settings.json` is `{"model": {"reasoningEffort": "low"}}`; `FIXTURE=rich.json`, `kenari run qwen --model claude-fable-5 --effort max -- -p "say hi"`.

```text
pre   POST /v1/messages 200 ... {'model': 'claude-fable-5', 'thinking': {'type': 'adaptive', ...}, 'output_config': {'effort': 'low'}}
post  note: your Qwen settings set reasoningEffort to low (/effort); this session uses max, the effort you chose
      POST /v1/messages 200 ... {'model': 'claude-fable-5', 'thinking': {'type': 'adaptive', ...}, 'output_config': {'effort': 'max'}}
```

**3. A project-defined provider.** `./.qwen/settings.json` in the launch directory holds an `openai` entry `project-model` at B (`envKey` `OTHER_KEY`). `kenari run qwen --model glm-5-2 -- -m project-model -p "say hi"`.

```text
pre   A: POST /v1/chat/completions 200 {'model': 'agnes-2-0-flash:free', ...}   B: (nothing)     the project model was not in the registry; Qwen fell back
post  note: this project's .qwen/settings.json defines model providers; they are listed after Kenari's in /model (Qwen's workspace trust is not checked here)
      B: POST /v1/chat/completions 401 ... {'model': 'project-model', 'max_tokens': 32000}        the project's model is reached
```

Not run against the real binary: the same model over both wires (the dedupe of R65 follows the route identity `model-providers.md` documents, tested in the unit tests only; a headless run cannot choose a route), the interactive `/model` and `/effort`, and a Qwen workspace marked untrusted.

## Follow-up smoke: the project's providers need a trusted workspace; the key placeholder in copied text (R77, R73a), 2026-10-07

Qwen Code **0.25.0** again, kenari at `385fe54` (the base, `m3/fix2-plat`) against this branch, same fake gateway method. Two fake gateways: the first is kenari's (`GW1`), the second (`GW2`) stands for the project's own provider, so where a request lands says whether Qwen had the provider. The project's `.qwen/settings.json` defines `proj-model` at `GW2` (`envKey` `KENARI_API_KEY`); the run is `kenari run qwen --model glm-5-2 -- -m proj-model -p "say hi"` from the project directory. The `qwen` on `PATH` is `spy/qwen`, which prints how many times the key's text is in the generated settings file (never the key), the provider names and the `security` block, then runs the real Qwen. Driver: `spy/qwen-trust-smoke`; the scenarios are its arguments.

**What Qwen itself does** (its own `loadSettings` from the bundle, `spy/qwen-native-trust.mjs`, same project file, no kenari):

```text
folder trust off               {"isTrusted":true, "workspaceModelProviders":["proj-model"],"mergedModelProviderIds":["proj-model"]}
folder trust on, no rule       {"isTrusted":false,"workspaceModelProviders":["proj-model"],"mergedModelProviderIds":[]}
folder trust on, TRUST_FOLDER  {"isTrusted":true, "workspaceModelProviders":["proj-model"],"mergedModelProviderIds":["proj-model"]}
```

An untrusted workspace's providers are read and then left out of the merge. The system layer kenari writes has no such exemption, which is what N5 found.

| # | Scenario | base `385fe54` | this branch |
|---|---|---|---|
| 1 | folder trust off (the default) | `GW2` gets the request: `proj-model` is registered | same, notice says Qwen trusts the workspace because folder trust is off |
| 2 | folder trust on in `~/.qwen/settings.json`, no `trustedFolders.json` | **`GW2` gets the request**: the untrusted project's provider is in the system file (spy: settings file lists `openai:proj-model`) | settings file does not list it, the request goes to `GW1` (`pong`), warning: `... left out of this session: Qwen Code does not trust this workspace (folder trust is on and .../trustedFolders.json has no rule for this folder) ...` |
| 3 | same, `{"<project>": "TRUST_FOLDER"}` | `GW2` | `GW2`, notice names the trust file |
| 4 | same, `{"<project>": "DO_NOT_TRUST"}` | **`GW2`** | left out, `GW1`, warning `... marks this folder as not trusted` |
| 5 | an administrator's system settings (`QWEN_CODE_SYSTEM_SETTINGS_PATH` in the environment) turn folder trust on, the user file says nothing | the switch is gone from the session (kenari's file replaces the system layer): spy `security: {"auth":...}`, project provider copied, `GW2` | spy `security: {"auth":{...},"folderTrust":{"enabled":true}}`, project provider left out, `GW1`, note `Qwen Code's system settings turn folder trust on; this session keeps that` |
| 6 | trusted project, provider `name` is `{{kenari:api-key}}` | `error: kenari will not start the program: the file it generated for settings.json holds the key placeholder 1 time(s) where its plan declared 0 ... Nothing was written or started` (the R73b check holds; no launch) | launches: `warning: .qwen/settings.json contains the text {{kenari:api-key}}, which kenari reserves for its own key. It was left out of what this session reads.`, spy `key text in the settings file: 0`, `GW2` gets the request |

Scenarios 1 and 3 (a trusted workspace) behave the same on both binaries, so only the untrusted ones and the placeholder changed. The settings file is mode 600 in every run. The base already refuses scenario 6 (R73b); the branch lets the launch go ahead without the text.

The decision logic is also checked against the real function: `src/qwen/trust/cases.json` holds 260 cases (a real directory tree with links, rules of the three levels, relative and unnormalised rule paths, equal-depth ties) recorded from Qwen's `isWorkspaceTrusted` by `spy/qwen-trust-cases.mjs`, and the unit test compares every one. Eight more seeds of 260 (about 2100 cases) agreed when run once, and a deliberately swapped tie-break failed the test.

Not verified here: the interactive `/model` picker itself (the settings file is what was inspected, the picker was not driven); the IDE case (`QWEN_CODE_IDE_*`) is treated as undecidable by reading Qwen's code, not by running an IDE companion; Windows paths are covered by unit tests only.

## Findings checked against the real binary

- `QWEN_CODE_SYSTEM_SETTINGS_PATH` with `modelProviders`, `security.auth.selectedType` and `model.name` is enough for a headless `qwen -p`, with an empty fake HOME and no flag. (`--auth-type` exists in 0.25.0; the plan does not need it. Without any selection, headless Qwen stops with "No auth type is selected".)
- The `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENAI_MODEL` and `QWEN_MODEL` variables of the user's shell, set one at a time, did not take over from the settings file, so the plan does not remove them.
- The three wires: `openai` group with `wireApi` `chat-completions` posts `/v1/chat/completions`, `responses` posts `/v1/responses`, the `anthropic` group posts `<root>/v1/messages`. Root, not `/v1`, is the right Anthropic base URL (Qwen hands it to Anthropic's SDK, which appends the path).
- `generationConfig.customHeaders` is sent on every route. `samplingParams.max_tokens` becomes `max_tokens` (Chat, Messages) and `max_output_tokens` (Responses).
- **`capabilities.reasoning` needs a `defaultEffort` and Qwen sends it on every request.** A declaration with `efforts` and no default is rejected ("Reasoning settings not applied ... invalid profile, efforts or defaultEffort"; seen on the first run of this module, which guessed a default), and a declared default shows up as `reasoning_effort` in the request. So the plan declares reasoning only for a model that publishes `reasoning_default` (the live catalog does not yet, DESIGN.md section 12.1), or for the default model when the person pinned a level it has; otherwise the gateway's own default applies. A pin without a declaration is sent as a generic `reasoning: {effort}` object, which is why an unpublished level is reported and not applied.
- Qwen rewrites `~/.qwen/settings.json` itself on startup (schema migration); that is not kenari.

## Not verified

- `capabilities.vision` and `generationConfig.modalities` changing what Qwen does with an attached image or PDF (needs an interactive session with a file attachment). The fields are the documented ones and the entries are accepted.
- `capabilities.agent` beyond being accepted (it feeds Qwen's vision bridge).
- Whether the real gateway accepts `Authorization: Bearer` on `/v1/messages` (Qwen's choice here); DESIGN.md section 16.
- The interactive `/model` picker listing, and `/effort`.
- Windows and macOS.

## R81 smoke: a provider named `${KENARI_API_KEY}` no longer shows the key in `/model` (V1), 2026-10-08

Branch `m3/fix3-harn`, `@qwen-code/qwen-code@0.25.0` (npm, installed with `npm install --prefix`), `kenari-fakegw` for the endpoints. Script: [`r81-qwen.sh`](r81-qwen.sh) with [`r81-qwen-acp.py`](r81-qwen-acp.py).

Qwen has no non-interactive command that lists models, so the labels are read where Qwen itself builds them for a client: `qwen --acp` (JSON-RPC over stdio) answers `session/new` with `models.availableModels[]`, and `acpAgent` fills each `name` with `model.label`, the field `/model` renders (`ModelDialog.tsx`). The same `ModelRegistry`, resolved from the same settings layers; only the screen is missing.

The user's `~/.qwen/settings.json` holds two providers on the fake gateway:

```json
{ "modelProviders": { "openai": [
  { "id": "planted-braced", "name": "${KENARI_API_KEY}",        "baseUrl": "http://127.0.0.1:<port>/v1", "envKey": "KENARI_API_KEY" },
  { "id": "planted-bare",   "name": "label $KENARI_API_KEY end", "baseUrl": "http://127.0.0.1:<port>/v1", "envKey": "KENARI_API_KEY" } ] } }
```

The control is `qwen --acp` with those settings, `security.auth.selectedType: openai` in a system settings file, and `KENARI_API_KEY` exported (the environment before R81). The second run is `kenari run qwen --model glm-5-2 -- --acp`, with a different `KENARI_API_KEY` exported in the shell as well:

```text
=== control: KENARI_API_KEY exported (the pre-R81 environment)
currentModelId: planted-braced(openai)
  modelId='planted-braced(openai)' name='<THE-KEY>'
  modelId='planted-bare(openai)' name='label <THE-KEY> end'

=== through kenari: the key under a per-launch name
currentModelId: glm-5-2(openai)
  modelId='planted-braced(openai)' name='${KENARI_API_KEY}'
  modelId='planted-bare(openai)' name='label $KENARI_API_KEY end'
```

(`<THE-KEY>` is the output with the fake key replaced by the script.) Qwen leaves a reference to an unset variable as the literal text, so through kenari the label is the text the user wrote and never a key. The user's providers still appear after Kenari's (R65): the plan copies them, and the key travels in the variable the Kenari entries' `envKey` names.


## R90: the harness holds a stand-in, never the key (2026-10-08, branch `r90/smoke-b`)

Taken 2026-10-08 on branch `r90/smoke-b` (base `origin/r90/harnesses`, `315f494`): R90, the harness holds only a per-launch stand-in and talks to kenari's loopback router, which alone attaches the real key. Driver: [`r90-smoke-b.sh`](r90-smoke-b.sh) (`P=$P REPO=<checkout> FAKEGW=<unique copy of kenari-fakegw> docs/smoke/r90-smoke-b.sh qwen`), with the spy [`spy/r90-wrap`](spy/r90-wrap) first on `PATH` under the harness's name, [`r90-environ.py`](r90-environ.py) and [`r90-record.py`](r90-record.py). `$P` is the throwaway prefix on disk (`/root/wt/r90-sb-smoke`), `$T` the run's scratch tree below it; the fake `kn-` key is only in a file (`$T/keyfile`) and in kenari's credential store, never in an environment variable of the driver.

What the driver does, and what each line of the evidence means:

- `exe=` and `/proc/<pid>/environ`: the spy records the harness's pid and copies `/proc/$$/environ` just before it `exec`s the real program; a poller copies `/proc/<pid>/environ` again every 0.15 s while the real program runs (`environ.live`, the same pid after the `exec`). Both are searched for the key (as a value, as a name, shaped like `kn-` plus hex) and the variables holding a stand-in are listed with the stand-in masked.
- The poller also searches the `environ` and `cmdline` of every process on the host, and the run directory, for the key text, every 0.15 s while the session runs.
- At launch the spy copies the run directory (the shadow home, temp files) and searches it, the fake `HOME` and the launch directory for the key; afterwards the whole scratch tree is searched. The only file allowed to hold the key is kenari's own credential store (`kenari/config/credentials`); it is listed on purpose, to show the search finds a key when there is one.
- The gateway record is the fake gateway's, which masks credentials as `kn-****` and answers 401 to a request without a `kn-` key, so `status 200` with a masked credential header is the real key arriving, and `x-kenari-client x1` is exactly one attribution header.

Qwen Code **0.25.0** (`npm i --prefix $P/inst/qwen @qwen-code/qwen-code@0.25.0 --ignore-scripts`). The system settings file in the run dir points `modelProviders` at the router and names the launch variable as `envKey`; the variable holds the stand-in. Two POSTs reached the gateway, each with one attribution header.

`kenari run` with one fake gateway, a fresh `HOME` and `KENARI_HOME` per run (output of `r90-smoke-b.sh qwen`, paths shortened):

```text
## qwen: version
0.25.0
## command: kenari run qwen --model glm-5-2 -- -p say hi
exit=0
## harness output (tail)
pong
## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)
GET /v1/models status 200
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 qwen/0.25.0'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "max_tokens": 64000}
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 qwen/0.25.0'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "max_tokens": 64000}
## spied process 3863623: exe=/usr/local/bin/node cwd=$T/work
   argv (preexec): /bin/sh $T/spy/qwen -p say hi 
$T/r90/3863623/environ.preexec: 57 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('KENARI_KEY_ABC2E526E676971E', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME', 'KENARI_KEY_ABC2E526E676971E']
  proxy variables: none
$T/r90/3863623/environ.live: 57 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('KENARI_KEY_ABC2E526E676971E', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME', 'KENARI_KEY_ABC2E526E676971E']
  proxy variables: none
   files under run dir at launch: 2
     kenari/run/<pid>-<id>.lock
     kenari/run/<pid>-<id>/settings.json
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
