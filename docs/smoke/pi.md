# Pi smoke (manual evidence)

Real binary, driven headless through the `kenari` binary built from this branch, against `kenari-fakegw`. Not part of `cargo test` (it installs from the network); it is the evidence until the canary exists (DESIGN.md §10).

- Harness: Pi `@earendil-works/pi-coding-agent` 1.0.4 (npm, published 2026-10-05), binary `pi`.
- Module: `crates/kenari-harnesses/src/pi.rs`. Strategy: Env (`KENARI_API_KEY`) + ShadowHome over `PI_CODING_AGENT_DIR` (`models.json` merged) + Flags (`--provider kenari --model <id> [--thinking <level>]`).
- Date: 2026-10-07, Linux x86_64, Node 22.23.3 (Pi needs Node 22.19 or later; with an older `node` first on PATH, Pi dies with a syntax error and `pi --version` prints Node's banner).

## 1. Install into a throwaway prefix

```sh
T=/tmp/kenari-smoke; mkdir -p $T
nice -n 19 ionice -c3 npm i --prefix $T/pi --ignore-scripts --no-audit --no-fund @earendil-works/pi-coding-agent
$T/pi/node_modules/.bin/pi --version        # 1.0.4
```

Nothing global is touched. The kenari binary is `cargo build -p kenari -p kenari-fakegw` (run under `nice -n 19 ionice -c3`, `-j 4`).

## 2. Fake gateway

The live catalog fixture plus one model that is Responses-only, so all three protocols are reachable:

```sh
python3 - <<'PY'
import json, os
d = json.load(open('crates/kenari-core/fixtures/catalog/live-2026-10-07.json'))
d['data'].append({"id": "resp-only-1", "object": "model", "name": "Responses Only 1", "owned_by": "openai",
  "endpoints": ["chat"], "context_length": 100000, "max_output_tokens": 8192,
  "modalities": {"input": ["text", "image"], "output": ["text"]}, "tool_call": True,
  "reasoning": True, "reasoning_options": ["low", "medium", "high"], "reasoning_toggle": True,
  "protocols": ["openai-responses"]})
json.dump(d, open(os.environ['T'] + '/fixture.json', 'w'))
PY
target/debug/kenari-fakegw --fixture $T/fixture.json --port 0 --record $T/pi.jsonl --script echo &
# prints: listening on http://127.0.0.1:<port>
PORT=<port>
```

`--script echo` answers `model=<id> image=<bool> tools=<n>`, so the harness's own output shows what the request carried. The record file masks credentials (`kn-****`); the recorded `status` 200 says the key was accepted.

## 3. A user with their own Pi config

```sh
mkdir -p $T/s-pi/home/.pi/agent $T/s-pi/kh $T/s-pi/work
cat > $T/s-pi/home/.pi/agent/models.json <<'EOF'
{
  // my own local provider, must survive untouched
  "providers": { "ollama": { "baseUrl": "http://localhost:11434/v1", "api": "openai-completions", "apiKey": "ollama", "models": [ { "id": "qwen2.5-coder:7b" } ] } }
}
EOF
echo '{"theme":"dark"}' > $T/s-pi/home/.pi/agent/settings.json
(cd $T/s-pi && sha256sum home/.pi/agent/models.json home/.pi/agent/settings.json > before.sha)
```

## 4. Runs

Every run uses the same clean environment (a fake `HOME`, `KENARI_HOME`, the local gateway, a fake `kn-` key supplied through `KENARI_API_KEY`, the file credential store):

```sh
K() { cd $T/s-pi/work && env -i PATH=$T/pi/node_modules/.bin:/usr/local/bin:/usr/bin:/bin HOME=$T/s-pi/home \
  KENARI_HOME=$T/s-pi/kh KENARI_BASE_URL=http://127.0.0.1:$PORT KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file \
  KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef PI_OFFLINE=1 PI_SKIP_VERSION_CHECK=1 PI_TELEMETRY=0 \
  timeout 180 /path/to/target/debug/kenari "$@" </dev/null; }

K run pi --model agnes-2-0-flash:free             -- -p ping --no-session   # Chat
K run pi --model claude-fable-5 --effort high     -- -p ping --no-session   # Messages
K run pi --model resp-only-1 --effort low         -- -p ping --no-session   # Responses
K run pi --model agnes-2-0-flash:free -- -p describe @$T/red.png --no-session  # image (8x8 PNG)
```

Output (one line from Pi each, the model's echo):

```
model=agnes-2-0-flash:free image=false tools=4
model=claude-fable-5 image=false tools=4
model=resp-only-1 image=false tools=4
model=agnes-2-0-flash:free image=true tools=4
```

What `kenari-fakegw` recorded (`$T/pi.jsonl`, summarised):

```
POST /v1/chat/completions 200 authorization=kn-**** x-kenari-client="kenari/0.1.0 pi/1.0.4"  model=agnes-2-0-flash:free
POST /v1/messages         200 x-api-key=kn-**** anthropic-version=2023-06-01 x-kenari-client="kenari/0.1.0 pi/1.0.4"
                              model=claude-fable-5  thinking={"type":"adaptive","display":"summarized"} output_config={"effort":"high"}
POST /v1/responses        200 authorization=kn-**** x-kenari-client="kenari/0.1.0 pi/1.0.4"
                              model=resp-only-1  reasoning={"effort":"low","summary":"auto"}
POST /v1/chat/completions 200 authorization=kn-**** x-kenari-client="kenari/0.1.0 pi/1.0.4"  model=agnes-2-0-flash:free  (body has an image part)
```

So: right path per protocol (Chat and Responses under `/v1`, Messages at `/v1/messages` from the root base URL), exact model id (a colon in it is fine), `Authorization: Bearer` on the OpenAI routes and `x-api-key` on Messages, the attribution header with the detected Pi version, `--effort` turned into `--thinking` and then into each protocol's own effort field, and the image reaching the gateway because the model entry says `"input": ["text","image"]`.

## 5. Checks after the runs

```
home/.pi/agent/models.json: OK        # sha256 -c before.sha: the user's files are byte-identical
home/.pi/agent/settings.json: OK
grep -rl 0123456789abcdef home kh     # (nothing: the key is on no disk)
ls kh/run | wc -l                     # 0 (the shadow home is removed)
```

Pi's own new state (`auth.json`, `models-store.json`) was written back to the real `~/.pi/agent`; the merged `models.json` with the Kenari provider exists only in the shadow. A first run with no `~/.pi/agent` at all works the same. No `.kenari-conflict` files appeared.

## 6. Pi's own reading of the generated file

The merged `models.json` of a run, copied from the shadow by a wrapper script named `pi` ahead of the real one on PATH, was loaded by Pi itself with `pi --list-models`:

```
provider  model                            context  max-out  thinking  images
kenari    agnes-2-0-flash:free             256K     16.4K    no        yes
kenari    claude-fable-5                   1M       16.4K    yes       yes
kenari    glm-5-2                          1.0M     16.4K    yes       no
kenari    qwen3-8-max                      128K     16.4K    no        no
kenari    resp-only-1                      100K     8.2K     yes       yes
...(73 models in all, no schema error)
```

(16.4K is Pi's default when the gateway publishes no `max_output_tokens`; the fixture has none, and `resp-only-1` has 8192.)

## 7. State the plan must not lose to (R64, R71)

Same clean environment as section 4, a throwaway prefix `/tmp/m3gb` for the home directories, `kenari-fakegw` copied to a unique file name (another process on this host kills processes with that name), and the `kenari` of this branch against the `kenari` of the commit before it (the base `275073c`). `showthink.py` (this directory) prints, for each POST of a `rec.jsonl`, the model and the `thinking`, `output_config`, `reasoning` and `reasoning_effort` fields of the body.

**A stored `kenari` login beats the session's key.** Pi resolves a credential saved by `/login` before the `apiKey` of `models.json` (`provider-composer.js`). The user's real `auth.json` holds another provider's login and a stale `kenari` entry:

```sh
cat $HOME/.pi/agent/auth.json
{ "openrouter": {"type":"api_key","key":"sk-or-user-own-login"},
  "kenari":     {"type":"api_key","key":"sk-stale-from-an-earlier-login-0123456789"} }
K run pi --model agnes-2-0-flash:free -- -p ping --no-session
```

```
base 275073c:  POST /v1/chat/completions status 401          (invalid key: the stale entry was sent)
this branch:   POST /v1/chat/completions status 200  model=agnes-2-0-flash:free ... the echo came back
               real auth.json afterwards: sha256 identical to before (both entries still there)
```

The shadow owns `auth.json` as a merge that removes `/kenari`; the real file is never edited while the session runs.

**A login saved during the session is kept.** A wrapper named `pi` that rewrites `auth.json` the way Pi does (write a temp file, rename it over) with a new `anthropic` login, run under the plan:

```
base 275073c:  real auth.json holds openrouter, kenari, anthropic          (linked: the save went through)
this branch:   real auth.json holds openrouter, anthropic, kenari          (owned: the save is written back with the hidden entry restored)
               without that write-back (the first version of this change) the real file kept only openrouter and kenari: the login was lost
```

**`--effort none` over Chat.** `gpt-5-4-mini` advertises `none`. Pi sends a reasoning-off value over Chat Completions only when `thinkingLevelMap.off` is a string:

```
K run pi --model gpt-5-4-mini --effort none -- -p ping --no-session
base 275073c:  /v1/chat/completions 200 {'model': 'gpt-5-4-mini'}
this branch:   /v1/chat/completions 200 {'model': 'gpt-5-4-mini', 'reasoning_effort': 'none'}
```

**A model id that ends in a thinking level.** With a catalog that lists `big-model:high` (and `big-model`), `K run pi --model big-model:high` on the base sends `model=big-model:high`: Pi 1.0.4 matches a listed id exactly before it looks for a level suffix (`parseModelPattern`, `resolveCliModel`), and only splits an id it does not know. So this was not reproduced as a misrouting. The module still refuses such an id (R71) with `Pi would read the model id ... as a model at thinking level "high"`: no real catalog id ends that way today (`hy3:free` ends in `:free`), and the refusal costs nothing until one does. Drop it if a later Pi makes the exact match unconditional.

## 8. A login saved while another Pi holds the file's lock (R75, 2026-10-07, branch `m3/fix2-plat`)

Pi 1.0.4 as in section 1 (the install under `/tmp/m3b/pi` was reused, only read and run). Pi writes `auth.json` under `proper-lockfile` (`dist/core/auth-storage.js`: `lockfile.lock(authPath, { realpath: false, retries: 0, stale: 30000 })` for async writers, `lockSync` with the library's 10 s for sync ones; the lock is the directory `<auth path>.lock`, made with `mkdir`, kept alive by touching its mtime, dead when untouched for `stale`). The shadow gives each session its own `auth.json` and so its own lock, so a write-back has to take the lock of the real file itself.

A wrapper named `pi` ahead on PATH (`spy/pi-lock`, `spy/pi-lock-holder.mjs`) uses Pi's own `FileAuthStorageBackend`: it saves a login `login-a` into the session's copy, starts a second Pi "in another terminal" that takes the real file's lock, writes `native-b` into the real file 2.5 s later, and exits while that lock is still held. The user's real `auth.json` had `openrouter` and a stale `kenari` entry.

```sh
K run pi --model agnes-2-0-flash:free -- -p ping --no-session
```

```text
base a4722fb:  kenari exit after 384 ms     (it did not look at the lock)
               real auth.json: kenari, native-b, openrouter       login-a is gone
this branch:   -- spy: the other Pi holds .../auth.json.lock and the session is ending
               warning: .../auth.json changed while the session was running, so it was left as it is. The session's
                        version is saved as .../auth.json.kenari-conflict-20261007T205214Z. Compare the two ...
               kenari exit after 2958 ms    (it waited for Pi's lock)
               real auth.json: kenari, native-b, openrouter       Pi's write, untouched
               auth.json.kenari-conflict-...: login-a, openrouter  the session's login, kept
```

With the other Pi holding the lock but writing nothing (`NOWRITE=1`, a refresh that found nothing to change) the branch waits the same 2.9 s and then merges: real `auth.json` has `kenari` (the hidden entry, restored), `login-a` and `openrouter`; the base finishes in 363 ms with the same content, because nothing raced. No `auth.json.lock` is left behind on either path.

Not exercised here: a lock whose holder died (`stale` handling), which the unit tests `a_native_lock_nobody_has_touched_for_the_stale_time_is_taken_over` and `a_native_lock_younger_than_the_stale_time_is_a_live_holder` cover with a back-dated directory.

## Verified here

- `PI_CODING_AGENT_DIR` moves everything, and Pi reads its `settings.json` through the symlink the shadow home puts there; files Pi creates are written back by the executor. That is the Pi part of DESIGN.md §16 for headless runs, with one gap: no run made Pi replace a linked file by an atomic save, so that write-back branch was not exercised.
- Anthropic base URL for Pi is the root (`https://kenari.id`): Pi's Anthropic client appends `/v1/messages` (research marked it UNVERIFIED for Kenari, now verified against the fake gateway; the real gateway's acceptance of `x-api-key` on `/v1/messages` is the claim `--bare` Claude Code already relies on).
- `"apiKey": "$KENARI_API_KEY"` resolves from the child environment; with `--provider kenari --model <id>` no `auth.json` entry is needed.
- `thinkingLevelMap` and `compat` behave as `getSupportedThinkingLevels` and `forceAdaptiveThinking` read them in the source (v1.0.4).

## Still unverified

- Interactive (TUI) mode under the shadow home. Only `-p` was run.
- The real gateway (these runs are against `kenari-fakegw`): that it takes `developer`-free system messages and the effort values as sent, and that `supportsStore: false` and `supportsDeveloperRole: false` are what it wants (they are the safe side for a multi-vendor gateway).
- Pi 1.0.x releases other than 1.0.4.

## R90: the harness never holds the Kenari key (2026-10-08, branch `r90/smoke-a`, base `r90/harnesses` `315f494`)

Real Pi 1.0.4 run once through `kenari` against `kenari-fakegw`, to show what R90 promises (`docs/r90-key-boundary.md`): the harness holds only a per-launch stand-in and talks only to kenari's router on `127.0.0.1`, which attaches the real key. Driver: [`r90-smoke-a.sh`](r90-smoke-a.sh) (the process watcher is [`spy/r90-watch.py`](spy/r90-watch.py)). Install and scratch space on disk under `/root/wt/r90-sa-smoke` (never `/tmp`), deleted afterwards; fake gateway copied to a unique name.

Command (fake `HOME`, `KENARI_HOME`, `KENARI_BASE_URL` = the fake gateway, file credential store, a fake `kn-` key from `kenari login --api-key`):

```sh
kenari run pi --model glm-5-2 -- -p ping --no-session
```

**What the gateway recorded** (credentials are masked by `kenari-fakegw`; the stand-in is `kenari-router-...`, not `kn-` shaped, so `kn-****` can only be the real key that the router attached):

```
POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 pi/1.0.4'
```

**What the harness held while it ran.** `r90-watch.py` polled `/proc/<pid>/environ` and `/proc/<pid>/cmdline` of every descendant of the `kenari` process every 10 ms, and read every file under kenari's run directory. Values are never printed, only whether the key (or its hex part) occurs in them:

| pid | process | role | env vars | stand-in-shaped values | key in env or argv |
|---|---|---|---|---|---|
| 3868906 | kenari | kenari itself | 59 | none | no |
| 3868910 | node | version probe (kenari's detection, runs before the plan is built) | 59 | none | no |
| 3868925 | node | the harness | 61 | `KENARI_KEY_91195DB9F0D8D5A3` (62 chars) | no |

Run directory files seen while it ran (4; 0 hold the stand-in, **0 hold the key**):

- `3868906-8af47f7680f04b67.lock` (644, 0 B)
- `shadow-home/auth.json` (600, 3 B)
- `shadow-home/models-store.json` (600, 2 B)
- `shadow-home/models.json` (600, 28543 B)

After the run: `grep -rlaF <key>` and `grep -rlaF <hex part of the key>` over the whole scratch world (fake `HOME`, XDG directories, the work directory, the gateway output) found nothing; the only file with the key is kenari's own credential store (the login). The run directory was empty after exit.

**Routes** (same harness, three models; every run: exit 0, every POST `200` with `kn-****` and exactly one `X-Kenari-Client`, no process but kenari held the key, no run-dir file held it):

| Route | Last gateway POST | Result |
|---|---|---|
| Chat | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 pi/1.0.4'` | PASS |
| Messages | `POST /v1/messages 200 model=claude-fable-5 authorization=kn-**** x-kenari-client='kenari/0.1.0 pi/1.0.4'` | PASS |
| Responses | `POST /v1/responses 200 model=resp-only-1 authorization=kn-**** x-kenari-client='kenari/0.1.0 pi/1.0.4'` | PASS |
| Chat, key also exported in kenari's shell | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 pi/1.0.4'` | PASS |

The shadow `auth.json` is 3 bytes (`{}`): Pi has no credential on disk, the `models.json` provider reads `$VAR` and its `baseUrl` is the router.
