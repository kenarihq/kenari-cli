# Kilo CLI smoke

Manual evidence for `crates/kenari-harnesses/src/kilo.rs` (DESIGN.md §10 until the canary exists). Not part of `cargo test`: it installs the real harness from the network. Kilo CLI is a fork of OpenCode, so the cases are OpenCode's (docs/smoke/opencode.md); the setup and `check.py` are the same, with these differences.

- Date: 2026-10-07, Linux x86_64 (Debian 13), Node 22.
- Harness: `@kilocode/cli@7.8.3` from npm, installed into a throwaway prefix (`kilo`, `kilocode`).
- Gateway: `kenari-fakegw`, `--port 43846`, same fixture as for OpenCode.

## Setup

```sh
T=/tmp/m3a/smoke/kilo; mkdir -p $T/home $T/kenari-home $T/work
export npm_config_cache=/tmp/m3a/npm-cache
HOME=/tmp/m3a/home-install nice -n 19 ionice -c3 \
  npm install --prefix /tmp/m3a/prefix-kilo --no-audit --no-fund @kilocode/cli@7.8.3
# gateway as in opencode.md, with --port 43846 --record $T/record.jsonl
export HOME=$T/home KENARI_HOME=$T/kenari-home
export KENARI_BASE_URL=http://127.0.0.1:43846 KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file
export KENARI_API_KEY=kn-0123456789abcdef0123456789abcdef0123456789abcdef   # fake
export PATH=/tmp/m3a/prefix-kilo/node_modules/.bin:$PATH
cd $T/work
```

## Cases and results

Each case restarts the gateway and runs `kenari run kilo -- run ...`, which is what `kenari kilo run ...` does.

| # | Command (after `kenari run kilo --`) | Evidence in the record |
|---|---|---|
| 1 | `run -m kenari/glm-5-2 "say hi"` | `POST /v1/chat/completions 200`, model `glm-5-2`, `authorization`, `x-kenari-client: kenari/0.1.0 kilo/7.8.3`, `max_tokens: 32000`, stdout `hello from fakegw` |
| 2 | `run -m kenari/claude-sonnet-5-5 "say hi"` | `POST /v1/messages 200`, `x-api-key`, `anthropic-version: 2023-06-01`, `x-kenari-client`, `thinking: {type: adaptive}` |
| 3 | `run -m kenari/claude-sonnet-5-5 --variant xhigh "say hi"` | `/v1/messages`, `output_config: {effort: xhigh}` |
| 4 | `run -m kenari/glm-5-2 --variant xhigh "say hi"` | `/v1/chat/completions`, `reasoning_effort: xhigh` |
| 5 | gateway `--script echo`: `run -m kenari/gemini-3-7-flash "describe the image" -f pixel.png` (the file inside the project directory) | reply `model=gemini-3-7-flash image=true tools=23` |
| 6 | same with `-m kenari/glm-5-2` | reply `image=false`: the overlay lists `glm-5-2` without `image` |
| 7 | gateway `--script tool:read:{"filePath":"<work>/hello.txt"}`: `run -m kenari/glm-5-2 "read the file"` | two chat requests for `glm-5-2`; stdout shows the file's contents: the tool ran |
| 8 | `run -m kenari/gpt-5-4-nano "say hi"` | exit 1, `Model not found: kenari/gpt-5-4-nano. Did you mean: gpt-5-4, gpt-5-4-mini, gpt-5-5?` (`whitelist`) |

`check.py` output for cases 1 and 2:

```
/v1/chat/completions glm-5-2 200 authorization kenari/0.1.0 kilo/7.8.3
/v1/messages claude-sonnet-5-5 200 x-api-key kenari/0.1.0 kilo/7.8.3
```

The TUI starts under `script(1)` (`kenari run kilo -- -m kenari/glm-5-2`) and shows `Code · GLM-5.2 Kenari` and the `ctrl+t variants` hint the notices and the guide refer to.

Kenari wrote no `kilo.jsonc` and no `auth.json`: the session's `~/.config/kilo` held only Kilo's own `.gitignore` and `.bash-permission-migrated`.

An image given by an absolute path outside the project is auto-rejected by Kilo's permission system in `run` (`run ended with an auto-rejected permission; pass --auto`), which is Kilo's, not the overlay's: the case above uses a file in the project.

## Verified against the source (Kilo-Org/kilocode `main`, `packages/opencode` 7.8.8, 2026-10-07)

- `KILO_CONFIG_CONTENT` is read in `config/config.ts` (line 900, after global and project config, and it stops Kilo seeding `~/.config/kilo/kilo.jsonc`, line 450), and is removed from the environment of Kilo's own tools (`kilocode/process/env.ts`).
- `provider.ts` resolves `api`, `npm`, a model's `provider.{npm,api}`, `options.baseURL` (which wins) and `whitelist` as OpenCode does (cases 1 to 3 and 8 exercise it).
- `variant_cycle` is `ctrl+t` (`packages/tui/src/config/keybind.ts`, and the footer hint in the TUI).

## Not verified

- A real Kenari gateway (see opencode.md): only `kenari-fakegw`.
- PDF attachments, and `reasoning.toggle` (not mapped).
- The Kilo extensions for VS Code and JetBrains: they share Kilo's files but are persistent targets for M4.
- Whether Kilo fetches models.dev with no network: the smoke had network access.

## Follow-up smoke: routing is explicit, empty variants clear (R60, ga review), 2026-10-07

Same release (`@kilocode/cli` 7.8.3) and the same two-binary method as the OpenCode follow-up in opencode.md (`kenari-base` before, `kenari-new` after; fake gateway as `m3fga-gw`; the user config is `~/.config/kilo/kilo.json` and the project's `kilo.json`).

| Case | before | after |
|---|---|---|
| hostile global and project config (blacklist, dead `options.baseURL`, renamed model id, other `npm` and `api`), `run -m kenari/glm-5-2 "say hi"` | exit 1, `Model not found: kenari/glm-5-2. Did you mean: glm-4-7-flash:free, glm-5-3, glm-5-3-flash?` (the user's blacklist hid it) | exit 0, `POST /v1/chat/completions 200`, model `glm-5-2` |
| same, `-m kenari/claude-sonnet-5-5` | `Model not found: kenari/claude-sonnet-5-5` | exit 0, `POST /v1/messages 200`, `x-api-key`, `thinking: adaptive` |
| `kenari run kilo -- models kenari --verbose` with the fixture of the OpenCode follow-up | `minimax-m3-test`: `thinking`; `glm-5-2`: `high`, `xhigh` | both none; `kimi-k2-6` keeps `high` |

Kilo reads `opencode.json` and `opencode.jsonc` from its own config directory after `kilo.json(c)` (`config/config.ts`, 7.8.8), so `config_files` lists them (status and doctor name them).

## Follow-up smoke: variants of any name the user's configs define (R79), 2026-10-07

`@kilocode/cli` 7.8.3, same setup as the OpenCode section of opencode.md (files named `kilo.json` and `kilo.jsonc`). Driver: `spy/oc-variants-smoke <kenari> <label> kilo`.

| | base `385fe54` | this branch |
|---|---|---|
| `kenari run kilo -- models kenari --verbose`, variants of `agnes-2-0-flash:free` | `['custom', 'fancy']` | `[]` |
| `run -m kenari/agnes-2-0-flash:free --variant custom "say hi"`, the request | `reasoning_effort: high` | no `reasoning_effort` |

## R90: the harness never holds the Kenari key (2026-10-08, branch `r90/smoke-a`, base `r90/harnesses` `315f494`)

Real Kilo CLI 7.8.3 run once through `kenari` against `kenari-fakegw`, to show what R90 promises (`docs/r90-key-boundary.md`): the harness holds only a per-launch stand-in and talks only to kenari's router on `127.0.0.1`, which attaches the real key. Driver: [`r90-smoke-a.sh`](r90-smoke-a.sh) (the process watcher is [`spy/r90-watch.py`](spy/r90-watch.py)). Install and scratch space on disk under `/root/wt/r90-sa-smoke` (never `/tmp`), deleted afterwards; fake gateway copied to a unique name.

Command (fake `HOME`, `KENARI_HOME`, `KENARI_BASE_URL` = the fake gateway, file credential store, a fake `kn-` key from `kenari login --api-key`):

```sh
kenari run kilo --model glm-5-2 -- run "say hi"
```

**What the gateway recorded** (credentials are masked by `kenari-fakegw`; the stand-in is `kenari-router-...`, not `kn-` shaped, so `kn-****` can only be the real key that the router attached):

```
POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 kilo/7.8.3'
```

**What the harness held while it ran.** `r90-watch.py` polled `/proc/<pid>/environ` and `/proc/<pid>/cmdline` of every descendant of the `kenari` process every 10 ms, and read every file under kenari's run directory. Values are never printed, only whether the key (or its hex part) occurs in them:

| pid | process | role | env vars | stand-in-shaped values | key in env or argv |
|---|---|---|---|---|---|
| 3866643 | kenari | kenari itself | 58 | none | no |
| 3866647 | node | version probe (kenari's detection, runs before the plan is built) | 58 | none | no |
| 3866656 | .kilo | version probe (kenari's detection, runs before the plan is built) | 59 | none | no |
| 3866715 | node | the harness | 60 | `KENARI_KEY_455B2586DAA5B485` (62 chars) | no |
| 3866723 | .kilo | the harness | 61 | `KENARI_KEY_455B2586DAA5B485` (62 chars) | no |

Run directory files seen while it ran (1; 0 hold the stand-in, **0 hold the key**):

- `3866643-4cd0e5e4566770bb.lock` (644, 0 B)

After the run: `grep -rlaF <key>` and `grep -rlaF <hex part of the key>` over the whole scratch world (fake `HOME`, XDG directories, the work directory, the gateway output) found nothing; the only file with the key is kenari's own credential store (the login). The run directory was empty after exit.

**Routes** (same harness, three models; every run: exit 0, every POST `200` with `kn-****` and exactly one `X-Kenari-Client`, no process but kenari held the key, no run-dir file held it):

| Route | Last gateway POST | Result |
|---|---|---|
| Chat | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 kilo/7.8.3'` | PASS |
| Messages | `POST /v1/messages 200 model=claude-fable-5 authorization=kn-**** x-kenari-client='kenari/0.1.0 kilo/7.8.3'` | PASS |
| Responses | `POST /v1/responses 200 model=resp-only-1 authorization=kn-**** x-kenari-client='kenari/0.1.0 kilo/7.8.3'` | PASS |
| Chat, key also exported in kenari's shell | `POST /v1/chat/completions 200 model=glm-5-2 authorization=kn-**** x-kenari-client='kenari/0.1.0 kilo/7.8.3'` | PASS |

Kilo runs as a `node` launcher plus the `.kilo` binary; both carry the stand-in variable and neither the key. One request, through the router.
