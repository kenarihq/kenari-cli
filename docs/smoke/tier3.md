# Tier 3 and `kenari trace` smoke (M5 D1 and D2, branch `m5/tier3`)

Date: 2026-10-10. Build: `m5/tier3` at the commit that adds this page. Everything below ran against
a uniquely named copy of `kenari-fakegw` (`kenari-fakegw-m5t3`, in a scratch directory on disk, killed
afterwards) and a scratch HOME; no request went to kenari.id or any production endpoint. The pages
fetched are the vendors' public documentation.

## What the steps rest on

The documents were read on 2026-10-10 (the module docs cite them and say what each one does and does not
say):

| Tool | Source | Version or date of the page |
|---|---|---|
| Cursor | cursor.com/docs/settings/api-keys; forum thread 169438 (staff on the override and the toggle), 147497, 160070 | page undated; thread of 2026-08-25, Cursor 3.17.19 |
| JetBrains AI Assistant | jetbrains.com/help/ai-assistant/bring-your-own-key-byok.html and settings-reference-providers-and-api-keys.html | AI Assistant 2026.2; 4 August and 15 July 2026 |
| Warp | docs.warp.dev/agents/inference/custom-inference-endpoint/ , terminal/settings/file-locations/ | last updated 9 Oct 2026 |
| Amp | ampcode.com/docs/customize/model-routing; `@ampcode/cli` 0.0.1791633643-g895a91 | lastModified 2026-10-02; CLI released 2026-10-10 |

Findings that changed the plan from the research notes:

- **Cursor**: the official page on API keys no longer says anything about a base URL override, a custom
  model or the OpenAI toggle. The steps come from the app's settings as Cursor staff describe them on the
  forum, and the plan says so in a notice. The CLI binary is `agent` (and `cursor-agent`), and its
  authentication page lists only a browser login and a Cursor dashboard key.
- **Warp**: a `custom_endpoints` object in `settings.toml` holds the non-secret half, and the reference
  says to edit it through the UI. kenari does not write it. The key is in the system keychain.
- **Amp**: the CLI has `amp config model-providers add-router custom-url ... --api-key-file <path|->`
  (the research could not name the subcommand). It reads the key from stdin or a file, never an argument,
  so the guide offers it as the second way. Not run past `--help`: it needs an Amp account.
- **JetBrains**: the help page applies only when no authentication method is configured; the first step of
  the guide says to clear JetBrains AI sign-in or another provider first.

## Through the binary

```
$ kenari harnesses | grep unsupported      # six rows; then one line each, for example
gemini: Gemini CLI cannot be used with kenari: it speaks only Google's Gemini API, and Kenari serves the OpenAI and Anthropic formats. Use OpenCode, Pi or Kilo (`kenari opencode`; `kenari harnesses` lists the rest) instead.
$ kenari gemini                            # exit 1, the same line; setup, shim, configure, env and trace say the same
$ kenari cursor                            # exit 1
error: Cursor is not a program kenari can start with the Kenari settings, so there is nothing to run through kenari. `kenari setup cursor` shows how to point it at Kenari
$ kenari setup cursor --plan               # against the local fake gateway
error: Cursor sends every request from its own servers, and cannot reach http://127.0.0.1:46665: it is not https. It works with a public https gateway only
```

A plain `kenari setup --yes` with Cursor and a JetBrains IDE present prints both under "needs a manual
step" with their steps and "run on a terminal: kenari setup cursor", makes no key, exits 0.

`kenari setup jetbrains-ai` on a pseudo-terminal (JetBrains calls the gateway from the machine, so the local
fake gateway is a valid one): the plan with its steps and "kenari will show a new Kenari key ... once", the
`Apply this?` answer, `made a key for JetBrains AI Assistant: kn-5412… (kenari-cli · jetbrains-ai · <host>)`,
the key once, `kenari doctor` with `target:jetbrains-ai`, `key:jetbrains-ai` (active on the server) and
`manual:jetbrains-ai ... kenari cannot see inside it`, then `kenari remove jetbrains-ai` and the gateway's
`DELETE /v1/account/keys/key_00000001 200`. The gateway saw `POST /v1/account/keys 201` and nothing else
of the tool's. No file under HOME other than kenari's own 0600 credential file holds a `kn-` key.

`kenari trace pi` with a shell program standing in for Pi, which finds the router and the stand-in and
makes two requests with `curl`, the second with the stand-in in the path, the query and the model name:

```
HARNESS-DONE
note: trace of this session (redacted, private): .../state/traces/2026-10-10T16-24-40Z-pi.jsonl
-rw------- 304 2026-10-10T16-24-40Z-pi.jsonl
{"ts":...,"route":"kenari","method":"POST","path":"/v1/chat/completions","model":"glm-5-2","status":200,"ms":2,"req_bytes":63}
{"ts":...,"route":"kenari","method":"POST","path":"/v1/chat/completions/kenari-router-****","model":"kenari-router-****","status":404,...}
$ kenari trace --bundle run1-support.tar.gz
-rw------- 0/0  304  kenari-support/trace-2026-10-10T16-24-40Z-pi.jsonl
-rw------- 0/0 2255  kenari-support/doctor.json
-rw------- 0/0 20007  kenari-support/harnesses.json
-rw------- 0/0   95  kenari-support/about.txt        (tar -tzvf of the system tar)
```

Before the fix the second trace line kept the whole stand-in (the key-shaped redaction does not know it);
`kenari_core::redact::redact_secrets` now masks it in the trace and again in the bundle. The grep of the
unpacked bundle for `kn-` runs and `kenari-router-` runs finds nothing.

## Not checked

- No tier-3 tool was run: Cursor, Warp and the JetBrains IDEs need a display and an account, and Amp needs
  an account that would store a key. What is checked is that the steps match the vendors' own pages of the
  date above and that kenari's side (the key, the record, the revoke) behaves.
- The `agent` binary name of Cursor CLI is not detected on purpose: Grok's installer also writes an
  `agent`.
