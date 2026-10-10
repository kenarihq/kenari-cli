# Cline for VS Code persistent setup smoke (M4, branch `m4/targets-a`)

> M4-5 (`m4/integrate`): the persistent file no longer carries an `X-Kenari-Client` header, so the `x-kenari-client=` fields in the gateway transcripts below, recorded before that change, would now be empty for these requests; the child key's label (`kenari-cli · <tool> · <host>`) is what names the tool.

Evidence for `crates/kenari-harnesses/src/cline_vscode.rs`. The extension itself cannot run on this host (no editor), but it and the Cline CLI read and write
the same file through the same SDK (`@cline/core` 0.0.92 in `apps/vscode` 4.1.23 and in `apps/cli` 3.0.70), so the real **Cline CLI 3.0.70** is the
app that reads what the module writes: after `kenari setup cline-vscode --yes`, a plain `cline` reaches the gateway with the child key.

- Date: 2026-10-10, Linux x86_64 (Debian 13), Node 22.
- Program: npm `cline@3.0.70` (platform package `@cline/cli-linux-x64`), `npm install --prefix /root/wt/m4-ta-smoke/prefix-cline cline@3.0.70`,
  with the wrapper `exec node .../node_modules/cline/bin/cline "$@"` (npm links no bin for a prefix install). Source: `cline/cline` `bf71bf7`.
- Gateway: `kenari-fakegw` under a unique name. The production gateway was never called.
- Driver: [`m4a-cline.sh`](m4a-cline.sh) (`SCENARIO=existing|fresh`). Own HOME, own `CLINE_HUB_PORT`, hub and gateway killed by the trap, scratch deleted.

## Verified

| Claim | How |
|---|---|
| providers.json is `{version: 1, lastUsedProvider, modes, providers: {id: {settings, updatedAt, tokenSource}}}`, mode 0600 | `cline auth kenari -k kn-test123 -m glm-5-2` in an empty HOME wrote exactly that; Cline's own writes (below) keep the mode |
| the whole file is discarded when any value fails the schema | source: `ProviderSettingsManager.read` falls back to `emptyStoredProviderSettings()`; the module writes only fields the CLI module smoked (`describe_model`) and a unit test checks every model of three catalogs and nine efforts against the same rules |
| a `kenari` entry with `baseUrl`, `model`, `headers` and a user's `timeout` is read | the plain runs below answered `pong` from the fake gateway for model `glm-5-2` with the base URL kenari wrote |
| `CLINE_DIR`, `CLINE_DATA_DIR`, `CLINE_PROVIDER_SETTINGS_PATH` move the file | source: `resolveDataDirFromEnv` (`apps/vscode/src/shared/storage/storage-context.ts`), `resolveProviderSettingsPath` |

## Run (`existing` fixture: another provider with a key, the user's own `kenari` entry with `timeout`, `lastUsedProvider: anthropic`, a voice-input mode)

```
== setup cline-vscode --yes
will be configured in place: Cline (VS Code) 4.1.22
    Your key is stored in plain text at .../providers.json: the Kenari key for Cline, in providers.json (shared with the Cline CLI)
    note: no Kenari model is chosen, so Cline starts on its own default for Kenari. ...
    note: Cline's active provider becomes Kenari; `kenari remove cline-vscode` puts back the one it had
ok: made a key for Cline (VS Code): kn-7217… (kenari-cli · cline-vscode · smokehost)
-rw------- ... providers.json
== plain cline --json 'say hi' (CLINE_SESSION_BACKEND_MODE=local)      -> "text":"pong", model glm-5-2, provider kenari
== plain cline --json 'say hi' (default: a hub on its own port)        -> "text":"pong"
== what the gateway recorded
POST /v1/chat/completions 200 key_id=key_00000001 model=glm-5-2 auth=kn-**** x-kenari-client=kenari/0.1.0 cline-vscode/4.1.22
POST /v1/chat/completions 200 key_id=key_00000001 model=glm-5-2 auth=kn-**** x-kenari-client=kenari/0.1.0 cline-vscode/4.1.22
== children on the server
key_00000001 kenari-cli · cline-vscode · smokehost True
```

The model is `glm-5-2` because the user's own entry had it: kenari writes no `model` when none is chosen and Cline keeps the one in the file.

### The finding: Cline re-stamps `updatedAt`

The CLI saves the provider entry on every run (`apps/cli/src/main.ts`, "persist selection"), setting `updatedAt` to the current time. The extension does the
same whenever the person changes provider or model settings. `updatedAt` is a key kenari wrote (Cline's schema requires it, so a new entry must have one),
so `remove` and `sync` report it as an edit inside kenari's keys:

```
== remove
warning: cline-vscode was not removed: .../providers.json has values you changed after kenari wrote them, so kenari stopped and changed nothing:
  /providers/kenari/updatedAt
    before kenari: "2026-10-02T11:00:00.000Z"
    kenari wrote:  "1970-01-01T00:00:00.000Z"
    now:           "2026-10-10T10:52:52.658Z"
Put your changes elsewhere, or run again with --force to overwrite them (a backup is kept).
== remove --force
ok: revoked the key of cline-vscode: kn-50f2… (kenari-cli · cline-vscode · smokehost)
IDENTICAL: sha256 of each of the 3 files that existed before
key-shaped strings left in HOME or kenari's directories (credentials aside): none
```

Nothing is lost (`--force` restores the user's `updatedAt`, `apiKey`, `lastUsedProvider` exactly) but it was one extra step after Cline has run.
A second `setup` then `remove` with no Cline run between them is byte-identical without `--force` (`IDENTICAL: 16 files` in the script's last step).

**Resolved on `m4/integrate` (M4-1).** `Op::Patch` has a `volatile` list and the plan marks `/providers/kenari/updatedAt`: a change to it is not drift, `sync`
writes the epoch again and `remove` gives back the person's own stamp, neither stops, and any other change inside kenari's keys still does (tests
`cline_restamping_updated_at_does_not_stop_sync_or_remove_and_remove_restores_the_home`, `a_restamp_next_to_a_real_edit_still_stops_and_names_only_the_real_edit`,
and through the binary `cline_vscode_sync_and_remove_go_through_when_cline_restamped_the_entry`). The transcript above is the behaviour before M4-1.

## Not verified

- The extension itself and its UI (model picker, the key field). File-level canary only, as the spec says for GUI targets.
- Windows and macOS paths: `~/.cline` is the same everywhere in the source (`homedir()`).
