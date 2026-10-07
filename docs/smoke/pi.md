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

## Verified here

- `PI_CODING_AGENT_DIR` moves everything, and Pi reads its `settings.json` through the symlink the shadow home puts there; files Pi creates are written back by the executor. That is the Pi part of DESIGN.md §16 for headless runs, with one gap: no run made Pi replace a linked file by an atomic save, so that write-back branch was not exercised.
- Anthropic base URL for Pi is the root (`https://kenari.id`): Pi's Anthropic client appends `/v1/messages` (research marked it UNVERIFIED for Kenari, now verified against the fake gateway; the real gateway's acceptance of `x-api-key` on `/v1/messages` is the claim `--bare` Claude Code already relies on).
- `"apiKey": "$KENARI_API_KEY"` resolves from the child environment; with `--provider kenari --model <id>` no `auth.json` entry is needed.
- `thinkingLevelMap` and `compat` behave as `getSupportedThinkingLevels` and `forceAdaptiveThinking` read them in the source (v1.0.4).

## Still unverified

- Interactive (TUI) mode under the shadow home. Only `-p` was run.
- The real gateway (these runs are against `kenari-fakegw`): that it takes `developer`-free system messages and the effort values as sent, and that `supportsStore: false` and `supportsDeveloperRole: false` are what it wants (they are the safe side for a multi-vendor gateway).
- Pi 1.0.x releases other than 1.0.4.
