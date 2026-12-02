# Real-binary smokes

Manual evidence that a harness module produces a launch the real program accepts, taken on
2026-10-07 against the release named in each page. They are **not** part of `cargo test`
(they install software from the network); they stand in for the nightly canary
(DESIGN.md §10) until it exists, and the canary replaces them.

Each page records the install into a throwaway prefix, the exact commands, and what the fake
gateway (`kenari-fakegw`) recorded: path, model id, auth header, `X-Kenari-Client`, and the
request fields the module claims to set. The fake gateway masks credentials in its record
(`kn-****` means "a `kn-` key was presented and accepted"; the status column says whether
the gateway accepted it).

| Harness | Page | Release smoked |
|---|---|---|
| Aider | [aider.md](aider.md) | `aider-chat` 0.86.2 |
| Hermes Agent | [hermes.md](hermes.md) | 2026.9.24 (`3569fba6`) |
| Cline CLI | [cline.md](cline.md) | npm `cline` 3.0.69 |
| Pi | [pi.md](pi.md) | npm `@earendil-works/pi-coding-agent` 1.0.4 |
| Kimi Code | [kimi.md](kimi.md) | npm `@moonshot-ai/kimi-code` 2.1.1 |
| Mistral Vibe | [vibe.md](vibe.md) | PyPI `mistral-vibe` 2.26.0 |
| Qwen Code | [qwen.md](qwen.md) | npm `@qwen-code/qwen-code` 0.25.0 |
| OpenCode | [opencode.md](opencode.md) | npm `opencode-ai` 1.18.35 |
| Kilo CLI | [kilo.md](kilo.md) | npm `@kilocode/cli` 7.8.3 |
| GitHub Copilot CLI | [copilot-cli.md](copilot-cli.md) | npm `@github/copilot` 1.0.119 |
| DeepSeek Harness | [dsh.md](dsh.md) | npm `@deepseek-ai/dsh` 0.2.2-rc.5 |
| oh-my-pi | [omp.md](omp.md) | GitHub release `can1357/oh-my-pi` `v19.4.1` (`omp/19.4.1`) |
| ZCode | [zcode.md](zcode.md) | source `zai-org/ZCode` `v4.0.0` (not run; CLI edition not officially distributed yet) |

## R90: the harness holds a stand-in, never the key (2026-10-08, branch `r90/smoke-b`)

Each page below ends with an "R90" section: the real binary run through `kenari run` against the fake gateway, with the child's `/proc/<pid>/environ` read while it runs, a host-wide search of every process's environment and command line for the key, and a search of the run dir, shadow, fake home and launch dir. Driver and helpers: [`r90-smoke-b.sh`](r90-smoke-b.sh), [`spy/r90-wrap`](spy/r90-wrap), [`r90-environ.py`](r90-environ.py), [`r90-record.py`](r90-record.py). Releases: Aider 0.86.2, Hermes 2026.9.24 (`517b5e10`), Goose 1.53.0, Droid 0.236.0 (outside kenari's tested range, warned), Qwen Code 0.25.0, Cline 3.0.70. The Aider page also holds the `.env` attack reproduction with its control run without kenari. The installs went under a prefix on disk (not `/tmp`) and were deleted afterwards.

## Scripts of the second verification round (R81, R82)

| Script | What it shows |
|---|---|
| [`r81-opencode.sh`](r81-opencode.sh) | a project `opencode.json` with a second provider on `{env:KENARI_API_KEY}` and `agent.title.model` selecting it gets no key (control: the old name does) |
| [`r81-qwen.sh`](r81-qwen.sh), [`r81-qwen-acp.py`](r81-qwen-acp.py) | a provider named `${KENARI_API_KEY}` is a literal label in Qwen's model list, never the key (control: the old name shows the key) |
| [`r82-dotenv.sh`](r82-dotenv.sh) | an oversized, non-regular, NUL-split or `.op.env` dotenv refuses a Vibe or Hermes launch |

They need the harness installed with `npm install --prefix $P/...` and a `kenari-fakegw` copied to a unique name (`FAKEGW`), and clean up the gateways they start.

## R90: the harness never holds the Kenari key (2026-10-08)

| Script | What it shows |
|---|---|
| [`r90-smoke-a.sh`](r90-smoke-a.sh) `<harness> [model]` | one real harness through `kenari run` against `kenari-fakegw`: the gateway's record (masked real key, one attribution header), and, read from `/proc` while the harness runs ([`spy/r90-watch.py`](spy/r90-watch.py)), that no process of its tree holds the key in its environment or argv and no run-directory file contains it; a grep of the whole scratch world for the key. `AMBIENT=1` also exports `KENARI_API_KEY` in kenari's shell |
| [`r90-opencode-attack.sh`](r90-opencode-attack.sh) | a project `opencode.json` whose title agent has `prompt: "{file:/proc/self/environ}"` on a second gateway: through kenari the body holds the stand-in only, the control (no kenari) holds the key |

Results: the `R90` section at the end of [opencode.md](opencode.md), [kilo.md](kilo.md), [crush.md](crush.md), [pi.md](pi.md), [kimi.md](kimi.md), [vibe.md](vibe.md). Both scripts need `P`, `REPO` and `FAKEGW` (and `FAKEGW2` for the attack) as described in their headers.

## R93 and R94 on the harness side (2026-10-08, branch `r90/fix-harn`)

| Page | What it shows |
|---|---|
| [r93-codex-grok.md](r93-codex-grok.md) | real Codex 0.144.1 and Grok Build 1.0.50 through kenari: how each sends the router an authenticator without argv (`env_http_headers`; the `GROK_CONFIG` overlay), the 403/401 a local program without it gets, and the finding that an all-Kenari Grok did not start (its `/v1/api-key` probe) and the router change that fixes it, run end to end |
| [r94-proxy-harnesses.md](r94-proxy-harnesses.md) | real Aider 0.86.2 and OpenCode 1.18.35 with `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` set: the harness reaches the router directly, the router reaches the gateway through a CONNECT proxy; controls without kenari are captured by the proxy |

Scripts: [`r90fh-codex-grok-smoke.sh`](r90fh-codex-grok-smoke.sh), [`r94-proxy-harness-smoke.sh`](r94-proxy-harness-smoke.sh), [`spy/r90fh-capture.py`](spy/r90fh-capture.py), [`spy/r90f-connect-proxy.py`](spy/r90f-connect-proxy.py).

## Rules the installs follow

Nothing is installed globally and nothing is written outside a prefix. `P` is that prefix
below (`/tmp/m3d` when these were taken). Every build, install and run is under
`nice -n 19 ionice -c3` (the host is production), cargo with `-j 4`.

```sh
P=/tmp/m3d                      # the throwaway prefix
REPO=$WT/m3d               # this branch, built with: cargo build -p kenari -p kenari-fakegw
# uv, from its release tarball (the host has no uv and Python 3.13 only)
curl -sSL -o $P/uv.tgz https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-unknown-linux-gnu.tar.gz
tar xzf $P/uv.tgz -C $P/uv      # uv 0.12.23
export UV=$P/uv/uv-x86_64-unknown-linux-gnu/uv UV_PYTHON_INSTALL_DIR=$P/pyinst UV_CACHE_DIR=$P/uvcache \
       UV_NO_MODIFY_PATH=1 UV_PYTHON_PREFERENCE=only-managed
```

## The common preamble

Every run below starts with this (`env.sh` in this directory; `source` it with `P` set). A fresh `HOME` and `KENARI_HOME`, a fake key, the
fake gateway on a random port serving the live catalog fixture, and kenari logged in with
the file credential store so no keychain is involved.

```sh
REPO=$WT/m3d
T=$(mktemp -d $P/smoke/run.XXXXXX); mkdir -p $T/home $T/kenari $T/work
KEY=kn-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')          # a fake key, 48 hex chars
setsid $REPO/target/debug/kenari-fakegw \
  --fixture ${FIXTURE:-$REPO/crates/kenari-core/fixtures/catalog/live-2026-10-07.json} \
  --port 0 --record $T/rec.jsonl --script text:pong > $T/gw.out 2>&1 &
until grep -q listening $T/gw.out; do sleep 0.1; done
PORT=$(sed -n 's/.*127.0.0.1:\([0-9]*\).*/\1/p' $T/gw.out)
export HOME=$T/home KENARI_HOME=$T/kenari KENARI_BASE_URL=http://127.0.0.1:$PORT \
  KENARI_ALLOW_HTTP=1 KENARI_CREDENTIAL_STORE=file
unset KENARI_API_KEY OPENAI_API_KEY OPENAI_API_BASE
K=$REPO/target/debug/kenari
printf '%s\n' "$KEY" | $K login --api-key
```

`showbody.py` (this directory) prints the POSTs of `rec.jsonl`: the path, the status, the auth and
`x-kenari-client` headers, and the body without `messages`, `tools` and `stream`.

## The "spy" wrappers

The pages put a small shell script named like the harness first on `PATH`
(`spy/<harness>` in this directory, copied to `$P/smoke/spy/`). It prints what kenari prepared for the session, with any key
masked (`kn-****`), then `exec`s the real program. kenari resolves the program on `PATH`, so
the spy sees exactly the arguments, environment and temp files the real one would; its lines
are prefixed `-- spy:` in the output. They are test aids only.

## R80 on the real `kenari` binary, harnesses that were stubbed (2026-10-07, branch `m3/fix2-vh`)

`--effort turbo` (a level none of them has) with `--model claude-opus-5`, each harness a stub program printing `STUB <name> STARTED` and a version in its tested range, so only the plan and the refusal are exercised. Base `385fe54` warned, started the program and exited 0 for all six; this branch refuses before the program starts, exit status 1:

```text
pi     error: Pi cannot express --effort turbo: Pi has no such thinking level (it knows off, minimal, low, medium, high, xhigh, max). Choose one of those, or leave --effort off
kimi   error: Kimi Code cannot express --effort turbo: Kimi Code takes low, medium, high, xhigh, max for the thinking effort. Choose one of those (or none to turn thinking off), or leave --effort off
cline  error: Cline CLI cannot express --effort turbo: Cline CLI accepts none, low, medium, high, xhigh (minimal is sent as low, max as xhigh). Choose one of those, or leave --effort off
droid  error: droid cannot express --effort turbo: droid accepts none, dynamic, off, minimal, low, medium, high, xhigh, max. Choose one of those, or leave --effort off
goose  error: goose cannot express --effort turbo: goose accepts off, low, medium, high, max. Choose one of those, or leave --effort off
qwen   error: qwen cannot express --effort turbo: qwen accepts low, medium, high, xhigh, max. Choose one of those, or leave --effort off
```

The same level saved with `kenari configure droid --model claude-opus-5 --effort turbo` and a plain `kenari run droid`: `warning: ignoring effort "turbo": droid accepts ...` and the program starts. (Mistral Vibe and Hermes Agent were run against the real programs: [vibe.md](vibe.md) section 8, [hermes.md](hermes.md).)

## M4 targets A (2026-10-10, branch `m4/targets-a`)

Persistent setups against the real programs, `setup` through `remove`, the fake gateway recording the child key's id on a plain invocation.

| Target | Page | Driver | Release |
|---|---|---|---|
| Kilo (CLI and extensions) | [kilo-persistent.md](kilo-persistent.md) | [`m4a-kilo.sh`](m4a-kilo.sh), [`m4a-kilo-paste.py`](m4a-kilo-paste.py) | npm `@kilocode/cli` 7.8.8 |
| Cline (VS Code) | [cline-vscode.md](cline-vscode.md) | [`m4a-cline.sh`](m4a-cline.sh) | npm `cline` 3.0.70 (the extension shares its settings code) |
| Zoo Code | [zoo-code.md](zoo-code.md) | [`m4a-zoo.sh`](m4a-zoo.sh), [`spy/zoo-import-check.cjs`](spy/zoo-import-check.cjs) | source 3.88.0, the import file run through its own schemas (the extension cannot run here) |
| Continue | [continue.md](continue.md) | [`m4a-continue.sh`](m4a-continue.sh), [`spy/continue-block-check.cjs`](spy/continue-block-check.cjs) | extension 2.0.0 via its `config-yaml`; CLI `cn` 1.5.47 |
| Claude Code Router | [claude-code-router.md](claude-code-router.md) | [`m4a-ccr.sh`](m4a-ccr.sh), [`spy/ccr-check.cjs`](spy/ccr-check.cjs) | source 3.1.3: the app's own deep-link parser and manifest fetcher |

## Key searches cover the apps' own files (M4-23, `m4/fix-targ`)

Every "no other file holds the key" check in the persistent-target drivers (`m4a-*.sh`, `m4b-*.sh`) is `grep -rla` over HOME: binary files (databases) included, and nothing excluded but kenari's own credential store. They used `grep -rIl` or skipped `.local`, `logs`, `sessions`, `agents` and `state`, which are exactly where the apps write. Searching them found one thing the claims had missed: Kilo's own database `~/.local/share/kilo/kilo.db` keeps the key in its `credential` table once Kilo has used it (`m4a-kilo.sh`; the Kilo plan now says so). Goose (1.54.0), Junie (26.10.5), OpenClaw (2026.9.9), Cline (3.0.70) and Kilo (7.8.8) were rerun with the real programs; Zed, Copilot in VS Code, Continue, Zoo Code and Claude Code Router are GUI applications that were not run, so their pages claim only the files kenari touched and the home directory it built.
