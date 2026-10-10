# Goose desktop provider smoke

Evidence for the persistent half of `crates/kenari-harnesses/src/goose.rs`, 2026-10-10. Goose **1.54.0** (Linux x86_64, the musl release tarball), kenari built from branch `m4/targets-b`. Strategy: OwnedFile `custom_providers/kenari*.json` in the real Goose config directory. The launch half (ShadowHome + router) was run again on 1.54.0 with `docs/smoke/r91-goose-smoke.sh` (the request reached the gateway through the router with the `X-Kenari-Client` header once, `pong` came back), which is why the tested range is now `>=1.53.0, <1.55.0`.

The desktop app is a GUI and was not run. It reads the same `custom_providers/*.json` and the same secret store as the CLI (`crates/goose`, `config/declarative_providers.rs` and `config/base.rs`, v1.54.0), so the file-level canary plus the CLI reading the files is the evidence; the clicks in "Paste" below are from Goose's own documentation, not run.

## Install (throwaway prefix, no root)

```sh
SMOKE=/root/wt/m4-tb-smoke; mkdir -p $SMOKE/goose-install
curl -sSL https://github.com/aaif-goose/goose/releases/download/v1.54.0/goose-x86_64-unknown-linux-musl.tar.gz | tar -xz -C $SMOKE/goose-install
$SMOKE/goose-install/goose --version      # 1.54.0
```

## What was verified against the real program

Everything with the CLI against `kenari-fakegw` on `127.0.0.1`, `GOOSE_PROVIDER=<provider> GOOSE_MODEL=<model> goose run -t "say hi" --no-session --no-profile`, `HOME` a throwaway directory (Goose follows `$HOME` and `XDG_*`).

| Question | Result |
|---|---|
| Where is the key held? | `api_key_env` names a *secret*. Goose resolves it from the process environment under that name first, then the system keyring, then (keyring disabled or unavailable) `~/.config/goose/secrets.yaml`. With nothing set: `If your system is unable to use the keyring, please try setting secret key(s) via environment variables.` |
| `api_key_env` as `KENARI_GOOSE_KEY`, exported | works (request reaches the gateway); kenari has no `Env` placement for Goose (see below), the variable is what stands in for the keyring in the smoke |
| the same name in `secrets.yaml` (no keyring on this host) | works |
| Can kenari write the secret store? | No: the keyring is the OS's. So the desktop route for a key that is not in the file is a paste. Goose's docs: "if you want to store the API key in the goose keychain, update the provider in goose Desktop and enter the key"; the provider settings screen is Settings > Models > Configure providers. |
| Literal key in the provider file: `requires_auth: false` and `headers: {"Authorization": "Bearer <key>"}` | works on all three wires: `/v1/chat/completions` (engine `openai`, `base_path` `v1/chat/completions?`), `/v1/responses` (`base_path` `v1/responses`), `/v1/messages` (engine `anthropic`). The gateway sees one `Authorization` header (Goose adds none of its own when `requires_auth` is false). |
| Is the key logged by Goose? | No: after the run the key is in the provider file only (`grep -r` over HOME). |
| Does entering a key in the app rewrite the provider file? | Yes: `update_custom_provider` serializes the whole config again (source), so kenari sees the file as edited and `sync`/`remove` stop until `--force`. With `Paste` that is harmless: the secret is stored by name (`KENARI_GOOSE_KEY`), not in the file. |
| Does the process environment beat the keyring? | Yes, so the name is `KENARI_GOOSE_KEY` and not `KENARI_API_KEY`: a shell that exports the login key for kenari must not hand it to Goose. |

## The run through kenari

`docs/smoke/m4b-goose.sh` (needs `SMOKE`, `KBIN`, `GWBIN`, `FIXTURE`, `GOOSE`; see `docs/smoke/m4b-lib.sh`). HOME starts as the `goose/existing` canary: the user's own provider `custom_ollama`, `config.yaml` with comments and `secrets.yaml` with keys of theirs. The pasted output (long path lists cut):

```
## before
644 e3c7001943b802b0 ./.config/goose/config.yaml
644 d60d846318760d03 ./.config/goose/custom_providers/custom_ollama.json
644 57a5dc0a0b0dee55 ./.config/goose/secrets.yaml
stored in $SMOKE/h-goose/.kenari-home/config/credentials (mode 0600)
## harnesses
ID              NAME                       TIER  LIFECYCLE    STATUS
goose           Goose                      1     active       installed 1.54.0
## setup --persist goose --yes
will be configured in place: Goose 1.54.0
  Goose 1.54.0

Goose
choose Kenari in Goose under Settings > Models > Configure providers, or start a session with: GOOSE_PROVIDER=kenari GOOSE_MODEL=<id> goose
ok: made a key for Goose: kn-70c0… (kenari-cli · goose · smokehost)
the key is stored in plain text at $SMOKE/h-goose/.config/goose/custom_providers/kenari.json, $SMOKE/h-goose/.config/goose/custom_providers/ke
ok: setup finished
total 20
-rw-r--r-- 1 root root  358 Oct 10 12:40 custom_ollama.json
-rw------- 1 root root 1177 Oct 10 13:06 kenari-messages.json
-rw------- 1 root root 1357 Oct 10 13:06 kenari-responses.json
-rw------- 1 root root 5746 Oct 10 13:06 kenari.json
## the CLI reads the same files: one run per wire
hello from fakegw
POST /v1/chat/completions 200 key_id=key_00000001 ['kn-****'] glm-5-2
hello from fakegw
POST /v1/responses 200 key_id=key_00000001 ['kn-****'] gpt-5-4-mini
hello from fakegw
POST /v1/messages 200 key_id=key_00000001 ['kn-****'] claude-sonnet-5
## the server's view of the child
key_00000001 kenari-cli · goose · smokehost active
## doctor goose
ok    login           logged in with kn-1091…0911 ($SMOKE/h-goose/.kenari-home/config/credentials (mode 0600)), and the gateway accepts it
ok    keychain        not used: KENARI_CREDENTIAL_STORE=file keeps keys in $SMOKE/h-goose/.kenari-home/config/credentials
ok    target:goose    unchanged since kenari wrote it
ok    key:goose       its key kn-70c0… (kenari-cli · goose · smokehost) is active on the server (last used 2026-10-10)
ok    version:goose   Goose 1.54.0 is inside the tested range (>=1.53.0, <1.55.0)
10 ok, 0 to look at, 0 failed
## the user's own secrets and provider were not touched
SAME
## sync after the catalog shrinks to the rich fixture
Goose (goose): synced
  edited $SMOKE/h-goose/.config/goose/custom_providers/kenari-messages.json
  removed $SMOKE/h-goose/.config/goose/custom_providers/kenari-responses.json
  removed $SMOKE/h-goose/.config/goose/custom_providers/kenari.json
choose Kenari in Goose under Settings > Models > Configure providers, or start a session with: GOOSE_PROVIDER=kenari GOOSE_MODEL=<id> goose
custom_ollama.json
kenari-messages.json
## remove goose
  removed $SMOKE/h-goose/.config/goose/custom_providers/kenari-messages.json
ok: revoked the key of goose: kn-70c0… (kenari-cli · goose · smokehost)
ok: removed Goose
## after: byte for byte
IDENTICAL
## any kn- key left in HOME outside kenari's own directory
(end of list)

## the paste placement: decline the plain-text copy on a terminal; the key is shown once
       - Paste the Kenari key into: Goose > Settings > Models > Configure providers > Kenari > API key (the "Kenari (Responses)" and "Kenari (Messages)" providers name the same secret, KENARI_GOOSE_KEY, so once is enough)
    kenari will show a new Kenari key for Goose once on this terminal, for you to paste into: Goose > Settings > Models > Configure providers > Kenari > API key. It writes no key into any file of Goose.
  do this yourself: Paste the Kenari key into: Goose > Settings > Models > Configure providers > Kenari > API key (the "Kenari (Responses)" and "Kenari (Messages)" providers name the same secret, KENARI_GOOSE_KEY, so once is enoug
Paste this key for Goose into: Goose > Settings > Models > Configure providers > Kenari > API key
ok: setup finished
(no file holds a key)
{'api_key_env': 'KENARI_GOOSE_KEY', 'requires_auth': True} False
## the secret the person pastes into the desktop app is, for the CLI, the variable (or the keyring); a run with it set
hello from fakegw
POST /v1/messages 200 key_id=key_00000002 ['kn-****'] claude-fable-5
## the same run with no secret set: Goose asks for the keyring
If your system is unable to use the keyring, please try setting secret key(s) via environment variables.
For more info, see: https://goose-docs.ai/docs/troubleshooting/#keychainkeyring-errors
## remove
ok: revoked the key of goose: kn-6b93… (kenari-cli · goose · smokehost)
ok: removed Goose
IDENTICAL
```

Read: the first half is the plain-text copy: one child key (`kenari-cli · goose · smokehost`), three provider files mode 0600 next to the user's own; a plain `goose` selecting each provider reaches the gateway with `key_id=key_00000001`, the child, on Chat, Responses and Messages; the user's `config.yaml`, `secrets.yaml` and provider are byte for byte what they were while kenari was set up; `doctor` is 10 ok; after the catalog shrank, `sync` rewrote or removed the provider files; `remove` took the files away, revoked the child, and HOME is `IDENTICAL` with no `kn-` key left outside kenari's own directory. The second half declines the copy on a terminal, which falls to the paste: no file holds a key, the provider files name the secret `KENARI_GOOSE_KEY` (`requires_auth: true`, no `headers`), and the key that was shown once reaches the gateway as `key_00000002` when Goose finds the secret by that name (the environment stands in for the keyring, which is the desktop app's store and cannot be run here); with no secret set Goose asks for the keyring. The catalog is changed by restarting the fake gateway with the `rich` fixture; its child list restarts too, so a dummy child is minted first to stand in for the one kenari recorded.

## Findings that are not in the module

- Goose desktop-only machines have no `goose` on PATH; detection treats a `config.yaml` in the config directory (or `/Applications/Goose.app` on macOS) as an install with no binary and no version. `kenari goose` cannot start such an install (the launcher says the program is missing); `setup --persist goose` can configure it.
- Goose offers `Literal` and `Paste` and no `Env`: the placements are walked in order and a paste is taken before a variable would be reached, and the desktop app does not see a shell's exports anyway. A CLI session can still export `KENARI_GOOSE_KEY` by hand when the files were written for the paste.
- The consent sentence lists three paths, as many as there are wires in use.
