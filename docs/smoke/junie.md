# Junie CLI smoke

Evidence for `crates/kenari-harnesses/src/junie.rs`, 2026-10-10. Junie CLI **26.10.5 (build 3579.5)**, Linux x86_64, kenari built from branch `m4/targets-b`. Strategy: OwnedFile `~/.junie/models/kenari-<model>.json`, key placement `Literal` (or `Env`).

## Install (throwaway HOME, no root)

The official installer, with `HOME` pointing into the smoke directory (it writes `$HOME/.local/bin/junie`, `$HOME/.local/share/junie` and appends a PATH line to `$HOME/.bashrc`, so nothing outside the prefix):

```sh
SMOKE=/root/wt/m4-tb-smoke; mkdir -p $SMOKE/home-junie
HOME=$SMOKE/home-junie TMPDIR=$SMOKE/tmp nice -n 19 ionice -c3 bash install.sh      # curl -fsSL https://junie.jetbrains.com/install.sh
```

**Gotcha found while doing it.** Junie is a JVM program and takes `~/.junie` from the account database (`user.home`), not from `$HOME`: with `HOME` set to a throwaway directory the first `junie --version` still created `/root/.junie/logs`. That directory was removed again (it did not exist before), and every later run sets `JUNIE_HOME`. Even so, every run also creates an empty `/root/.junie/instances/` in the account's home (Junie's instance registry ignores `JUNIE_HOME`); that was removed again at the end of this work too. The module follows the same rule: `JUNIE_HOME` from the environment, else `<home>/.junie`.

## What was verified against the real program

Plain `junie --model custom:<profile> "say hi"` against `kenari-fakegw` (`http://127.0.0.1:<port>`), `--skip-update-check`:

| Question | Result |
|---|---|
| Does a profile with a literal `apiKey` need a Junie login? | No. Junie says `Authenticated successfully` and sends the request. |
| Wire `OpenAICompletion` with `baseUrl` ending `/v1/chat/completions` | `POST /v1/chat/completions`, `Authorization: Bearer <key>` |
| Wire `OpenAIResponses` with `baseUrl` ending `/v1/responses` | `POST /v1/responses`, `Authorization: Bearer <key>` |
| Wire `Anthropic` with `baseUrl` ending `/v1/messages` | `POST /v1/messages`, `anthropic-version: 2023-06-01`, `Authorization: Bearer <key>` (the gateway accepts Bearer on every route) |
| `apiKey` as `${VAR}`, variable set | works; the key from the environment is the bearer |
| `apiKey` as `${VAR}`, variable not set | only that profile fails to load: `Failed to load custom model profile 'custom:kenari-env': Environment variable 'M4TB_KENARI_KEY' referenced in the model profile is not set. Set it before starting Junie, or replace the ${M4TB_KENARI_KEY} reference with a literal value.` Another profile in the same directory still runs. |
| Where Junie looks | `$JUNIE_HOME/models/*.json`; the file name is the profile id |
| Does the fake's plain `hello from fakegw` reply finish the task? | No: Junie answers `The model returned an unexpected response format` / `Failed to build 'issue.md.junie_standalone'`, because the fake does not return a tool call. The request had already reached the gateway with the key and been answered 200; that is the whole claim. |

There is no secret store, paste prompt or file reference for the key: it is a literal in the profile or a `${NAME}` from the environment.

## The run through kenari

`docs/smoke/m4b-junie.sh` (needs `SMOKE`, `KBIN`, `GWBIN`, `FIXTURE`, `JUNIE_DATA`; see `docs/smoke/m4b-lib.sh`). HOME starts as the `junie/existing` canary (the user's own Ollama and team-proxy profiles, `config.json`, `mcp.json`). The pasted output (the 72 `created` lines and the long consent line are cut):

```
## before
644 86e24168a0af242d ./.junie/config.json
644 72dee0f049a56887 ./.junie/mcp/mcp.json
644 714e5d177f2419ee ./.junie/models/ollama-qwen3.json
644 171f78cf23bd4496 ./.junie/models/team-proxy.json
## login (the fake gateway takes any unknown kn- key as a browser login key)
ok: logged in (kn-1091…0911)
stored in $SMOKE/h-junie/.kenari-home/config/credentials (mode 0600)
## setup --persist junie --yes
will be configured in place: Junie CLI 26.10.5
  Junie CLI 26.10.5

Junie CLI
choose a Kenari model in Junie with: junie --model custom:kenari-agnes-2-0-flash-free (or /model, Custom tab)
ok: made a key for Junie CLI: kn-913e… (kenari-cli · junie · smokehost)
the key is stored in plain text at $SMOKE/h-junie/.junie/models/kenari-agnes-2-0-flash-free.json, $SMOKE/h-junie/.junie/models/kenar
ok: setup finished
## a plain junie, one model per wire
POST /v1/chat/completions 200 key_id=key_00000001 ['kn-****'] glm-5-2
POST /v1/messages 200 key_id=key_00000001 ['kn-****'] claude-sonnet-5
POST /v1/chat/completions 200 key_id=key_00000001 ['kn-****'] gpt-5-4-mini
## the server's view of the child
key_00000001 kenari-cli · junie · smokehost active
## doctor junie
ok    login           logged in with kn-1091…0911 ($SMOKE/h-junie/.kenari-home/config/credentials (mode 0600)), and the gateway accepts it
ok    keychain        not used: KENARI_CREDENTIAL_STORE=file keeps keys in $SMOKE/h-junie/.kenari-home/config/credentials
ok    gateway         GET http://127.0.0.1:33422/v1/models: HTTP 200 in 6 ms
ok    catalog         the cached model list is fresh (101 models, 11s old)
ok    router          the local router starts and answers its self-test
ok    config          the configuration reads cleanly
ok    target:junie    unchanged since kenari wrote it
ok    key:junie       its key kn-913e… (kenari-cli · junie · smokehost) is active on the server (last used 2026-10-10)
ok    pending-revoke  no key is waiting to be revoked
ok    version:junie   Junie CLI 26.10.5 is inside the tested range (>=26.10.0, <26.11.0)

10 ok, 0 to look at, 0 failed
## sync after the catalog shrinks to the rich fixture
  removed $SMOKE/h-junie/.junie/models/kenari-claude-opus-5-5.json
  removed $SMOKE/h-junie/.junie/models/kenari-claude-opus-5.json
  removed $SMOKE/h-junie/.junie/models/kenari-claude-opus-4-8.json
  removed $SMOKE/h-junie/.junie/models/kenari-claude-opus-4-7.json
  removed $SMOKE/h-junie/.junie/models/kenari-agnes-3-0-flash-free.json
  removed $SMOKE/h-junie/.junie/models/kenari-agnes-2-5-flash-free.json
  removed $SMOKE/h-junie/.junie/models/kenari-agnes-2-0-flash-free.json
choose a Kenari model in Junie with: junie --model custom:kenari-claude-fable-5 (or /model, Custom tab)
kenari-claude-fable-5.json
ollama-qwen3.json
team-proxy.json
## remove junie
  removed $SMOKE/h-junie/.junie/models/kenari-claude-fable-5.json
ok: revoked the key of junie: kn-913e… (kenari-cli · junie · smokehost)
ok: removed Junie CLI
## after: byte for byte
IDENTICAL
## any kn- key left in HOME outside kenari's own directory
(end of list)

## the variable placement: decline the plain-text copy on a terminal
    Junie CLI reads its key from the variable KENARI_JUNIE_KEY. `kenari env --harness junie` prints the export of a key made for it alone.
ok: Junie CLI reads its key from KENARI_JUNIE_KEY. To export it: eval "$(kenari env --harness junie)"
ok: setup finished
(no file holds a key)
"apiKey": "${KENARI_JUNIE_KEY}"
## kenari env --harness junie prints the export of the child key: kn-409... (51 characters)
## junie with the variable set
POST /v1/messages 200 key_id=key_00000002 ['kn-****'] claude-fable-5
## junie without it: only that profile fails to load
Failed to load custom model profile 'custom:kenari-claude-fable-5': Environment variable 'KENARI_JUNIE_KEY' referenced in the model profile is not set. Set it before starting Junie, or replace the ${KENARI_JUNIE_KEY} reference wit
## remove
ok: revoked the key of junie: kn-4092… (kenari-cli · junie · smokehost)
ok: removed Junie CLI
IDENTICAL
```

Read: `setup --persist junie --yes` made one child key (`kenari-cli · junie · smokehost`), wrote 72 profiles (the live catalog's agentic preset) mode 0600, and a plain `junie --model custom:kenari-<model>` reached the gateway on all three wires with `key_id=key_00000001`, the child. `doctor` was 10 ok. After the catalog shrank to the `rich` fixture, `sync` removed the profiles of the models that were gone and minted a new child (the restarted fake gateway had forgotten the first, as a revoked key would be). `remove` took the profiles away, revoked the child, and HOME is byte for byte what it was (`IDENTICAL`), with no `kn-` key left outside kenari's own directory. The second half is the variable placement: declining the plain-text copy on a terminal falls to `Env`, the 72 profiles say `${KENARI_JUNIE_KEY}` and no file holds a key, `kenari env --harness junie` prints the export of the child (a second child, `key_00000002`), a plain `junie` with the variable reaches the gateway with it, and without it only that profile fails to load. What Junie writes by itself while it runs (`sessions/`, `logs/`, `history.jsonl`, `settings.json`, `misc/`, `versions/`) is left out of the comparison, as it is not kenari's to restore.

## Findings that are not in the module

- The consent sentence names every file, and Junie has one file per model, so it was 72 paths long on the live catalog when this page was written. Since M4-3 `display_paths` collapses files of one directory into one line (`72 files under ~/.junie/models/, kenari-*.json`, `crates/kenari/tests/many_files.rs`); `--plan` still lists every path. Since M4-25, a later `sync` that finds a new model writes its profile with a notice, because the directory is the one the consent named, and writes nothing anywhere else.
- `junie --version` writes two small log files into `~/.junie/logs` on every call (Junie's own behaviour), so `kenari harnesses` and `kenari doctor` leave a trace there.

## M4-23: where else the key is (`m4/fix-targ`, 2026-10-10)

The earlier "no other file holds the key" check excluded `logs` and `sessions`, the places Junie writes. [`m4b-junie.sh`](m4b-junie.sh) now searches every file under HOME with `grep -rla` (binary files too; only kenari's own directory is left out), while the setup is in place, after three runs (one per wire):

```
## M4-23: every file under HOME that holds a key while the setup is in place, after three Junie runs
     72 .junie/models/kenari-<model>.json
```

The other 53 files of `.junie` at that point (`logs/log-*.log`, `logs/llm-streaming-*.log`, `sessions/`, `history.jsonl`, `settings.json`, `config.json`) hold none. Junie 26.10.5 was installed again with the official `install.sh` and `HOME` in the smoke prefix; as before, the first `junie --version` created `/root/.junie/logs` outside the prefix (the JVM's `user.home`) and every run created `/root/.junie/instances/`: both were removed again (`rm -rf /root/.junie`, which did not exist before).
