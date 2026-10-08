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

So: one provider per protocol (`kenari` with `api_style = "openai"` at `/v1`, `kenari-anthropic` with `anthropic` at the root, `kenari-responses` with `openai-responses` at `/v1`), the model selected by `active_model = "kenari/<id>"` in the merged file and, since R76, by `VIBE_ACTIVE_MODEL` in the environment (section 8: Vibe's environment layer sits above the user's and the project's file, so a `/model` switch made inside Vibe, which is persisted to the file, does not stick; the TUI was not driven), the key read from `KENARI_API_KEY` through `api_key_env_var`, the attribution header from `extra_headers`, and `--effort` pinned on the chosen model's `thinking` and sent in each protocol's own field.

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

## 8. The model travels in the environment; `.env` references; explicit levels (R74, R76, R80; 2026-10-07, branch `m3/fix2-vh`)

Vibe 2.26.0 from PyPI (`uv tool install mistral-vibe==2.26.0` into a throwaway prefix, uv 0.12.23), `kenari-fakegw` copied to a unique name, `kenari` of this branch against `kenari` of the base `385fe54`. The spy `spy/vibe` in this directory puts itself first on `PATH`, prints `VIBE_HOME`, the spellings of `VIBE_ACTIVE_MODEL` in the child (values hidden) and, for the shadow home's `.env`, whether each variable holds the injected key under the Vibe install's own python-dotenv (`dotenv_values`, interpolation on, as `load_dotenv_values` calls it), then `exec`s the real `vibe`. `showthink.py` prints the POSTs of the recording. The user's `config.toml` is `vim_keybindings = true` and is byte-identical afterwards in every run.

**Vibe's precedence, without kenari** (a hand-made `VIBE_HOME` with a provider at the fake gateway and two models `a` = `agnes-2-0-flash:free`, `b` = `glm-5-2`; which model the gateway saw):

```text
user file a                                                   -> agnes
user file a, env VIBE_ACTIVE_MODEL=b                          -> glm-5-2   (environment over the user file)
user file a, env vibe_active_model=b                          -> glm-5-2   (names are read without regard to case)
user file b, project .vibe/config.toml a, cwd = the project   -> agnes     (project over user)
same, env VIBE_ACTIVE_MODEL=b                                 -> glm-5-2   (environment over the project)
user file b, cwd elsewhere, vibe --workdir <project>          -> agnes     (--workdir picks the project after the launch directory)
same, env VIBE_ACTIVE_MODEL=b                                 -> glm-5-2
$VIBE_HOME/.env with vibe_active_model=b, user file a         -> glm-5-2   (.env fills environ with the lowercase name too)
```

So the environment is the one layer a plan can reach that beats both files, whichever directory Vibe ends up in, and a lowercase spelling counts. (An agent profile such as `--agent lean` sits above it; kenari cannot reach that.)

**N4, through kenari** (`vibe --model agnes-2-0-flash:free`; a project file with `active_model = "mistral-medium-3.5"`, which Vibe would take to its own Mistral provider and fail on without a `MISTRAL_API_KEY`):

```text
                                                              base 385fe54                                      this branch
A  --workdir <project> from a directory without one          Error: Missing MISTRAL_API_KEY (project won)       POST /v1/chat/completions 200 model=agnes-2-0-flash:free
B  exported vibe_active_model=mistral-medium-3.5             Error: Missing MISTRAL_API_KEY (alias won)         warning: ignoring vibe_active_model from your environment ... ; 200 agnes
B2 exported VIBE_ACTIVE_MODEL=mistral-medium-3.5             warning: ignoring VIBE_ACTIVE_MODEL ...; 200 agnes  same
C  ~/.vibe/.env: vibe_active_model=mistral-medium-3.5        Error: Missing MISTRAL_API_KEY (.env alias won)    200 agnes (the shadow's .env lacks the line; spy: only OTHER left); real .env unchanged
```

The spy on this branch shows `VIBE_ACTIVE_MODEL=kenari/agnes-2-0-flash:free` in every run, and `env has` only that one spelling.

**N2, `~/.vibe/.env` with `KENARI_API_KEY=old-value-...` then `MISTRAL_API_KEY="${KENARI_API_KEY}"`:**

```text
base 385fe54:   spy: .env MISTRAL_API_KEY: is the injected Kenari key      (the old assignment is removed from the copy, so the reference falls to the process's key;
                                                                           a Vibe left on its native model would send it to Mistral)
this branch:    error: <home>/.vibe/.env has a line that would take a different value in this session (line 2: MISTRAL_API_KEY refers to ${KENARI_API_KEY}). ... Remove or rewrite that line, then run the command again. kenari does not modify it
                (no Vibe started; real .env byte-identical)
```

**N8, explicit levels over Chat** (`gpt-5-4-mini`):

```text
--effort none     base: warning ... "none" cannot be expressed on this route; POST 200 {'model': 'gpt-5-4-mini'}   (no reasoning field sent)
                  this branch: error: Mistral Vibe cannot express --effort none: over Chat Completions Vibe sends no reasoning setting when thinking is off, so gpt-5-4-mini would not be told to stop reasoning. Use --effort low for the least thinking, or leave --effort off
--effort low      200 {'model': 'gpt-5-4-mini', 'reasoning_effort': 'low'}        (both)
--effort xhigh    base: warning, 200 {'model': 'gpt-5-4-mini'}; this branch: error: Mistral Vibe cannot express --effort xhigh: Vibe cannot send that thinking level to gpt-5-4-mini (it sends off, low, medium, high, max). ...
saved effort = none (kenari configure vibe --effort none, no flag): warning as before, run goes on, 200 {'model': 'gpt-5-4-mini'}
```

What was not exercised: the TUI (only `-p`), so the effect of `/model` under the variable is from Vibe's source (`EnvironmentLayer` sits above the user layer a `/model` switch writes to) and not seen.

## Verified here

- `VIBE_HOME` moves everything; Vibe reads and writes through the shadow home.
- Anthropic base URL for Vibe is the root: `api_base` plus `/v1/messages` (research: from the docs; now seen on the wire). Chat is `api_base` plus `/chat/completions`, Responses `api_base` plus `/responses`.
- `active_model` in the shadow `config.toml` selects a `kenari/<id>` alias (a slash and a colon in the alias are fine). An exported `VIBE_ACTIVE_MODEL=devstral-2` (in any spelling, since R76) is replaced in the child by the pin, with `warning: ignoring VIBE_ACTIVE_MODEL from your environment; ...`, and the run goes to the chosen model. (A `VIBE_ACTIVE_MODEL` set by hand does select a model, which is how the first hand-made trial of this smoke worked; research listed `VIBE_*` overrides as UNVERIFIED.)
- Over Responses Vibe sends `max` as `xhigh` and `off` as `none` (source: `_map_reasoning_effort`); the renderer's `thinking_levels` follow that.

## Not exercised

- Images. Vibe takes them from the TUI or ACP, not from `-p`, so the only evidence for `supports_images` is the schema check above and Vibe's source (`_messages_for_backend` drops images for a model without it).
- Interactive (TUI) mode under the shadow home. Only `-p` was run.
- The real gateway (these runs are against `kenari-fakegw`).
- Vibe 2.26.x releases other than 2.26.0.

## R82 smoke: a `.env` that exists and was not read refuses the launch, 2026-10-08

The real `kenari` binary and real files (a stub `vibe` printing `vibe 2.26.0`; only the plan and its refusal are exercised, so `--dry-run`). Script: [`r82-dotenv.sh`](r82-dotenv.sh).

```text
### Vibe, a 1.5 MiB .env with the N2 pattern past the 1 MiB read limit   (.env is 1200061 bytes)
error: <home>/.vibe/.env exists but could not be read (it is larger than 1048576 bytes), so kenari cannot check it for lines that expand the variables this session sets. Make it readable, or move it away, then run the command again
exit=1
### Vibe, an unreadable .env (a directory in its place)
error: <home>/.vibe/.env exists but could not be read (it is not a regular file), so kenari cannot check it for lines that ...
exit=1
### Vibe, no .env at all
exit=0
```

Before R82 the first case launched: detection returned no facts for the oversized file, the check found nothing, and the executor, which has no size limit, then read the file and removed `KENARI_API_KEY=old-value`, leaving `MISTRAL_API_KEY="${KENARI_API_KEY}"` to expand to whatever the session set (V3A). With R81 the session's key is under another name, so the expansion would be empty; the refusal is the second line of defence the review asked for.

## R90: the harness never holds the Kenari key (2026-10-08, branch `r90/smoke-a`, base `r90/harnesses` `315f494`)

Real Mistral Vibe 2.26.0 run once through `kenari` against `kenari-fakegw`, to show what R90 promises (`docs/r90-key-boundary.md`): the harness holds only a per-launch stand-in and talks only to kenari's router on `127.0.0.1`, which attaches the real key. Driver: [`r90-smoke-a.sh`](r90-smoke-a.sh) (the process watcher is [`spy/r90-watch.py`](spy/r90-watch.py)). Install and scratch space on disk under `/root/wt/r90-sa-smoke` (never `/tmp`), deleted afterwards; fake gateway copied to a unique name.

Command (fake `HOME`, `KENARI_HOME`, `KENARI_BASE_URL` = the fake gateway, file credential store, a fake `kn-` key from `kenari login --api-key`):

```sh
kenari run vibe --model glm-5-2 -- -p ping --trust
```

**What the gateway recorded** (credentials are masked by `kenari-fakegw`; the stand-in is `kenari-router-...`, not `kn-` shaped, so `kn-****` can only be the real key that the router attached):

```
POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 vibe/2.26.0'
```

**What the harness held while it ran.** `r90-watch.py` polled `/proc/<pid>/environ` and `/proc/<pid>/cmdline` of every descendant of the `kenari` process every 10 ms, and read every file under kenari's run directory. Values are never printed, only whether the key (or its hex part) occurs in them:

| pid | process | role | env vars | stand-in-shaped values | key in env or argv |
|---|---|---|---|---|---|
| 3871275 | kenari | kenari itself | 56 | none | no |
| 3871298 | vibe | version probe (kenari's detection, runs before the plan is built) | 56 | none | no |
| 3871318 | vibe | the harness | 59 | `KENARI_KEY_BA2D6DF6070F7E57` (62 chars) | no |

Run directory files seen while it ran (49; 0 hold the stand-in, **0 hold the key**):

- `3871275-867348a569388370.lock` (644, 0 B)
- `shadow-home/.env` (600, 0 B)
- `shadow-home/config.toml` (600, 13297 B)
- `shadow-home/logs/session/active/.registry` (600, 0 B)
- `shadow-home/logs/session/active/811ca311-7232-b098-a6a3-a565b9533245.lock` (600, 0 B)
- `shadow-home/logs/session/active/811ca311-7232-b098-a6a3-a565b9533245.lock.json` (600, 134 B)
- `shadow-home/logs/session/active/process-output-cleanup.lock` (600, 0 B)
- `shadow-home/logs/session/active/process-output-cleanup.lock.json` (600, 120 B)
- and 41 more

After the run: `grep -rlaF <key>` and `grep -rlaF <hex part of the key>` over the whole scratch world (fake `HOME`, XDG directories, the work directory, the gateway output) found nothing; the only file with the key is kenari's own credential store (the login). The run directory was empty after exit.

**Routes** (same harness, three models; every run: exit 0, every POST `200` with `kn-****` and exactly one `X-Kenari-Client`, no process but kenari held the key, no run-dir file held it):

| Route | Last gateway POST | Result |
|---|---|---|
| Chat | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 vibe/2.26.0'` | PASS |
| Messages | `POST /v1/messages 200 model=claude-fable-5 authorization=kn-**** x-kenari-client='kenari/0.1.0 vibe/2.26.0'` | PASS |
| Responses | `POST /v1/responses 200 model=resp-only-1 authorization=kn-**** x-kenari-client='kenari/0.1.0 vibe/2.26.0'` | PASS |
| Chat, key also exported in kenari's shell | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 vibe/2.26.0'` | PASS |

Vibe's shadow `.env` is empty (0 B) and `config.toml` holds the provider with `api_key_env_var` naming the stand-in variable; no file holds a credential.
