# Kimi Code smoke (manual evidence)

Real binary, driven headless through the `kenari` binary built from this branch, against `kenari-fakegw`. Not part of `cargo test` (it installs from the network); it is the evidence until the canary exists (DESIGN.md §10).

- Harness: Kimi Code CLI `@moonshot-ai/kimi-code` 2.1.1 (npm), binary `kimi`. This is the TypeScript successor of the archived Python `kimi-cli`; the old one answers to the same binary name with a 1.x version and is outside the tested range.
- Module: `crates/kenari-harnesses/src/kimi.rs`. Strategy: Env (`KENARI_API_KEY`) + ShadowHome over `KIMI_CODE_HOME` (`config.toml` merged). The model is chosen by `default_model` in the merged file, so a person's own `-m` still wins.
- Date: 2026-10-07, Linux x86_64, Node 22.23.3.

## 1. Install into a throwaway prefix

```sh
T=/tmp/kenari-smoke; mkdir -p $T
nice -n 19 ionice -c3 npm i --prefix $T/kimi --no-audit --no-fund @moonshot-ai/kimi-code
$T/kimi/node_modules/.bin/kimi --version        # 2.1.1
```

## 2. Fake gateway

Same fixture as `docs/smoke/pi.md` (the live catalog plus `resp-only-1`, a Responses-only model):

```sh
target/debug/kenari-fakegw --fixture $T/fixture.json --port 0 --record $T/kimi.jsonl --script echo &
PORT=<the printed port>
```

## 3. A user with their own Kimi config

```sh
mkdir -p $T/s-kimi/home/.kimi-code $T/s-kimi/kh $T/s-kimi/work
printf '# my own kimi config, must survive untouched\ndefault_model = "kimi-code/k3"\ntelemetry = false\n' > $T/s-kimi/home/.kimi-code/config.toml
(cd $T/s-kimi && sha256sum home/.kimi-code/config.toml > before.sha)
```

## 4. Runs

```sh
K() { cd $T/s-kimi/work && env -i PATH=$T/kimi/node_modules/.bin:/usr/local/bin:/usr/bin:/bin HOME=$T/s-kimi/home \
  KENARI_HOME=$T/s-kimi/kh KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef KIMI_DISABLE_TELEMETRY=1 \
  timeout 180 /path/to/target/debug/kenari "$@" </dev/null; }

K run kimi --model agnes-2-0-flash:free          -- -p ping   # Chat
K run kimi --model claude-fable-5 --effort high  -- -p ping   # Messages
K run kimi --model resp-only-1 --effort low      -- -p ping   # Responses
```

Output (the model's echo, as Kimi prints it):

```
• model=agnes-2-0-flash:free image=false tools=26
• model=claude-fable-5 image=false tools=26
• model=resp-only-1 image=false tools=26
```

What `kenari-fakegw` recorded (`$T/kimi.jsonl`, summarised):

```
POST /v1/chat/completions 200 authorization=kn-**** x-kenari-client="kenari/0.1.0 kimi/2.1.1"  model=agnes-2-0-flash:free
POST /v1/messages         200 x-api-key=kn-**** anthropic-version=2023-06-01 x-kenari-client="kenari/0.1.0 kimi/2.1.1"
                              model=claude-fable-5  thinking={"type":"adaptive","display":"summarized"} output_config={"effort":"high"}
POST /v1/responses        200 authorization=kn-**** x-kenari-client="kenari/0.1.0 kimi/2.1.1"
                              model=resp-only-1  reasoning={"effort":"low","summary":"auto"}
```

So: one provider per protocol (`kenari` type `openai` at `/v1`, `kenari-anthropic` type `anthropic` at the root, `kenari-responses` type `openai_responses` at `/v1`), the model id sent exactly, the key read from `KENARI_API_KEY` through `api_key_env`, the attribution header from the provider's `custom_headers`, `--effort high` as `[thinking] effort` and from there `output_config.effort` with adaptive thinking (Kimi infers adaptive from the Claude family and version in the id, so the module does not force it).

## 5. Capabilities, through Kimi's own tools

A gateway whose script answers the first request with a `ReadMediaFile` tool call on an 8x8 PNG (`--script 'tool:ReadMediaFile:{"path":"'$T'/red.png"}'`):

```
K run kimi --model agnes-2-0-flash:free -- -p "look at the picture"
   -> the follow-up request carries an image part          (capabilities = ["image_in", "tool_use"])
K run kimi --model glm-5-2 -- -p "look at the picture"
   -> • tool result received: ... Tool "ReadMediaFile" not found
                                                            (no image_in: Kimi does not even offer the tool)
```

`glm-5-2` publishes levels `high, xhigh` and no default, and Kimi sent `reasoning_effort="xhigh"` for it (Kimi's own pick when `default_effort` is absent). The production catalog's `reasoning_default` (DESIGN.md §12.1), once published, becomes `default_effort`.

## 6. Kimi's own validation of the generated file

The merged `config.toml` of a run, copied from the shadow by a wrapper script named `kimi` ahead of the real one on PATH, was checked by Kimi:

```
K run kimi --model claude-fable-5 -- doctor
  OK config.toml  .../run/<id>/home/config.toml
  All checked config files are valid.        (73 kenari model aliases)
```

## 7. Checks after the runs

```
home/.kimi-code/config.toml: OK        # sha256 -c before.sha: the user's file is byte-identical
grep -rl 0123456789abcdef home kh      # (nothing: the key is on no disk)
ls kh/run | wc -l                      # 0
```

Kimi's own new state (sessions, logs, `device_id`, `session_index.jsonl`, `workspaces.json`) was written back to the real `~/.kimi-code`, and files it appends to or rewrites on later runs were updated through the symlinks with no `.kenari-conflict` copy. A first run with no `~/.kimi-code` at all works the same.

## 8. The registry alternative in the guide

`kimi provider add https://kenari.id/.well-known/models.dev.json` against a fresh `KIMI_CODE_HOME` (production, read-only fetch, no key):

```
Imported 1 provider (72 models) from https://kenari.id/.well-known/models.dev.json:
  - kenari
provider "kenari" declares credential env var "KENARI_API_KEY" (dash in the original) set api_key_env in config.toml to use it
```

It writes `[providers.kenari]` with `api_key = ""` and `[models."kenari/<id>"]` for every model, which is the alias scheme this module uses too. The guide says to replace `api_key = ""` with `api_key_env = "KENARI_API_KEY"`, because Kimi never binds the registry's variable by itself. The document is one provider of type `openai`, so Claude models come over Chat there; the per-protocol providers are what `kenari kimi` adds. (DESIGN.md §12.3 names `/v1/registry.json` for this document; that path was a 404 today and `/.well-known/models.dev.json` is live.)

## 7. State the plan must not lose to (R71)

Same clean environment as section 4, a throwaway prefix `/tmp/m3gb` for the home directories, `kenari-fakegw` copied to a unique file name, and the `kenari` of this branch against the `kenari` of the commit before it (the base `275073c`). `showthink.py` (this directory) prints, for each POST of a `rec.jsonl`, the model and the `thinking`, `output_config`, `reasoning` and `reasoning_effort` fields of the body.

**The `KIMI_MODEL_*` family.** The user once followed the Env recipe and still exports it (`KIMI_MODEL_NAME=env-model KIMI_MODEL_PROVIDER_TYPE=openai KIMI_MODEL_BASE_URL=<the gateway>/v1 KIMI_MODEL_API_KEY=... KIMI_MODEL_MAX_CONTEXT_SIZE=200000`). Kimi's environment overlay makes that model the default over `default_model`:

```
K run kimi --model agnes-2-0-flash:free -- -p ping
base 275073c:  POST /v1/chat/completions status 400  model=env-model        (the exported model won; the chosen one was never asked for)
this branch:   warning: ignoring KIMI_MODEL_API_KEY, KIMI_MODEL_BASE_URL, KIMI_MODEL_MAX_CONTEXT_SIZE, KIMI_MODEL_NAME and KIMI_MODEL_PROVIDER_TYPE from your environment; ...
               POST /v1/chat/completions status 200  model=agnes-2-0-flash:free
```

**`[thinking] enabled = false` in the user's file.** Kimi resolves disabled thinking to `off` before it reads the effort. `gpt-oss-120b` (a toggle, not always-thinking), `--effort high`, a real `config.toml` with `enabled = false`:

```
base 275073c:  no request at all in 120 s (Kimi 2.1.1 -p waits and never calls the model: the effort was defeated)
this branch:   /v1/chat/completions 200 {'model': 'gpt-oss-120b', 'reasoning_effort': 'high'}
control:       the base with `enabled = true` in the user's file: reasoning_effort high, as above
```

(`claude-fable-5` is always-thinking, so it ignores `enabled = false` on both sides and cannot show this.)

**An effort Kimi does not document.** `--effort minimal` on `claude-fable-5`:

```
base 275073c:  /v1/messages 200 {'thinking': {'type': 'adaptive', ...}, 'output_config': {'effort': 'minimal'}}   (written to [thinking] and passed on)
this branch:   /v1/messages 200 {'thinking': {'type': 'adaptive', ...}, 'output_config': {'effort': 'high'}}      (withheld, with the notice; the model's own default)
```

## Verified here

- `KIMI_CODE_HOME` moves everything; Kimi reads its config and writes its state through the shadow home's symlinks.
- Anthropic base URL for Kimi is the root (`https://kenari.id`); Kimi's client appends `/v1/messages` (research marked it UNVERIFIED).
- `api_key_env` is re-read from the child environment, `custom_headers` reach the gateway, `capabilities` decide what Kimi offers (`ReadMediaFile`), `support_efforts` and `[thinking] effort` reach the wire.
- The single-model Env route (`KIMI_MODEL_*`) was not run; it is only described in the guide (`KIMI_MODEL_PROVIDER_TYPE` takes `kimi`, `anthropic` or `openai` and no Responses, per the docs).

## Still unverified

- Interactive (TUI) mode under the shadow home. Only `-p` was run.
- A `/model` switch inside Kimi writes `config.toml` in the shadow, which is not written back (owned files never are), so it does not persist; the person sets `[harness.kimi] model` instead.
- The real gateway (these runs are against `kenari-fakegw`).
- Kimi 2.1.x releases other than 2.1.1.

## R90: the harness never holds the Kenari key (2026-10-08, branch `r90/smoke-a`, base `r90/harnesses` `315f494`)

Real Kimi Code 2.1.1 run once through `kenari` against `kenari-fakegw`, to show what R90 promises (`docs/r90-key-boundary.md`): the harness holds only a per-launch stand-in and talks only to kenari's router on `127.0.0.1`, which attaches the real key. Driver: [`r90-smoke-a.sh`](r90-smoke-a.sh) (the process watcher is [`spy/r90-watch.py`](spy/r90-watch.py)). Install and scratch space on disk under `/root/wt/r90-sa-smoke` (never `/tmp`), deleted afterwards; fake gateway copied to a unique name.

Command (fake `HOME`, `KENARI_HOME`, `KENARI_BASE_URL` = the fake gateway, file credential store, a fake `kn-` key from `kenari login --api-key`):

```sh
kenari run kimi --model glm-5-2 -- -p ping
```

**What the gateway recorded** (credentials are masked by `kenari-fakegw`; the stand-in is `kenari-router-...`, not `kn-` shaped, so `kn-****` can only be the real key that the router attached):

```
POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 kimi/2.1.1'
```

**What the harness held while it ran.** `r90-watch.py` polled `/proc/<pid>/environ` and `/proc/<pid>/cmdline` of every descendant of the `kenari` process every 10 ms, and read every file under kenari's run directory. Values are never printed, only whether the key (or its hex part) occurs in them:

| pid | process | role | env vars | stand-in-shaped values | key in env or argv |
|---|---|---|---|---|---|
| 3869326 | kenari | kenari itself | 57 | none | no |
| 3869330 | node | version probe (kenari's detection, runs before the plan is built) | 57 | none | no |
| 3869346 | node | the harness | 59 | `KENARI_KEY_021DDD0BAC24BF17` (62 chars) | no |
| 3869433 | bash | a shell the harness started to read its login environment | 59 | `KENARI_KEY_021DDD0BAC24BF17` (62 chars) | no |

Run directory files seen while it ran (35; 0 hold the stand-in, **0 hold the key**):

- `3869326-bebb37f1280fa822.lock` (644, 0 B)
- `shadow-home/.config.toml.kenari-ed6fe2b5bd533598.tmp` (600, 15142 B)
- `shadow-home/cache/query-store.wiping-3869346-eadd8449-2f5d-45dc-9182-235a290e13a5/shard-00/db.lock` (644, 89 B)
- `shadow-home/cache/query-store.wiping-3869346-eadd8449-2f5d-45dc-9182-235a290e13a5/shard-01/db.lock` (644, 89 B)
- `shadow-home/cache/query-store.wiping-3869346-eadd8449-2f5d-45dc-9182-235a290e13a5/shard-02/db.lock` (644, 89 B)
- `shadow-home/cache/query-store.wiping-3869346-eadd8449-2f5d-45dc-9182-235a290e13a5/shard-03/db.lock` (644, 89 B)
- `shadow-home/cache/query-store.wiping-3869346-eadd8449-2f5d-45dc-9182-235a290e13a5/shard-04/db.lock` (644, 89 B)
- `shadow-home/cache/query-store.wiping-3869346-eadd8449-2f5d-45dc-9182-235a290e13a5/shard-05/db.lock` (644, 89 B)
- and 27 more

After the run: `grep -rlaF <key>` and `grep -rlaF <hex part of the key>` over the whole scratch world (fake `HOME`, XDG directories, the work directory, the gateway output) found nothing; the only file with the key is kenari's own credential store (the login). The run directory was empty after exit.

**Routes** (same harness, three models; every run: exit 0, every POST `200` with `kn-****` and exactly one `X-Kenari-Client`, no process but kenari held the key, no run-dir file held it):

| Route | Last gateway POST | Result |
|---|---|---|
| Chat | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 kimi/2.1.1'` | PASS |
| Messages | `POST /v1/messages 200 model=claude-fable-5 authorization=kn-**** x-kenari-client='kenari/0.1.0 kimi/2.1.1'` | PASS |
| Responses | `POST /v1/responses 200 model=resp-only-1 authorization=kn-**** x-kenari-client='kenari/0.1.0 kimi/2.1.1'` | PASS |
| Chat, key also exported in kenari's shell | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 kimi/2.1.1'` | PASS |

Kimi started `/bin/bash -l -c /usr/bin/env` to read its login environment (the `bash` row in the table above). That child inherits the stand-in and, like its parent, not the key. A harness that forwards its environment to a subprocess or a model is exactly the case R90 closes: what leaks is the stand-in.
