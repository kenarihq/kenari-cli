# Harness research B: IDE extensions / editors (as of 2026-10-07)

Method: read upstream source (shallow clones in scratchpad), official docs, GitHub/Open VSX/npm APIs, and ran the Cline CLI 3.0.69 and Kilo CLI 7.8.3 locally in sandboxed HOME dirs to confirm file formats. Items I could not confirm are marked UNVERIFIED.

## TL;DR matrix

| Harness | Latest | Built-in Kenari? | Best external-config path |
|---|---|---|---|
| Kilo Code (v7, OpenCode fork) | ext+CLI 7.8.3 stable (2026-10-01), 7.8.7 rc (2026-10-07) | YES, via models.dev (`kenari`, env `KENARI_API_KEY`) | `~/.config/kilo/kilo.jsonc` + `~/.local/share/kilo/auth.json` (shared by CLI, VS Code, JetBrains) |
| Cline (v4 SDK-based + CLI 3.x) | ext 4.1.22 (2026-09-30), CLI 3.0.69 (2026-10-07) | YES (`kenari`, OpenAI-compatible) | `cline auth kenari -k KEY -m MODEL` or edit `~/.cline/data/settings/providers.json` (shared ext+CLI) |
| Roo Code | SHUT DOWN 2026-05-15, last 3.54.0, repo archived | NO | `roo-cline.autoImportSettingsPath` (dead project) |
| Zoo Code (Roo fork) | 3.86.0 (2026-10-03) | YES, first-class `kenari` provider | `zoo-code.autoImportSettingsPath` + export-format JSON |
| Continue | 2.0.0 final (2026-06-19), repo read-only/unmaintained | NO | `~/.continue/config.yaml` (plain file) |
| Zed | 1.22.0 (2026-09-30) | NO | `settings.json` `language_models.openai_compatible` / `anthropic_compatible`; key via env var `KENARI_API_KEY` |
| Copilot in VS Code (BYOK) | VS Code 1.140.0 (2026-09-30), Copilot Chat built in | NO | `<UserData>/User/chatLanguageModels.json` (vendor `customendpoint`) |
| Cursor | ~3.17.x+ (changelog latest entry 2026-10-06) | NO | none (UI only, internal storage); Agent mode with custom base URL is unreliable; CLI has no BYOK |
| Windsurf | renamed Devin Desktop (2026-06-02) | NO | no BYOK for custom endpoints (UNVERIFIED for 2026 UI) |
| JetBrains AI Assistant | 2026.2 | NO | Settings UI only (OpenAI-compatible: URL, key, model, tool-calling toggle) |
| Junie (JetBrains) CLI | build 3688.1 (2026-10-07), proprietary-ish | NO | `$JUNIE_HOME/models/*.json` custom profiles (`~/.junie/models/`) |

Key finding for the CLI design: Kenari is ALREADY in models.dev (`https://models.dev/api.json`, provider id `kenari`, npm `@ai-sdk/openai-compatible`, api `https://kenari.id/v1`, env `KENARI_API_KEY`, doc `https://kenari.id/docs`, 60 models with limit/modalities/reasoning/tool_call). Everything that consumes models.dev (Kilo CLI/extension, OpenCode, Cline SDK catalog) therefore shows Kenari as a built-in provider with no config beyond a key. The live `/v1/models` has 101 models, so models.dev lags (drift) - models missing there need an explicit override.

Observed live `GET https://kenari.id/v1/models` fields per model (checked 2026-10-07): `context_length, endpoints, id, modalities{input,output}, object, owned_by, pricing, reasoning_toggle, sunset_at, tool_call` (first entry; the entry I saw had no `name`, no `max_output_tokens`, no `reasoning_options`). Input modalities include `file` (not `pdf`). Several harness fetchers want `name`/max-output; see per-harness pitfalls.

---

## 1. Kilo Code (VS Code extension + Kilo CLI + JetBrains)

### 1.1 Version, distribution, license
- Repo: https://github.com/Kilo-Org/kilocode (MIT). v7 is a full rewrite: the VS Code extension is a thin client that spawns a bundled `kilo serve` (an OpenCode fork, `packages/opencode`, package `@kilocode/cli`). Source: https://github.com/Kilo-Org/kilocode/blob/main/packages/kilo-docs/pages/contributing/architecture/cli-runtime.md
- Latest stable: v7.8.3 (2026-10-01); v7.8.7 published 2026-10-07 flagged prerelease (npm dist-tag `rc`; `latest`=7.8.3). Releases: https://github.com/Kilo-Org/kilocode/releases
- VS Code Marketplace id `kilocode.kilo-code` (package.json publisher `kilocode`, name `kilo-code`); Open VSX `kilocode/Kilo-Code` v7.8.7 (https://open-vsx.org/extension/kilocode/Kilo-Code). JetBrains plugin tagged `jetbrains/v7.1.8`. CLI: npm `@kilocode/cli` (bins `kilo`, `kilocode`).

### 1.2 Where provider settings live
Not VS Code globalState/SecretStorage in v7. All clients (CLI, VS Code, JetBrains) read the same files (docs: https://github.com/Kilo-Org/kilocode/blob/main/packages/kilo-docs/pages/getting-started/settings/index.md):
- Global config (JSONC): `~/.config/kilo/kilo.jsonc` (also reads `kilo.json`, `config.json`, legacy `opencode.json[c]` in the same dir). Honors `XDG_CONFIG_HOME`. Windows per docs: `C:\Users\<user>\.config\kilo\kilo.jsonc`.
- Project config: `./kilo.jsonc`, `./.kilo/kilo.jsonc`.
- Credentials: `~/.local/share/kilo/auth.json` (XDG data; `XDG_DATA_HOME` honored; same on macOS per xdg-basedir; Windows path UNVERIFIED). Format confirmed by running `kilo providers list` against it: `{"kenari":{"type":"api","key":"kn-..."}}`. Schema in `packages/opencode/src/auth/index.ts`: `{type:"api", key, metadata?}`. Use mode 0600.
- Precedence (low to high): remote well-known, global, `KILO_CONFIG` file, project, `.kilo/`, `KILO_CONFIG_CONTENT` (inline JSON env), managed.
- Env overrides: `KILO_CONFIG=<file>`, `KILO_CONFIG_DIR=<dir>`, `KILO_CONFIG_CONTENT=<json>`, `KILO_MODELS_URL` (models.dev mirror), `KILO_DISABLE_PROJECT_CONFIG`. (source: `packages/opencode/src/kilocode/config/sources.ts`, `core/src/flag/flag.ts`)

### 1.3 Supported external configuration
Yes, and it is just files/env:
- Easiest (built-in provider via models.dev), verified by running Kilo CLI 7.8.3 with `KENARI_API_KEY=kn-test kilo models kenari` -> lists `kenari/claude-fable-5`, ... with limit/modalities/reasoning variants (low/medium/high/xhigh) populated from models.dev:
  ```
  export KENARI_API_KEY=kn-...
  kilo run -m kenari/gpt-5-4-mini "hi"
  ```
  or persist the key: write `~/.local/share/kilo/auth.json` as above, and set the default in kilo.jsonc: `{"$schema":"https://app.kilo.ai/config.json","model":"kenari/gpt-5-4-mini"}`.
- `kilo providers login -p kenari` exists but the API-key prompt is interactive (no `--key` flag; flags are `-p/--provider`, `-m/--method`). So write auth.json directly.
- Override/extend the built-in provider (adds models missing from models.dev; merges on top of catalog):
  ```jsonc
  {
    "$schema": "https://app.kilo.ai/config.json",
    "model": "kenari/glm-5-2",
    "provider": {
      "kenari": {
        "models": {
          "new-model-id": {
            "name": "New Model",
            "tool_call": true,
            "reasoning": true,
            "attachment": true,
            "modalities": { "input": ["text","image"], "output": ["text"] },
            "limit": { "context": 1000000, "output": 64000 },
            "variants": { "high": { "reasoningEffort": "high" } }
          }
        }
      }
    }
  }
  ```
- Fully custom provider (OpenAI Chat). Doc: https://github.com/Kilo-Org/kilocode/blob/main/packages/kilo-docs/pages/ai-providers/openai-compatible.md
  ```jsonc
  { "provider": { "kenari-custom": {
      "npm": "@ai-sdk/openai-compatible",          // default; "@ai-sdk/openai" = Responses; "@ai-sdk/anthropic" = Messages
      "name": "Kenari",
      "env": ["KENARI_API_KEY"],                   // key read from env (max 1 in UI schema)
      "options": { "baseURL": "https://kenari.id/v1", "apiKey": "{env:KENARI_API_KEY}", "headers": {} },
      "models": { "gpt-5-4-mini": { "name": "GPT-5.4 mini", "limit": {"context":400000,"output":128000}, "tool_call": true } } } } }
  ```
  Per-model fields (doc `code-with-ai/agents/custom-models.md`): `name,id,tool_call,reasoning,temperature,attachment,modalities{input,output},limit{context,output,input?},cost,options,headers,provider{npm?,api?},variants`.
- Anthropic Messages: `"npm": "@ai-sdk/anthropic"` with `options.baseURL` = `https://kenari.id/v1` (the AI SDK Anthropic provider appends `/messages`, so the `/v1` must be in baseURL; I verified that the config parses/lists, not an actual request). The UI dialog "Provider API: Anthropic Messages" writes the same thing.
- VS Code UI path: Settings > Providers > Custom provider (provider ID, display name, API type, base URL, key, models, headers). The UI schema (`packages/kilo-vscode/src/shared/custom-provider.ts`, `.strict()`) only persists `name, reasoning, modalities, variants` per model - NOT `limit`/`tool_call`. Docs tell you to hand-edit kilo.jsonc for limits.
- Export/Import: Settings > About tab exports/imports `kilo-settings.json` (global config as-is). No `autoImportSettingsPath` anymore (grep of the whole repo: none) - that was the legacy v5 extension.
- Deep links: `vscode://kilocode.kilo-code/kilocode/s/<sessionId>` and `/kilocode/switch?model=..&agent=..` only (`extension.ts` registerUriHandler). No config-injecting URI.
- Tip: Kilo ships an agent skill that edits kilo.jsonc, irrelevant for an external CLI.

### 1.4 CLI variant
`kilo` / `kilocode` (OpenCode fork). Config = same kilo.jsonc/auth.json above. Commands: `kilo` (TUI), `kilo run`, `kilo serve`, `kilo providers list|login|logout`, `kilo models [provider] [--verbose]`, `kilo acp` (ACP server, usable from Zed/JetBrains). Env detection of provider keys comes from models.dev `env` arrays (so `KENARI_API_KEY` alone enables `kenari`).

### 1.5 Model list + capability inference; pitfalls
- Built-in providers: models come from the models.dev snapshot (refreshed hourly, cached at `~/.cache/kilo/models.json`), NOT from the provider's /models. Kenari entry: 60 models vs 101 live => drift.
- Custom provider UI: "Fetch models" calls `GET {baseURL}/models` in the extension host (`src/shared/fetch-models.ts`) and keeps ONLY `id` and `name` (+ sorts). It ignores `context_length`, `modalities`, `tool_call`, `reasoning`. Result: new models get `modalities: {}` -> UI `supportsImages=false` (the "image=false on every fetched model" pitfall) and `limit.context/output = 0` (compaction disabled, output falls back to 32000; docs: custom-models.md "What happens when limits are 0"). `tool_call` unset.
- Fix: write explicit per-model `modalities`, `limit`, `tool_call`, `reasoning` into kilo.jsonc (generate from Kenari /v1/models). For models.dev-matching ids under the built-in `kenari` provider these are already filled.
- `pdf` modality is the Kilo token; Kenari lists `file` -> map `file` to `pdf` (and set `attachment: true`).
- Azure GPT-5 note irrelevant.
- Kilo says: do not commit apiKey in kilo.jsonc; use `{env:VAR}`/`env` field.

### 1.6 Already lists Kenari?
Yes (indirectly, via models.dev). Not special-cased in Kilo code (`grep kenari` only hits a test fixture).

---

## 2. Cline (VS Code extension + Cline CLI)

### 2.1 Version, distribution, license
- https://github.com/cline/cline (Apache-2.0). Monorepo now: `apps/vscode` (ext), `apps/cli` (`@cline/cli`), `sdk/`, `apps/cline-hub`, desktop app.
- VS Code ext: `saoudrizwan.claude-dev` ("Cline"), v4.1.22 released 2026-09-30 (CHANGELOG already has 4.1.23 entry; apps/vscode/package.json = 4.1.23, tag not yet seen). Open VSX `saoudrizwan/claude-dev` 4.1.22.
- CLI: npm `cline` (bin `cline`, platform packages `@cline/cli-linux-x64` etc.), v3.0.69 (tag `cli-v3.0.69`, 2026-10-07). Also `desktop-v0.0.43`, `sdk` releases.

### 2.2 Where provider settings live
Cline 4.x moved to plain files shared by IDE ext, CLI and SDK (docs: https://github.com/cline/cline/blob/main/docs/getting-started/config.mdx):
- `~/.cline/data/settings/providers.json` (API keys + provider config; chmod handled by SDK). Overrides: `CLINE_DIR` (replaces `~/.cline`), `CLINE_DATA_DIR` (replaces `~/.cline/data`), `CLINE_PROVIDER_SETTINGS_PATH` (exact file), CLI `--config <dir>` / `--data-dir`.
- `~/.cline/data/settings/global-settings.json`, `cline_mcp_settings.json`, and `models.json` (custom provider/model registry: `{version:1, providers:{<id>:{provider:{name,baseUrl,defaultModelId,protocol,client,capabilities,modelsSourceUrl}, models:{<id>:{maxTokens,contextWindow,maxInputTokens,supportsVision,supportsAttachments,supportsReasoning,capabilities,modalities,inputPrice,...}}}}}`; schema in `sdk/packages/core/src/services/providers/local-provider-registry.ts`; I did not exercise it end-to-end - UNVERIFIED that the IDE UI reads it live).
- Old (<=3.x) state in VS Code globalState.json + secrets.json is auto-migrated to providers.json on startup (`apps/vscode/src/sdk/provider-migration.ts`, never overwrites existing entries). The ext now treats providers.json as single source of truth (`extension.ts`).
- Windows: `%USERPROFILE%\.cline\data\settings\providers.json` (same relative layout; UNVERIFIED but code uses `homedir()`).

### 2.3 Supported external configuration
YES, first-class and scriptable. Verified by running CLI 3.0.69:
```
CLINE_DIR=$tmp cline auth kenari -k kn-test123 -m gpt-5-4-mini
# -> "Provider configured: kenari (gpt-5-4-mini)"; writes:
{
  "version": 1,
  "lastUsedProvider": "kenari",
  "modes": {},
  "providers": {
    "kenari": {
      "settings": { "provider": "kenari", "apiKey": "kn-test123", "model": "gpt-5-4-mini" },
      "updatedAt": "2026-10-07T07:12:40.464Z",
      "tokenSource": "manual"
    }
  }
}
```
Generic OpenAI-compatible with base URL (also verified):
```
cline auth openai-compatible -k kn-x -m foo -b https://kenari.id/v1
# settings: {"provider":"openai-compatible","apiKey":"kn-x","model":"foo","baseUrl":"https://kenari.id/v1"}
```
`cline auth` flags: `-p/--provider`, `-k/--apikey`, `-m/--modelid`, `-b/--baseurl` (only allowed for `openai-compatible` and `openai`; `anthropic -b` is rejected by the CLI with "base URL is only supported for OpenAI and OpenAI-compatible providers"), `--azure-api-version`. `cline -P <provider> -k <key> -m <model>` also overrides per run.

Full per-provider settings schema (`sdk/packages/core/src/services/llms/provider-settings.ts`): `provider, apiKey, auth{...}, model, protocol(anthropic|gemini|openai-chat|openai-responses|openai-r1|ai-sdk), client, routingProviderId, maxTokens, contextWindow, baseUrl, headers{}, timeout, reasoning{enabled,effort,budgetTokens}, capabilities[reasoning|prompt-cache|streaming|tools|vision|computer-use|oauth|popular], modelCatalog{url,...}`. So a hand-written entry can carry `maxTokens`, `contextWindow`, `reasoning.effort`, `headers`, `baseUrl`, `capabilities`. An Anthropic-format entry could be hand-written (`"provider":"anthropic","baseUrl":"https://kenari.id"`) - UNVERIFIED (CHANGELOG 4.1.23 mentions custom Anthropic base URLs work in the ext).

Legacy docs (https://github.com/cline/cline/blob/main/docs/provider-config/openai-compatible.mdx) describe UI fields: Base URL, API Key, Model ID, Max Output Tokens, Context Window, Image Support, Computer Use, prices.

Import/export of settings file: none documented beyond the file itself. URI handler (`vscode://saoudrizwan.claude-dev/...`): only `/openrouter`, `/requesty`, `/auth`, `/auth/oca`, `/hicap` OAuth callbacks - no config injection.

### 2.4 CLI
`cline` (npm `cline`). Same providers.json (shared with IDE). Flags: `-P/--provider`, `-m/--model`, `-k/--key`, `--thinking none|low|medium|high|xhigh`, `--config`, `--data-dir`, `--acp` (Agent Client Protocol, so usable inside Zed/JetBrains), `--json`, `-p/--plan`. Env: `CLINE_DIR, CLINE_DATA_DIR, CLINE_PROVIDER_SETTINGS_PATH, CLINE_GLOBAL_SETTINGS_PATH, CLINE_HUB_PORT, CLINE_LOG_PATH`. `cline doctor`, `cline config --json`. Docs: https://github.com/cline/cline/blob/main/docs/cli/cli-reference.mdx

### 2.5 /v1/models and capability inference
Built-in `kenari` provider: family `openai-compatible`, capabilities `["tools","reasoning"]`, `modelsProviderId: "kenari"` (models come from the bundled models.dev-derived catalog `sdk/packages/llms/src/catalog/catalog.generated.ts`, refreshed per release: "Refreshed the model catalog ... 209 providers"), default model `deepseek-v4-1-flash`, base `https://kenari.id/v1`, env `KENARI_API_KEY`. (`sdk/packages/llms/src/providers/providers.generated.ts` L1215-1227.) So catalog lags live Kenari the same way as models.dev. Custom endpoints in the registry have `modelsSourceUrl` + `discoveredModelIds` (discovery) - behavior UNVERIFIED.

### 2.6 Already lists Kenari?
YES (provider id `kenari`, "Kenari model provider from models.dev").

---

## 3. Roo Code

- DEAD: README of https://github.com/RooCodeInc/Roo-Code says "The Roo Code Extension was shut down on May 15th." Repo archived; last release v3.54.0 (2026-05-15); Open VSX `RooVeterinaryInc/roo-cline` 3.54.0. Apache-2.0. Points users to Zoo Code and Cline. A CLI `@roo-code/cli` (`roo`, `-k/--api-key`, `--provider`) existed; also unmaintained.
- No Kenari provider. Not worth targeting except as a legacy alias of Zoo (same file format).
- For completeness, mechanics are identical to Zoo (section 4): VS Code setting `roo-cline.autoImportSettingsPath`, SecretStorage key `roo_cline_config_api_config`.

---

## 4. Zoo Code (Roo fork; docs.zoocode.dev)

### 4.1 Version, distribution
- https://github.com/Zoo-Code-Org/Zoo-Code, Apache-2.0 (LICENSE is Apache 2.0). Latest GitHub release v3.86.0 (2026-10-03); Open VSX shows 3.87.100578 (2026-10-07, likely pre-release). Active (commit 2026-10-07).
- VS Code Marketplace `ZooCodeOrganization.zoo-code`; Open VSX `ZooCodeOrganization/zoo-code`. Docs: https://docs.zoocode.dev. A CLI exists in `apps/cli` (not examined in detail).

### 4.2 Where settings live
- Provider profiles: VS Code SecretStorage key `roo_cline_config_api_config` (JSON `{currentApiConfigName, apiConfigs{name:{id, apiProvider, ...}}, modeApiConfigs, migrations}`) (`src/core/config/ProviderSettingsManager.ts`, prefix constant kept from Roo). SecretStorage = OS keyring-encrypted blob in `state.vscdb` (`<UserData>/User/globalStorage/state.vscdb`, row `secret://{"extensionId":"ZooCodeOrganization.zoo-code","key":"roo_cline_config_api_config"}`); not safely writable externally. Global settings in globalState (same state.vscdb).
- VS Code user dirs: Linux `~/.config/Code/User`, macOS `~/Library/Application Support/Code/User`, Windows `%APPDATA%\Code\User`.

### 4.3 Supported external config: YES (auto-import)
- VS Code setting `zoo-code.autoImportSettingsPath` (string; abs path or `~/...`; read at activation; `src/utils/autoImportSettings.ts`, package.json L364). NOTE docs.zoocode.dev "settings-management" page still says `roo-cline.autoImportSettingsPath` - stale; the manifest says `zoo-code.`. Put it in user `settings.json`: `"zoo-code.autoImportSettingsPath": "~/.kenari/zoo-settings.json"`. Import also available manually (Settings > Import).
- Import semantics (`importSettingsFromPath`, lenient per-profile validation, MERGES into existing profiles, sets `currentApiConfigName`, warnings shown, never throws at activation).
- File schema (same as export):
  ```json
  {
    "providerProfiles": {
      "currentApiConfigName": "Kenari",
      "apiConfigs": {
        "Kenari": {
          "id": "kenari0001",
          "apiProvider": "kenari",
          "kenariApiKey": "kn-...",
          "kenariModelId": "glm-5-2"
        }
      },
      "modeApiConfigs": {}
    },
    "globalSettings": {}
  }
  ```
  Field names from `packages/types/src/provider-settings.ts` (`kenariModelId` L288; apiKey field `kenariApiKey` per `validate.ts`/`ApiHandlerOptions`). `id` is required by `providerSettingsWithIdSchema` (any unique string; the manager generates random ids). Keys are plaintext in the import file (docs warn). The file stays on disk afterwards, so delete it or keep chmod 600.
- Generic fallback if not using the `kenari` provider: `{"apiProvider":"openai","openAiBaseUrl":"https://kenari.id/v1","openAiApiKey":"kn-...","openAiModelId":"...","openAiCustomModelInfo":{"maxTokens":..,"contextWindow":..,"supportsImages":true,"supportsPromptCache":false,"supportsReasoningEffort":["low","medium","high"],"reasoningEffort":"medium"}}` (`modelInfoSchema` in `packages/types/src/model.ts`; "sane defaults" = 128k ctx, images true, maxTokens -1).
- Anthropic custom base: `{"apiProvider":"anthropic","anthropicBaseUrl":"https://kenari.id","apiKey":"kn-...","apiModelId":"..."}` (field names from Roo schema; Zoo shares them; UNVERIFIED for Zoo specifically).
- URI handler (`vscode://ZooCodeOrganization.zoo-code/...`): `/openrouter`, `/requesty`, `/auth/clerk/callback`, `/auth-callback` only.

### 4.4 CLI
`apps/cli` exists in repo (Roo-derived `--provider/--api-key` style CLI); not verified for Kenari. UNVERIFIED.

### 4.5 /v1/models handling
First-class Kenari handler `src/api/providers/kenari.ts` + fetcher `fetchers/kenari.ts` (added by @doedja, CHANGELOG #792/#793): base `https://kenari.id/v1` hard-coded (not user-overridable), fetches `GET /v1/models` (public). Parser keeps: `id`, `name`, `description`, `context_window|context_length` -> contextWindow, `max_output_tokens|max_tokens` -> maxTokens, `modalities.input` includes "image" -> supportsImages. Defaults when missing: maxTokens 32768, contextWindow 1_048_576, images false, `max_completion_tokens: info.maxTokens` sent. It does NOT read `tool_call`, `reasoning`, `reasoning_options`, so no reasoning-effort UI. Because live Kenari entries lack `max_output_tokens`, every model gets maxTokens 32768 (pitfall; fix = Kenari adds `max_output_tokens` to /v1/models). Default temperature 0.

### 4.6 Already lists Kenari? YES (provider `kenari`, label "Kenari"; docs page https://docs.zoocode.dev/providers/kenari; README mentions Kenari).

---

## 5. Continue (continue.dev)

### 5.1 Status
- https://github.com/continuedev/continue (Apache-2.0). README: "no longer actively maintained and is read-only"; "Final 2.0.0 Release" of VS Code ext, CLI and JetBrains plugin (removed telemetry and authentication). Last commits 2026-07-20; last releases `v2.0.0-vscode` (2026-06-19) and `v2.1.0-vscode` (prerelease same day). Open VSX `Continue/continue` 2.1.0 (2026-06-19). VS Code Marketplace `Continue.continue`.
- CLI npm `@continuedev/cli` bin `cn`: `latest` = 1.5.47 (2026-06-18) (README says CLI also got a 2.0.0; npm tag does not show it - UNVERIFIED).
- No Kenari provider. Given abandoned status, low priority but the config is trivial.

### 5.2 Storage
Plain YAML: `~/.continue/config.yaml` (`CONTINUE_GLOBAL_DIR` overrides the dir; Windows `%USERPROFILE%\.continue`). Workspace `.continue/` also read (agents/models blocks - UNVERIFIED path details). CLI: `cn --config ./file.yaml`, default `~/.continue/config.yaml`; secrets via `${{ secrets.NAME }}` (env). Docs: https://github.com/continuedev/continue/blob/main/docs/reference.mdx and docs/cli/configuration.mdx. Logs `~/.continue/logs/core.log`.

### 5.3 Custom provider schema
```yaml
name: Kenari
version: 1.0.0
schema: v1
models:
  - name: Kenari GLM 5.2
    provider: openai                     # OpenAI Chat Completions
    apiBase: https://kenari.id/v1
    model: glm-5-2
    apiKey: kn-...                       # or ${{ secrets.KENARI_API_KEY }}
    roles: [chat, edit, apply]
    capabilities: [tool_use, image_input]   # REQUIRED to enable Agent mode / images for non-OpenAI-named models
    defaultCompletionOptions:
      contextLength: 200000
      maxTokens: 16000
      reasoning: true                    # Anthropic 3.7+/some Ollama only per docs
    requestOptions:
      headers: {}
      extraBodyProperties: { reasoning_effort: high }   # only way to send effort via openai provider
  - name: Kenari Claude
    provider: anthropic
    apiBase: https://kenari.id            # Anthropic SDK appends /v1/messages (UNVERIFIED for Continue's code path)
    model: claude-sonnet-5
    apiKey: kn-...
```
Fields confirmed from reference.mdx: `name, provider, model, apiBase, apiKey, roles, capabilities (tool_use|image_input), defaultCompletionOptions{contextLength,maxTokens,temperature,topP,topK,stop,reasoning,reasoningBudgetTokens}, requestOptions{timeout,verifySsl,caBundlePath,proxy,headers,extraBodyProperties,noProxy,clientCertificate}`. No deep links or import command; file-based only.

### 5.4 Pitfalls
Tool-use autodetect for `provider: openai` is name-pattern based (`core/llm/toolSupport.ts`: `gpt-[4-9]`, `o[1-9]`, `codex`, gpt-oss, gemma, exaone...). Models like `glm-*`, `deepseek-*`, `claude-*` served through `provider: openai` are NOT detected as tool-capable, so set `capabilities: [tool_use, image_input]` explicitly (what the doc example does). Continue does not read context_length from /models; set `contextLength`.

---

## 6. Zed editor

### 6.1 Version, distribution, license
- https://github.com/zed-industries/zed, v1.22.0 stable (2026-09-30), v1.23.1-pre. Standalone editor (zed.dev, brew, apt/AUR etc.), not a VS Code extension. License mix GPL-3.0 (editor) / AGPL (server crates) / Apache-2.0 (some crates) - repo reports NOASSERTION.

### 6.2 Settings location
`~/.config/zed/settings.json` (macOS and Linux; Linux honors `$XDG_CONFIG_HOME`), Windows `%APPDATA%\Zed\settings.json`; project overrides `.zed/settings.json` (https://github.com/zed-industries/zed/blob/main/docs/src/configuring-zed.md). JSONC. API keys are NOT in settings.json: stored in the system keychain when entered in UI, or read from env vars.

### 6.3 External configuration: YES (settings.json + env var)
Docs: https://github.com/zed-industries/zed/blob/main/docs/src/ai/use-api-access.md (rendered at https://zed.dev/docs/ai/use-api-access).
- Env var for OpenAI-compatible providers is derived from the provider ID: upper snake + `_API_KEY`; provider id `kenari` => `KENARI_API_KEY`. Non-empty env vars take precedence over keychain. Env must be in Zed's process env (launch Zed from a shell, or set via launchd/systemd/desktop file); Zed read in the LOCAL process even for remote projects.
- OpenAI-compatible:
  ```json
  {
    "language_models": {
      "openai_compatible": {
        "kenari": {
          "api_url": "https://kenari.id/v1",
          "available_models": [
            {
              "name": "gpt-5-4-mini",
              "display_name": "GPT-5.4 mini",
              "max_tokens": 400000,
              "max_output_tokens": 128000,
              "max_completion_tokens": 128000,
              "reasoning_effort": "high",
              "capabilities": {
                "tools": true,
                "images": true,
                "parallel_tool_calls": true,
                "prompt_cache_key": false,
                "chat_completions": true,
                "interleaved_reasoning": false,
                "max_tokens_parameter": false
              }
            }
          ]
        }
      }
    }
  }
  ```
  Documented fields: `name, display_name, max_tokens (context window), max_output_tokens, reasoning_effort ("none|minimal|low|medium|high|xhigh|max"), capabilities.{tools(default true), images(false), parallel_tool_calls(false), prompt_cache_key(false), chat_completions(true; false => uses /responses), interleaved_reasoning(false), max_tokens_parameter(false)}`. (`max_completion_tokens` appears in older docs; not in the current page - treat UNVERIFIED.) Also `custom_headers` at provider level.
- Anthropic-compatible (new section; key name `anthropic_compatible`):
  ```json
  { "language_models": { "anthropic_compatible": { "Kenari": {
      "api_url": "https://kenari.id",
      "available_models": [ { "name": "claude-sonnet-5", "display_name": "Claude Sonnet 5",
         "max_tokens": 1000000, "max_output_tokens": 64000,
         "capabilities": { "tools": true, "images": true, "prompt_caching": false } } ] } } } }
  ```
  Env var generated from the provider key: `<PROVIDER_NAME>_API_KEY` (`Kenari` -> `KENARI_API_KEY`). Defaults: tools true, images false, prompt_caching false. The built-in `language_models.anthropic.api_url` override also exists (older, UNVERIFIED in current docs).
- Using Zed with external agent CLIs: `agent_servers` in settings.json (custom ACP agents: `{"my-agent":{"type":"custom","command":"...","args":["--acp"],"env":{}}}`) - e.g. `cline --acp`, `kilo acp`; those agents read their own config (sections 1/2). ACP Registry installs agents. Docs: https://github.com/zed-industries/zed/blob/main/docs/src/ai/external-agents.md. Note API access applies to Zed Agent, inline assistant, commit messages only; external agents use their own model config.
- No import/export, no deep links for provider config (UNVERIFIED for `zed://`), no CLI flags.

### 6.4 /models fetching
`openai_compatible` provider does NOT query /v1/models (source `crates/language_models/src/provider/open_ai_compatible.rs` only uses `available_models` from settings). So the CLI must generate the full `available_models` list from Kenari `/v1/models` (context_length -> max_tokens; tool_call -> capabilities.tools; modalities.input has image -> images; reasoning -> reasoning_effort). Provider settings UI supports the same fields. Zed's `Settings -> AI -> LLM Providers -> Add Provider`.

### 6.5 Already lists Kenari? No.

---

## 7. GitHub Copilot in VS Code (BYOK)

### 7.1 Version / distribution
VS Code 1.140.0 (2026-09-30; MIT, `microsoft/vscode`). Copilot Chat is now built into VS Code (`extensions/copilot` in the vscode repo); marketplace `GitHub.copilot-chat` legacy. Docs page (updated 2026-10-07): https://code.visualstudio.com/docs/agent-customization/language-models (source https://github.com/microsoft/vscode-docs/blob/main/docs/agent-customization/language-models.md). Blog: https://code.visualstudio.com/blogs/2026/06/18/byok-vscode

### 7.2 Where stored
- `chatLanguageModels.json` in the VS Code user data dir (and per profile): `<UserData>/User/chatLanguageModels.json`, `<UserData>/User/profiles/<profileId>/chatLanguageModels.json` (`src/vs/platform/userDataProfile/common/userDataProfile.ts`; JSON schema registered for `%APP_SETTINGS_HOME%/chatLanguageModels.json`). Linux `~/.config/Code/User/`, macOS `~/Library/Application Support/Code/User/`, Windows `%APPDATA%\Code\User\`; Insiders = `Code - Insiders`, VSCodium = `VSCodium`.
- API keys: property `apiKey` is a SECRET property. The UI stores the key in VS Code SecretStorage under `chat.lm.secret.<hash>` and writes `"apiKey": "${input:chat.lm.secret.<hash>}"` into the JSON. At resolve time (`languageModels.ts` `_resolveConfiguration` / `decodeSecretKey`) the value is treated as a secret REFERENCE: a literal `"kn-..."` in `apiKey` would be decoded as a key name and not resolve (my reading of the code; UNVERIFIED by running). External programs therefore cannot set a usable apiKey without writing to the OS keyring/state.vscdb.
- Deprecated `github.copilot.chat.customOAIModels` (settings.json) is replaced by the Custom Endpoint provider.

### 7.3 External configuration: partial (file, with key caveat)
Custom Endpoint schema (docs):
```json
[
  {
    "name": "Kenari",
    "vendor": "customendpoint",
    "apiKey": "${input:kenariApiKey}",
    "apiType": "chat-completions",
    "models": [
      {
        "id": "gpt-5-4-mini",
        "name": "GPT-5.4 mini",
        "url": "https://kenari.id/v1/chat/completions",
        "toolCalling": true,
        "vision": true,
        "maxInputTokens": 272000,
        "maxOutputTokens": 128000,
        "thinking": true,
        "supportsReasoningEffort": ["low","medium","high","xhigh"],
        "reasoningEffortFormat": "chat-completions",
        "requestHeaders": { "Authorization": "Bearer kn-LITERAL-OR-${apiKey}" }
      }
    ]
  }
]
```
- `apiType`: `chat-completions` (default) | `responses` | `messages` (provider or per model). URL resolution: if it already contains `/chat/completions`, `/responses` or `/messages` it is used as-is; otherwise path appended and `/v1` inserted if missing. For Anthropic Messages use `url: "https://kenari.id/v1/messages"` with `apiType: "messages"` (auth header `x-api-key` automatically).
- Model props: `id,name,url,apiType,toolCalling,vision,maxInputTokens,maxOutputTokens,contextWindow,editTools,thinking,streaming,zeroDataRetentionEnabled,supportsReasoningEffort[],reasoningEffortFormat(chat-completions|responses|messages),modelOptions{},requestHeaders{}`. Note maxInputTokens+maxOutputTokens = context window; `contextWindow` can replace maxInputTokens. Models without tool calling are hidden in the picker (agent needs tools).
- Key workaround for a file-only writer: put the credential in `requestHeaders` (`"Authorization": "Bearer kn-..."`; a well-known auth header suppresses the default one; `${apiKey}` token expands to the configured apiKey). Whether a provider without usable `apiKey` is accepted: UNVERIFIED; safest is to also supply a placeholder `apiKey`. Plaintext key in the JSON file is the trade-off (alternatively guide the user to the UI "Manage Language Models > Add Models > Custom Endpoint" for the key and let the CLI only write the `models` array).
- Enable in VS Code: command `Chat: Manage Language Models`. Agent Host sessions need `chat.agentHost.byokModels.enabled`. Copilot Business/Enterprise: org policy "Bring Your Own Language Model Key in VS Code" must be on. No GitHub sign-in/plan needed for BYOK chat. BYOK does NOT cover inline completions / semantic search / embeddings. Utility tasks (titles, commit msgs) need `chat.utilityModel` / `chat.utilitySmallModel` / `chat.byokUtilityModelDefault` when signed out.
- No `vscode://` config deep link documented; no CLI flag (the `code` CLI cannot add models). `chatLanguageModels.json` hot-reloads (restart if models don't appear, per docs tip).

### 7.4 /models handling
Provider-level `url` triggers discovery (`GET {url}/models`, reads `data` or `models`), BUT the Custom Endpoint provider does not override `resolveModelCapabilities`, so unknown models are skipped (`abstractLanguageModelChatProvider.ts` L173-185 `continue` when capabilities undefined) -> discovery effectively yields no usable models. Always write an explicit `models` array. UNVERIFIED by runtime test.

### 7.5 Kenari built-in? No (built-in providers: Azure, Anthropic, Gemini, OpenAI, OpenRouter, xAI, Ollama (deprecated builtin) etc.).

---

## 8. Cursor

### 8.1 Version / distribution
Proprietary (Anysphere) VS Code fork, https://cursor.com. Forum reports reference 3.17.19 (Aug 2026); changelog latest entry 2026-10-06 ("Remote control for local agents"). Not on Open VSX/marketplace. CLI: `cursor-agent` (Cursor CLI).

### 8.2 Storage
Settings > Models > API Keys UI; stored in Cursor's internal state (VS Code-style `state.vscdb`, `~/.config/Cursor/User/globalStorage/state.vscdb`, `~/Library/Application Support/Cursor/User/globalStorage/state.vscdb`, `%APPDATA%\Cursor\User\globalStorage\state.vscdb`) - exact keys UNVERIFIED, no public contract. Settings are also synced via the Cursor account, so external edits are fragile.

### 8.3 External config: effectively NO
No settings file, env var, deep link, or import for custom providers (docs https://cursor.com/docs/settings/api-keys: "Custom API keys only work with chat models. Tab completion continues using Cursor's built-in models"; supported: OpenAI, Anthropic, Google, Azure OpenAI, AWS Bedrock; ZDR does not apply to BYOK). The CLI should only print manual instructions: Settings > Models > API Keys > enable "OpenAI API Key", paste key, enable "Override OpenAI Base URL" = `https://kenari.id/v1`, "+ Add model" with Kenari model ids.

### 8.4 Known limits / pitfalls (cite)
- Cursor staff (2025-12-28): "Custom API keys only work with standard chat models. Agent mode requires specialized models and features that are fully supported only for official providers." https://forum.cursor.com/t/agent-mode-in-byok/147497
- Agent mode with Override Base URL sent requests lacking `model` ("model is required") on 3.3.12; reported fixed 2026-07-08: https://forum.cursor.com/t/gent-mode-with-openai-base-url-override-sends-request-without-model-model-is-required/160070
- 3.17.19 (Aug 2026): custom model ids need the "Use OpenAI API Key" toggle ON (pasting key and enabling toggle are separate; base-URL override only applies while the key is active); a Free "named-models gate" rate-limit issue on Pro remained open: https://forum.cursor.com/t/pro-override-base-url-custom-models-fail-in-agent-bad-model-name-free-named-models-gate-3-17-19/169438
- Base URL override is global to the OpenAI key slot (affects all OpenAI-slot models); agent-mode requests use the OpenAI Responses-style format on some versions (third-hand: OpenRouter has a dedicated `/api/v1/cursor` endpoint for this, https://openrouter.ai/docs/cookbook/coding-agents/cursor-integration). Kenari supports both Chat Completions and Responses at /v1, which helps. Tab, Auto, Composer models, background/cloud agents ignore BYOK.
- Anthropic custom base URL: not supported (feature request https://forum.cursor.com/t/add-custom-base-url-for-anthropic-and-gemini-models/104376).
- cursor-agent CLI: no BYOK. Staff 2026-01-17: "Cursor CLI doesn't support BYOK with your own provider API keys yet"; users still asking Mar-Aug 2026: https://forum.cursor.com/t/can-i-use-provider-api-keys-with-cursor-cli-agent/149158

### 8.5 Kenari built-in? No.

---

## 9. Windsurf (now Devin Desktop)

- Windsurf was renamed Devin Desktop on 2026-06-02 (Cognition); same IDE, settings ported; `surf`/`windsurf` commands kept in `~/.codeium/windsurf/bin/`. Docs moved from docs.windsurf.com to https://docs.devin.ai/desktop/ ; FAQ: https://docs.devin.ai/desktop/devin-desktop-faq.md . Proprietary VS Code fork; has an Open VSX-style extension marketplace.
- BYOK: the Devin Desktop docs index (https://docs.devin.ai/_llms/en/desktop.md, 101 pages) lists no BYOK / custom-endpoint page; models page is credits/pricing only. A 2026-05 third-party article (https://ofox.ai/zh/blog/windsurf-ai-ide-cascade-api-configuration-guide-2026/) states native BYOK = Anthropic keys only (Claude 4 Sonnet/Opus), "no Base URL input box". => custom OpenAI-compatible provider NOT supported natively (UNVERIFIED against the current UI; one search snippet claimed a "Custom API" field exists - treat as unreliable).
- Practical route: install Kilo Code / Cline / Zoo Code extension from Open VSX inside Windsurf and configure through those (their file-based config works regardless of host editor). Kilo Code's VS Code ext is on Open VSX (7.8.7).
- Devin CLI / Devin Local exist (ACP-capable); custom provider support for them UNVERIFIED/not researched.
- Kenari built-in? No.

---

## 10. JetBrains AI Assistant and Junie

### 10.1 AI Assistant (IDE plugin)
- Version 2026.2 (help page dated 2026-08-04): https://www.jetbrains.com/help/ai-assistant/bring-your-own-key-byok.html ; settings reference: https://www.jetbrains.com/help/ai-assistant/settings-reference-providers-and-api-keys.html . Proprietary plugin bundled with JetBrains IDEs.
- BYOK supported (no JetBrains AI subscription required): providers Anthropic, Google (incl. Vertex), OpenAI, OpenAI-compatible, LM Studio, Ollama. Settings path: `Settings | Tools | AI Assistant | Providers & API keys`. OpenAI-compatible fields: Base URL (URL field), API key, Model, plus a "Tool calling" toggle; "Test Connection" button; model assignment for Core features / Instant helpers, context window default 64k, "Model context" and "Max output tokens" for completion config. Features: AI Chat and agent integration (per docs).
- External configuration: none documented (UI-only; settings stored in IDE config XML + PasswordSafe - storage location not documented, UNVERIFIED). No env vars / import / deep links. So the CLI can only print instructions (Base URL `https://kenari.id/v1`, key, model).
- Kenari built-in? No.

### 10.2 Junie (agent; CLI + IDE plugin)
- Junie CLI: install `curl -fsSL https://junie.jetbrains.com/install.sh | bash` (Windows PowerShell script); repo https://github.com/JetBrains/junie (license NOASSERTION; releases numbered 3688.1 on 2026-10-07). Docs https://junie.jetbrains.com/docs/ .
- BYOK in CLI: `/account` or "Use your own API key": OpenAI, Anthropic, Google, xAI, OpenRouter, GitHub Copilot (OAuth). Env vars/flags: `JUNIE_OPENAI_API_KEY (--openai-api-key)`, `JUNIE_ANTHROPIC_API_KEY`, `JUNIE_GOOGLE_API_KEY`, `JUNIE_GROK_API_KEY`, `JUNIE_OPENROUTER_API_KEY`, `JUNIE_LITELLM_URL (--litellm-url)` + `JUNIE_LITELLM_API_KEY`, `JUNIE_MODEL`, `JUNIE_API_KEY (-a)` (https://junie.jetbrains.com/docs/environment-variables.html). No built-in base-URL override for the OpenAI key.
- Custom LLM profiles (the supported route for Kenari): https://junie.jetbrains.com/docs/custom-llm-models.html . File: `$JUNIE_HOME/models/<profile>.json` (default `JUNIE_HOME=~/.junie`) or project `.junie/models/<profile>.json`; profile id = filename. CLI flags `--model-default-locations`, `--model-location <path>`; select with `junie --model custom:<profile>` or `/model` (Custom tab). Schema: `id`(req, model id), `baseUrl`(req, FULL endpoint URL incl. path, e.g. `/v1/chat/completions`), `apiType`(req: `OpenAICompletion` | `OpenAIResponses` | `Google` | `Anthropic`), `displayName, providerName, apiKey (supports "${ENV_VAR}", missing var = load failure; literals ok), extraHeaders{}, extraBody{} (deep-merged into request), temperature, maxContextLength, primaryModel{...}, fasterModel{...}` (role overrides). Example for Kenari:
  ```json
  {
    "id": "gpt-5-4-mini",
    "displayName": "Kenari GPT-5.4 mini",
    "providerName": "Kenari",
    "baseUrl": "https://kenari.id/v1/chat/completions",
    "apiType": "OpenAICompletion",
    "apiKey": "${KENARI_API_KEY}",
    "maxContextLength": 400000,
    "fasterModel": { "id": "deepseek-v4-1-flash" }
  }
  ```
  Anthropic variant: `"baseUrl": "https://kenari.id/v1/messages", "apiType": "Anthropic"` (full endpoint URL expected - the docs' examples all give the full path; Anthropic path form UNVERIFIED). Junie also reads `~/.junie/config.json` and `.junie/config.json`; MCP in `~/.junie/mcp/mcp.json`.
- Junie IDE plugin: docs state it is powered by the JetBrains AI service; no BYOK/custom endpoint mentioned (https://junie.jetbrains.com/docs/junie-ide-plugin.html). UNVERIFIED for newer builds.
- Also mentioned: JetBrains IDEs can run ACP agents (cline `--acp`, kilo `acp`, Junie) via the AI chat's agent integration (Windsurf FAQ links a JetBrains ACP guide).
- Kenari built-in? No.

---

## Cross-cutting recommendations for `kenari` CLI

1. File/env-writable, no secrets in keyring: Kilo (auth.json + kilo.jsonc), Cline (`cline auth` or providers.json), Continue (config.yaml), Zed (settings.json + env KENARI_API_KEY), Junie (models/*.json with `${KENARI_API_KEY}`), Zoo (auto-import JSON, needs one-time VS Code setting `zoo-code.autoImportSettingsPath`).
2. Semi-writable: VS Code Copilot `chatLanguageModels.json` (models array yes; apiKey is a SecretStorage reference, so use `requestHeaders.Authorization` or have the user paste the key once).
3. Manual-instructions only: Cursor, JetBrains AI Assistant, Windsurf/Devin Desktop (suggest installing Kilo/Cline from Open VSX).
4. Because Cline/Kilo/OpenCode resolve Kenari from models.dev/bundled catalogs (60 models vs 101 live; catalogs also lack models added after the last refresh), the CLI should write explicit model overrides (limit, modalities incl. `file`->`pdf`, tool_call, reasoning variants) generated from live `/v1/models` where the harness allows it (Kilo `provider.kenari.models`, Zed `available_models`, Copilot `models`, Continue `capabilities`/`contextLength`, Junie `maxContextLength`).
5. Kenari `/v1/models` improvements that would help harnesses: add `name`, `max_output_tokens` (Zoo reads it; otherwise defaults to 32768), `reasoning_options`; Zoo/Kilo UI fetchers ignore `tool_call`/`reasoning`.
6. Anthropic Messages base URL differs per harness: Kilo `@ai-sdk/anthropic` wants `https://kenari.id/v1`; Zed `anthropic_compatible.api_url` wants `https://kenari.id` (it appends /v1/messages per docs); Copilot/Junie want the full `https://kenari.id/v1/messages`.
7. Roo Code is shut down (skip, or alias to Zoo); Continue is archived/read-only (support but low priority).

## Source index
- Kilo: https://github.com/Kilo-Org/kilocode (packages/kilo-docs/pages/{ai-providers/openai-compatible.md, code-with-ai/agents/custom-models.md, getting-started/settings/index.md}; packages/kilo-vscode/src/shared/{custom-provider.ts,fetch-models.ts}; packages/opencode/src/kilocode/config/sources.ts); npm @kilocode/cli; https://open-vsx.org/extension/kilocode/Kilo-Code; models.dev https://models.dev/api.json (provider `kenari`)
- Cline: https://github.com/cline/cline (docs/getting-started/config.mdx, docs/cli/cli-reference.mdx, docs/provider-config/openai-compatible.mdx, apps/cli/src/commands/auth.ts, sdk/packages/core/src/services/llms/provider-settings.ts, sdk/packages/llms/src/providers/providers.generated.ts, apps/vscode/src/services/uri/SharedUriHandler.ts, CHANGELOG.md); npm `cline`
- Roo: https://github.com/RooCodeInc/Roo-Code (README shutdown notice; src/core/config/importExport.ts; packages/types/src/{provider-settings,model}.ts)
- Zoo: https://github.com/Zoo-Code-Org/Zoo-Code (src/api/providers/{kenari.ts,fetchers/kenari.ts}, packages/types/src/providers/kenari.ts, src/utils/autoImportSettings.ts, src/package.json), https://docs.zoocode.dev/providers/kenari , https://docs.zoocode.dev/features/settings-management
- Continue: https://github.com/continuedev/continue (README, docs/reference.mdx, docs/cli/configuration.mdx, core/llm/toolSupport.ts, core/util/paths.ts); npm @continuedev/cli
- Zed: https://github.com/zed-industries/zed/blob/main/docs/src/ai/use-api-access.md , .../external-agents.md , .../configuring-zed.md ; crates/language_models/src/provider/open_ai_compatible.rs
- VS Code: https://code.visualstudio.com/docs/agent-customization/language-models ; https://github.com/microsoft/vscode (src/vs/workbench/contrib/chat/common/languageModels.ts, src/vs/platform/userDataProfile/common/userDataProfile.ts, extensions/copilot/src/extension/byok/vscode-node/{customEndpointProvider.ts,abstractLanguageModelChatProvider.ts})
- Cursor: https://cursor.com/docs/settings/api-keys ; forum threads cited inline; https://cursor.com/changelog
- Windsurf/Devin Desktop: https://docs.devin.ai/desktop/devin-desktop-faq.md ; https://docs.devin.ai/_llms/en/desktop.md ; https://ofox.ai/zh/blog/windsurf-ai-ide-cascade-api-configuration-guide-2026/
- JetBrains: https://www.jetbrains.com/help/ai-assistant/bring-your-own-key-byok.html ; https://www.jetbrains.com/help/ai-assistant/settings-reference-providers-and-api-keys.html ; https://junie.jetbrains.com/docs/{byok.html,custom-llm-models.html,environment-variables.html,junie-cli.html,junie-ide-plugin.html}
