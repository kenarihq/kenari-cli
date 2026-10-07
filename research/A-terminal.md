# Terminal harnesses: how to point them at Kenari (research as of 2026-10-07)

Method: GitHub releases API + npm/PyPI registries for versions; shallow clones of each repo (HEAD of default branch on 2026-10-07) for docs and source; models.dev / models.opencode.ai / catwalk live JSON for catalog questions. "UNVERIFIED" = not confirmed in source/docs I read. Source files are cited as repo paths (all at default-branch HEAD on 2026-10-07).

Kenari facts used throughout: OpenAI Chat+Responses at `https://kenari.id/v1`; Anthropic Messages root `https://kenari.id` (client appends `/v1/messages`); `GET https://kenari.id/v1/models` (extra fields `context_length`, `modalities.input`, `reasoning`, `reasoning_options`, `tool_call`); keys `kn-...`.

## 0. Cross-cutting finding: Kenari is already in models.dev

`https://models.dev/api.json` (fetched 2026-10-07) contains provider id `kenari`: `{"env":["KENARI_API_KEY"],"npm":"@ai-sdk/openai-compatible","api":"https://kenari.id/v1","name":"Kenari","doc":"https://kenari.id/docs"}` with 60 models (example: `gpt-5-4-mini`, `gpt-5-6-luna`, `gemma-4-31b-it`), each with `attachment`, `reasoning`, `reasoning_options` (effort values), `tool_call`, `modalities`, `limit.{context,input,output}`, `cost` (all 0). Source: https://github.com/anomalyco/models.dev/tree/dev/providers/kenari and https://models.dev/api.json . `https://models.opencode.ai/api.json` (what OpenCode actually fetches) also has `kenari` with `env: ["KENARI_API_KEY"]`.

Built-in-awareness summary:

| Harness | Knows Kenari already? |
|---|---|
| OpenCode | YES (models.opencode.ai mirror of models.dev; auto-enabled when `KENARI_API_KEY` is set) |
| Crush | NO (catwalk `https://catwalk.charm.sh/v2/providers` has 41 providers, no kenari) |
| pi | NO (bundled catalog + pi.dev overlay only for built-in providers; grep of repo: no kenari) |
| Aider | NO (litellm metadata) |
| Goose | Partial: `crates/goose-provider-types/src/canonical/data/provider_metadata.json` lists `kenari` (60 models) as canonical metadata, but there is no bundled declarative provider JSON for it (`crates/goose-providers/src/declarative/definitions/` has no kenari). How the metadata is consumed for a custom provider: UNVERIFIED (there is a `catalog_provider_id` field on custom providers; setting it to `kenari` may pull context/cost, UNVERIFIED) |
| Qwen Code | NO named provider; has a models.dev-derived snapshot catalog keyed by model id (infers context window and input modalities); Kenari ids like `gpt-5-4-mini` may not match, so set explicit `generationConfig` |
| Gemini CLI | N/A (Gemini wire protocol only) |
| Hermes | NO provider named kenari (repo grep clean); but custom provider `catalog_provider:` accepts a models.dev id, so `catalog_provider: kenari` should inherit metadata (documented, not tested) |
| OpenClaw | NO (repo grep clean except an i18n file) |

---

## 1. OpenCode

- **Version**: v1.18.35, published 2026-10-06T20:18Z. https://github.com/anomalyco/opencode/releases/tag/v1.18.35 (repo moved from `sst/opencode`; GitHub API redirects). npm `opencode-ai@1.18.35` (2026-10-06).
- **Install** (`packages/web/src/content/docs/index.mdx`): `curl -fsSL https://opencode.ai/install | bash`; `npm install -g opencode-ai`; `brew install anomalyco/tap/opencode`; `paru -S opencode-bin`; `choco install opencode`; `scoop install opencode`; `mise use -g github:anomalyco/opencode`; `docker run -it --rm ghcr.io/anomalyco/opencode`. Binary: `opencode`. License: MIT.
- **Config files / precedence** (https://github.com/anomalyco/opencode/blob/dev/packages/web/src/content/docs/config.mdx ; code `packages/opencode/src/config/config.ts`): JSON or JSONC. Merged (not replaced), low to high: remote `.well-known/opencode` -> global `~/.config/opencode/opencode.json` (also `config.json`, `opencode.jsonc`) -> `OPENCODE_CONFIG` file -> project `opencode.json` (walks up to git root) -> `.opencode/` dirs -> `OPENCODE_CONFIG_CONTENT` inline JSON -> managed system files (`/Library/Application Support/opencode/` macOS) -> macOS MDM. Global dir uses xdg-basedir (`packages/core/src/global.ts`): `$XDG_CONFIG_HOME/opencode` or `~/.config/opencode` (also on Windows: `%USERPROFILE%\.config\opencode`). TUI settings separate: `tui.json`.
- **Custom provider snippet** (provider docs: `.../providers.mdx` "Custom provider"; schema https://opencode.ai/config.json `ProviderConfig`):
```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "provider": {
    "kenari": {
      "npm": "@ai-sdk/openai-compatible",      // Chat Completions. Use "@ai-sdk/openai" for /v1/responses; "@ai-sdk/anthropic" for Messages
      "name": "Kenari",
      "options": {
        "baseURL": "https://kenari.id/v1",
        "apiKey": "{env:KENARI_API_KEY}",
        "headers": {}
      },
      "models": {
        "gpt-5-4-mini": {
          "name": "GPT-5.4 mini",
          "attachment": true,                  // image/file attach capability flag
          "reasoning": true,
          "tool_call": true,                   // defaults to true for custom models
          "temperature": true,
          "modalities": { "input": ["text","image"], "output": ["text"] },  // enum text|audio|image|video|pdf
          "limit": { "context": 400000, "input": 272000, "output": 128000 },
          "cost": { "input": 0, "output": 0, "cache_read": 0, "cache_write": 0 },
          "interleaved": false,                // or "reasoning_content" etc.
          "variants": { "high": {}, "xhigh": {}, "low": { "disabled": true } },  // reasoning-effort variants
          "options": {},                       // extra provider options merged into requests
          "headers": {},
          "provider": { "npm": "@ai-sdk/openai", "api": "https://kenari.id/v1" } // per-model override of npm/api
        }
      }
    }
  },
  "model": "kenari/gpt-5-4-mini"
}
```
  Per-model fields in schema: id, name, family, release_date, attachment, reasoning, temperature, tool_call, interleaved, cost{input,output,cache_read,cache_write,context_over_200k}, limit{context,input,output}, modalities{input,output}, experimental, status, provider{npm,api}, options, headers, variants. Anthropic variant: second provider entry with `"npm":"@ai-sdk/anthropic"` and `baseURL` `https://kenari.id/v1` (AI SDK anthropic package appends `/messages`; UNVERIFIED for Kenari, AI SDK behaviour from memory).
- **API key from env/file**: `{env:VAR}` and `{file:path}` substitution anywhere in config text (config.mdx "Env vars"; implemented in `packages/opencode/src/config/variable.ts`: `/\{env:([^}]+)\}/`). Also `/connect` -> stored in `~/.local/share/opencode/auth.json` (`Global.Path.data`, xdg data dir).
- **Per-process overrides** (https://github.com/anomalyco/opencode/blob/dev/packages/web/src/content/docs/cli.mdx "Environment variables"): `OPENCODE_CONFIG=/path/file.json` (loaded between global and project); `OPENCODE_CONFIG_CONTENT='{...json...}'` (inline, loaded after project, verified in `config.ts` ~L482); `OPENCODE_CONFIG_DIR`; `OPENCODE_DISABLE_MODELS_FETCH`; `OPENCODE_MODELS_URL`, `OPENCODE_MODELS_PATH` (custom models catalog source). When any of `OPENCODE_CONFIG`/`OPENCODE_CONFIG_DIR`/`OPENCODE_CONFIG_CONTENT` is set, OpenCode does NOT seed `~/.config/opencode/opencode.json` (`loadGlobal` in `config.ts`). `XDG_CONFIG_HOME`/`XDG_DATA_HOME` relocate config/auth wholesale. CLI: `opencode -m kenari/<model>`, `opencode run -m ...`. No base-URL flag; use config content.
- **Built-in knowledge**: YES via models.dev, so the zero-config path is simply `KENARI_API_KEY=kn-... opencode -m kenari/<id>` (env list in the provider's `env` array makes it enabled; `packages/opencode/src/provider/provider.ts` checks `input.env.some(item => env[item])`). Catalog refreshed from `https://models.opencode.ai/api.json` every 60 min, cached in `~/.cache/opencode/models.json` (`packages/core/src/models-dev.ts`).
- **Dynamic /v1/models**: NO for custom providers (no discovery code except gitlab workflow models). Models come from models.dev or from your `models` map. Capability defaults for config-defined custom models (`provider.ts` ~L1560-1600): `attachment=false`, `input.image=false` (only text true), `reasoning=false`, `temperature=false`, `toolcall=true`, `limit.context=0`, `limit.output=0`. Pitfall: omitting `modalities`/`attachment`/`limit` yields a no-image, zero-context model (context bar/compaction broken). Reasoning effort variants come from models.dev `reasoning_options` (`transform.ts reasoningVariants`) when the model is catalog-known; for config models without `variants` they are derived from `reasoning`+npm package heuristics, so supply explicit `variants` if needed. `interleaved` is auto-set only for deepseek ids on openai-compatible.
- **Auth storage**: `~/.local/share/opencode/auth.json`; MCP auth in `mcp-auth.json` same dir.

---

## 2. Crush (charmbracelet/crush)

- **Version**: v0.97.1, 2026-09-29T11:57Z. https://github.com/charmbracelet/crush/releases . Binary `crush`. License: FSL-1.1-MIT (Functional Source License, converts to MIT; `LICENSE.md`). 
- **Install** (README): `brew install charmbracelet/tap/crush`; `npm install -g @charmland/crush`; `winget install charmbracelet.crush`; scoop (charm bucket); `nix run github:numtide/nix-ai-tools#crush`; NUR; pkg; Go.
- **Config format changed**: primary config is now `crushrc`, a Bash script with builtins (`provider add`, `model add`, `option`, `permissions`, `mcp add`, `source`). Legacy JSON (`crush.json` / `.crush.json`) still supported but deprecated, no new features. Docs: https://github.com/charmbracelet/crush/blob/main/docs/config/README.md and README "Configuration".
  - Precedence (docs): `./.crushrc` > `./crushrc` > `$XDG_CONFIG_HOME/crush/crushrc` (`~/.config/crush/crushrc`; Windows `%USERPROFILE%\.config\crush\crushrc`). Same dirs for JSON; everything found is merged, project over global, crushrc over JSON in same dir. Code order (`internal/config/load.go lookupConfigs`): systemConfigPath, GlobalConfig(), crushrc sibling, GlobalConfigData() (machine state JSON `~/.local/share/crush/crush.json`, Windows `%LOCALAPPDATA%\crush\crush.json`), then project files.
- **Custom provider**, crushrc form (README "Custom Providers"; flags from docs/config/README.md):
```bash
provider add kenari --type openai-compat \
  --name "Kenari" \
  --base-url "https://kenari.id/v1" \
  --api-key "$KENARI_API_KEY" \
  --discover-models true
model add kenari/gpt-5-4-mini --name "GPT-5.4 mini" \
  --context-window 400000 --default-max-tokens 128000 \
  --can-reason true --supports-images true \
  --reasoning-effort medium \
  --price-input 0 --price-output 0 --price-cache-create 0 --price-cache-hit 0
model large kenari/gpt-5-4-mini --reasoning-effort high
model small kenari/gpt-5-4-mini
# Anthropic wire (Messages):
provider add kenari-anthropic --type anthropic --base-url "https://kenari.id" --api-key "$KENARI_API_KEY"
```
  Anthropic base URL: fantasy's Anthropic client default is `https://api.anthropic.com` (no `/v1`) so use `https://kenari.id`; README example shows `.../v1` (conflicting; which works for Kenari UNVERIFIED). Provider `--type`: openai, openai-compat, anthropic, openrouter, vercel, google, azure, bedrock, ... (schema.json). `openai` = real OpenAI-style routing (Responses-capable); `openai-compat` = other providers. Responses API for a custom compat provider: UNVERIFIED.
  Legacy JSON equivalent (schema `https://charm.land/crush.json`, `schema.json`):
```json
{ "providers": { "kenari": { "type": "openai-compat", "base_url": "https://kenari.id/v1", "api_key": "$KENARI_API_KEY",
  "discover_models": true,
  "models": [ { "id": "gpt-5-4-mini", "name": "GPT-5.4 mini", "context_window": 400000, "default_max_tokens": 128000,
     "can_reason": true, "reasoning_levels": ["low","medium","high"], "default_reasoning_effort": "medium",
     "supports_attachments": true, "cost_per_1m_in": 0, "cost_per_1m_out": 0, "cost_per_1m_in_cached": 0, "cost_per_1m_out_cached": 0 } ] } },
  "models": { "large": { "provider": "kenari", "model": "gpt-5-4-mini" } } }
```
  Provider-level extras: `extra_headers`, `extra_body` (openai-compat only), `provider_options`, `system_prompt_prefix`, `flat_rate`.
- **Key from env**: `$VAR`, `${VAR}`, `${VAR:-default}`, `$(command)` expansion via embedded shell (`internal/config/resolve.go`); in crushrc it is plain bash. In JSON only selected string fields (api_key, urls, headers, mcp/lsp commands) are shell-expanded. Also well-known env vars auto-enable built-in providers (list in README), but none for Kenari.
- **Per-process overrides**: `CRUSH_GLOBAL_CONFIG=<dir>` (a DIRECTORY; `GlobalConfig()` = `<dir>/crush.json`, crushrc sibling `<dir>/crushrc`; code `load.go`), `CRUSH_GLOBAL_DATA=<dir>` (where `crush.json` state lives), `CRUSH_CACHE_DIR`, `CRUSH_SKILLS_DIR`, `CRUSH_DISABLE_PROVIDER_AUTO_UPDATE`, `CRUSH_DISABLE_DEFAULT_PROVIDERS`. Flags: `-c/--cwd`, `-D/--data-dir`, `-d`, `-y/--yolo`, `-s/--session`, `-C/--continue`; `crush run -m provider/model --small-model --reasoning-effort`. No inline-config env var and no `--config` flag. Project crushrc/crush.json still merge on top, so a per-process override should use `CRUSH_GLOBAL_CONFIG` + `CRUSH_GLOBAL_DATA` pointing at a temp dir (project files in cwd can still override). Crush also has a client/server architecture (`internal/cmd/server.go`); env must reach the server process (UNVERIFIED how it behaves if a server is already running).
- **Built-in Kenari knowledge**: none (catwalk). Catalog refresh from catwalk can be disabled.
- **Dynamic /v1/models**: YES for custom providers (`internal/discover/discover.go`): auto when `models` is empty and `discover_models` not false, or merged when `discover_models: true` (3 s timeout; user-declared models win). It reads ONLY `data[].id`; everything else (context_length, modalities, reasoning) is ignored for generic openai-compat (enrichers exist only for litellm, llamacpp, lmstudio, ollama, omlx). Pitfall: discovered models have zero context window/max tokens/no attachments/no reasoning, so declare Kenari models explicitly (generate from /v1/models) rather than rely on discovery. Image support is only `supports_attachments`/`--supports-images`.
- **Auth/login storage**: provider keys entered via ctrl+l are written to the data-dir JSON (`~/.local/share/crush/crush.json`); `crush login` for OAuth providers (hyper/copilot).

---

## 3. pi (badlogic -> earendil-works/pi, `pi-mono`)

- **Version**: `@earendil-works/pi-coding-agent` 1.0.4, npm published 2026-10-05T21:51Z; GitHub release v1.0.4 2026-10-05T22:03Z. https://github.com/earendil-works/pi/releases/tag/v1.0.4 (repo renamed from `badlogic/pi-mono`). Old package `@mariozechner/pi-coding-agent` is deprecated at 0.73.1 ("please use @earendil-works/pi-coding-agent instead"). Binary `pi`. License MIT. Node >= 22.19.
- **Install** (`packages/coding-agent/README.md`): `curl -fsSL https://pi.dev/install.sh | sh`; Windows `powershell -c "irm https://pi.dev/install.ps1 | iex"`; `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`; Nix `github:earendil-works/pi/stable`.
- **Config** (`packages/coding-agent/docs/configuration.md`): agent dir `~/.pi/agent` (override `PI_CODING_AGENT_DIR`; same on all OSes, home-relative). Files: `settings.json`, `models.json`, `auth.json`, `keybindings.json`, `mcp.json`, extensions/skills/prompts/themes. Project: `.pi/settings.json`, `.pi/mcp.json` etc. (loaded after project-trust). `models.json` is user-level only (no project models.json documented). Format JSON (comments stripped by `stripJsonComments`). `/model` reloads it.
- **Custom provider** (`docs/models.md` "Configure a compatible endpoint"; schema `packages/coding-agent/src/core/model-config.ts`):
```json
{
  "providers": {
    "kenari": {
      "name": "Kenari",
      "baseUrl": "https://kenari.id/v1",
      "api": "openai-completions",
      "apiKey": "$KENARI_API_KEY",
      "headers": {},
      "models": [
        {
          "id": "gpt-5-4-mini",
          "name": "GPT-5.4 mini",
          "reasoning": true,
          "thinkingLevelMap": { "off": "none", "minimal": null, "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh", "max": null },
          "input": ["text", "image"],
          "contextWindow": 400000,
          "maxTokens": 128000,
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
          "inputLimits": { "images": { "resize": { "maxWidth": 2000, "maxHeight": 2000, "maxBytes": 4718592, "jpegQuality": 80 } } },
          "samplingParams": {}, "samplingParamsByThinkingLevel": {},
          "compat": { "supportsDeveloperRole": false, "maxTokensField": "max_completion_tokens" }
        }
      ]
    },
    "kenari-claude": { "baseUrl": "https://kenari.id", "api": "anthropic-messages", "apiKey": "$KENARI_API_KEY", "models": [ { "id": "claude-...", "input": ["text","image"], "reasoning": true } ] }
  }
}
```
  `api` values (KnownApi in `packages/ai/src/types.ts`): `openai-completions`, `openai-responses`, `anthropic-messages`, `google-generative-ai`, `mistral-conversations`, `bedrock-converse-stream`, ... Anthropic SDK is given `baseURL: model.baseUrl` with built-in default `https://api.anthropic.com` (no /v1), so Kenari Anthropic base is `https://kenari.id`. Defaults (`provider-composer.ts`): `reasoning=false`, `input=["text"]`, `contextWindow=128000`, `maxTokens=16384`, `cost=0`. `modelOverrides` adjusts built-in/extension models. `api` required at provider or model level. Valid `input` values only `text|image`. `thinkingLevelMap`: pi level -> provider value, `null` = unsupported.
- **Key from env**: `apiKey`/header values: `$NAME`, `${NAME}`, literal, or leading `!command` (run at request time, not cached); `$$` literal `$`. Credential precedence: runtime `--api-key` > `auth.json` > models.json `apiKey` > provider env var (docs/models.md).
- **Per-process overrides**: `PI_CODING_AGENT_DIR=/tmp/x` (moves settings, models.json, auth.json, sessions together, so create the dir with just a models.json; `PI_CODING_AGENT_SESSION_DIR` separately); CLI `--provider <p> --model <pattern>[:thinking]`, `--api-key <key>` (non-persistent; requires --model/--models), `--thinking <level>`, `--models`, `--list-models`; `-e/--extension <path>` loads an extension for this process only (can `pi.registerProvider()` with `refreshModels` for dynamic discovery; docs/custom-provider.md), `-ne` disables others; `PI_OFFLINE`, `PI_SKIP_VERSION_CHECK`, `PI_TELEMETRY`. No inline-JSON models env var.
- **Built-in Kenari**: no. Catalog is bundled `models.generated.ts` plus pi.dev overlay (`remote-catalog-provider.ts`, fetched per built-in provider id) with no kenari.
- **Dynamic /v1/models**: NOT from models.json. Only via a provider extension with `refreshModels`. Capabilities for models.json entries are exactly what you declare (defaults above), so image input must be `input:["text","image"]` or images are not sent.
- **Auth storage**: `<agent-dir>/auth.json` (`/login`, `/logout`, `pi auth ...`).

---

## 4. Aider

- **Version**: PyPI `aider-chat` 0.86.2 uploaded 2026-02-12 (latest). Latest GitHub release tag v0.86.0 (2025-08-09). Repo HEAD says `0.86.3.dev`, last commit 2026-05-22 (maintenance is slow). Requires Python >=3.10,<3.13. Binary `aider`. License Apache-2.0.
- **Install** (`aider/website/docs/install.md`): `python -m pip install aider-install && aider-install`; `uv tool install --force --python python3.12 --with pip aider-chat@latest`; `pipx install aider-chat`; one-liners `curl -LsSf https://aider.chat/install.sh | sh`.
- **Config**: `.aider.conf.yml` (YAML) searched in home, git root, cwd, loaded in that order, later wins; `--config <file>` loads ONLY that file (`docs/config/aider_conf.md`). Also `.env` (home, git root, cwd; `--env-file`), env vars `AIDER_<OPTION>` for every flag. Model metadata `.aider.model.metadata.json` (home, repo root, cwd, or `--model-metadata-file`), model settings `.aider.model.settings.yml` (`--model-settings-file`). Same on all OSes (home-relative).
- **OpenAI-compatible** (`docs/llms/openai-compat.md`):
```bash
export OPENAI_API_BASE=https://kenari.id/v1
export OPENAI_API_KEY=$KENARI_API_KEY
aider --model openai/gpt-5-4-mini     # prefix openai/ is required
# equivalent flags: --openai-api-base https://kenari.id/v1 --openai-api-key "$KENARI_API_KEY"
# generic: --set-env KEY=VAL ; --api-key provider=key (writes provider-specific env)
```
  Model metadata file (litellm schema; key must be prefixed `openai/<id>`; `litellm_provider` should match prefix):
```json
{ "openai/gpt-5-4-mini": { "max_input_tokens": 272000, "max_output_tokens": 128000, "max_tokens": 128000,
  "input_cost_per_token": 0, "output_cost_per_token": 0, "litellm_provider": "openai", "mode": "chat",
  "supports_vision": true, "supports_function_calling": true, "supports_reasoning": true } }
```
  Model settings YAML (`docs/config/adv-model-settings.md`): `- name: openai/gpt-5-4-mini` with `edit_format`, `use_repo_map`, `extra_params` (passed to litellm.completion; e.g. `reasoning_effort`, `extra_headers`, `max_tokens`), `accepts_settings: [reasoning_effort]`, `streaming`, etc. Special name `aider/extra_params` applies to all models. CLI `--reasoning-effort`, `--thinking-tokens`, `--timeout`, `--weak-model`, `--editor-model`.
  Anthropic: set `ANTHROPIC_API_KEY` and `--model anthropic/<id>`; custom base via `ANTHROPIC_API_BASE` (litellm env; UNVERIFIED, could not confirm in litellm docs; litellm base should be `https://kenari.id`). Responses API via litellm `openai/responses/<model>` prefix: UNVERIFIED.
- **Key from env**: standard env vars, `.env`, YAML keys `openai-api-key:`; no `{env:}` syntax in YAML (use env vars / `--env-file`).
- **Per-process overrides**: all of the above are inherently process-scoped: env vars, flags, `--config`, `--env-file`, `--model-metadata-file`, `--model-settings-file`. Best fit for "launch without editing user config".
- **Built-in Kenari**: no. **Dynamic model list**: NO (aider does not call /v1/models for generic OpenAI-compatible; only openrouter has a manager). Pitfall: unknown model => warning "Unknown context window size and costs" (ignorable; aider never enforces limits), edit_format defaults to `whole`/diff guess; aider uses `litellm.get_model_info` for vision (`supports_vision`) so image paste needs metadata entry or model known to litellm by name (a bare-name match against `gpt-5-4-mini` unlikely due to hyphens).
- **Auth storage**: none; keys only in env/.env/yml (copilot/oauth not used).

---

## 5. Goose (block/goose -> aaif-goose/goose)

- **Version**: v1.53.0, 2026-10-02T18:44Z. https://github.com/aaif-goose/goose/releases/tag/v1.53.0 (repo now `aaif-goose/goose`, formerly `block/goose`). Binary `goose` (CLI) plus desktop app. License Apache-2.0.
- **Install** (README): `curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash`; Windows `download_cli.ps1`; desktop downloads; `brew install block-goose-cli` (UNVERIFIED current formula name).
- **Config** (`documentation/docs/guides/config-files.md`): `~/.config/goose/config.yaml` (macOS/Linux), `%APPDATA%\Block\goose\config\config.yaml` (Windows); `secrets.yaml` (only when keyring disabled), `permission.yaml`, `custom_providers/*.json`. Format YAML (+ JSON for custom providers). No project-level config. Env vars `GOOSE_PROVIDER` and `GOOSE_MODEL` override config for that process (docs).
- **Option A (no files): built-in OpenAI provider with env vars** (`crates/goose/src/providers/openai_def.rs from_env`): `OPENAI_BASE_URL` (checked first; parsed into host + `v1/chat/completions` base path) or legacy `OPENAI_HOST` + `OPENAI_BASE_PATH`; `OPENAI_API_KEY`.
```bash
GOOSE_PROVIDER=openai GOOSE_MODEL=gpt-5-4-mini \
OPENAI_BASE_URL=https://kenari.id/v1 OPENAI_API_KEY=$KENARI_API_KEY goose session
```
  (docs list `OPENAI_HOST`/`OPENAI_BASE_PATH`: `OPENAI_HOST=https://kenari.id OPENAI_BASE_PATH=v1/chat/completions`.) The env route gives no per-model metadata.
- **Option B: declarative custom provider JSON** in `~/.config/goose/custom_providers/kenari.json` (docs `getting-started/providers.md#configure-custom-provider`; struct `DeclarativeProviderConfig` in `crates/goose-providers/src/declarative.rs`):
```json
{
  "name": "kenari",
  "engine": "openai",
  "display_name": "Kenari",
  "description": "Kenari LLM gateway",
  "api_key_env": "KENARI_API_KEY",
  "base_url": "https://kenari.id/v1",
  "requires_auth": true,
  "supports_streaming": true,
  "dynamic_models": true,
  "catalog_provider_id": "kenari",
  "models": [
    { "name": "gpt-5-4-mini", "context_limit": 400000, "input_token_cost": 0, "output_token_cost": 0, "reasoning": true, "supports_cache_control": false }
  ],
  "headers": {}
}
```
  `engine`: `openai` | `anthropic` | `ollama` (aliases `*_compatible`). Anthropic custom: `engine:"anthropic"`, `base_url` `https://kenari.id` (path handling for anthropic engine UNVERIFIED). OpenAI engine: base_url `https://kenari.id/v1` is accepted; `derive_base_path` maps trailing `/v1` -> `v1/chat/completions`; a full `.../chat/completions` URL also works; `base_path` can force a path. Responses API: OpenAI provider has `should_use_responses_api_for_provider` heuristics (`crates/goose-providers/src/openai.rs`); control for custom provider UNVERIFIED. Per-model fields available: name, context_limit, input_token_cost, output_token_cost, currency, supports_cache_control, reasoning, resolved_model, thinking_preservation_format, request_params (static body params). No image/vision flag; no max_output field.
- **Key from env/command**: `api_key_env` names an env var (Config.get_secret checks `ENV_UPPERCASE` first, then keyring/secrets.yaml; `crates/goose/src/config/base.rs`). Alternative `auth: {command,args,refresh_interval,timeout_seconds,cwd}` (mutually exclusive with `api_key_env`).
- **Per-process overrides**: env `GOOSE_PROVIDER`, `GOOSE_MODEL`, provider env vars (Option A); `GOOSE_PATH_ROOT=<abs dir>` relocates config/, data/, state/ (isolated config; custom_providers dir inside `<root>/config/custom_providers`) (docs `guides/environment-variables.md`); CLI `goose session --provider X --model Y` (docs use `--provider custom_corp_api`). No inline JSON env.
- **Dynamic models**: YES, `dynamic_models` default (None/true): calls `GET /models` for the provider and falls back to static `models` on 404 (`fetch_supported_models`); only ids are used; `merge_configured_model_info` merges your static info by name. `dynamic_models:false` returns only static list. Capabilities: context_limit from your entry or canonical metadata/catalog, else default.
- **Built-in Kenari**: only canonical metadata (see section 0), not a provider.
- **Auth storage**: OS keychain by default (service "goose"), or `~/.config/goose/secrets.yaml` when keyring disabled; env wins.

---

## 6. Qwen Code (QwenLM/qwen-code)

- **Version**: npm `@qwen-code/qwen-code` latest 0.25.0 (2026-10-05T09:55Z; GitHub tag `desktop-v0.25.0`, preview 0.25.1-preview.0 on 2026-10-06). Binary `qwen`. License Apache-2.0.
- **Install** (README): `curl -fsSL https://qwen-code-assets.oss-cn-hangzhou.aliyuncs.com/installation/install-qwen-standalone.sh | bash`; PowerShell `irm .../install-qwen-standalone.ps1 | iex`; `npm install -g @qwen-code/qwen-code@latest`; `brew install qwen-code`.
- **Config** (`docs/users/configuration/settings.md`): JSON `settings.json`. Order (low to high): system defaults (`/etc/qwen-code/system-defaults.json`, macOS `/Library/Application Support/QwenCode/system-defaults.json`, Windows `C:\ProgramData\qwen-code\system-defaults.json`; env `QWEN_CODE_SYSTEM_DEFAULTS_PATH`) -> user `~/.qwen/settings.json` -> project `.qwen/settings.json` -> system settings (`/etc/qwen-code/settings.json`, macOS `/Library/Application Support/QwenCode/settings.json`, Windows `C:\ProgramData\qwen-code\settings.json`; env `QWEN_CODE_SYSTEM_SETTINGS_PATH`) which override everything. `QWEN_HOME` env relocates the global `~/.qwen` dir (`packages/core/src/config/storage.ts getGlobalQwenDir`). Strings in settings support `$VAR`/`${VAR}`.
- **Custom provider snippet** (`docs/users/configuration/auth.md`, `model-providers.md`):
```json
{
  "modelProviders": {
    "openai": [
      {
        "id": "gpt-5-4-mini",
        "name": "GPT-5.4 mini (Kenari)",
        "baseUrl": "https://kenari.id/v1",
        "envKey": "KENARI_API_KEY",
        "wireApi": "chat-completions",            // or "responses" (Responses API)
        "capabilities": {
          "vision": true,
          "reasoning": { "profile": "openai-effort", "efforts": ["low","medium","high","xhigh"], "defaultEffort": "medium" }
        },
        "generationConfig": {
          "contextWindowSize": 400000,
          "modalities": { "image": true },
          "timeout": 120000, "maxRetries": 3,
          "samplingParams": { "max_tokens": 32768 },
          "customHeaders": {}, "extra_body": {},
          "reasoning": { "effort": "high" }
        }
      }
    ],
    "anthropic": [
      { "id": "claude-...", "name": "Claude (Kenari)", "baseUrl": "https://kenari.id", "envKey": "KENARI_API_KEY" }
    ]
  },
  "security": { "auth": { "selectedType": "openai" } },
  "model": { "name": "gpt-5-4-mini" }
}
```
  Protocol keys: `openai`, `anthropic`, `gemini`, `vertex-ai`; custom group names via top-level `"providerProtocol": {"kenari": "openai"}`. Entry fields: id, name, description, envKey, baseUrl, wireApi (`chat-completions`|`responses`, openai only), generationConfig, capabilities{vision, reasoning{profile,efforts,defaultEffort}}, supportsImageGeneration, imageOnly, realtimeOnly. Reasoning profiles: openai-effort, openai-reasoning, deepseek-openai, dashscope-*, qwen-chat-template (chat); openai-reasoning (responses); anthropic-manual/adaptive (anthropic). Anthropic baseUrl: docs show `https://api.anthropic.com/v1`; the official Anthropic SDK appends `/v1/messages` to baseURL so Kenari root `https://kenari.id` is expected (UNVERIFIED which form Qwen Code expects; try root first). Max-output default: model's declared limit or `samplingParams.max_tokens` / `QWEN_CODE_MAX_OUTPUT_TOKENS`.
- **Key from env**: `envKey` names an env var; runtime reads `process.env[envKey]` ("credentials are never persisted in settings"). Priority: CLI flags (`--openai-api-key`) > system env > `.env` (`.qwen/.env`, `.env`, `~/.qwen/.env`, `~/.env`; first found only) > `settings.json` `env` block.
- **Per-process overrides**: env `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENAI_MODEL` (alias `QWEN_MODEL`) (+ `ANTHROPIC_*`, `GEMINI_*`); with `OPENAI_API_KEY` set the OpenAI auth type is selected (auth.md). Flags: `--openai-api-key`, `--openai-base-url`, `--auth-type`, `-m/--model` (`packages/cli/src/config/config.ts`). For model metadata (context window, vision) generate a JSON file and point `QWEN_CODE_SYSTEM_SETTINGS_PATH` at it (highest priority, process-scoped, merges rather than replaces), and/or `QWEN_HOME=<tmp>` to isolate everything. Hot-reloads `modelProviders` edits in running sessions.
- **Built-in Kenari**: no named provider; models.dev-derived snapshot catalog (`docs/verification/models-dev-catalog/README.md`) infers context/modalities by (normalized) model id, supplying defaults when `generationConfig` omitted; PDF support is explicit opt-in always.
- **Dynamic /v1/models**: only in the interactive `/auth` Custom Provider wizard (model IDs offered from the endpoint, must be selected; wizard writes settings.json). Not at runtime from settings. 
- **Auth storage**: Qwen OAuth tokens cached in `~/.qwen/` (free tier discontinued 2026-04-15); API keys via env/.env/settings `env` (plaintext if used).

---

## 7. Gemini CLI (google-gemini/gemini-cli)

- **Version**: v0.63.0 stable (npm `@google/gemini-cli@0.63.0`, 2026-10-06T20:58Z; GitHub release v0.63.0 2026-10-06; preview 0.64.0-preview.0, nightly 0.65.0-nightly.20261007). Binary `gemini`. License Apache-2.0. Install: `npm install -g @google/gemini-cli`, `npx @google/gemini-cli`, brew (`brew install gemini-cli`, UNVERIFIED), conda/MacPorts per README.
- **Can it use non-Google OpenAI-compatible endpoints?** NO. It speaks only the Gemini `generateContent` wire protocol (via `@google/genai`). Env `GOOGLE_GEMINI_BASE_URL` (gemini-api-key auth; HTTPS required except localhost) and `GOOGLE_VERTEX_BASE_URL` (Vertex auth) change the host, but the endpoint must implement the Gemini API (`docs/reference/configuration.md` L2733-2747; `packages/core/src/core/contentGenerator.ts`; setting `GOOGLE_GEMINI_BASE_URL` selects `AuthType.GATEWAY`). Kenari exposes OpenAI/Anthropic only, so unsupported unless Kenari adds a Gemini-compatible surface or a translating proxy (e.g. LiteLLM) sits in front. No built-in OpenAI/Anthropic provider; `modelConfigs.*` only customizes Gemini model aliases/definitions.
- **Config**: `~/.gemini/settings.json` (JSON), project `.gemini/settings.json`, system `/etc/gemini-cli/settings.json` etc.; `GEMINI_CLI_HOME` relocates `~/.gemini`; `GEMINI_CLI_SYSTEM_SETTINGS_PATH` / `GEMINI_CLI_SYSTEM_DEFAULTS_PATH` env overrides (`docs/reference/configuration.md` L39, L56, L2689). Auth storage: `~/.gemini/` (oauth_creds.json) or `GEMINI_API_KEY` env.
- Recommendation: do not offer a Kenari integration for Gemini CLI (or document that a Gemini-protocol shim is needed).

---

## 8. Hermes agent (NousResearch/hermes-agent)

- **Version**: v2026.9.24 (calendar versioning), published 2026-09-24T10:09Z. https://github.com/NousResearch/hermes-agent/releases . `pyproject.toml` version is a placeholder `0.0.0`. Binaries: `hermes` (also `hermes-agent` minimal runner). License MIT. Python >=3.11,<3.15.
- **Install** (README): `curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash`; Windows `iex (irm https://hermes-agent.nousresearch.com/install.ps1)`; Termux APT repo; Docker image; Nix.
- **Config**: `~/.hermes/config.yaml` (YAML) + `~/.hermes/.env` (secrets); Windows native `%LOCALAPPDATA%\hermes`; relocate with `HERMES_HOME` (`website/docs/reference/environment-variables.md`); named profiles `-p/--profile`. Managed scope docs: `website/docs/user-guide/managed-scope.md`. `${VAR}` interpolation in config.yaml (`${env:VAR}` also accepted; unset vars stay verbatim) (`user-guide/configuration.md` L142-158).
- **Custom provider** (`website/docs/integrations/providers.md` "Named Custom Providers", `user-guide/configuration.md`):
```yaml
providers:
  kenari:
    name: Kenari
    api: https://kenari.id/v1          # aliases: base_url, url
    key_env: KENARI_API_KEY            # or api_key: ${KENARI_API_KEY}, or key_cmd: "..."
    transport: chat_completions        # chat_completions | anthropic_messages | codex_responses
    default_model: gpt-5-4-mini
    discover_models: true
    catalog_provider: kenari           # inherit models.dev metadata (documented; not verified for kenari)
    context_length: 400000
    models:
      gpt-5-4-mini:
        context_length: 400000
        supports_vision: true
        # supports_reasoning: true  (via model_overrides / per-model)
    extra_headers: {}
    extra_body: {}
model:
  provider: kenari        # or provider: custom + base_url/key_env for a single anonymous endpoint
  default: gpt-5-4-mini
```
  Anthropic: second entry `api: https://kenari.id`, `transport: anthropic_messages` (docs example uses a proxy URL with `/anthropic` path; whether `/v1` should be appended by the user: UNVERIFIED). Responses: `transport: codex_responses` (documented for Codex-style proxies; works on any entry per docs, behavior with Kenari UNVERIFIED). Capability keys: `context_length`, `supports_vision`, `supports_reasoning` (in `model_overrides`), `agent.image_input_mode`; output limits: Hermes no longer reads `max_tokens` settings; custom endpoints get server default output cap. Reasoning effort configured via `agent.reasoning_effort`/`/reasoning`, sent unchanged to custom endpoints (up to `max`).
- **Key from env**: `key_env`, `${VAR}`, `key_cmd`, `secrets.command`.
- **Per-process overrides**: `HERMES_HOME=<tmpdir>` with its own `config.yaml` + `.env` (full isolation); `-p <profile>`; flags `-m/--model` (env `HERMES_INFERENCE_MODEL`), `--provider <p>` (documented values are built-in ids; named custom providers presumably accepted, UNVERIFIED) for `hermes chat`/`hermes -z` one-shots ("Per-run overrides (no mutation to config.yaml)", `reference/cli-commands.md` L225-245); `hermes-agent --base-url --model`; legacy env route `OPENAI_BASE_URL` + `OPENAI_API_KEY` is honored ONLY for provider `openai-api` (`--provider openai-api`), so `OPENAI_BASE_URL=https://kenari.id/v1 OPENAI_API_KEY=kn-... hermes --provider openai-api -m <id>` is a no-file path. `HERMES_MODEL` env (process-level model).
- **Dynamic /v1/models**: YES, `discover_models` and context resolution chain: config pin > `providers.<name>.models.<id>.context_length` > cache > endpoint `/models` (reads first present key among `context_length`, `context_window`, `context_size`, `max_context_length`, `max_model_len`, `max_input_tokens`... `agent/model_metadata.py` L415) > ... > models.dev > 128K default. Kenari's `context_length` field is therefore picked up automatically. Vision is NOT inferred from `/models` `modalities`; set `supports_vision: true` per model (or via catalog_provider) else images go through the `vision_analyze` pre-processing tool.
- **Built-in Kenari**: no (but models.dev id accepted by `catalog_provider`).
- **Auth storage**: `~/.hermes/.env` (API keys), `~/.hermes/auth*` stores for OAuth providers (`hermes auth add <provider> --api-key`; exact file UNVERIFIED).

---

## 9. OpenClaw (openclaw/openclaw)

- **Version**: v2026.9.8, 2026-10-03T03:21Z (npm `openclaw@2026.9.8`, dist-tags: latest 2026.9.8, beta 2026.10.1-beta.1, extended-stable 2026.8.35). https://github.com/openclaw/openclaw/releases . Binary `openclaw`. License MIT.
- **Install** (`docs/install/index.md`): `curl -fsSL https://openclaw.ai/install.sh | bash`; `install-cli.sh`; `npm install -g openclaw@latest --allow-scripts=openclaw`; pnpm/bun; Docker; desktop app.
- **Config** (`docs/gateway/configuration.md`): JSON5 `~/.openclaw/openclaw.json` (all OSes, home-relative); optional `~/.openclaw/.env` global dotenv (`$OPENCLAW_STATE_DIR/.env`). Env: `OPENCLAW_CONFIG_PATH` (config file; `~` expanded), `OPENCLAW_STATE_DIR`, `OPENCLAW_HOME`, `OPENCLAW_PROFILE` (named isolated profile), `OPENCLAW_CONFIG_READONLY=1` (`docs/help/environment.md`). Gateway watches the file and hot-reloads. Per-agent `models.json` mentioned in docs.
- **Custom provider** (`docs/concepts/model-providers/custom-providers.md`; LiteLLM example `docs/providers/litellm.md`):
```json5
{
  agents: { defaults: { model: { primary: "kenari/gpt-5-4-mini" } } },
  models: {
    mode: "merge",                      // "replace" disables discovery and keeps only listed models
    providers: {
      kenari: {
        baseUrl: "https://kenari.id/v1",
        apiKey: "${KENARI_API_KEY}",    // or { source: "env", provider: "default", id: "KENARI_API_KEY" } SecretRef
        api: "openai-completions",       // also "openai-responses", "anthropic-messages"
        timeoutSeconds: 300,
        headers: {},
        models: [
          {
            id: "gpt-5-4-mini",
            name: "GPT-5.4 mini",
            reasoning: true,
            input: ["text", "image"],
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
            contextWindow: 400000,
            maxTokens: 128000,
            thinkingLevelMap: {},        // explicit mapping honored (custom-providers.md)
            compat: {}                   // capability declarations for verified endpoints
          }
        ]
      },
      "kenari-claude": { baseUrl: "https://kenari.id", apiKey: "${KENARI_API_KEY}", api: "anthropic-messages", models: [ { id: "claude-...", input: ["text","image"], reasoning: true } ] }
    }
  }
}
```
  Defaults for omitted fields: `reasoning:false`, `input:["text"]`, `cost` zeros, no fixed `maxTokens` (OpenAI-compatible: omit max_tokens), `contextWindow` unset (fallback 200000). For `openai-completions` on non-api.openai.com hosts OpenClaw forces `compat.supportsDeveloperRole:false` and skips OpenAI-only shaping. For `anthropic-messages` on non-api.anthropic.com hosts it suppresses implicit anthropic-beta headers. Anthropic baseUrl form for Kenari (root vs /v1): UNVERIFIED (docs note "Anthropic endpoint's `/v1` suffix" is normalized as an alias, which suggests either works). Vendor body fields via `agents.defaults.models["provider/model"].params.extra_body`. Aliases/metadata: `agents.defaults.models["kenari/gpt-5-4-mini"]`.
- **Key from env**: `${VAR}` substitution, SecretRef objects `{source:"env",provider:"default",id:"VAR"}` (`docs/gateway/config-extensions.md`), `env.vars` block for inline env, `.env` files. Also provider-plugin env vars (e.g. `LITELLM_API_KEY`) auto-detected for bundled providers; none for kenari.
- **Per-process overrides**: `OPENCLAW_CONFIG_PATH=/tmp/openclaw.json` (+ `OPENCLAW_STATE_DIR=/tmp/state` to isolate sessions/auth/db), `OPENCLAW_PROFILE`; `openclaw config set models.providers.kenari.baseUrl ...` mutates the config (not process-scoped); onboarding supports non-interactive flags such as `--custom-base-url`, `--litellm-api-key` (litellm-specific; generic custom-provider onboarding flags UNVERIFIED). No inline-JSON env found. Note OpenClaw is a gateway/daemon (service on 127.0.0.1:18789), so env must reach the gateway process, not only the client.
- **Dynamic discovery**: for bundled provider plugins (vllm, sglang, lmstudio, ollama, litellm) only; "If you have defined `models.providers.<id>`, OpenClaw uses only your declared models" unless `agents.defaults.models` has `"<id>/*": {}` (`docs/providers/vllm.md`). No evidence of generic `/v1/models` discovery for an arbitrary custom provider: declare models explicitly. Image support must be `input:["text","image"]` per model (docs say WebChat/node attachments depend on it).
- **Built-in Kenari**: no. **Auth storage**: `$OPENCLAW_STATE_DIR` (default `~/.openclaw`): auth profiles/credentials per agent (`docs/auth-credential-semantics.md`), sqlite state under `state/openclaw.sqlite`.

---

## Quick comparison for a launcher design (process-scoped, no edits to user files)

| Harness | Best process-scoped mechanism | Metadata (ctx/image/reasoning) possible? |
|---|---|---|
| OpenCode | `KENARI_API_KEY` env alone (built-in); or `OPENCODE_CONFIG_CONTENT` JSON | yes (catalog or explicit models) |
| Crush | `CRUSH_GLOBAL_CONFIG=<tmpdir>` with `crushrc`/`crush.json` + `CRUSH_GLOBAL_DATA=<tmpdir2>`; project files still merge | yes, explicit model add |
| pi | `PI_CODING_AGENT_DIR=<tmpdir>` with `models.json` (plus `--provider/--model/--api-key`), or `-e ext.ts` | yes |
| Aider | env `OPENAI_API_BASE`/`OPENAI_API_KEY` + `--model openai/<id>` + `--model-metadata-file` + `--model-settings-file` + `--config` | yes (litellm schema) |
| Goose | env `GOOSE_PROVIDER=openai GOOSE_MODEL OPENAI_BASE_URL OPENAI_API_KEY`; or `GOOSE_PATH_ROOT=<tmp>` with `custom_providers/kenari.json` | partial (context/cost only) |
| Qwen Code | env `OPENAI_*` + `--auth-type openai`; or `QWEN_CODE_SYSTEM_SETTINGS_PATH=<file>` / `QWEN_HOME=<tmp>` | yes (`generationConfig`, `capabilities`) |
| Gemini CLI | not possible (Gemini protocol only) | n/a |
| Hermes | `HERMES_HOME=<tmp>` with config.yaml+.env; or `--provider openai-api` with `OPENAI_BASE_URL`/`OPENAI_API_KEY` | yes (context auto from /models; vision flag manual) |
| OpenClaw | `OPENCLAW_CONFIG_PATH=<file>` + `OPENCLAW_STATE_DIR=<tmp>` (gateway daemon caveat) | yes |

Key pitfalls to encode in the CLI:
1. Image capability is never inferred from Kenari `/v1/models` `modalities` by any of these tools; each needs an explicit flag (`attachment`+`modalities` OpenCode, `--supports-images` Crush, `input:["text","image"]` pi/OpenClaw, `supports_vision` Hermes/Aider metadata, `generationConfig.modalities.image`/`capabilities.vision` Qwen). Generate per-harness model entries from `/v1/models` rather than relying on discovery.
2. Only Hermes (and Goose for names) consume `/v1/models` at runtime for custom providers; Crush uses ids only.
3. OpenCode already ships Kenari via models.dev, so for OpenCode the CLI may only need to export `KENARI_API_KEY` (and could skip config); config overrides still needed if the models.dev snapshot lags the live list.
4. Base URLs: OpenAI-style = `https://kenari.id/v1`; Anthropic-style = `https://kenari.id` for SDKs that append `/v1/messages` (pi, Crush/fantasy, Qwen/Anthropic SDK); LiteLLM-based (Aider) and AI SDK (OpenCode `@ai-sdk/anthropic`) conventions differ and are UNVERIFIED.
