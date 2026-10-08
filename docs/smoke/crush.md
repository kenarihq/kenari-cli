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

Control, without kenari's isolation: a crushrc with `model large kenari/glm-5-2` in a directory given as `CRUSH_GLOBAL_CONFIG`, and the same data file in `~/.local/share/crush`, `crush run "say hi"`: the main request went to `gpt-6-sol`, the title request to `glm-5-2`. The data JSON is merged after the global crushrc (`internal/config/load.go`, `lookupConfigs`), so a model chosen once in Crush's picker beats a pinned one. That is why a session that pins a model hides those two picks from the data file (a mirror of the data directory, see the follow-up below; the first version of the module used a fresh, empty directory, which also hid the user's provider keys and logins).

### A defect the smoke found

With `--default-max-tokens` left out for a model whose output limit the gateway did not publish, Crush's title request carried `max_tokens: 0` on the chat wire (`internal/agent/agent.go` passes the small model's default as the cap), and on the Anthropic wire Crush sends 4096 when it is unset (`fantasy` `providers/anthropic/anthropic.go`). Every model now gets one: the model's own output limit, capped at 32000 and at the context window, and 32000 (or the context) when unknown. The rows above show `max_tokens: 32000`.

## Verified against the source

- `CRUSH_GLOBAL_CONFIG` is a directory: `GlobalConfig()` is `<dir>/crush.json` and the shell config is the sibling `<dir>/crushrc`. `CRUSH_GLOBAL_DATA` is a directory whose `crush.json` is the machine state, and Crush creates it (`MkdirAll`) when it first writes.
- `provider add` and `model add` flags are those of `internal/shellconfig/{provider,model}.go`: no flag sets reasoning levels, so without `reasoning_levels` Crush sends no effort by itself, and `--provider-options` on `model large` is the way to pin one.
- The Anthropic client appends `v1/messages` to its base URL (case 2).
- `CRUSH_CLIENT_SERVER` is opt-in (`internal/cmd/root.go`), and it is the only way the server architecture is used.

## Not verified

- A real Kenari gateway: only `kenari-fakegw`. Whether `/v1/messages` takes the `x-api-key` that Crush's Anthropic client sends is resolved (DESIGN.md §16, 2026-10-07: both headers return 200 against production); these cases were not repeated against production.
- Images and documents: `crush run` cannot attach files, and the TUI was only started, not driven. `--supports-images` is written from the gateway's `modalities` and was not seen to change what Crush sends.
- What happens when a Crush server is already running with a different environment (DESIGN.md §16): sidestepped by switching client/server mode off for the launch, not investigated.
- Windows: the crushrc `source` line quotes a path with backslashes, which is `kenari-exec`'s `ShellAppend`.

## Follow-up smoke: the data directory is mirrored, not replaced (R63, ga review), 2026-10-07

Same release (`@charmland/crush` 0.97.1), a throwaway prefix under `/tmp/m3f-ga`, a fake gateway renamed to a unique file name (`m3fga-gw`), `CRUSH_DISABLE_PROVIDER_AUTO_UPDATE=1`, `CRUSH_DISABLE_METRICS=1`. Two kenari binaries run the same cases: `kenari-base` (the module of the first smoke, a fresh `CRUSH_GLOBAL_DATA` in a temp directory) and `kenari-new` (the data directory mirrored when a model is pinned, `crush.json` a `MergeBack` that removes `models.large` and `models.small`).

The home holds `~/.config/crush/crushrc` (a user provider), a legacy `~/.config/crush/crush.json` with the deprecated `{"options":{"disable_notifications":true,"tui":{"compact_mode":true}}}`, and a data file `~/.local/share/crush/crush.json` with a provider typed into a dialog (`uiprov`, with its `api_key`, pointing at the fake gateway), an earlier model pick (`models.large` and `models.small` both `kenari/gpt-6-sol`) and `options.tui.theme`.

| Case | `kenari-base` | `kenari-new` |
|---|---|---|
| `kenari run crush --model glm-5-2 -- run "say hi"`: request | `POST /v1/chat/completions`, model `glm-5-2` | the same: the pin beats the stale pick |
| same: the legacy `crush.json` and the data file afterwards | `crush.json` lost `disable_notifications`, and the data file has no `options.notifications` either: the preference is gone (Crush's `migrateDisableNotifications` deletes it from the global file, and writes the replacement to a data file that does not exist in the fresh directory) | `crush.json` lost `disable_notifications`, and the **real** data file now has `options.notifications: "disabled"`, its `providers.uiprov`, `models.large` and `models.small` (the earlier pick is still there, the session never touched it) and `options.tui.theme`, plus the `projects.json` Crush created |
| the same with no real data directory at all | not run | the data file is created with `{"options":{"notifications":"disabled"}}`, and `projects.json` beside it |
| `... --model glm-5-2 -- run -m uiprov/ui-model "say hi"` (the provider the user typed into Crush's dialog) | `Failed to override models: large model "uiprov/ui-model" not found.`: the provider was hidden with the rest of the data file | the provider is there with its key: `POST /v1/chat/completions` model `ui-model` with an `authorization` header, answered `400 model ui-model does not exist` by the fake gateway (it has no such model; a missing key would have been a 401 or a Crush error before any request) |
| `kenari run crush -- run "say hi"` (no pinned model) | not run | the data file is the real one (no `CRUSH_GLOBAL_DATA` in the plan): the request goes to the user's own pick `gpt-6-sol`, as plain Crush would, with the note `no default model is set, so Crush picks one itself`; the migration wrote `options.notifications` into the real data file directly |

The write-back is the executor's `MergeBack` (kenari-exec `shadow.rs`): what the session changed in the mirrored `crush.json` relative to the text kenari wrote is applied to the real file when it is unchanged since launch, so the earlier model pick that kenari hid is not lost, and a login Crush refreshes in the session is kept. A plain `Merge` file is never written back (it holds Kenari's edits), which would have thrown those saves away.

Not driven: the TUI's own dialogs (typing a key, picking a model) and an OAuth refresh. Their write path is the same atomic save of `crush.json` that the migration above uses.

## R90: the harness never holds the Kenari key (2026-10-08, branch `r90/smoke-a`, base `r90/harnesses` `315f494`)

Real Crush v0.97.1 run once through `kenari` against `kenari-fakegw`, to show what R90 promises (`docs/r90-key-boundary.md`): the harness holds only a per-launch stand-in and talks only to kenari's router on `127.0.0.1`, which attaches the real key. Driver: [`r90-smoke-a.sh`](r90-smoke-a.sh) (the process watcher is [`spy/r90-watch.py`](spy/r90-watch.py)). Install and scratch space on disk under `/root/wt/r90-sa-smoke` (never `/tmp`), deleted afterwards; fake gateway copied to a unique name.

Command (fake `HOME`, `KENARI_HOME`, `KENARI_BASE_URL` = the fake gateway, file credential store, a fake `kn-` key from `kenari login --api-key`):

```sh
kenari run crush --model glm-5-2 -- run "say hi"
```

**What the gateway recorded** (credentials are masked by `kenari-fakegw`; the stand-in is `kenari-router-...`, not `kn-` shaped, so `kn-****` can only be the real key that the router attached):

```
POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 crush/0.97.1'
POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 crush/0.97.1'
```

**What the harness held while it ran.** `r90-watch.py` polled `/proc/<pid>/environ` and `/proc/<pid>/cmdline` of every descendant of the `kenari` process every 10 ms, and read every file under kenari's run directory. Values are never printed, only whether the key (or its hex part) occurs in them:

| pid | process | role | env vars | stand-in-shaped values | key in env or argv |
|---|---|---|---|---|---|
| 3868317 | kenari | kenari itself | 58 | none | no |
| 3868321 | node | version probe (kenari's detection, runs before the plan is built) | 58 | none | no |
| 3868349 | crush | version probe (kenari's detection, runs before the plan is built) | 58 | none | no |
| 3868365 | node | the harness | 61 | `KENARI_KEY_D38CA5E441E97EA1` (62 chars) | no |
| 3868445 | crush | the harness | 61 | `KENARI_KEY_D38CA5E441E97EA1` (62 chars) | no |

Run directory files seen while it ran (4; 0 hold the stand-in, **0 hold the key**):

- `3868317-b6b2f40a38df3459.lock` (644, 0 B)
- `shadow-data/crush.json` (600, 3 B)
- `shadow-data/projects.json` (600, 224 B)
- `shadow-home/crushrc` (600, 11087 B)

After the run: `grep -rlaF <key>` and `grep -rlaF <hex part of the key>` over the whole scratch world (fake `HOME`, XDG directories, the work directory, the gateway output) found nothing; the only file with the key is kenari's own credential store (the login). The run directory was empty after exit.

**Routes** (same harness, three models; every run: exit 0, every POST `200` with `kn-****` and exactly one `X-Kenari-Client`, no process but kenari held the key, no run-dir file held it):

| Route | Last gateway POST | Result |
|---|---|---|
| Chat | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 crush/0.97.1'` | PASS |
| Messages | `POST /v1/messages 200 model=claude-fable-5 authorization=kn-**** x-kenari-client='kenari/0.1.0 crush/0.97.1'` | PASS |
| Responses | `none (kenari refused the model before starting: model `resp-only-1` cannot be used with Crush: it is served over openai-responses, and Crush speaks openai-chat or anthropic-messages)` | n/a, refused by design |
| Chat, key also exported in kenari's shell | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 crush/0.97.1'` | PASS |

Crush made two requests (the title request and the main one, the same model because no small model is pinned). The run directory holds a mirrored `shadow-data/` and a `shadow-home/crushrc` (11 KB, the provider and model lines): none of it holds the stand-in or the key, the credential reaches Crush through the `--api-key "$VAR"` expansion of the environment variable only. A Responses-only model is refused before the program starts (`Crush speaks openai-chat or anthropic-messages`), which is the module's existing rule and not an R90 change, so that row has no run.
