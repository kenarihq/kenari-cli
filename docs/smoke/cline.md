# Cline CLI smoke

`crates/kenari-harnesses/src/cline.rs`, taken 2026-10-07 against **Cline CLI 3.0.69** (npm
`cline`, platform package `@cline/cli-linux-x64`, a Bun-compiled binary), through the `kenari`
binary built from branch `m3/aider-hermes-cline` and `kenari-fakegw`. Preamble, prefix and
conventions: [README.md](README.md).

## Install (throwaway prefix, no root, nothing global)

```sh
nice -n 19 ionice -c3 npm i --prefix $P/cline --no-audit --no-fund cline        # cline 3.0.69
# npm links no bin for a prefix install of the package itself, so kenari finds it through a wrapper
mkdir -p $P/cline/wrapper
printf '#!/bin/sh\nexec node %s/cline/node_modules/cline/bin/cline "$@"\n' $P > $P/cline/wrapper/cline
chmod +x $P/cline/wrapper/cline
$P/cline/wrapper/cline --version                                               # 3.0.69
```

## The finding that shaped the plan: the hub ignores `CLINE_PROVIDER_SETTINGS_PATH`

Cline starts a background **hub** daemon (`--cline-hub-daemon`, fixed port 25463) the first time
it runs, and every later `cline` reuses it. A run's provider, key and base URL are resolved by
the hub from the environment it was *started* with. With a hub already running,
`CLINE_PROVIDER_SETTINGS_PATH` in a later run is silently ignored: the session runs on
whatever provider the hub knows. For kenari that is the worst case (a session the person
believes is on Kenari running on their own provider), and a hub started by an earlier
`kenari cline` would point at a settings file that no longer exists.
`CLINE_SESSION_BACKEND_MODE=local` makes the session run in-process, starts no hub and ignores
a running one, so the plan sets it.

Run (a second fake gateway "A" plays the hub's provider; `$K` talks to the preamble's
gateway "B"; the "user" has their own `~/.cline/data/settings/providers.json` pointing at A):

```sh
source env.sh
export PATH=$P/cline/wrapper:$PATH
cd $T/work
# gateway A
setsid $REPO/target/debug/kenari-fakegw --fixture $REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json \
  --port 0 --record $T/recA.jsonl --script text:from-A > $T/gwA.out 2>&1 &
until grep -q listening $T/gwA.out; do sleep 0.1; done
PORT_A=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gwA.out)
mk() { cat > $1 <<J
{"version":1,"lastUsedProvider":"kenari","providers":{"kenari":{"settings":{"provider":"kenari","apiKey":"$KEY","model":"glm-5-2","baseUrl":"http://127.0.0.1:$2/v1"},"updatedAt":"2026-10-07T07:12:40.464Z"}}}
J
}
mkdir -p $HOME/.cline/data/settings;  mk $HOME/.cline/data/settings/providers.json $PORT_A

cline --json "say hi"                         # a plain run: starts the hub
mk $T/other.json $PORT                        # a settings file that points at B
CLINE_PROVIDER_SETTINGS_PATH=$T/other.json cline --json "say hi"   # control: no local mode
```

```text
## a plain cline run starts the hub (and answers from A)
"text":"from-A"
hubs running: 1
## control: another settings file, no local mode: the hub still answers from A
"text":"from-A"
```

The control run named a settings file that points at gateway B, and was answered by A.

## Run: `kenari run cline`, with that hub still running

```sh
sha256sum $HOME/.cline/data/settings/providers.json > $T/before.sha
PATH=$P/smoke/spy:$PATH nice -n 19 ionice -c3 $K run cline --model agnes-2-0-flash:free --effort high -- --json "say hi"
python3 showbody.py $T/rec.jsonl;  python3 showbody.py $T/recA.jsonl
sha256sum -c $T/before.sha;  echo "temp dirs left: $(ls $KENARI_HOME/run | wc -l)"
```

```text
note: Cline runs in local session mode with Kenari as its only provider: its background hub and your other providers are not used in this session
-- spy: CLINE_PROVIDER_SETTINGS_PATH=$T/kenari/run/270143-da4ff38fa455237d/providers.json CLINE_SESSION_BACKEND_MODE=local argv: -P kenari -m agnes-2-0-flash:free --json say hi
-- spy: mode 600 owner root $T/kenari/run/270143-da4ff38fa455237d/providers.json
-- spy: mode 700 owner root $T/kenari/run/270143-da4ff38fa455237d
-- spy: | {
-- spy: |   "version": 1,
-- spy: |   "lastUsedProvider": "kenari",
-- spy: |   "providers": {
-- spy: |     "kenari": {
-- spy: |       "settings": {
-- spy: |         "provider": "kenari",
-- spy: |         "apiKey": "kn-****",
-- spy: |         "model": "agnes-2-0-flash:free",
-- spy: |         "baseUrl": "http://127.0.0.1:45537/v1",
-- spy: |         "headers": { "X-Kenari-Client": "kenari/0.1.0 cline/3.0.69" },
-- spy: |         "contextWindow": 256000,
-- spy: |         "capabilities": [ "tools", "vision" ],
-- spy: |         "reasoning": { "enabled": true, "effort": "high" }
-- spy: |       },
-- spy: |       "updatedAt": "2026-10-07T14:52:54.000Z",
-- spy: |       "tokenSource": "manual"
-- spy: |     }
-- spy: |   }
-- spy: | }
-- spy: KENARI_API_KEY variables in the environment: 0
## recorded by Kenari's gateway (B)
POST /v1/chat/completions status 200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 cline/3.0.69'} {'model': 'agnes-2-0-flash:free', 'max_tokens': 32000, 'reasoning_effort': 'high', 'tool_choice': 'auto'}
## recorded by A (the two plain runs only)
POST /v1/chat/completions status 200 {'authorization': 'kn-****'} {'model': 'glm-5-2', 'max_tokens': 39321, 'tool_choice': 'auto'}
POST /v1/chat/completions status 200 {'authorization': 'kn-****'} {'model': 'glm-5-2', 'max_tokens': 39321, 'tool_choice': 'auto'}
$T/home/.cline/data/settings/providers.json: OK
temp dirs left: 0
```

(the spy printed the settings pretty-printed; arrays and small objects joined here.)

- B received exactly the request: `POST /v1/chat/completions`, `model` `agnes-2-0-flash:free`,
  key accepted, `X-Kenari-Client: kenari/0.1.0 cline/3.0.69`, and `reasoning_effort: high` (from
  `reasoning.effort` in the settings). A received only the two plain runs.
- The key lives in one place: the 0600 file in the 0700 run dir (`apiKey` held
  `KEY_PLACEHOLDER` in the plan), not in any variable and not on `argv`. The user's own
  `providers.json` is unchanged by the launch, and the run dir is deleted when Cline exits.
  Cline itself rewrites its settings file while it runs (it adds `updatedAt` and normalizes
  the entry), which is harmless for a temp file.

## What each settings field does (3.0.69, local mode, each tested by changing it)

| Settings key | From | Effect seen on the wire |
|---|---|---|
| `provider: "kenari"` | fixed | Cline's built-in OpenAI-compatible Kenari provider; `baseUrl` overrides its default |
| `apiKey` | the key | `Authorization: Bearer` |
| `model`, `baseUrl` | chosen model, gateway | request `model`, destination |
| `headers` | attribution | `X-Kenari-Client` sent |
| `reasoning.effort` | `--effort` | `reasoning_effort` in the body |
| `updatedAt` | `now` | **required**: without it Cline rejects the file and falls back to its own account login |
| `lastUsedProvider` | fixed | optional when `-P kenari` is passed; both are set |
| `contextWindow`, `maxTokens` | `context`, `max_output` | none observed in a one-shot run: `max_tokens` on the wire came from Cline's own bundled catalog (39321 for `glm-5-2`) or its default (32000), not from `maxTokens` |
| `capabilities` | `tool_call`, `reasoning.supported`, image input | none observed: an image read through the `read_files` tool was attached whether `vision` was listed or not |

`capabilities` takes names from Cline's list only (`reasoning`, `prompt-cache`, `streaming`,
`tools`, `vision`, `computer-use`, `oauth`, `popular`). A name outside it (`images` was tried)
makes Cline reject the **whole file** and run on its account login, so the module writes only
`tools`, `reasoning` and `vision`, and a test checks every catalog fixture against the list.

## Reasoning levels and limits Cline accepts (R66)

Taken 2026-10-07 on the same Cline 3.0.69 (a second install in the prefix `/tmp/m3fgcd`, wrapper as above), against a fake gateway that records the request body. First by hand: a one-provider `providers.json` whose only variation is one field, run with `CLINE_PROVIDER_SETTINGS_PATH=... CLINE_SESSION_BACKEND_MODE=local cline -P kenari -m agnes-2-0-flash:free --json "say hi"`; the line is what the gateway recorded (`requests=0` means the file was discarded and Cline fell back to its own account login):

```text
reasoning.effort = none        requests=1  reasoning_effort: (absent)
reasoning.effort = minimal     requests=1  reasoning_effort: medium
reasoning.effort = low         requests=1  reasoning_effort: low
reasoning.effort = medium      requests=1  reasoning_effort: medium
reasoning.effort = high        requests=1  reasoning_effort: high
reasoning.effort = xhigh       requests=1  reasoning_effort: xhigh
reasoning.effort = max         requests=1  reasoning_effort: medium
reasoning.effort = ultra       requests=0
(no reasoning object)          requests=1  reasoning_effort: (absent)
maxTokens = 0                  requests=0
contextWindow = 0              requests=0
maxTokens 8192, contextWindow 100000   requests=1
```

So the file schema accepts seven levels and discards the whole file for any other word, but Cline sends `minimal` and `max` as `medium`, which silently changes what the person asked for. The module therefore writes only `none low medium high xhigh`, maps `minimal` to `low` and `max` to `xhigh` with a notice, drops any other word with a warning, and leaves out a limit that is not positive (the catalog keeps a published 0).

Then through kenari (`kenari run cline --model gpt-5-chat-only --effort <level> -- --json "say hi"`, the catalog `fixture-extra.json`, the model publishing `low medium high`), before and after the change:

```text
--effort   before the change                       after
max        reasoning_effort: medium                reasoning_effort: xhigh   note: effort max is sent to Cline as xhigh: Cline CLI 3.0.69 accepts max in its settings but sends it as medium
minimal    reasoning_effort: medium                reasoning_effort: low     note: effort minimal is sent to Cline as low: ...
high       reasoning_effort: high                  reasoning_effort: high
xhigh      reasoning_effort: xhigh                 reasoning_effort: xhigh   (the model does not publish it: the gateway-adjusts warning, as before)
none       (absent)                                (absent)
ultra      requests=0 (file discarded)             reasoning_effort: (absent)   warning: ignoring effort "ultra": Cline CLI accepts none, low, medium, high, xhigh (minimal is sent as low, max as xhigh)
```

## Verified, and what is not

Verified by running 3.0.69: `CLINE_PROVIDER_SETTINGS_PATH` with a one-provider file, the
hub behaviour above and `CLINE_SESSION_BACKEND_MODE=local`, the settings fields in the table,
`-P kenari -m <id>`, no hub started in local mode, no key anywhere but the temp file.

Not verified: the per-model effect of `contextWindow`, `maxTokens` and `capabilities` (they
are written because they are the documented schema); Cline's model picker (`/model`) lists its
bundled, stale Kenari snapshot, so models newer than the Cline release are reachable only by
id (`-m`), until the models.dev refresh of DESIGN.md §12.2; a custom registry
(`settings/models.json`, per-model `maxTokens`, `supportsVision`) lives in the shared data
directory and is not relocated by `CLINE_PROVIDER_SETTINGS_PATH`, so it is not used; the
interactive TUI in local mode; Windows paths; Cline accounts (`cline` provider) are not
reachable in a kenari session by design (only Kenari is in the file).


## R90: the harness holds a stand-in, never the key (2026-10-08, branch `r90/smoke-b`)

Taken 2026-10-08 on branch `r90/smoke-b` (base `origin/r90/harnesses`, `315f494`): R90, the harness holds only a per-launch stand-in and talks to kenari's loopback router, which alone attaches the real key. Driver: [`r90-smoke-b.sh`](r90-smoke-b.sh) (`P=$P REPO=<checkout> FAKEGW=<unique copy of kenari-fakegw> docs/smoke/r90-smoke-b.sh cline`), with the spy [`spy/r90-wrap`](spy/r90-wrap) first on `PATH` under the harness's name, [`r90-environ.py`](r90-environ.py) and [`r90-record.py`](r90-record.py). `$P` is the throwaway prefix on disk (`/root/wt/r90-sb-smoke`), `$T` the run's scratch tree below it; the fake `kn-` key is only in a file (`$T/keyfile`) and in kenari's credential store, never in an environment variable of the driver.

What the driver does, and what each line of the evidence means:

- `exe=` and `/proc/<pid>/environ`: the spy records the harness's pid and copies `/proc/$$/environ` just before it `exec`s the real program; a poller copies `/proc/<pid>/environ` again every 0.15 s while the real program runs (`environ.live`, the same pid after the `exec`). Both are searched for the key (as a value, as a name, shaped like `kn-` plus hex) and the variables holding a stand-in are listed with the stand-in masked.
- The poller also searches the `environ` and `cmdline` of every process on the host, and the run directory, for the key text, every 0.15 s while the session runs.
- At launch the spy copies the run directory (the shadow home, temp files) and searches it, the fake `HOME` and the launch directory for the key; afterwards the whole scratch tree is searched. The only file allowed to hold the key is kenari's own credential store (`kenari/config/credentials`); it is listed on purpose, to show the search finds a key when there is one.
- The gateway record is the fake gateway's, which masks credentials as `kn-****` and answers 401 to a request without a `kn-` key, so `status 200` with a masked credential header is the real key arriving, and `x-kenari-client x1` is exactly one attribution header.

Cline CLI **3.0.70** (npm `cline`, wrapper script as above; the earlier smoke ran 3.0.69). Cline has no credential variable (`key_slots = 0`): the stand-in is written literally into `providers.json` in the run dir, so `stand-in carriers` in the environment is `none` by design, and the run-dir listing shows the file that holds it. The hub is not started (`CLINE_SESSION_BACKEND_MODE=local`).

`kenari run` with one fake gateway, a fresh `HOME` and `KENARI_HOME` per run (output of `r90-smoke-b.sh cline`, paths shortened):

```text
## cline: version
3.0.70
## command: kenari run cline --model glm-5-2 -- --json say hi
exit=0
## harness output (tail)
{"ts":"2026-10-08T18:36:51.822Z","type":"agent_event","event":{"type":"iteration_start","iteration":1}}
{"ts":"2026-10-08T18:36:51.887Z","type":"agent_event","event":{"type":"content_start","contentType":"text","text":"pong","accumulated":"pong"}}
{"ts":"2026-10-08T18:36:51.891Z","type":"agent_event","event":{"type":"usage","inputTokens":5447,"outputTokens":1,"totalInputTokens":5447,"totalOutputTokens":1,"totalCost":0}}
{"ts":"2026-10-08T18:36:51.908Z","type":"agent_event","event":{"type":"content_end","contentType":"text","text":"pong"}}
{"ts":"2026-10-08T18:36:51.910Z","type":"agent_event","event":{"type":"iteration_end","iteration":1,"hadToolCalls":false,"toolCallCount":0}}
{"ts":"2026-10-08T18:36:51.911Z","type":"hook_event","hookEventName":"agent_end","agentId":"agent_863b2afb-b27d-4023-800d-c8403a087b04","taskId":"conv_1791484611808_v7ozy1r","parentAgentId":null}
{"ts":"2026-10-08T18:36:51.912Z","type":"agent_event","event":{"type":"done","reason":"completed","text":"pong","iterations":1,"usage":{"inputTokens":5447,"outputTokens":1,"totalCost":0}}}
{"ts":"2026-10-08T18:36:51.929Z","type":"run_result","finishReason":"completed","iterations":1,"usage":{"inputTokens":5447,"outputTokens":1,"cacheReadTokens":0,"cacheWriteTokens":0,"totalCost":0},"aggregateUsage":{"inputTokens":5447,"output
## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)
GET /v1/models status 200
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 cline/3.0.70'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "max_tokens": 39321, "tool_choice": "auto"}
## spied process 3866235: exe=/usr/local/bin/node cwd=$T/work
   argv (preexec): /bin/sh $T/spy/cline -P kenari -m glm-5-2 --json say hi 
$T/r90/3866235/environ.preexec: 57 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: none
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME']
  proxy variables: none
$T/r90/3866235/environ.live: 57 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: none
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME']
  proxy variables: none
   files under run dir at launch: 2
     kenari/run/<pid>-<id>/providers.json
     kenari/run/<pid>-<id>.lock
   files of the run dir holding a stand-in: kenari/run/<pid>-<id>/providers.json 
   files holding the key (run dir, HOME, launch dir) at launch: 0
   key in the argv: 0
## poller: processes on the host whose environ or cmdline held the key: 0
## poller: run-dir files holding the key while the session ran: 0
## after the run: every file under the scratch tree holding the key (only kenari's own credential store is expected; it proves the grep finds a key)
     kenari/config/credentials
   (end of list)
## after the run: files under the scratch tree holding the stand-in (inert after exit): r90/3866235/run-copy/kenari/run/<pid>-<id>/providers.json 
## run dir left behind: 0
## scratch: $T
```
