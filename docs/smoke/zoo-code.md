# Zoo Code persistent setup smoke (M4, branch `m4/targets-a`)

Zoo Code is a VS Code extension and cannot run on this headless host, so this is the file-level check the spec asks for GUI targets, with one
addition: the import file kenari writes was run through **the extension's own zod schemas**, built from its source, which is the part of Zoo that decides
whether a profile is taken.

- Date: 2026-10-10. Source: `Zoo-Code-Org/Zoo-Code` `09e7326`, which is the release **v3.88.0** (published 2026-10-10; `src/package.json` 3.88.0). Open VSX's newest build that day, 3.89.100591, is a pre-release outside the tested range, so `doctor` would warn for it.
- Gateway: `kenari-fakegw` under a unique name. The production gateway was never called.
- Drivers: [`m4a-zoo.sh`](m4a-zoo.sh) (the real `kenari` binary, `SCENARIO=existing|fresh|two-editors|own-import`) and
  [`spy/zoo-import-check.cjs`](spy/zoo-import-check.cjs) (the schema check).

## The schemas

```sh
git clone --depth 1 https://github.com/Zoo-Code-Org/Zoo-Code      # at 09e7326
mkdir zoo-validate && cd zoo-validate && npm init -y >/dev/null && npm i zod@3.25.76 esbuild
# `packages/types` imports ai-sdk-provider-poe/code, which the published package does not export: a stub with the three names stands in
echo 'export const poeDefaultModelId="x"; export const POE_DEFAULT_BASE_URL="https://x"; export const getPoeDefaultModelInfo=()=>({});' > poe-stub.js
./node_modules/.bin/esbuild ../Zoo-Code/packages/types/src/index.ts --bundle --platform=node --format=cjs --outfile=types.cjs \
  --alias:zod=$PWD/node_modules/zod --alias:ai-sdk-provider-poe/code=$PWD/poe-stub.js
node ../kenari/docs/smoke/spy/zoo-import-check.cjs types.cjs kenari-import.json
```

The checker repeats `importSettingsFromPath` (`src/core/config/importExport.ts`): the lenient envelope, `sanitizeProviderConfig` (an `apiProvider` that is not a
provider of the release is dropped), `providerSettingsWithIdSchema.safeParse` per profile, and, because zod strips unknown keys without a word, it reports every key
of a profile the schema did not keep. Controls, run against the same bundle:

```
control_bad.json (kenariModelId misspelled kenariModel):   PROBLEMS - profile Kenari: keys the schema dropped: kenariModel
control_bad2.json (apiProvider "kenarii"):                  PROBLEMS - profile Kenari: apiProvider kenarii is not a provider of this release
```

## Results

The four plans of the unit snapshots (rich with a model, rich without, empty catalog, another gateway), their import files with a stand-in key:

```
literal_rich.json:               accepted   profile "Kenari" provider=kenari id=kenari0001 fields=apiProvider,id,kenariApiKey,kenariModelId
literal_rich_no_model.json:      accepted   profile "Kenari" provider=kenari id=kenari0001 fields=apiProvider,id,kenariApiKey
literal_empty.json:              accepted   profile "Kenari" provider=kenari id=kenari0001 fields=apiProvider,id,kenariApiKey
literal_other_gateway.json:      accepted   profile "Kenari" provider=openai id=kenari0001 fields=apiProvider,id,openAiApiKey,openAiBaseUrl,openAiCustomModelInfo,openAiHeaders,openAiModelId
```

And the file the real binary wrote on the `existing` HOME (the fake gateway is not Zoo's built-in address, so the generic provider):

```
== setup zoo-code --yes
will be configured in place: Zoo Code 3.88.0
    1. Create .../home/.config/zoo-code/kenari-import.json
    2. Edit .../home/.config/Code/User/settings.json
ok: made a key for Zoo Code: kn-95ff… (kenari-cli · zoo-code · smokehost)
-rw------- ... kenari-import.json
10:    "zoo-code.autoImportSettingsPath": "~/.config/zoo-code/kenari-import.json",
kenari-import.json: accepted
  profile "Kenari" provider=openai id=kenari0001 fields=apiProvider,id,openAiApiKey,openAiBaseUrl,openAiCustomModelInfo,openAiHeaders,openAiModelId
== remove
ok: revoked the key of zoo-code: kn-95ff… (kenari-cli · zoo-code · smokehost)
IDENTICAL: sha256 of each of the 3 files that existed before
import file gone
key-shaped strings left in HOME or kenari's directories (credentials aside): none
```

## Decisions from the source

- **Literal only.** Zoo imports the file at every activation and replaces the profile of that name whole, so a key pasted into the profile would be wiped at the next start.
- **The setting is the person's.** A `zoo-code.autoImportSettingsPath` that already names another file stops the setup before a key is made (`own-import` fixture): replacing it
  would stop Zoo importing their file.
- **The file is not in `~/.roo`** (Roo and Zoo scan it for rules) nor in kenari's directories (R91): `~/.config/zoo-code/kenari-import.json`, mode 0600, and the setting
  uses `~/` so Settings Sync carries a path that is right on every machine.
- **Zoo's secret storage is out of reach.** The imported profile stays in Zoo after `remove`, with a revoked key; the plan's notice says to delete it in Settings > Providers.
- **A fixed gateway.** Zoo's `kenari` provider has `https://kenari.id/v1` built in and lists models live; with kenari pointed at another gateway the generic provider is
  written, which needs a model (`kenari configure zoo-code --model`).

## Not verified

- The extension running: that the profile appears in the UI, that the import happens at activation, the reload. File-level canary only.
- Which VS Code forks keep the `extensions.json` layout detection reads (`vscode.rs`): VS Code's is documented; Cursor, Windsurf and VSCodium are assumed to match.
- Windows and macOS settings paths (from `vscode.rs`, covered by unit tests, not run).
