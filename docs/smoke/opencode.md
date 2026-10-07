# OpenCode smoke

Manual evidence for `crates/kenari-harnesses/src/opencode.rs` (DESIGN.md §10 until the canary exists). Not part of `cargo test`: it installs the real harness from the network.

- Date: 2026-10-07, Linux x86_64 (Debian 13), Node 22.
- Harness: `opencode-ai@1.18.35` from npm (the Linux x64 binary comes with it), installed into a throwaway prefix.
- kenari: this branch, `cargo build -p kenari -p kenari-fakegw`.
- Gateway: `kenari-fakegw` serving `crates/kenari-core/fixtures/catalog/live-2026-10-07.json` (101 models, no `protocols`, so they are inferred) with `--record`.

## Setup

Everything lives under one scratch directory. Nothing is installed globally and nothing is written outside it.

```sh
T=/tmp/m3a/smoke/opencode; mkdir -p $T/home $T/kenari-home $T/work
export npm_config_cache=/tmp/m3a/npm-cache
HOME=/tmp/m3a/home-install nice -n 19 ionice -c3 \
  npm install --prefix /tmp/m3a/prefix-opencode --no-audit --no-fund opencode-ai@1.18.35

nice -n 19 target/debug/kenari-fakegw --fixture crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 43845 --record $T/record.jsonl --script 'text:hello from fakegw' &

export HOME=$T/home KENARI_HOME=$T/kenari-home
export KENARI_BASE_URL=http://127.0.0.1:43845 KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file
export KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef0123456789abcdef   # fake
export PATH=/tmp/m3a/prefix-opencode/node_modules/.bin:$PATH
cd $T/work
```

The check used below. It reads the record the fake gateway wrote (credential headers are masked there, so the header's name is the evidence, together with a 200: the gateway answers 401 without a valid key).

```python
# check.py <record.jsonl> <path> <model> <auth header name>
import json, sys
rec, path, model, auth = sys.argv[1:5]
hits = [r for r in map(json.loads, open(rec))
        if r["path"] == path and isinstance(r["body_json"], dict) and r["body_json"].get("model") == model]
assert hits, f"no {path} request for {model}"
r = hits[-1]; h = dict(r["headers"])
assert r["status"] == 200, r["status"]
assert auth in h, list(h)
assert h["x-kenari-client"].startswith("kenari/"), h.get("x-kenari-client")
print(path, model, r["status"], auth, h["x-kenari-client"])
```

## Cases and results

Each case restarts the gateway (a fresh record) and runs `kenari run opencode -- run ...`, which is what `kenari opencode run ...` does.

| # | Command (after `kenari run opencode --`) | Evidence in the record |
|---|---|---|
| 1 | `run -m kenari/glm-5-2 "say hi"` | `POST /v1/chat/completions 200`, model `glm-5-2`, `authorization`, `x-kenari-client: kenari/0.1.0 opencode/1.18.35`, `max_tokens: 32000` (the `limit.output: 0` of an unknown output limit), stdout `hello from fakegw` |
| 2 | `run -m kenari/claude-sonnet-5-5 "say hi"` | `POST /v1/messages 200` (not `/v1/v1/messages`), `x-api-key`, `anthropic-version: 2023-06-01`, `x-kenari-client` present, `thinking: {type: adaptive}` |
| 3 | `run -m kenari/claude-sonnet-5-5 --variant max "say hi"` | `/v1/messages`, `output_config: {effort: max}`; `--variant high` gives `high`, `--variant xhigh` gives `xhigh` |
| 4 | `run -m kenari/glm-5-2 --variant xhigh "say hi"` | `/v1/chat/completions`, `reasoning_effort: xhigh`. Stock OpenCode derives only `high` and `max` for this id; the overlay offers the two levels the gateway advertises (`high`, `xhigh`) |
| 5 | `run -m kenari/gpt-6-sol --variant max "say hi"` | `reasoning_effort: max` |
| 6 | gateway `--script echo`: `run -m kenari/gemini-3-7-flash "describe the image" -f pixel.png` | reply `model=gemini-3-7-flash image=true tools=10`: the image was forwarded |
| 7 | same with `-m kenari/glm-5-2` | reply `image=false`: the overlay lists `glm-5-2` with `text` and `pdf` only, as the gateway does, so OpenCode refuses the attachment |
| 8 | gateway `--script tool:read:{"filePath":"<work>/hello.txt"}`: `run -m kenari/glm-5-2 "read the file"` | after the title request, two chat requests for `glm-5-2` (the call, then the follow-up carrying the tool result); stdout shows the file's contents: the tool ran |
| 9 | `run -m kenari/gpt-5-4-nano "say hi"` (a model that is not in the selection) | exit 1, `ModelNotFound`: `whitelist` hides what the preset left out, including ids only models.dev knows |
| 10 | case 2 once more with `OPENCODE_DISABLE_MODELS_FETCH` unset and then `=1` | both work: with the models.dev fetch on, the entry from models.opencode.ai is overridden by the overlay (the request went to the fake gateway, not `kenari.id`); with it off, the overlay alone defines the provider |

```sh
python3 check.py $T/record.jsonl /v1/chat/completions glm-5-2 authorization
python3 check.py $T/record.jsonl /v1/messages claude-sonnet-5-5 x-api-key
```

Output of `check.py` for cases 1 and 2:

```
/v1/chat/completions glm-5-2 200 authorization kenari/0.1.0 opencode/1.18.35
/v1/messages claude-sonnet-5-5 200 x-api-key kenari/0.1.0 opencode/1.18.35
```

The TUI starts under `script(1)` (`kenari run opencode -- -m kenari/glm-5-2`) and shows `Build · GLM-5.2 Kenari`: the display name comes from models.dev because the fixture has no `name`, which is why the overlay leaves `name` out when the gateway sent none.

## Verified against the source (anomalyco/opencode `dev`, 1.18.35, 2026-10-06)

- `OPENCODE_CONFIG_CONTENT` is parsed after the global and project config (`packages/opencode/src/config/config.ts`).
- `{env:VAR}` is replaced in the config text (`config/variable.ts`), and `options.apiKey` set that way beats the key of an earlier `/connect` (`provider.ts`: `options.apiKey === undefined && provider.key`).
- A model's SDK and URL come from `provider.{npm,api}` of the model, then of the provider, but `options.baseURL` wins over all of them (`resolveSDK`). So the overlay uses the provider-level `api`, never `options.baseURL`, or the Anthropic-owned models would be sent to the chat URL. This was exercised by cases 1 and 2 in the same session.
- `provider.whitelist` removes every other model of the provider, including the stale models.dev ones (`provider.ts`, the loop after config merge).
- `limit.context` or `limit.output` of 0 is "unknown": no compaction trigger, output capped at 32000 (`session/overflow.ts`, `provider/transform.ts`).
- `variants` set in config are merged over the derived ones, and `disabled: true` removes one (`provider.ts`, `pickBy(merged, (v) => !v.disabled)`).
- `ctrl+t` is `variant_cycle` (`packages/web/src/content/docs/keybinds.mdx`).

## Not verified

- A real Kenari gateway: the evidence is against `kenari-fakegw`, which accepts `Authorization: Bearer` and `x-api-key` as the gateway documents. Whether the real `/v1/messages` takes `x-api-key` from `@ai-sdk/anthropic` is the open question of DESIGN.md §16.
- PDF attachments (`pdf` in `modalities.input` for models that take `file`): the fake gateway only reports images.
- `reasoning.toggle` is not mapped (no variant means "thinking off" on both wires).
- Several early runs on this shared host stalled with no output and no request in the record. Once they were run with OpenCode's own logs on, the log showed `Cannot connect to API` retries: another process on the host had killed the fake gateway by name. Run under another file name, ten consecutive runs of case 1 all completed. It was not OpenCode, and not the overlay.
