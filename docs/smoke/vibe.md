# Mistral Vibe smoke (manual evidence)

Real binary, driven headless through the `kenari` binary built from this branch, against `kenari-fakegw`. Not part of `cargo test` (it installs from the network); it is the evidence until the canary exists (DESIGN.md §10).

- Harness: Mistral Vibe `mistral-vibe` 2.26.0 (PyPI, 2026-10-06), binary `vibe`.
- Module: `crates/kenari-harnesses/src/vibe.rs`. Strategy: Env (`KENARI_API_KEY`) + ShadowHome over `VIBE_HOME` (`config.toml` merged: `[[providers]]` and `[[models]]` upserted, `active_model` set).
- Date: 2026-10-07, Linux x86_64, Python 3.12 inside the tool environment.

## 1. Install into a throwaway prefix

`python3 -m venv` is unusable on this host (no `ensurepip`), so `uv` came from a release tarball, with every directory pointed into the scratch dir:

```sh
T=/tmp/kenari-smoke; mkdir -p $T/uv-dl && cd $T/uv-dl
curl -fsSL -o uv.tgz https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-unknown-linux-gnu.tar.gz
tar xzf uv.tgz                                   # uv 0.12.23
export UV_TOOL_DIR=$T/uv-tools UV_TOOL_BIN_DIR=$T/uv-bin UV_CACHE_DIR=$T/uv-cache UV_PYTHON_INSTALL_DIR=$T/uv-py UV_PYTHON_PREFERENCE=only-system
nice -n 19 ionice -c3 $T/uv-dl/uv-x86_64-unknown-linux-gnu/uv tool install mistral-vibe
$T/uv-bin/vibe --version                          # vibe 2.26.0
```

## 2. Fake gateway

Same fixture as `docs/smoke/pi.md` (the live catalog plus `resp-only-1`, a Responses-only model):

```sh
target/debug/kenari-fakegw --fixture $T/fixture.json --port 0 --record $T/vibe.jsonl --script echo &
PORT=<the printed port>
```

## 3. A user with their own Vibe config

```sh
mkdir -p $T/s-vibe/home/.vibe $T/s-vibe/kh $T/s-vibe/work
printf '# my own vibe config, must survive untouched\nvim_keybindings = true\n' > $T/s-vibe/home/.vibe/config.toml
(cd $T/s-vibe && sha256sum home/.vibe/config.toml > before.sha)
```

## 4. Runs

```sh
K() { cd $T/s-vibe/work && env -i PATH=$T/uv-bin:/usr/local/bin:/usr/bin:/bin HOME=$T/s-vibe/home \
  KENARI_HOME=$T/s-vibe/kh KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef \
  timeout 180 /path/to/target/debug/kenari "$@" </dev/null; }

K run vibe --model agnes-2-0-flash:free         -- -p ping --trust   # Chat
K run vibe --model claude-fable-5 --effort high -- -p ping --trust   # Messages
K run vibe --model resp-only-1 --effort low     -- -p ping --trust   # Responses
```

(`--trust` is Vibe's own flag for the working directory prompt, not kenari's.) Output, the model's echo:

```
model=agnes-2-0-flash:free image=false tools=10
model=claude-fable-5 image=false tools=10
model=resp-only-1 image=false tools=10
```

What `kenari-fakegw` recorded (`$T/vibe.jsonl`, summarised):

```
POST /v1/chat/completions 200 authorization=kn-**** x-kenari-client="kenari/0.1.0 vibe/2.26.0"  model=agnes-2-0-flash:free
POST /v1/messages         200 x-api-key=kn-**** anthropic-version=2023-06-01 x-kenari-client="kenari/0.1.0 vibe/2.26.0"
                              model=claude-fable-5  thinking={"type":"adaptive","display":"summarized"} output_config={"effort":"high"}
POST /v1/responses        200 authorization=kn-**** x-kenari-client="kenari/0.1.0 vibe/2.26.0"
                              model=resp-only-1  reasoning={"effort":"low"}
```

So: one provider per protocol (`kenari` with `api_style = "openai"` at `/v1`, `kenari-anthropic` with `anthropic` at the root, `kenari-responses` with `openai-responses` at `/v1`), the model selected by `active_model = "kenari/<id>"` in the merged file (not by an environment variable: Vibe's environment layer sits above the user's file, so by Vibe's source a variable would outvote a `/model` switch made inside Vibe, which is persisted to that file; the TUI was not driven), the key read from `KENARI_API_KEY` through `api_key_env_var`, the attribution header from `extra_headers`, and `--effort` pinned on the chosen model's `thinking` and sent in each protocol's own field.

## 5. Vibe's own validation of the generated file

The merged `config.toml` of a run, copied from the shadow by a wrapper script named `vibe` ahead of the real one on PATH, was validated with Vibe's own schema (`VibeConfigSchema.model_validate`, run with the tool environment's Python):

```
providers ['kenari', 'kenari-responses', 'kenari-anthropic']
73 kenari models validated
kenari/claude-fable-5        kenari-anthropic  thinking=high  levels=['low','medium','high','max']  images=True   context=1000000
kenari/glm-5-2               kenari            thinking=high  levels=['high']                        images=False  context=1048576
kenari/resp-only-1           kenari-responses  thinking=off   levels=['off','low','medium','high']  images=True   context=100000
kenari/qwen3-8-max           kenari            thinking=off   levels=['off','low','medium','high','max']  images=False  context=None
```

`qwen3-8-max` publishes nothing about reasoning, so Vibe's five default levels stay; `glm-5-2` advertises `high, xhigh` and cannot be switched off, and Vibe has no way to send `xhigh` over Chat, so `high` is its only level.

## 6. Checks after the runs

```
home/.vibe/config.toml: OK            # sha256 -c before.sha: the user's file is byte-identical
grep -rl 0123456789abcdef home kh     # (nothing: the key is on no disk)
ls kh/run | wc -l                     # 0
```

Vibe's own new state (`logs/`, `trusted_folders.toml`, `vibehistory`) was written back to the real `~/.vibe`, with no `.kenari-conflict` copy. A first run with no `~/.vibe` at all works the same.

## 7. State the plan must not lose to (R64, R71)

Same clean environment as section 4 (Vibe installed with `uv tool install mistral-vibe==2.26.0` into `/tmp/m3gb/uv-tools`, home directories under `/tmp/m3gb`, `kenari-fakegw` copied to a unique file name), and the `kenari` of this branch against the `kenari` of the commit before it (the base `275073c`). Every case has the user's `config.toml` with `vim_keybindings = true` only; the real files are byte-identical afterwards. `showthink.py` (this directory) prints, for each POST of a `rec.jsonl`, the model and the `thinking`, `output_config`, `reasoning` and `reasoning_effort` fields of the body.

**A project `.vibe/config.toml` that selects a model.** Vibe's layers, lowest to highest: user TOML, project TOML, `VIBE_*` variables. The working directory holds `.vibe/config.toml` with `active_model = "mistral-medium-3.5"`:

```
K run vibe --model agnes-2-0-flash:free -- -p ping --trust
base 275073c:  Error: Missing MISTRAL_API_KEY environment variable for mistral provider      (the project's model won)
this branch:   warning: <cwd>/.vibe/config.toml sets active_model, which outranks your own Vibe config, so this session selects agnes-2-0-flash:free with VIBE_ACTIVE_MODEL instead. ...
               POST /v1/chat/completions status 200  model=agnes-2-0-flash:free
```

The environment layer is the only one above the project's file, so in this one case the choice travels as `VIBE_ACTIVE_MODEL=kenari/<id>` (detection finds the file through the probe, walking up from the launch directory as Vibe does, and never echoes its text).

**`$VIBE_HOME/.env`.** Vibe loads it into every variable the process does not already have. `.env` holds `MISTRAL_API_KEY=...`, `VIBE_ACTIVE_MODEL=mistral-medium-3.5` and `KENARI_API_KEY=sk-stale-0123456789`:

```
base 275073c:  Error: Invalid API key (from env var MISTRAL_API_KEY)                         (kenari removes the exported variable; the file puts it back)
this branch:   POST /v1/chat/completions status 200  model=agnes-2-0-flash:free             (the shadow's .env lacks both lines; the real .env is untouched)
```

A stale `KENARI_API_KEY` alone in `.env` does **not** win on either side (`dotenvkey` run: status 200 on the base and on this branch): Vibe never lets the file override a variable the process already has, and kenari always sets that one. Removing it from the shadow's copy is defence, not a fix; the model line is the one that bites.

**`[models.alias]` instead of `[[models]]`.** The user's file has `[models.local]` (a form Vibe reads as readily as the list):

```
base 275073c:  error: .../config.toml: cannot apply the Kenari settings to it (/models: holds a value that is not a list ...)
this branch:   model=agnes-2-0-flash:free image=false tools=10 ; status 200   (entries are merged one by one under [models."kenari/<id>"], the user's [models.local] stays)
```

**`--effort none` over Chat.** `gpt-5-4-mini` advertises `none`; Vibe omits `reasoning_effort` when thinking is off and only its Responses adapter sends `none`:

```
K run vibe --model gpt-5-4-mini --effort none -- -p ping --trust
base 275073c:  /v1/chat/completions 200 {'model': 'gpt-5-4-mini'}                    (no notice)
this branch:   warning: Vibe sends no reasoning setting over Chat Completions when thinking is off, so gpt-5-4-mini may still reason by its own default; "none" cannot be expressed on this route
               /v1/chat/completions 200 {'model': 'gpt-5-4-mini'}
K run vibe --model gpt-5-4-mini --effort high ...  ->  {'model': 'gpt-5-4-mini', 'reasoning_effort': 'high'}
```

## Verified here

- `VIBE_HOME` moves everything; Vibe reads and writes through the shadow home.
- Anthropic base URL for Vibe is the root: `api_base` plus `/v1/messages` (research: from the docs; now seen on the wire). Chat is `api_base` plus `/chat/completions`, Responses `api_base` plus `/responses`.
- `active_model` in the shadow `config.toml` selects a `kenari/<id>` alias (a slash and a colon in the alias are fine). An exported `VIBE_ACTIVE_MODEL=devstral-2` is removed from the child, with `warning: ignoring VIBE_ACTIVE_MODEL from your environment; ...`, and the run still goes to the chosen model. (A `VIBE_ACTIVE_MODEL` set by hand does select a model, which is how the first hand-made trial of this smoke worked; research listed `VIBE_*` overrides as UNVERIFIED.)
- Over Responses Vibe sends `max` as `xhigh` and `off` as `none` (source: `_map_reasoning_effort`); the renderer's `thinking_levels` follow that.

## Not exercised

- Images. Vibe takes them from the TUI or ACP, not from `-p`, so the only evidence for `supports_images` is the schema check above and Vibe's source (`_messages_for_backend` drops images for a model without it).
- Interactive (TUI) mode under the shadow home. Only `-p` was run.
- The real gateway (these runs are against `kenari-fakegw`).
- Vibe 2.26.x releases other than 2.26.0.
