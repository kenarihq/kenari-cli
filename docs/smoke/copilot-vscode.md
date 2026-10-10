# Copilot in VS Code smoke

Evidence for `crates/kenari-harnesses/src/copilot.rs`, 2026-10-10. **VS Code was not run.** The Custom Endpoint provider lives in the Copilot Chat extension of a windowed VS Code (extension host, a profile, the chat view); nothing here drives that. This page is the file-level canary the spec asks for GUI-only targets, plus what was read in the source and checked against the schema VS Code publishes. Strategy: PatchedFile `chatLanguageModels.json`; key placements: a literal `Authorization` header copy, or a paste.

## What was read, and where

VS Code 1.141: `https://github.com/microsoft/vscode` at the commit of 2026-10-10 (stable `1.141.0` was released 2026-10-07). Sparse checkout of `src/vs/workbench/contrib/chat/common/`, `.../browser/languageModelsConfigurationService.ts`, `extensions/copilot/src/extension/byok/` and `extensions/copilot/package.json`.

| Question | Answer, and where it comes from |
|---|---|
| Where is the file? | `chatLanguageModels.json` in the build's `User` directory: `~/.config/<build>/User` (Linux, `$XDG_CONFIG_HOME`), `~/Library/Application Support/<build>/User`, `%APPDATA%\<build>\User`; `<build>` is `Code`, `Code - Insiders` or `VSCodium` (`userDataProfile.ts`: `languageModelsResource`). A named profile has its own copy; the default profile is the file edited. |
| What is in it? | A JSON array of provider groups `{ name, vendor, apiKey?, ... }`; the `customendpoint` vendor adds `apiType` and `models` (`extensions/copilot/package.json`, `contributes.languageModelChatProviders`). The group schema has no required property (`apiKey` is optional, `minLength: 1`); a model requires `id name url toolCalling vision maxOutputTokens`. |
| How is the URL built? | `resolveCustomEndpointUrl`: a `url` containing `/chat/completions`, `/responses` or `/messages` is used as is, so each model carries the full endpoint and its `apiType`. |
| Does VS Code list the endpoint's models by itself? | A provider-level `url` triggers `GET {url}/models`, but the Custom Endpoint provider does not override `resolveModelCapabilities`, so unknown models are skipped (`abstractLanguageModelChatProvider.ts`). An explicit `models` array it is. |
| Is a group without `apiKey` accepted? | Yes: `CustomEndpointBYOKModelProvider.getAllModels` reads the models from the configuration; `configureDefaultGroupWithApiKeyOnly` is a no-op for this vendor; the endpoint is built with `apiKey ?? ''`. |
| Can a file hold the key in `apiKey`? | No. `apiKey` is a *secret* property: `_resolveConfiguration` reads it through `decodeSecretKey(value)` (the text after the first `:` minus the last character) and looks that name up in the secret storage; a literal finds nothing and the key resolves to `undefined`. |
| Can `requestHeaders` carry it? | Yes, for this vendor: `CustomEndpointOAIEndpoint._isReservedHeader` lets `api-key` and `authorization` through, and `_hasUserAuthHeader` then suppresses the default `Authorization: Bearer` or `x-api-key`. So `requestHeaders: {"Authorization": "Bearer <key>"}` on each model is the only file route (package.json's description of the property says the opposite; the endpoint class is the later word). |
| What does "Update API Key" do? | `updateLanguageModelsProviderGroupApiKey` stores the key in the secret storage under a fresh name and **writes `apiKey: "${input:chat.lm.secret.<hash>}"` into the group**, replacing the group in the file. |
| Is the file synced by Settings Sync? | No: `userDataSync/common` has no resource for it (settings, keybindings, snippets, prompts, tasks, extensions, global state, profiles, mcp). |

So there are two ways to give VS Code the key, and they behave differently with an entry kenari owns whole. A literal header copy leaves the group alone for good. A paste changes the group, so kenari's next `sync` or `remove` stops with that one added key as drift (shown below). That is why `Literal` is offered first even though the spec made the paste the default: it is the placement under which `sync` keeps working. A person who declines the copy gets the paste, with that caveat as a warning in the plan.

## The run through kenari

`docs/smoke/m4b-copilot.sh` (needs `SMOKE`, `KBIN`, `GWBIN`, `FIXTURE`; `VSCODE_SRC` for the schema check). The real `kenari` against the fake gateway on `127.0.0.1`, a stand-in `code` that only answers `--version`, HOME from the `copilot-vscode/existing-both` canary (the stable build with the user's own OpenRouter and Ollama groups, and an Insiders build that has Copilot Chat: a `settings.json`, `globalStorage/github.copilot-chat/` and an `extensions.json` entry; M4-16, M4-45). The pasted output (the first lines of the pasted copy are cut):

```
## before
644 297539b63625678c ./.config/Code - Insiders/User/settings.json
644 e453251d00b1f984 ./.config/Code/User/chatLanguageModels.json
644 fb1d88876daf6684 ./.config/Code/User/settings.json
stored in $SMOKE/h-copilot/.kenari-home/config/credentials (mode 0600)
## harnesses
ID              NAME                       TIER  LIFECYCLE    STATUS
copilot-vscode  GitHub Copilot in VS Code  2     active       installed 1.141.0
## setup --persist copilot-vscode --yes (a plain-text copy, agreed with --yes)
will be configured in place: GitHub Copilot in VS Code 1.141.0
  GitHub Copilot in VS Code 1.141.0

GitHub Copilot in VS Code
  edited $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json
  created $SMOKE/h-copilot/.config/Code - Insiders/User/chatLanguageModels.json
VS Code needs a context window and an output limit for every model and Kenari publishes at least one of them for agnes-2-0-flash:free, agnes-2-5-flash:free, agnes-3-0-flash:free, claude-fable-5 and 68 more, so 
enable the models in VS Code with Chat: Manage Language Models; with Copilot Business or Enterprise the policy "Bring Your Own Language Model Key in VS Code" must be on
ok: made a key for GitHub Copilot in VS Code: kn-607e… (kenari-cli · copilot-vscode · smokehost)
the key is stored in plain text at $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json, $SMOKE/h-copilot/.config/Code - Insiders/User/chatLanguageModels.json
ok: setup finished
## files and modes
600 .config/Code - Insiders/User/chatLanguageModels.json
600 .config/Code/User/chatLanguageModels.json
## the schema check
valid against the customendpoint schema: 72 models, required ['id', 'name', 'url', 'toolCalling', 'vision', 'maxOutputTokens']
## the key is in the models files and nowhere else
.config/Code - Insiders/User/chatLanguageModels.json
.config/Code/User/chatLanguageModels.json
## the first model, as written
{
  "name": "Kenari CLI",
  "vendor": "customendpoint",
  "models": [
    {
      "id": "agnes-2-0-flash:free",
      "name": "agnes-2-0-flash:free",
      "url": "http://127.0.0.1:33462/v1/chat/completions",
      "apiType": "chat-completions",
      "toolCalling": true,
      "vision": true,
      "contextWindow": 256000,
      "maxOutputTokens": 16384,
      "requestHeaders": {
        "Authorization": "Bearer kn-<key>"
      }
    },
    "..."
  ]
}
## the server's view of the child
key_00000001 kenari-cli · copilot-vscode · smokehost active
## the request VS Code sends for a Chat model, made by hand with the header from the file (the request reaches the gateway with the child key)
HTTP 200
POST /v1/chat/completions 200 key_id=key_00000001 ['kn-****'] agnes-2-0-flash:free
## doctor
ok    login                   logged in with kn-1091…0911 ($SMOKE/h-copilot/.kenari-home/config/credentials (mode 0600)), and the gateway accepts it
ok    keychain                not used: KENARI_CREDENTIAL_STORE=file keeps keys in $SMOKE/h-copilot/.kenari-home/config/credentials
ok    target:copilot-vscode   unchanged since kenari wrote it
ok    key:copilot-vscode      its key kn-607e… (kenari-cli · copilot-vscode · smokehost) is active on the server (last used 2026-10-10)
ok    version:copilot-vscode  GitHub Copilot in VS Code 1.141.0 is inside the tested range (>=1.141.0, <1.142.0)
10 ok, 0 to look at, 0 failed
## sync after the catalog shrinks to the rich fixture
GitHub Copilot in VS Code (copilot-vscode): synced
  edited $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json
  edited $SMOKE/h-copilot/.config/Code - Insiders/User/chatLanguageModels.json
enable the models in VS Code with Chat: Manage Language Models; with Copilot Business or Enterprise the policy "Bring Your Own Language Model Key in VS Code" must be on
## remove
ok: revoked the key of copilot-vscode: kn-607e… (kenari-cli · copilot-vscode · smokehost)
ok: removed GitHub Copilot in VS Code
## after: byte for byte
IDENTICAL

## the paste placement: decline the plain-text copy on a terminal
    Your key is stored in plain text at $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json: the Kenari key for Copilot, in the Authorization header of each Kenari model in Code
    Your key is stored in plain text at $SMOKE/h-copilot/.config/Code - Insiders/User/chatLanguageModels.json: the Kenari key for Copilot, in the Authorization header of each Kenari model in Code - Insiders
    This stores a Kenari key for GitHub Copilot in VS Code in plain text at $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json, $SMOKE/h-copilot/.config/Code - Insiders/User/chatLanguageModels.json; it is a separate key you 
This stores a Kenari key for GitHub Copilot in VS Code in plain text at $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json, $SMOKE/h-copilot/.config/Code - Insiders/User/chatLanguageModels.json; it is a separate key you can 
       - Paste the Kenari key into: VS Code > Chat: Manage Language Models > Kenari CLI > Update API Key
    warning: when you paste the key, VS Code writes an apiKey reference into the Kenari group, which kenari then sees as an edit of its own entry: `kenari sync` and `kenari remove` will stop on it (run them with --force, and paste the key again after a sync). 
    kenari will show a new Kenari key for GitHub Copilot in VS Code once on this terminal, for you to paste into: VS Code > Chat: Manage Language Models > Kenari CLI > Update API Key. It writes no key into any file of GitHub Copilot in VS Code.
  do this yourself: Paste the Kenari key into: VS Code > Chat: Manage Language Models > Kenari CLI > Update API Key
(no file holds a key)
## now VS Code's Update API Key: it writes an apiKey reference into the group
warning: GitHub Copilot in VS Code (copilot-vscode) was not synced: $SMOKE/h-copilot/.config/Code/User/chatLanguageModels.json has values you changed after kenari wrote them, so kenari s
  [name="Kenari CLI"]
    before kenari: (not set)
    kenari wrote:  {"name":"Kenari CLI","vendor":"customendpoint","models":[{"id":"claude-fable-5","name":"Claude Fable 5","url":"http://127.0.0.1:33462/v1/messages","apiType":"messages","toolCalling"
    now:           {"name":"Kenari CLI","vendor":"customendpoint","apiKey":"${input:chat.lm.secret.9c0ffee1}","models":[{"id":"claude-fable-5","name":"Claude Fable 5","url":"http://127.0.0.1:33462/v1/
Put your changes elsewhere, or run again with --force to overwrite them (a backup is kept).
## cleanup: remove (--force), as the notice says
ok: revoked the key of copilot-vscode: kn-6d7e… (kenari-cli · copilot-vscode · smokehost)
ok: removed GitHub Copilot in VS Code
IDENTICAL
```

Read:

- `setup --persist copilot-vscode --yes` made one child key (`kenari-cli · copilot-vscode · smokehost`), upserted the `Kenari CLI` group into the stable build's file (the user's groups kept) and **created** the file for the Insiders build; both are mode 0600 and the only files with the key.
- The group is valid against the `customendpoint` schema extracted from the Copilot extension's own `package.json` (72 models, every required property present).
- The header from the file, sent by hand to the fake gateway, arrives with `key_id=key_00000001`, the child.
- After the catalog shrank, `sync` rewrote the group in both files; `remove` took the groups (and the Insiders file kenari had created) away, revoked the child, and the tree is `IDENTICAL`.
- The paste: declining the plain-text copy on a terminal falls to the paste, which writes no key (no file holds one). When VS Code then writes its `apiKey` reference into the group (played here with an edit), `sync` stops and shows exactly that, changing nothing; `remove --force` restores the user's file byte for byte.

The group is called `Kenari CLI`, not `Kenari`: Kenari's docs tell a person to call a group they make by hand `Kenari`, and an upsert replaces the whole group it finds by name, so theirs would be written over (and its `apiKey` reference lost). With a hand-made `Kenari` group in the file (the `existing-own-kenari` canary) both groups are there after setup and theirs is byte for byte unchanged.

## Not verified

- That a running VS Code lists the models and sends the header. The request was made by hand from the file's contents.
- The path in the paste instruction (Chat: Manage Language Models, the group, Update API Key) is from the source (`updateLanguageModelsProviderGroupApiKey`) and the docs, not clicked.
- Profiles other than the default one are not edited.


## M4-16: only builds that have Copilot Chat (`m4/fix-targ`, 2026-10-10)

The first run created `chatLanguageModels.json` and a key copy for an Insiders build that had only a `settings.json`, a build in which Copilot may never have been used. Now a build counts when Copilot Chat is installed: its `extensions.json` lists `github.copilot-chat`, or the application ships it. (The first version of this fix also took a `chatLanguageModels.json` or `User/globalStorage/github.copilot-chat/` as proof; M4-45 below withdrew that.) **VS Code 1.141.0 ships it**: the official Linux tarball (`https://update.code.visualstudio.com/latest/linux-x64/stable`, unpacked on disk, not run) has `resources/app/extensions/copilot/package.json`, and its `product.json` lists `GitHub.copilot-chat` among the built-in extensions. `detect` therefore looks for that file beside the `code` binary (after its links; on macOS `<bundle>/Contents/Resources/app/bin/code` has `extensions` next to `bin`) and in the packages' usual places (`/usr/share/code`, `/opt/visual-studio-code`, the snap, `/Applications/Visual Studio Code.app`, `%LOCALAPPDATA%\Programs\Microsoft VS Code`). VSCodium ships no Copilot Chat.

`m4b-copilot.sh` with `VSCODE_APP` set (the stand-in `code` in `<root>/bin/code` and the tarball's real `copilot/package.json` beside it; the schema check also used that file) gave the output above unchanged for the two builds that have Copilot Chat. Then the Insiders build lost its `globalStorage` directory (this was the M4-16 version of the check; see M4-45 below for the one that holds today):

```
## M4-16: a build with a user directory and no Copilot Chat is skipped (Insiders loses its globalStorage marker)
    1. Edit .../.config/Code/User/chatLanguageModels.json
    Your key is stored in plain text at .../.config/Code/User/chatLanguageModels.json: the Kenari key for Copilot, ...
    note: Code - Insiders has no GitHub Copilot Chat, so nothing was written there. To use Kenari there, install the extension and run kenari setup copilot-vscode again
files that hold a key:
.config/Code/User/chatLanguageModels.json
no chatLanguageModels.json was made for Insiders
ok: removed GitHub Copilot in VS Code
```

## M4-45: Copilot means the extension is installed (`m4/fix2`, 2026-10-10)

A `chatLanguageModels.json` and a `User/globalStorage/github.copilot-chat/` directory outlive an uninstalled Copilot Chat (and an uninstalled editor keeps its user data), so a copy of the key written on their strength serves no app the person uses. Detection now needs `extensions.json` of the build to list `github.copilot-chat`, or the application to ship it (the 1.141 tarball's `resources/app/extensions/copilot/package.json`). The canary fixtures got an `extensions.json` (`.vscode/extensions/` and, for `existing-both`, `.vscode-insiders/extensions/`), and `m4b-copilot.sh`'s skipped-build step now removes the Insiders `extensions.json` entry while leaving its `globalStorage` and `chatLanguageModels.json`. The regression test is `copilot::tests::leftovers_of_an_uninstalled_copilot_chat_are_not_an_install_and_get_no_key_copy`.

`m4b-copilot.sh` after the change (stand-in `code`, no real VS Code; the existing-both canary, Insiders' `extensions.json` entry removed while its `globalStorage` and `chatLanguageModels.json` stay):

```
## M4-45: a build whose Copilot Chat was uninstalled is skipped (Insiders keeps its globalStorage and chatLanguageModels.json, loses its extensions.json entry)
    1. Edit .../.config/Code/User/chatLanguageModels.json
    note: Code - Insiders has no GitHub Copilot Chat, so nothing was written there. To use Kenari there, install the extension and run kenari setup copilot-vscode again
files that hold a key:
.config/Code/User/chatLanguageModels.json
no chatLanguageModels.json was made for Insiders
ok: removed GitHub Copilot in VS Code
```
