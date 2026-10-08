# Hermes Agent smoke

`crates/kenari-harnesses/src/hermes.rs`, taken 2026-10-07 against **Hermes Agent 2026.9.24**
(`hermes --version`: `Hermes Agent vgit.3569fba (2026.9.24)`, commit
`3569fba6a686e17f9208da7500de8bd20b4c82f9` of `NousResearch/hermes-agent`, Python 3.14.8,
OpenAI SDK 2.24.0), through the `kenari` binary built from branch `m3/aider-hermes-cline`
and `kenari-fakegw`. Preamble, prefix and conventions: [README.md](README.md).

## Install (throwaway prefix, no root, nothing global)

The documented install is `curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash`,
which writes `~/.hermes` and edits shell profiles, so it was not run. A wheel install is
refused by the project's `setup.py` ("distributed via the shell installer, Docker image, or
Nix"); the supported developer path is an editable install, which is what was smoked: the same
commit, run from a checkout. The shell installer's own layout was not exercised.

```sh
nice -n 19 git clone --depth 1 https://github.com/NousResearch/hermes-agent.git $P/hermes/src
nice -n 19 ionice -c3 $UV venv --python 3.14 $P/hermes/venv                       # CPython 3.14.8
nice -n 19 ionice -c3 $UV pip install --python $P/hermes/venv/bin/python -e $P/hermes/src
nice -n 19 ionice -c3 $UV pip install --python $P/hermes/venv/bin/python anthropic==0.87.0   # the Messages SDK is an extra
```

## Run 1: a real user home, the shadow, the request

The "user" has a `config.yaml` with another provider and a `model:` block pointing at a local
server, a `.env` with a secret, and a skill. `hermes --version` (the probe) creates the rest
of the home skeleton in the real `~/.hermes` before the launch, as Hermes does for any run.

```sh
source env.sh
export PATH=$P/smoke/spy:$P/hermes/venv/bin:$PATH      # spy first (README.md)
cd $T/work
mkdir -p $HOME/.hermes/skills
cat > $HOME/.hermes/config.yaml <<'Y'
# my config
display:
  skin: dark
providers:
  work:
    api: https://llm.example.com/v1
    key_env: WORK_KEY
model:
  provider: custom
  default: llama3
  base_url: http://localhost:11434/v1
Y
echo "WORK_KEY=work-secret" > $HOME/.hermes/.env;  echo skill > $HOME/.hermes/skills/mine.md
sha256sum $HOME/.hermes/config.yaml $HOME/.hermes/.env > $T/before.sha
nice -n 19 ionice -c3 $K run hermes --model agnes-2-0-flash:free --effort high -- -z "say hi" > $T/out.txt 2>&1
grep '^-- spy' $T/out.txt; grep -v '^-- spy' $T/out.txt
python3 showbody.py $T/rec.jsonl
sha256sum -c $T/before.sha
```

```text
-- spy: argv: -z say hi
-- spy: HERMES_HOME=$T/kenari/run/246255-4692762576876747/home (real home: $T/home/.hermes)
-- spy: KENARI_API_KEY=kn-****
-- spy: config.yaml mode 600, symlink: regular file
-- spy: .env -> $T/home/.hermes/.env
-- spy: skills -> $T/home/.hermes/skills
-- spy: config.yaml | display:
-- spy: config.yaml |   skin: dark
-- spy: config.yaml | providers:
-- spy: config.yaml |   work:
-- spy: config.yaml |     api: https://llm.example.com/v1
-- spy: config.yaml |     key_env: WORK_KEY
-- spy: config.yaml |   kenari:
-- spy: config.yaml |     name: Kenari
-- spy: config.yaml |     api: http://127.0.0.1:39217/v1
-- spy: config.yaml |     key_env: KENARI_API_KEY
-- spy: config.yaml |     transport: chat_completions
-- spy: config.yaml |     default_model: agnes-2-0-flash:free
-- spy: config.yaml |     extra_headers:
-- spy: config.yaml |       X-Kenari-Client: kenari/0.1.0 hermes/2026.9.24
-- spy: config.yaml |     models:
-- spy: config.yaml |       agnes-2-0-flash:free:
-- spy: config.yaml | ... (372 lines)
-- spy: config.yaml | model:
-- spy: config.yaml |   provider: kenari
-- spy: config.yaml |   default: agnes-2-0-flash:free
-- spy: config.yaml | agent:
-- spy: config.yaml |   reasoning_effort: high
pong
POST /v1/chat/completions status 200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 hermes/2026.9.24'} {'model': 'agnes-2-0-flash:free', 'reasoning_effort': 'high'}
POST /v1/chat/completions status 200 {'authorization': 'kn-****'} {'model': 'agnes-2-0-flash:free', 'reasoning_effort': 'none', 'response_format': {'type': 'json_schema', ... 'name': 'session_title' ...}}
$T/home/.hermes/config.yaml: OK
$T/home/.hermes/.env: OK
```

- The user's `providers.work` and `display` survived into the session's `config.yaml`; their
  `model:` block (`provider: custom`, a `base_url`) was replaced, so the session ran on
  Kenari. The user's real `config.yaml` and `.env` are byte-identical afterwards.
- The shadow home links every other entry to the real home (`.env`, `skills`, ...), and the
  session was written through into the real `state.db` (a `sessions` row for
  `agnes-2-0-flash:free`, source `oneshot`; the `-wal` and `-shm` files sit beside the real
  file). Hermes tolerates symlinked entries and SQLite state is shared with the real home.
- The first request is the answer: `POST /v1/chat/completions`, `model`, key accepted
  (200), `X-Kenari-Client: kenari/0.1.0 hermes/2026.9.24`, `reasoning_effort: high` (from
  `agent.reasoning_effort`). The key is in `KENARI_API_KEY` only, which `key_env` names.
- The second POST is Hermes's auxiliary session-title call. It goes through a client that does
  **not** apply the provider's `extra_headers`, so that request has no attribution header.
  Main-conversation requests do.

## Run 2 and 3: the other transports

A model the gateway serves only over Messages (or only over Responses) gets its own provider.
The fake gateway was started with a fixture whose `protocols` were edited for one model
(`FIXTURE=... source env.sh`): `claude-sonnet-5` Messages only, then `gpt-5-5` Responses only.

```sh
$K run hermes --model claude-sonnet-5 -- -z "say hi"       # provider kenari-messages
$K run hermes --model gpt-5-5 -- -z "say hi"               # provider kenari-responses
```

```text
POST /v1/messages   200 {'user-agent': 'Anthropic/Python 0.87.0', 'x-api-key': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 hermes/2026.9.24'} {"max_tokens": 128000, ...}
POST /v1/responses  200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 hermes/2026.9.24'} {'include': ['reasoning.encrypted_content'], ...}
```

This answers the DESIGN.md §16 questions for Hermes: `transport: anthropic_messages` takes the
**gateway root** (`https://kenari.id`, `UrlStyle::Root`): the Anthropic SDK appends `/v1/messages`
itself, and a `/v1` base would double it. It sends `x-api-key`, so Kenari's `/v1/messages` must
accept that header (the open server-side question of §16). `codex_responses` takes the `/v1`
base and posts to `/v1/responses` with a Bearer key. Hermes also probes a custom endpoint
(`/api/v1/models`, `/api/tags`, `/v1/props`, `/props`, `/version`, `/models`, all 404 on the fake
gateway) when it resolves a Messages model: harmless noise against kenari.id.

## Run 4: what Hermes reads

`providers.<id>.models.<model>.context_length` and `.supports_vision` are consumed, checked with
Hermes's own functions on a config with `context_length: 12345` / `23456` (values no catalog
holds), `supports_vision: true` / `false`:

```text
agnes-2-0-flash:free context 12345 vision override True
glm-5-2 context 23456 vision override False
```
(`agent.model_metadata.get_model_context_length(model, base_url, provider="kenari",
custom_providers=get_compatible_custom_providers(load_config()))` and
`agent.image_routing._supports_vision_override`.)

`hermes --provider kenari -m agnes-2-0-flash:free -z "say hi"` with the provider only in
`config.yaml` also works: a named custom provider is accepted by `--provider` (the §16
question). The module does not use the flag; the `model:` block selects the provider.

## Verified, and what is not

Verified by running 2026.9.24: `HERMES_HOME` redirection and the YAML merge through the real
executor; `providers.<id>` with `api`, `key_env`, `transport`, `default_model`, `extra_headers`
and per-model `context_length` and `supports_vision`; the three transports and their base
URLs; `agent.reasoning_effort`; `HERMES_INFERENCE_PROVIDER`, `HERMES_INFERENCE_MODEL` and
`HERMES_MODEL` as the process-level overrides the plan removes (read in
`hermes_cli/oneshot.py` and `agent`); that `model.base_url`, `model.api_key` and
`model.supports_vision` rank ahead of the provider's (read in `agent/image_routing.py`,
`hermes_cli/runtime_provider*.py`), which is why the `model:` block is replaced whole.

Written from the source, not exercised: `supports_reasoning` and `supports_tools` per model
(Hermes copies any boolean under `models.<id>` into its capabilities; only
`supports_reasoning` has a consumer I found, `agent/reasoning_params.py`). Hermes sends
`reasoning_effort: medium` by default even for a model that publishes no reasoning flag.

Not covered by this page's runs: Windows (`%LOCALAPPDATA%\hermes`); `catalog_provider: kenari` and
`discover_models` (not used); the shell installer's layout; tool calling.

## The `.env` in the shadow (R64): read in source, not run

Hermes loads `<HERMES_HOME>/.env` after the process environment with `override=True`
(`load_hermes_dotenv` in `hermes_cli/env_loader.py`), so a `KENARI_API_KEY`,
`HERMES_INFERENCE_PROVIDER`, `HERMES_INFERENCE_MODEL` or `HERMES_MODEL` line in the user's own
file replaces the value kenari passes (the first run above linked that file into the shadow
unchanged, and an earlier version of this page listed the stale key as not covered). The shadow
now owns `.env` as a `DotEnv` merge that removes those four names and keeps every other line.
Read in the checkout `7dab93b` of `NousResearch/hermes-agent` (newer than the smoked
`3569fba`): the only step after the load that deletes variables is
`_clear_known_keys_missing_from_dotenv`, limited to Copilot's ACP variables, so a key the
file no longer sets stays as kenari passed it; `.op.env` loads without override, and the
repository's own `.env` is a development fallback.

**This was not run against the real binary.** The session that wrote it was refused permission
to install Hermes (a `git clone` and an editable `pip` install into a throwaway prefix, as the
install section above), so the stale-key scenario (`~/.hermes/.env` holding
`KENARI_API_KEY=kn-old`, expecting the gateway to record the current key) is the one thing
the canary or a later smoke must show. The plan-level evidence is the unit tests
`the_shadow_owns_the_dotenv_and_a_stale_key_in_it_no_longer_wins` (a model of the override
load: with the user's file the stale key wins, with the shadow's copy the current one does) and
`the_dotenv_edits_only_remove_the_four_variables_and_never_write_a_key`.
The assembled path (the real `kenari` binary and executor, a stand-in `hermes` that reads `$HERMES_HOME/.env`) is `crates/kenari/tests/direct_harnesses.rs::hermes_finds_a_dotenv_without_the_stale_key_and_selectors_and_the_real_one_is_untouched`.

## Notes

- `small_model` is not an option of Hermes (its auxiliary models are chosen in the app);
  `output` limits have no Hermes key (it sends the server default).
- `kenari run hermes` needs `--model` (or `[harness.hermes] model`, or `[defaults] model`).

## Run R64: a stale `~/.hermes/.env` (2026-10-07, branch `m3/fix-merged`)

Hermes 2026.9.24 (commit `865ba906`), editable install as above. The real `.env` held
`WORK_KEY=work-secret`, `KENARI_API_KEY=oldkey-not-kenari` (not `kn-` shaped, so the fake
gateway would answer 401 if it were used), `HERMES_INFERENCE_PROVIDER=custom`,
`HERMES_INFERENCE_MODEL=llama3`, `HERMES_MODEL=llama3` and a comment.

```sh
$K run hermes --model agnes-2-0-flash:free -- -z "say hi"
```

```text
pong
POST /v1/chat/completions status 200 {'authorization': 'kn-****', 'x-kenari-client': 'kenari/0.1.0 hermes/2026.9.24'} {'model': 'agnes-2-0-flash:free', ...}
POST /v1/chat/completions status 200 {'authorization': 'kn-****'} {'model': 'agnes-2-0-flash:free', ... 'session_title' ...}
real .env unchanged (diff empty); 0 responses with status 401; run dir removed
```

The stale key, provider and model lines no longer win, and the write-back left the user's
own `.env` byte for byte as it was.

## Run R78: the `.env` is read as python-dotenv reads it and edited line by line (2026-10-07, branch `m3/fix2-plat`)

The Hermes install of the earlier runs (`/tmp/m3s/hermes`, python-dotenv 1.2.2 in its venv). A wrapper named `hermes` (`spy/hermes-dotenv`) prints what that venv's `dotenv_values` reads from the `.env` kenari put in the session's home, plays Hermes saving a variable of its own into it, and exits; the real `.env` is then compared with what it was. The user's `.env`:

```text
WORK_KEY="ab\qcd"
KENARI_API_KEY=oldkey-not-kenari
HERMES_INFERENCE_PROVIDER=custom
```

```text
base a4722fb:  shadow .env as python-dotenv reads it:  'WORK_KEY' = 'abqcd'          (the backslash is gone)
               real .env afterwards: WORK_KEY=abqcd / KENARI_API_KEY=... / HERMES_INFERENCE_PROVIDER=custom / SESSION_ADDED=ok
               the user's WORK_KEY was rewritten for good
this branch:   shadow .env as python-dotenv reads it:  'WORK_KEY' = 'ab\\qcd'         (as the user wrote it)
               every original byte of the real .env kept; the appended line is the session's
```

A file python-dotenv reads but the old parser refused or rewrote (`OTHER='it\'s'`, `FOO:BAR=7`) now launches. A lived-in file (CRLF endings, `  export  WORK_KEY = "ab\qcd"   # keep`, a line python-dotenv cannot read, a quoted key `'Q K'=5`, a value that runs over two lines, no final newline) on this branch: the shadow's copy lacks only `KENARI_API_KEY` and `HERMES_INFERENCE_PROVIDER`, python-dotenv reads `WORK_KEY`, `Q K`, `MULTI` and `TAIL` correctly from it, and after the session every original byte of the real file is still there (the base refuses that file: `line 5: expected KEY=value`). The unreadable line is skipped by python-dotenv with a warning, and kept by kenari.

This exercised python-dotenv from the Hermes install, not Hermes' own `.env` loader (`hermes_cli/env_loader.py`, which calls the same `DotEnv(...).parse()` and expands `${VAR}` the same way).

## Run R74 and R80: a `.env` line that expands a name the plan removes or sets; a level Hermes ignores (2026-10-07, branch `m3/fix2-vh`)

The Hermes install of the earlier runs (`/tmp/m3s/hermes`), `kenari` of this branch against the base `385fe54`, `kenari-fakegw` copied to a unique name. A wrapper named `hermes` (`spy/hermes-r74`) runs the install's own `hermes_cli.env_loader.load_hermes_dotenv` (python-dotenv 1.2.2 inside, `override=True`) on the shadow home with the environment kenari prepared, and prints, per variable, whether it ended up holding the injected key (names and yes/no only). `~/.hermes/config.yaml` is `display: {skin: dark}`; `~/.hermes/.env` per case:

```text
case                                                                    base 385fe54                                       this branch
A  KENARI_API_KEY=old / OPENAI_API_KEY="${KENARI_API_KEY}" / OTHER=kept  OPENAI_API_KEY holds the injected key: True        error: <home>/.hermes/.env has a line that would take a different value in this session
                                                                        OTHER holds it: False                              (line 2: OPENAI_API_KEY refers to ${KENARI_API_KEY}). ... kenari does not modify it
B  same with OPENAI_API_KEY='${KENARI_API_KEY}' (single quotes)          True                                               the same error (python-dotenv expands single quotes too)
C  OPENAI_API_KEY=$KENARI_API_KEY (a bare $NAME)                         False                                              False, launches (python-dotenv does not expand it)
D  KENARI_API_KEY=old / OTHER=kept (no reference)                        OTHER: False                                       launches, OTHER: False
```

The real `.env` is byte-identical afterwards in each run. Before the removal, the same loader on the unfiltered file gives `OPENAI_API_KEY` the file's old value (the assignment before it wins); the copy without that assignment is what hands it the process's key.

**R80, `--effort turbo`** (not a level Hermes reads): Hermes's `parse_reasoning_effort('turbo')` is `None` (it runs at its own level without a word), while `'high'`, `'ultra'`, `'none'`, `'minimal'`, `'Max'` parse. Base: writes `agent.reasoning_effort: turbo`, no notice. This branch: `error: Hermes Agent cannot express --effort turbo: Hermes reads only minimal, low, medium, high, xhigh, max, ultra, none as reasoning_effort and ignores anything else. Choose one of those, or leave --effort off`; `--effort high` launches as before.

## R82 and R84 smoke: the bytes Hermes parses, `.op.env`, unread files, and the `.env` lock, 2026-10-08

The real `kenari` binary and real files (a stub `hermes` printing `Hermes Agent v2026.9.24`; `--dry-run`). Script: [`r82-dotenv.sh`](r82-dotenv.sh). Hermes removes every NUL from `.env` before python-dotenv sees it (`_sanitize_env_file_if_needed`, `hermes_cli/env_loader.py`, 2026.9.24), and loads `<home>/.op.env` after `.env` with `override=False` unless `OP_SERVICE_ACCOUNT_TOKEN` is set.

```text
### Hermes, a NUL inside the reference        (.env: CARRIER_KEY=${KENARI_API_<NUL>KEY})
error: <home>/.hermes/.env has a line that would take a different value in this session (line 1: CARRIER_KEY refers to ${KENARI_API_KEY}). ...
exit=1
### Hermes, a reference in .op.env            (.op.env: CARRIER_KEY=${KENARI_API_KEY})
error: <home>/.hermes/.op.env has a line that would take a different value in this session (line 1: CARRIER_KEY refers to ${KENARI_API_KEY}). ...
exit=1
### Hermes, nothing to find
exit=0
```

The plan declares `LockConvention::SiblingFlock { wait_ms: 15000 }` on the shadow's `.env` (R84), the lock `hermes_cli/config.py::_env_write_lock` takes around every `save_env_value`; the platform smoke (`platform.md`) ran kenari holding that lock against the real `save_env_value`. Not covered, because kenari cannot see them: the installation's own `.env` (`PROJECT_ROOT / ".env"`) and the administrator-managed `.env`, both loaded by Hermes.
