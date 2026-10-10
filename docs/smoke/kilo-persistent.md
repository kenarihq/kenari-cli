# Kilo persistent setup smoke (M4, branch `m4/targets-a`)

> M4-5 (`m4/integrate`): the persistent file no longer carries an `X-Kenari-Client` header, so the `x-kenari-client=` fields in the gateway transcripts below, recorded before that change, would now be empty for these requests; the child key's label (`kenari-cli · <tool> · <host>`) is what names the tool.

Evidence for `crates/kenari-harnesses/src/kilo/persist.rs`: after `kenari setup --persist kilo`, a **plain** `kilo`
(no kenari process, no kenari variable in its environment) reaches the gateway with the child key.

- Date: 2026-10-10, Linux x86_64 (Debian 13), Node 22.
- Program: npm `@kilocode/cli@7.8.8` (`latest` that day; source read at `Kilo-Org/kilocode` `fb7e96e`), installed with
  `npm install --prefix /root/wt/m4-ta-smoke/prefix-kilo @kilocode/cli@7.8.8` (disk, `nice -n 19 ionice -c3`), deleted afterwards.
- Gateway: `kenari-fakegw` copied to a unique name (`fakegw-m4a-kilo-<pid>`), `--port 0`, the live-2026-10-07 fixture. The
  production gateway was never called.
- Drivers: [`m4a-kilo.sh`](m4a-kilo.sh) (literal placement, `SCENARIO=existing|fresh`) and
  [`m4a-kilo-paste.py`](m4a-kilo-paste.py) (paste placement, on a pseudo-terminal, helper [`spy/ptyrun.py`](spy/ptyrun.py)).
  Each runs in its own HOME, kills the gateway and deletes its scratch directory.

## What was verified against the release

| Claim in the module | How it was checked |
|---|---|
| Kilo CLI, VS Code and JetBrains read one global config and one credential file | source: the extension starts a bundled `kilo serve`; `config/config.ts` `loadGlobal`, `auth/index.ts`. The extensions themselves could not be run here (no editor, headless host) |
| the file Kilo writes is the first existing of `kilo.jsonc`, `kilo.json`, `opencode.jsonc`, `opencode.json`, `config.json`, else a new `kilo.jsonc` holding `{"$schema": ...}` | source (`globalConfigFile`); a run in an empty HOME created exactly `{\n  "$schema": "https://app.kilo.ai/config.json"\n}` (no trailing newline), which is the `fresh` fixture byte for byte, plus `.gitignore` and `.bash-permission-migrated` |
| `auth.json` is `{"<provider>": {"type": "api", "key": "..."}}`, mode 0600, and its `api` entries become the key of the provider of that id, a provider only the config defines included | `kilo providers login -p kenari` (typed on a pseudo-terminal) wrote `{"kenari": {"type": "api", "key": "kn-e98..."}}` mode 0600; then a plain `kilo run -m kenari/glm-5-2` with only a config-defined `provider.kenari` authenticated with it (below) |
| a config with a 70-model `provider.kenari` block loads | `kilo providers list` shows `Kenari api`; `kilo models kenari` lists the 70 whitelisted ids |
| `kilo providers login` has no `--key` flag and asks interactively | prompt `Enter your API key` (hidden), accepted the key typed after it |

## Which key wins (M4-15, `m4/fix-targ`)

Kilo 7.8.8 against a capture spy standing in for the gateway ([`m4f-kilo-precedence.sh`](m4f-kilo-precedence.sh); no gateway of Kenari was called). One `provider.kenari` block in `kilo.jsonc` (the baseURL pointing at the spy) and, as the case says, an `auth.json` entry (`AUTHKEY`), a `provider.kenari.options.apiKey` (`OPTKEY`) and `KENARI_API_KEY=ENVKEY` in the shell; the table is the `Authorization` the spy received. Source: `provider.ts` `mergeProvider` (`options["apiKey"] === undefined && provider.key`).

| present | sent |
|---|---|
| env only | `Bearer ENVKEY` (the built-in `kenari` provider reads `KENARI_API_KEY`, the variable kenari uses for the login key) |
| auth only | `Bearer AUTHKEY` |
| auth + env | `Bearer AUTHKEY` |
| options.apiKey + env | `Bearer OPTKEY` |
| auth + options.apiKey | `Bearer OPTKEY` |
| auth + options.apiKey + env | `Bearer OPTKEY` |
| auth + options.apiKey = `{env:KENARI_API_KEY}` + env | `Bearer ENVKEY` (the person's reference to the login key beats the child key) |
| env + `env: []` | no credential at all |
| auth + env + `env: []` | `Bearer AUTHKEY` |
| options.apiKey + env + `env: []` | `Bearer OPTKEY` |
| auth + options.apiKey = `""` | the request is not even sent (an empty key is used as it is) |
| auth + options.apiKey = `null` | the request is not sent either |
| auth + options.apiKey = `""` + env | `NONE`: the empty option is the key, no fallthrough |

So `options.apiKey` > `auth.json` > the `env` list, and nothing but removing `options.apiKey` falls through. The plan therefore writes `"env": []` (switches off `KENARI_API_KEY`) and replaces a `provider.kenari.options.apiKey` the person had with the child key. Before the fix, on the same host, `setup --persist kilo` on a config naming `{env:KENARI_API_KEY}` with the login key exported in the shell left Kilo sending the login key: `POST /v1/chat/completions 200 key_id=None auth=kn-****` (`key_id` is set only for a key the gateway minted as a child).

[`m4f-kilo.sh`](m4f-kilo.sh) with the fix (the same config and shell, Literal placement):

```
== plain kilo, same shell (KENARI_API_KEY=login exported)
   gateway: POST /v1/chat/completions 200 key_id=key_00000001 auth=kn-****        <- the child key
== kenari kilo launch with the persistent files in place (router holds the key; Kilo gets a stand-in)
   gateway: POST /v1/chat/completions 200 key_id=None auth=kn-****                <- the login key through the router (R90 holds)
== files that hold the child key: home/.config/kilo/kilo.jsonc                    <- one copy, where the person's key was
== remove: IDENTICAL on what Kilo left (Kilo itself adds permission.bash to kilo.jsonc when it runs)
```

Paste placement ([`m4a-kilo-paste.py`](m4a-kilo-paste.py), now with the login key exported before the paste): `plain kilo before the paste: Unauthorized: missing authorization` (`authorization=None`: the login key is not handed to Kilo), then after `kilo providers login -p kenari` the plain run is `key_id=key_00000001`. With an `options.apiKey` in the config the paste placement is refused in the plan (a pasted key could never beat it; M4-44 approved this as the amendment of M4-15's "both placements").

## Literal placement: `existing` fixture (the user's own providers, comments, `auth.json` with another login)

```
== setup --persist kilo --yes
will be configured in place: Kilo 7.8.8
    1. Edit .../home/.config/kilo/kilo.jsonc
    2. Edit .../home/.local/share/kilo/auth.json
    Your key is stored in plain text at .../auth.json: the Kenari key for Kilo, in auth.json (shared by the Kilo CLI and the VS Code and JetBrains extensions)
ok: made a key for Kilo: kn-5436… (kenari-cli · kilo · smokehost)
-rw------- 1 root root 187 .../home/.local/share/kilo/auth.json
== kilo providers list (plain, no kenari env)
┌  Credentials ~/.local/share/kilo/auth.json
●  OpenRouter api
●  Kenari api
└  2 credentials
== plain kilo run -m kenari/glm-5-2 "say hi"
> code · glm-5-2
pong
== what the gateway recorded
POST /v1/account/keys 201 (mint, with the login key)
POST /v1/chat/completions 200 key_id=key_00000001 model=glm-5-2 auth=kn-**** x-kenari-client=kenari/0.1.0 kilo/7.8.8
== children on the server
key_00000001 kenari-cli · kilo · smokehost True
== remove
ok: revoked the key of kilo: kn-5436… (kenari-cli · kilo · smokehost)
IDENTICAL: sha256 of each of the 3 files that existed before
key-shaped strings left in HOME or kenari's directories (credentials aside): none
```

`key_id=key_00000001` is the child's id: the fake gateway records it only for keys it minted through
`POST /v1/account/keys`, so the request was made with the child key and not the login key.

## `fresh` fixture (Kilo's own seeded config, no `auth.json`)

Same result: `kilo providers list` shows `Kenari api`, the plain `kilo run` is `key_id=key_00000001`. After `remove` the file is not
byte-identical to the seeded one for a reason that is Kilo's, not kenari's: the `kilo run` between them added
`"permission": {"bash": "allow"}` to `kilo.jsonc` itself. A second `setup` then `remove` on what Kilo left was byte-identical
(`IDENTICAL: 7 files`), which is what the script's last step checks; the fixture round trip without a `kilo run` is
`persist_tests::a_fresh_home_with_only_kilos_seeded_config_round_trips`.

## Paste placement (answering "n" to the plain-text copy)

```
Store it there? [y/N]: n
  Kilo 7.8.8 with another way to hold the key:
    1. Create .../home/.config/kilo/kilo.jsonc
    2. Do this yourself:
Paste this key for Kilo into: Kilo > Settings > Providers > Kenari (or run: kilo providers login -p kenari)
    kn-<key shown once>
== files holding the key after setup: ['.../kenari/config/child-keys.json']      (kenari's own store only)
== kilo providers login -p kenari: typed the key at the prompt, exit status 0
   auth.json written by Kilo: {'kenari': {'type': 'api', 'key': 'kn-e98...'}} 0o600
== plain kilo run: ['pong']
   gateway: POST /v1/chat/completions 200 key_id=key_00000001
== remove: 0 ... ok: revoked the key of kilo
   files still holding the (revoked) pasted key: auth.json (Kilo's own), kilo.db (Kilo's own database)
```

The pasted key is in Kilo's `auth.json` and `kilo.db`, which kenari did not write: `remove` revokes it and the plan's notice says to run
`kilo providers logout -p kenari`.

## Not verified

- The VS Code and JetBrains extensions themselves (no editor on the host). They are the same client of the same files in the source;
  VS Code's `extensions.json` layout used for detection (`vscode.rs`) is the editor's documented one, covered by unit tests only.
- `opencode.json`/`opencode.jsonc` (and `config.json`, `kilo.json`) in Kilo's config directory load after or around `kilo.jsonc` and would override a `provider.kenari` of `kilo.jsonc`; only the file Kilo writes is patched. M4-43: a `provider.kenari.options.apiKey` in any of those (a string or an explicit `null`; the precedence table above shows the `null` case sends no request) refuses the setup, naming the file; kenari does not edit a second file of the person's. A project's own `.kilo`/`opencode.json` is the person's repository and out of scope for a persistent target. The file list is the one the module doc and `FLAVOR.config_files` give (`config.json`, `kilo.json`, `kilo.jsonc`, `opencode.json`, `opencode.jsonc`); it was read from `config.ts` `loadGlobal` at `fb7e96e` and agrees with the 7.8.8 run above, so Kilo was not installed again.
- Windows paths (`xdg-basedir` gives `~/.local/share` there as well, per its source; not run).
