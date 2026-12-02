# ZCode smoke

Evidence for `crates/kenari-harnesses/src/zcode.rs`, 2026-12-02. **ZCode was not run.** `zai-org/ZCode` v4.0.0 ships Electron desktop installers for macOS and Windows only (no official Linux release and no published CLI package; `apps/zcode-cli` in the repository is `"private": true`). This page records what was read from the `v4.0.0` source tree. Strategy: Tier 3 Manual (`Kind::App`, `KeyPlacement::Paste`).

## What was read, and where

ZCode `v4.0.0` (`https://github.com/zai-org/ZCode`, tagged 2026-11-23, Apache-2.0):

| Question | Answer, and the file it comes from |
|---|---|
| How is ZCode distributed? | GitHub Releases ship `ZCode-4.0.0-mac-arm64.dmg`, `ZCode-4.0.0-mac-x64.dmg`, `ZCode-4.0.0-win-arm64.exe`, and `ZCode-4.0.0-win-x64.exe`. `apps/zcode-cli/package.json` is `"private": true` and unpublished; `zcode-app-cli` on npm is an unofficial third-party client. |
| Where are custom providers stored? | `$ZCODE_DATA_BASE_DIR/.zcode/v2/provider_config.json` (default `~/.zcode/v2/provider_config.json`, `packages/services/src/paths.ts`, `packages/provider-node/src/runtime-paths.ts`). Older docs naming `~/.zcode/v2/config.json` (`provider.*.kind`, `options.baseURL`) are obsolete in v4.0.0 (`docs/model-provider-opencode-config.md:518-524`). |
| Why Manual instead of PatchedFile? | Three structural constraints in v4.0.0: (1) `packages/provider/src/resolver.ts:292-301` requires every custom model in `personalModelIds` not matched by built-in regex rules to have an entry in `config.modelConfigRules.manualProviderModelRules` (`enabled: true`, `contextWindow`, `inputFormat`), and `manualProviderModelRules` is keyed by the compound tuple `(providerId, modelId)` (`rule-data-schema.ts:73,147`), which `kenari-edit`'s single-key `Edit::Upsert` cannot address without colliding across providers; (2) `NodePersonalProviderConfigRepository` (`personal-provider-config-repository.ts:122,141`) rewrites the whole file on read whenever `JSON.stringify(file.value) !== JSON.stringify(encodeProviderConfigFile(update))` (different key order) and enforces a `.strict()` schema requiring `schemaVersion: 1`, `providerConfigRules`, and `modelConfigRules` together; (3) `access.apiKey` is plain text with no `${ENV}` indirection. |
| API formats and base URLs | `openai-chat-completions` (`<gateway>/v1`), `openai-responses` (`<gateway>/v1`), and `anthropic-messages` (`<gateway>/v1`; `normalizeAnthropicBaseURL` in `apps/zcode-cli/packages/adapters/src/model/model-execution.ts:497-512` appends `/v1` when absent). ZCode calls the endpoint directly from the user's machine, so a local gateway works. |
| UI path | **Settings > Model settings > Add provider > Custom endpoint** (`packages/ui/src/i18n/locales/en-US.ts:4360,4577-4628`), with **Name**, **API format**, **Base URL**, **API Key**, and at least one model id. |

## Not verified

- Running the ZCode desktop app on macOS or Windows and clicking through the custom endpoint form. All paths, schemas, and English UI labels were verified from the `v4.0.0` source tree.
