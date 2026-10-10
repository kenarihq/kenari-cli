# OpenClaw smoke

Evidence for `crates/kenari-harnesses/src/openclaw.rs`, 2026-10-10. OpenClaw **2026.9.9** (`bcfc888`), Node 24.21.0, Linux x86_64, kenari built from branch `m4/targets-b`. Strategy: PatchedFile `openclaw.json` (one `$include`) + OwnedFile `kenari-provider.json`.

## Install (throwaway prefix, no root, no global npm)

OpenClaw needs Node >= 24.16 (the host has 22), so Node comes from the official tarball into the prefix:

```sh
SMOKE=/root/wt/m4-tb-smoke; mkdir -p $SMOKE/node24 $SMOKE/openclaw-prefix $SMOKE/home-oc
curl -sSL https://nodejs.org/dist/v24.21.0/node-v24.21.0-linux-x64.tar.xz | tar -xJ -C $SMOKE/node24 --strip-components=1
HOME=$SMOKE/home-oc PATH=$SMOKE/node24/bin:$PATH TMPDIR=$SMOKE/tmp nice -n 19 ionice -c3 \
  npm install --prefix $SMOKE/openclaw-prefix --cache $SMOKE/npm-cache --no-fund --no-audit openclaw@latest
$SMOKE/openclaw-prefix/node_modules/.bin/openclaw --version      # OpenClaw 2026.9.9 (bcfc888)
```

OpenClaw follows `$HOME` (and `OPENCLAW_HOME`), so nothing is written outside the throwaway HOME. The npm package ships its docs under `docs/`, which are what the module doc cites.

## What was verified against the real program

`openclaw agent --local --agent main -m "say hi" --model kenari/<id>` against `kenari-fakegw` on `127.0.0.1`:

| Question | Result |
|---|---|
| `models.providers.kenari` with `api: "openai-completions"` and `baseUrl` ending `/v1` | `POST /v1/chat/completions`, `Authorization: Bearer <key>` |
| `api: "openai-responses"` | `POST /v1/responses`, `Authorization: Bearer <key>` |
| `api: "anthropic-messages"`, `baseUrl` the origin **or** origin + `/v1` | `POST /v1/messages` with `x-api-key: <key>` (OpenClaw normalizes the URL) |
| A model that overrides `api` and `baseUrl` inside a provider whose default is Chat | the override wins: that model reached `/v1/messages`, the others `/v1/chat/completions`. Source: `ModelDefinitionSchema` in `dist/zod-schema.core-*.mjs` ("Optional API adapter override for this model", "Optional base URL override for this model"); `openclaw config validate` accepts it. So one provider `kenari` serves all three wires and every model is `kenari/<id>`. |
| `models.providers.kenari` given as `{ "$include": "./kenari-provider.json" }` in a **JSON5** `openclaw.json` (unquoted keys, a comment, a trailing comma) | works: `openclaw models list --provider kenari` lists the models and the agent runs them |
| `apiKey` as a literal | works; after two agent runs and `models list`, `grep -rla` over every file under HOME (the agent's sqlite state and logs included, nothing excluded but kenari's own directory) found the key in `kenari-provider.json` only (M4-23) |
| `apiKey` as `${KENARI_OPENCLAW_KEY}`, the variable in `~/.openclaw/.env` | works (OpenClaw loads the state directory's `.env`) |
| Keys written next to the `$include` | They are merged **over** the included file, and the `models` lists are merged: `{ "$include": "./kenari-provider.json", "baseUrl": "https://mine.example/v1", "models": [{ "id": "my-model" }] }` listed `kenari/glm-5-2`, `kenari/glm-5-3` and `kenari/my-model`, and `openclaw config get models.providers.kenari` showed the user's `baseUrl` with the included `apiKey`. A provider of the person's own called `kenari` would send the Kenari key to their address, so the module refuses (at setup and at every sync) while `models.providers.kenari` holds anything besides `$include`. |
| Does OpenClaw rewrite `openclaw.json` while it runs? | No: the user's file is byte for byte what kenari wrote after two agent runs and `models list`. |
| `openclaw config set models.providers.<id> '<json>' --strict-json` | writes plain two-space JSON and keeps `${VAR}` references, so a file OpenClaw wrote itself is inside what kenari's JSON editor edits |

## The run through kenari

`docs/smoke/m4b-openclaw.sh` (needs `SMOKE`, `KBIN`, `GWBIN`, `FIXTURE`, `OPENCLAW`, `NODE_BIN`; `SCENARIO` picks the canary, default `existing`). HOME starts as the `openclaw/existing` canary (JSON as the app writes it, with the user's own `ollama` and `mine` providers, a `.env` with a key of theirs, a workspace). What OpenClaw writes by itself while it runs (`agents/`, `state/`, `tmp/`, `workspace/`) is left out of the comparison. The pasted output:

```
## before
644 c7ef861c63baeec4 ./.openclaw/.env
644 60e94a5fd080b90c ./.openclaw/openclaw.json
stored in $SMOKE/h-openclaw/.kenari-home/config/credentials (mode 0600)
## harnesses
ID              NAME                       TIER  LIFECYCLE    STATUS
openclaw        OpenClaw                   2     active       installed 2026.9.9
## setup --persist openclaw --yes
will be configured in place: OpenClaw 2026.9.9
  OpenClaw 2026.9.9

OpenClaw
  edited $SMOKE/h-openclaw/.openclaw/openclaw.json
choose a Kenari model in OpenClaw with: openclaw models set kenari/agnes-2-0-flash:free (or openclaw agent --model kenari/<id>). A gateway that is already running reads o
ok: made a key for OpenClaw: kn-a382… (kenari-cli · openclaw · smokehost)
the key is stored in plain text at $SMOKE/h-openclaw/.openclaw/kenari-provider.json
ok: setup finished
total 24
-rw------- 1 root root 13987 Oct 10 13:15 kenari-provider.json
-rw-r--r-- 1 root root   764 Oct 10 13:15 openclaw.json
drwxr-xr-x 2 root root  4096 Oct 10 12:45 workspace
## the user's file now (the include lines only)
21-      "kenari": {
22:        "$include": "./kenari-provider.json"
23-      }
## a plain openclaw, one model per wire
hello from fakegw
POST /v1/chat/completions 200 key_id=key_00000001 ['kn-****'] glm-5-2
hello from fakegw
POST /v1/messages 200 key_id=key_00000001 ['kn-****'] claude-sonnet-5
## openclaw's own view of the models
Gateway is not running. Showing the local cached model catalog. Use --refresh to discover provider models.
Model                                      Input      Ctx         Local Auth  Tags
kenari/agnes-2-0-flash:free                text+image 256k        yes   yes   
kenari/agnes-2-5-flash:free                text+image 512k        yes   yes   
## the server's view of the child
key_00000001 kenari-cli · openclaw · smokehost active
## doctor openclaw
ok    login             logged in with kn-1091…0911 ($SMOKE/h-openclaw/.kenari-home/config/credentials (mode 0600)), and the gateway accepts it
ok    keychain          not used: KENARI_CREDENTIAL_STORE=file keeps keys in $SMOKE/h-openclaw/.kenari-home/config/credentials
ok    target:openclaw   unchanged since kenari wrote it
ok    key:openclaw      its key kn-a382… (kenari-cli · openclaw · smokehost) is active on the server (last used 2026-10-10)
ok    version:openclaw  OpenClaw 2026.9.9 is inside the tested range (>=2026.9.0, <2026.10.0)
10 ok, 0 to look at, 0 failed
## the key is in the provider files only
.openclaw/kenari-provider.json
## sync after the catalog shrinks to the rich fixture
OpenClaw (openclaw): synced
  edited $SMOKE/h-openclaw/.openclaw/kenari-provider.json
  already up to date: $SMOKE/h-openclaw/.openclaw/openclaw.json
choose a Kenari model in OpenClaw with: openclaw models set kenari/claude-fable-5 (or openclaw agent --model kenari/<id>). A gateway that is already running reads opencla
kenari-provider.json
1
## remove openclaw
  removed $SMOKE/h-openclaw/.openclaw/kenari-provider.json
ok: revoked the key of openclaw: kn-a382… (kenari-cli · openclaw · smokehost)
ok: removed OpenClaw
## after: byte for byte
IDENTICAL
## any kn- key left in HOME outside kenari's own directory
(end of list)

## the variable placement: decline the plain-text copy on a terminal
    OpenClaw reads its key from the variable KENARI_OPENCLAW_KEY. `kenari env --harness openclaw` prints the export of a key made for it alone.
ok: OpenClaw reads its key from KENARI_OPENCLAW_KEY. To export it: eval "$(kenari env --harness openclaw)"
ok: setup finished
(no file holds a key)
"apiKey": "${KENARI_OPENCLAW_KEY}"
## openclaw with the variable in its environment
hello from fakegw
POST /v1/messages 200 key_id=key_00000002 ['kn-****'] claude-fable-5
## ... and with the variable in ~/.openclaw/.env instead (what a gateway service reads)
hello from fakegw
POST /v1/messages 200 key_id=key_00000002 ['kn-****'] claude-fable-5
## remove
ok: revoked the key of openclaw: kn-d612… (kenari-cli · openclaw · smokehost)
ok: removed OpenClaw
IDENTICAL
```

Read: `setup --persist openclaw --yes` made one child (`kenari-cli · openclaw · smokehost`), wrote `kenari-provider.json` (mode 0600, the only file with the key) and changed the user's file by one `$include`; a plain `openclaw agent --local --model kenari/<id>` reached the gateway with `key_id=key_00000001` on Chat (`glm-5-2`) and on Messages (`claude-sonnet-5` went to `/v1/messages` through the model's own `api`); `doctor` was 10 ok; `sync` after the catalog shrank rewrote the provider file only (`openclaw.json` already up to date); `remove` took the file away, revoked the child, and the tree is `IDENTICAL`. The second half is the variable placement: declining the plain-text copy on a terminal falls to `Env`, the provider file says `${KENARI_OPENCLAW_KEY}` and no file holds a key, and the child that `kenari env --harness openclaw` prints (`key_00000002`) works from the process environment and from `~/.openclaw/.env` (the line is put there by hand, as the plan says, and removed again before the comparison).

## The other canaries through the same script

The hand-edited JSONC `existing-jsonc` (comments, trailing commas, `[{...},]`): setup, a plain agent on both wires and remove, all the same, and the tree `IDENTICAL`. The include is written in the file's own style (`"$include": "./kenari-provider.json",` with the trailing comma). The tail of that run:

```
## the user's file now (the include lines only)
14-      "kenari": {
15:        "$include": "./kenari-provider.json",
16-      },
## a plain openclaw, one model per wire
hello from fakegw
POST /v1/chat/completions 200 key_id=key_00000001 ['kn-****'] glm-5-2
hello from fakegw
POST /v1/messages 200 key_id=key_00000001 ['kn-****'] claude-sonnet-5
## after: byte for byte
IDENTICAL
```

The JSON5 `existing-json5` (unquoted keys, single quotes) is refused before anything is written, and the file is untouched:

```
## setup --persist openclaw --yes
error: $SMOKE/h-openclaw/.openclaw/openclaw.json is written in JSON5 (unquoted keys or single-quoted strings), which kenari cannot edit in place and give back byte for byte. Nothing was changed. Save the file as JSON with comments (kenari keeps comments and trailing commas) and run kenari again, or add the provider yourself: put "$include": "./kenari-provider.json" under models.provi
## setup was refused; the tree is what it was
IDENTICAL
```

The `existing-own-kenari` canary (the user's own provider called `kenari`, with a `baseUrl` of theirs) is refused too, because OpenClaw would merge their keys over the included file and send the Kenari key to their address:

```
## setup --persist openclaw --yes
error: $SMOKE/h-openclaw/.openclaw/openclaw.json already has a provider called kenari with keys of its own. OpenClaw merges those over the file kenari would include, so the Kenari key could be sent to the address you wrote there. Rename your provider (for example kenari-mine) or remove it, then run kenari again. Nothing was changed
## setup was refused; the tree is what it was
IDENTICAL
```

## Findings that are not in the module

- `openclaw.json` is documented as JSON5 and kenari's editor reads JSON with comments, not JSON5 proper. Files OpenClaw writes itself are plain JSON; a hand-written JSON5 file gets the refusal above. The spec's fallback (an `OPENCLAW_CONFIG_PATH` profile) is not offered because a plain `openclaw` would not use it.
- Hot reload of a running gateway was not run (no channels configured, so no gateway to restart); the plan says to restart it if the models do not appear.
- The key could live in `~/.openclaw/.env` (OpenClaw's recommended place for provider keys), but kenari's persistent editor does not edit dotenv files, so the literal is in the owned provider file and the `Env` placement leaves the dotenv line to the person.

## M4-20: what `openclaw models set kenari/<id>` does to the include (`m4/fix-targ`, 2026-10-10)

The plan tells the person to run it, and the first smoke only checked `openclaw config set` on a file without an include. OpenClaw **2026.9.9** (`bcfc888`), Node 24.21.0 from the official tarball, installed with `npm install --prefix` on disk (nothing global). [`m4f-openclaw-models-set.sh`](m4f-openclaw-models-set.sh), HOME from the `openclaw/existing` canary, after `kenari setup openclaw --persist --yes`:

```
## openclaw models set kenari/glm-5-2
Updated config: ~/.openclaw/openclaw.json
  Backup: ~/.openclaw/openclaw.json.bak
Default model: kenari/glm-5-2
## openclaw.json afterwards (diff against the file kenari wrote)
38c38,52   meta.lastTouchedVersion stays; added meta.migrations {modelPolicyAllowlist, utilityModelSeparation}
           and agents.defaults { model: { primary: "kenari/glm-5-2" }, models: { "kenari/glm-5-2": {} } }
           ("kenari": { "$include": "./kenari-provider.json" } is untouched)
## files holding a kenari key anywhere under HOME (grep -a, binary files included; kenari's own directory aside)
.openclaw/kenari-provider.json
## openclaw config set agents.defaults.model.primary kenari/glm-5-2   ->  No change
## kenari sync -> up to date; kenari remove -> edited openclaw.json (include taken out), removed kenari-provider.json, revoked the key
## any kn- key left: (end of list)
```

So OpenClaw's writer keeps the `$include`: the provider and the key are not written into `openclaw.json`, and the `openclaw.json.bak` it leaves is the file as it was (no key). The advice stays as it is; the module doc records it. What stays after `remove` is OpenClaw's own: `agents.defaults`, `meta.migrations` and the `.bak`.
