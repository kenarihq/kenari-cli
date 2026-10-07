# Crush smoke

Manual evidence for `crates/kenari-harnesses/src/crush.rs` (DESIGN.md §10 until the canary exists). Not part of `cargo test`: it installs the real harness from the network.

- Date: 2026-10-07, Linux x86_64 (Debian 13), Node 22.
- Harness: `@charmland/crush` from npm, which installs the `crush` v0.97.1 binary, into a throwaway prefix.
- Gateway: `kenari-fakegw`, `--port 43847`, same fixture as for OpenCode.
- Source read: `charmbracelet/crush` HEAD of 2026-10-06 and `charmbracelet/fantasy` 0.45.2.

## Setup

```sh
T=/tmp/m3a/smoke/crush; mkdir -p $T/home $T/kenari-home $T/work
export npm_config_cache=/tmp/m3a/npm-cache
HOME=/tmp/m3a/home-install nice -n 19 ionice -c3 \
  npm install --prefix /tmp/m3a/prefix-crush --no-audit --no-fund @charmland/crush
# gateway as in opencode.md, with --port 43847 --record $T/record.jsonl
export HOME=$T/home KENARI_HOME=$T/kenari-home
export KENARI_BASE_URL=http://127.0.0.1:43847 KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file
export KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef0123456789abcdef   # fake
export PATH=/tmp/m3a/prefix-crush/node_modules/.bin:$PATH
export CRUSH_DISABLE_PROVIDER_AUTO_UPDATE=1 CRUSH_DISABLE_METRICS=1   # no catwalk fetch, no telemetry in the sandbox
cd $T/work
```

`check.py` is the one in opencode.md.

## Cases and results

| # | Command | Evidence in the record |
|---|---|---|
| 1 | `kenari run crush -- run -m kenari/glm-5-2 "say hi"` | `POST /v1/chat/completions 200`, model `glm-5-2`, `authorization`, `x-kenari-client: kenari/0.1.0 crush/0.97.1`, `max_tokens: 32000`; stdout `hello from fakegw` |
| 2 | `kenari run crush --model claude-sonnet-5-5 --effort high -- run "say hi"` | `POST /v1/messages 200` (the base URL is the root; a `/v1` there would be `/v1/v1/messages`), `x-api-key`, `anthropic-version: 2023-06-01`, `x-kenari-client`, `max_tokens: 32000`, `thinking: {type: adaptive}`, `output_config: {effort: high}` (the `--provider-options '{"effort":"high"}'` of `model large`) |
| 3 | `kenari run crush --model glm-5-2 --effort xhigh --small-model gemini-3-7-flash -- run "say hi"` | the title request goes to `gemini-3-7-flash` (small model), the main request to `glm-5-2` with `reasoning_effort: xhigh` |
| 4 | gateway `--script tool:view:{"file_path":"<work>/hello.txt"}`: `kenari run crush -- run -m kenari/glm-5-2 "read the file"` | after the call, the follow-up request carries the tool result; stdout `tool result received: <file> 1\|hello from the project file` |
| 5 | `CRUSH_CLIENT_SERVER=1 kenari run crush -- run -m kenari/glm-5-2 "say hi"` | the warning `CRUSH_CLIENT_SERVER is switched off for this session ...`, the run goes in process, no `crush server` is left behind |
| 6 | TUI under `script(1)`: `kenari run crush --model glm-5-2` | the status line reads `glm-5-2 via Kenari`, `> Ready...` |

`check.py` output for cases 1 and 2:

```
/v1/chat/completions glm-5-2 200 authorization kenari/0.1.0 crush/0.97.1
/v1/messages claude-sonnet-5-5 200 x-api-key kenari/0.1.0 crush/0.97.1
```

### The user's own config, and the data directory

The home held the user's `~/.config/crush/crushrc` (`provider add userprov ...`, `model add userprov/mine ...`), a legacy `~/.config/crush/crush.json`, and a data file `~/.local/share/crush/crush.json` choosing `{"models":{"large":{"provider":"kenari","model":"gpt-6-sol"}}}`.

| Check | Result |
|---|---|
| `kenari run crush --model glm-5-2 -- run "say hi"` | both requests carry model `glm-5-2`, not the `gpt-6-sol` of the user's data file |
| `kenari run crush -- models` | lists `userprov/mine` (the user's crushrc was sourced) and 72 `kenari/...` or `kenari-anthropic/...` models |
| `md5sum` of the three user files before and after | identical |

Control, without kenari's isolation: a crushrc with `model large kenari/glm-5-2` in a directory given as `CRUSH_GLOBAL_CONFIG`, and the same data file in `~/.local/share/crush`, `crush run "say hi"`: the main request went to `gpt-6-sol`, the title request to `glm-5-2`. The data JSON is merged after the global crushrc (`internal/config/load.go`, `lookupConfigs`), so a model chosen once in Crush's picker beats a pinned one. That is why `CRUSH_GLOBAL_DATA` is a fresh directory for the session.

### A defect the smoke found

With `--default-max-tokens` left out for a model whose output limit the gateway did not publish, Crush's title request carried `max_tokens: 0` on the chat wire (`internal/agent/agent.go` passes the small model's default as the cap), and on the Anthropic wire Crush sends 4096 when it is unset (`fantasy` `providers/anthropic/anthropic.go`). Every model now gets one: the model's own output limit, capped at 32000 and at the context window, and 32000 (or the context) when unknown. The rows above show `max_tokens: 32000`.

## Verified against the source

- `CRUSH_GLOBAL_CONFIG` is a directory: `GlobalConfig()` is `<dir>/crush.json` and the shell config is the sibling `<dir>/crushrc`. `CRUSH_GLOBAL_DATA` is a directory whose `crush.json` is the machine state, and Crush creates it (`MkdirAll`) when it first writes, so a path inside the run directory is enough.
- `provider add` and `model add` flags are those of `internal/shellconfig/{provider,model}.go`: no flag sets reasoning levels, so without `reasoning_levels` Crush sends no effort by itself, and `--provider-options` on `model large` is the way to pin one.
- The Anthropic client appends `v1/messages` to its base URL (case 2).
- `CRUSH_CLIENT_SERVER` is opt-in (`internal/cmd/root.go`), and it is the only way the server architecture is used.

## Not verified

- A real Kenari gateway: only `kenari-fakegw`. Whether `/v1/messages` takes the `x-api-key` that Crush's Anthropic client sends is DESIGN.md §16.
- Images and documents: `crush run` cannot attach files, and the TUI was only started, not driven. `--supports-images` is written from the gateway's `modalities` and was not seen to change what Crush sends.
- What happens when a Crush server is already running with a different environment (DESIGN.md §16): sidestepped by switching client/server mode off for the launch, not investigated.
- Windows: the crushrc `source` line quotes a path with backslashes, which is `kenari-exec`'s `ShellAppend`.
