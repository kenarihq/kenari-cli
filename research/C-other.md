# Harness research C: "other" harnesses + cross-cutting standards

Researched 2026-10-07. Sources are official docs / repo source read directly (clones under `./clones`, raw fetches under `./raw`). Anything not verified against a primary source is marked UNVERIFIED.

Kenari endpoints assumed: OpenAI Chat+Responses at `https://kenari.id/v1`, Anthropic Messages at `https://kenari.id` (client appends `/v1/messages`), `GET https://kenari.id/v1/models`, keys `kn-...`.

## TL;DR table

| Harness | Status (2026-10-07) | Latest | License | Custom endpoint (BYOK)? | Process-scoped override? | Fit for kenari CLI |
|---|---|---|---|---|---|---|
| Factory Droid | active | CLI 0.235.0 (LATEST file) | closed | YES (`customModels`) | YES: `droid --settings <file>` merges a file for this process only | Good. Needs Factory login (free tier OK, UNVERIFIED for fully offline) |
| Amp | active | `@ampcode/cli` 0.0.1791331298-ge8fb65 (2026-10-07) | closed ("SEE LICENSE IN LICENSE.md") | YES but ACCOUNT-SIDE (Model Routing "Custom URL"), not local file | `--settings-file` exists but does NOT hold providers | Poor: needs Amp login; endpoint must be reachable from Amp servers; mutates cloud account |
| Kimi Code CLI (successor to Kimi CLI) | active; old `kimi-cli` ARCHIVED | 2.1.1 (2026-09-24) | MIT | YES | YES: `KIMI_CODE_HOME`, `KIMI_MODEL_*` env family, `-m` | Excellent |
| OpenHands CLI | repo says "no longer actively maintained" -> Agent Canvas | 1.16.0 (2026-05-08) | MIT | YES (LiteLLM-style) | YES: `--override-with-envs` + `LLM_*`, `OPENHANDS_PERSISTENCE_DIR` | OK but dead-end product |
| Mistral Vibe | active | v2.26.0 (2026-10-06) | Apache-2.0 | YES (`[[providers]]`/`[[models]]`) | YES: `VIBE_HOME`, `VIBE_*` env overrides any field | Very good |
| Cursor CLI | active | v2026.09.28 | closed | NO documented custom endpoint | n/a | Not supported |
| Warp | active | AGPL client (open since 2026) | AGPL-3.0 | YES, OpenAI Chat Completions only, UI-only, public URL only | NO (OS keychain, GUI) | Cannot be configured by a CLI |
| iFlow CLI | SHUT DOWN 2026-04-17 | n/a | n/a | n/a | n/a | Drop it |
| Trae IDE / Trae Agent | IDE = GUI; Trae Agent = research CLI, stale (last push 2026-02-05) | 0.1.0 | MIT (Trae Agent) | YES | YES: `--config-file`, `--model-base-url`, `--api-key`, `*_BASE_URL` env | Low priority |
| Claude Code Router (CCR) | rewritten in v3 as desktop app + local gateway; config in SQLite | v3.1.1 (2026-09-16) | MIT | It IS a gateway; has `ccr://provider` deep link | n/a (gateway) | Use deep link only; do not write its config |
| OmniRoute | active gateway (not a harness) | v3.8.51 (2026-09-30) | MIT | It IS a gateway + has its own `run`/`configure` launcher | n/a | Best design reference for a "kenari run" |

IMPORTANT corrections to the brief:
- Kimi CLI (Python, MoonshotAI/kimi-cli) is archived; the live product is **Kimi Code CLI** (MoonshotAI/kimi-code, TypeScript/single binary, still binary name `kimi`). Config moved from `~/.kimi/` to `~/.kimi-code/config.toml`.
- iFlow CLI is dead (shut down 2026-04-17, users sent to Qoder).
- Droid's modern file is `~/.factory/settings.json` (`customModels`, camelCase). `config.json` (snake_case) is legacy but still read and merged (settings.json wins; no env expansion in legacy).
- Cursor binary is `agent` per current docs (install `curl https://cursor.com/install -fsS | bash`); `cursor-agent` alias is UNVERIFIED.
- CCR v3 no longer uses `~/.claude-code-router/config.json`; runtime config is `~/.claude-code-router/config.sqlite`.

---

## Part 1: per-harness detail

### 1. Factory Droid (`droid`)

- Version: `0.235.0` from `https://downloads.factory.ai/factory-cli/LATEST` (date not published there). Install: `curl -fsSL https://app.factory.ai/cli | sh` (Windows: `irm https://app.factory.ai/cli/windows | iex`; npm build also exists per cli-reference). Binary `droid`. Closed source. Source: https://docs.factory.com/droid-cli/quickstart.md , https://app.factory.ai/cli
- BYOK: yes. File `~/.factory/settings.json` (macOS/Linux), `%USERPROFILE%\.factory\settings.json` (Windows); also `~/.factory/settings.local.json` and `<project>/.factory/settings*.json`. Source: https://docs.factory.com/droid-cli/settings.md , https://docs.factory.com/model-independence/byok.md
- `provider` values (exactly three): `anthropic` (Messages API; baseUrl root, no /v1 e.g. `https://api.anthropic.com`), `openai` (Responses API), `generic-chat-completion-api` (Chat Completions). All three map to Kenari.
- Fields: `model` (req), `displayName`, `baseUrl` (req), `apiKey`, `apiKeyHelper` (shell cmd; ONLY honored from org-managed settings), `apiKeyHelperTtlMs`, `authMode` (`provider-default`|`bearer`; bearer only for `provider:"anthropic"`), `provider` (req), `maxOutputTokens`, `noImageSupport` (boolean; image support defaults ON), `extraArgs` (arbitrary body params, e.g. temperature), `extraHeaders`, `bedrock{}`.
- NO per-model context-window field and NO per-model reasoning-effort metadata for custom models are documented. Reasoning effort is a global setting `reasoningEffort` (none/dynamic/off/minimal/low/medium/high/xhigh/max) or `droid exec -r <level>`. Could pass reasoning via `extraArgs` (UNVERIFIED that it is honored per provider).
- Snippet:
```json
{
  "customModels": [
    {
      "model": "claude-fable-5",
      "displayName": "Kenari Claude Fable 5",
      "baseUrl": "https://kenari.id",
      "apiKey": "${KENARI_API_KEY}",
      "provider": "anthropic",
      "authMode": "bearer",
      "maxOutputTokens": 64000
    },
    {
      "model": "gpt-6-sol",
      "displayName": "Kenari GPT-6 Sol",
      "baseUrl": "https://kenari.id/v1",
      "apiKey": "${KENARI_API_KEY}",
      "provider": "generic-chat-completion-api",
      "maxOutputTokens": 32000
    }
  ]
}
```
  (Whether Kenari wants `x-api-key` or Bearer on /v1/messages decides `authMode`; Kenari accepts whatever it accepts, so test.)
- Key reference: `"apiKey": "${VAR_NAME}"` in `settings.json`/`settings.local.json` only (not legacy config.json). Unset var -> fail-fast error. Also expands in bedrock fields.
- Per-process: `droid --settings <path>` / `droid exec --settings <path>`: "Apply a settings file merged on top of the normal settings hierarchy, for this process only" (https://docs.factory.com/droid-cli/cli-reference.md). Also `-m/--model <id>` (custom model ids are shown as `custom:<...>`; exact id format UNVERIFIED), `-r/--reasoning-effort`, `--cwd`. No documented `FACTORY_HOME`/config-dir env var (UNVERIFIED; none found). `FACTORY_API_KEY` is Factory's own auth for exec. This `--settings` flag is the ideal injection point: write a temp JSON with `customModels` and launch.
- Auth: custom models still need Factory login (free tier works, no paid sub; "No active subscription" warning until custom model selected) per third-party docs (docs.gmicloud.ai/coding-tools/factory) - UNVERIFIED from Factory first-party.
- ToS: Factory MSA/terms (https://factory.ai/terms) have no gateway-specific ban that I found in a keyword skim; BYOK is a documented first-class feature. Note "Only Anthropic and OpenAI models via official APIs are fully tested" warning.
- ACP: listed as ACP agent.

### 2. Amp (Amp Frontier / ampcode, formerly Sourcegraph)

- Install `curl -fsSL https://ampcode.com/install.sh | bash` (AMP_HOME default `~/.amp`, `AMP_URL`, `AMP_VERSION` env honored by the installer) or npm `@ampcode/cli` (old `@sourcegraph/amp` points there). npm latest `0.0.1791331298-ge8fb65`, published 2026-10-07T00:30Z. Binary `amp`. Closed (`SEE LICENSE IN LICENSE.md`). Sources: https://ampcode.com/docs/markdown/cli , https://registry.npmjs.org/@ampcode/cli/latest
- BYOK exists but is **account-side**: "Model Routing" (https://ampcode.com/docs/markdown/customize/model-routing, lastModified 2026-10-02). Connections are stored in your Amp account (personal settings or workspace), managed in web UI or `amp config model-providers list|set-priority|activate|deactivate|edit-router|edit-key|test|check-access` (exact `add-*` subcommand names for a Custom URL connection: UNVERIFIED; `add-chatgpt-subscription` is documented).
- Custom URL connection formats: `chat-completions` (appends `/chat/completions`), `responses` (`/responses`), `anthropic-messages` (appends `/v1/messages`, base ending in `/v1` accepted), `google-genai`. Key sent as `Authorization: Bearer <key>`; extra headers via Headers setting / `--headers`. Model mapping syntax per connection, e.g. `moonshotai/kimi-k3 -> kimi-k3-turbo`, glob include/exclude lines (`*/*`, `-anthropic/*`, `anthropic/claude-fable-5`). Docs: "Custom HTTPS hosts work ... provided they are reachable from Amp" => routing is performed by Amp's servers (UNVERIFIED but strongly implied; Check Access is done server-side).
- No per-model metadata (context/max-output/image/reasoning) is configurable; Amp uses its own canonical `provider/model` catalog.
- Local config: `~/.config/amp/settings.json(c)` (also Windows `%USERPROFILE%\.config\amp\`), workspace `.amp/settings.json`, `--settings-file <path>`, managed `/etc/ampcode/managed-settings.json`. JSON schema `https://ampcode.com/cli-settings.schema.json` has NO provider/base-url keys. Env: `AMP_API_KEY` (Amp access token, not an LLM key), `AMP_URL`, `AMP_HOME`, `AMP_SKIP_UPDATE_CHECK`.
- Verdict: a local CLI cannot do process-scoped Kenari routing for Amp; it would have to call Amp's API to create a router connection (account mutation) and Kenari must be internet-reachable (it is). Recommend "unsupported / print manual instructions".
- ToS: https://ampcode.com/terms notes third-party LLM providers process content; no BYOK prohibition found; "may not resell resource quotas from Your Subscription".

### 3. Kimi Code CLI (MoonshotAI/kimi-code) - replaces Kimi CLI

- Latest `@moonshot-ai/kimi-code@2.1.1` (2026-09-24; 2.0.0 was 2026-09-17). MIT. Binary `kimi`. Install `curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash`, `brew install kimi-code`, or `npm install -g @moonshot-ai/kimi-code`. Old repo MoonshotAI/kimi-cli (Apache-2.0, ~11k stars) is archived "will stop working". Sources: https://github.com/MoonshotAI/kimi-code , docs in repo `docs/en/configuration/*.md` (site https://moonshotai.github.io/kimi-code/en/).
- Config: `~/.kimi-code/config.toml` (all OS; `KIMI_CODE_HOME` relocates data root). Providers `type`: `kimi`, `anthropic`, `openai` (Chat Completions), `openai_responses`, `google-genai`, `vertexai`.
- Provider fields: `type`, `api_key`, `api_key_env` (env var NAME, re-read per request; mutually exclusive with api_key and oauth), `base_url`, `custom_headers`, `env` sub-table. Model fields: `provider`, `model`, `max_context_size` (req), `max_input_size`, `max_output_size` (currently only `anthropic` provider reads it), `capabilities` (`thinking`,`always_thinking`,`image_in`,`video_in`,`audio_in`,`tool_use`), `support_efforts`, `default_effort`, `off_effort`, `display_name`, `reasoning_key`, `adaptive_thinking`. This is the richest per-model metadata of all harnesses surveyed.
- Snippet:
```toml
default_model = "kenari-oai/gpt-6-sol"

[providers.kenari-oai]
type = "openai"                      # or "openai_responses"
base_url = "https://kenari.id/v1"
api_key_env = "KENARI_API_KEY"

[providers.kenari-anthropic]
type = "anthropic"
base_url = "https://kenari.id"       # SDK appends /v1/messages (UNVERIFIED for this SDK; Anthropic SDK default behavior)
api_key_env = "KENARI_API_KEY"

[models."kenari-oai/gpt-6-sol"]
provider = "kenari-oai"
model = "gpt-6-sol"
max_context_size = 1050000
capabilities = ["thinking", "image_in", "tool_use"]
support_efforts = ["low", "medium", "high", "xhigh", "max"]
default_effort = "high"

[models."kenari-anthropic/claude-fable-5"]
provider = "kenari-anthropic"
model = "claude-fable-5"
max_context_size = 1000000
max_output_size = 64000
capabilities = ["thinking", "image_in", "tool_use"]
```
- IMPORTANT quirk: shell env vars like `KIMI_API_KEY`/`OPENAI_API_KEY` are NOT read automatically; only `api_key_env` and the `KIMI_MODEL_*` family read the shell.
- Per-process, fully config-free: `KIMI_MODEL_NAME`, `KIMI_MODEL_API_KEY`, `KIMI_MODEL_PROVIDER_TYPE` (`kimi`|`anthropic`|`openai` only, no responses), `KIMI_MODEL_BASE_URL`, `KIMI_MODEL_MAX_CONTEXT_SIZE`, `KIMI_MODEL_CAPABILITIES` (e.g. `image_in,thinking`), `KIMI_MODEL_DISPLAY_NAME`, `KIMI_MODEL_MAX_OUTPUT_SIZE` (anthropic only), `KIMI_MODEL_REASONING_KEY`, `KIMI_MODEL_THINKING_EFFORT` (low/medium/high/xhigh/max), `KIMI_MODEL_ADAPTIVE_THINKING`. Synthesized in memory, not persisted; `-m <alias>` still wins. Plus `KIMI_CODE_HOME=<tmpdir>` for an isolated home, `KIMI_CODE_CUSTOM_HEADERS`, `-p/--prompt`, `--yolo`. Source: docs/en/configuration/env-vars.md, overrides.md.
- Registry import: `kimi provider add <url-to-api.json> [--api-key]` bulk-imports providers/models from a **models.dev-style `api.json` registry**; `kimi provider catalog add <providerId> --api-key K [--base-url U] [--default-model M]` imports from models.dev. A hosted `https://kenari.id/.../api.json` in models.dev schema would give one-line Kimi onboarding (registry entry `env` field is only printed as a hint, never auto-bound).
- ACP: `kimi acp`. ToS: Kimi Code managed service (OAuth) is separate; BYOK provider path has no restriction found.

### 4. OpenHands CLI

- `OpenHands/OpenHands-CLI` 1.16.0 (2026-05-08; PyPI `openhands` 1.16.0 same day), MIT. README banner: "This project is no longer actively maintained" -> recommends Agent Canvas (`OpenHands/OpenHands`, v1.25.0 2026-10-06, MIT). Install `uv tool install openhands --python 3.12` or `curl -fsSL https://install.openhands.dev/install.sh | sh`. Binary `openhands`.
- Config under `~/.openhands/` (`OPENHANDS_PERSISTENCE_DIR` relocates; also `OPENHANDS_CONVERSATIONS_DIR`, `OPENHANDS_WORK_DIR`): `agent_settings.json` (LLM settings), `cli_config.json`, `mcp.json`. LLM stack is LiteLLM-based (model strings like `openai/<id>` for OpenAI-compatible; UNVERIFIED), no per-model context/image/reasoning metadata files.
- Per-process: env vars `LLM_API_KEY`, `LLM_BASE_URL`, `LLM_MODEL` are IGNORED unless `--override-with-envs` is passed; they then override stored settings without persisting. Headless needs `LLM_API_KEY` + `LLM_MODEL`. (source: openhands_cli/stores/agent_store.py). Key as env var: yes via `LLM_API_KEY`.
- ACP: `openhands acp`. Recommend low priority (deprecated).

### 5. Mistral Vibe CLI

- `mistralai/mistral-vibe` v2.26.0 (2026-10-06, PyPI `mistral-vibe` same day), Apache-2.0, ~5k stars. Install `curl -LsSf https://mistral.ai/vibe/install.sh | bash` or `uv tool install mistral-vibe`. Binary `vibe` (also `vibe-acp`). Source: repo README, `vibe/core/config/models.py`.
- Config: `./.vibe/config.toml` (project, takes precedence) then `~/.vibe/config.toml`; `VIBE_HOME` relocates home (config.toml, `.env`, logs, agents, prompts, tools).
- Provider (`[[providers]]`): `name`, `api_base`, `api_key_env_var` (NAME of env var holding key), `api_style` (`openai` default, `reasoning`, `anthropic`, `openai-responses`, `vertex-anthropic`), `backend` (`generic` | `mistral`), `reasoning_field_name`, `emits_finish_reason`, `extra_headers`. Endpoint appended per style: openai -> `/chat/completions`; anthropic -> `/v1/messages`; so anthropic `api_base = "https://kenari.id"`, openai `api_base = "https://kenari.id/v1"`.
- Model (`[[models]]`): `name`, `provider`, `alias`, `display_name`, `temperature`, `input_price`, `output_price`, `cached_input_price`, `thinking` (off/low/medium/high/max), `thinking_levels`, `supports_images`, `max_context_length`, `auto_compact_threshold`. No max-output field.
- Snippet:
```toml
active_model = "kenari-fable"

[[providers]]
name = "kenari"
api_base = "https://kenari.id/v1"
api_key_env_var = "KENARI_API_KEY"
api_style = "openai"
backend = "generic"

[[models]]
name = "claude-fable-5"
provider = "kenari"
alias = "kenari-fable"
thinking = "high"
thinking_levels = ["low", "medium", "high", "max"]
supports_images = true
max_context_length = 1000000
```
- Key: env var `KENARI_API_KEY` or `~/.vibe/.env` (env wins over .env). Per-process: `VIBE_HOME=<tmp>`; `VIBE_*` env vars "override any config field" (pydantic-settings, `env_prefix=VIBE_`, `env_nested_delimiter=__`, e.g. `VIBE_ACTIVE_MODEL=...`); structured fields (providers/models lists) via env likely need JSON values (UNVERIFIED), so the safe route is `VIBE_HOME` temp dir with a generated config.toml and the key exported as env. CLI flags: `--workdir`, `--max-turns`, `--agent`, `--trust` (no model/base-url flags found).
- ACP: yes. ToS: Mistral Privacy Policy/telemetry only; no restriction found.

### 6. Cursor CLI

- Changelog top: v2026.09.28 (https://cursor.com/docs/cli/changelog.md). Install `curl https://cursor.com/install -fsS | bash`; run `agent` (docs) - historic name `cursor-agent`. Closed.
- No BYOK / custom base URL for the CLI: parameters doc has only `--api-key` = **Cursor's own** key (`CURSOR_API_KEY`). Forum thread (https://forum.cursor.com/t/cursor-cli-custom-endpoint-and-api-key-support/129424) asks for custom endpoint; no official answer. IDE has "OpenAI API key + Override OpenAI Base URL" for chat models only, and agent mode breaks with it (forum bug 167894). Teams/Enterprise add a Cursor Token Rate $0.25/M even for BYOK (cursor.com/docs/models-and-pricing.md).
- Config: `~/.cursor/cli-config.json`, project `.cursor/cli.json` (permissions only); `CURSOR_CONFIG_DIR`, `XDG_CONFIG_HOME`. Has `agent acp`. Verdict: unsupported for Kenari.

### 7. Warp

- Client is now open source (AGPL-3.0, warpdotdev/warp, ~65k stars; releases are dev-channel tags `v0.2026.06.09...`). BYOK for OpenAI/Anthropic/Google keys plus "Custom inference endpoint": OpenAI **Chat Completions only**, must be a public URL (localhost/private rejected), fields = base URL, API key, model identifiers; stored only on device in OS keychain; set in Settings UI ("search `inference endpoint`"); no file/env/CLI; not applied to Cloud Agents; free plans OK. Source: https://docs.warp.dev/agents/inference/custom-inference-endpoint/ , https://docs.warp.dev/agents/inference/bring-your-own-api-key/
- No context/image/reasoning metadata fields. Verdict: GUI only, cannot automate; print instructions. (Kenari is public, so it qualifies.)

### 8. iFlow CLI

- `iflow-ai/iflow-cli`: README banner "will be shutting down on April 17, 2026 (UTC+8)"; last push 2026-03-20; migration -> Qoder. Do not support. Qoder CLI (successor) BYOK is wizard-only and catalog-restricted ("Do not configure BYOK manually in settings.json"; Individual plan): https://docs.qoder.com/cli/custom-models -> not usable for a custom gateway.

### 9. Trae / Trae Agent

- Trae (ByteDance IDE, GUI): custom model via Settings > Models with provider preset + custom request URL + model id + key (third-party docs: docs.apiyi.com/en/scenarios/programming/trae). GUI only; not automatable.
- Trae Agent (`bytedance/trae-agent`, MIT, 12k stars, v0.1.0, last push 2026-02-05, i.e. stale): CLI `trae-cli`; config `trae_config.yaml`:
```yaml
model_providers:
  kenari:
    provider: openai          # also: anthropic, google, openrouter, doubao, ollama
    api_key: kn-...
    base_url: https://kenari.id/v1
models:
  trae_agent_model:
    model_provider: kenari
    model: gpt-6-sol
    max_tokens: 4096
```
  Env: `OPENAI_API_KEY/OPENAI_BASE_URL`, `ANTHROPIC_API_KEY/ANTHROPIC_BASE_URL`, etc. Flags: `--provider -p`, `--model -m`, `--model-base-url`, `--api-key -k`, `--config-file`. Priority CLI > file > env > defaults. Research tool, not a mainstream harness.

### 10. Claude Code Router (musistudio/claude-code-router)

- v3.1.1 (2026-09-16), MIT, ~37.6k stars. v3 is a **desktop app (Electron) + local model gateway** (`127.0.0.1:3456`, mgmt UI `:3458`); npm CLI `@musistudio/claude-code-router` (`ccr ui|start|stop|serve|<profile>`, Node >= 22). Config database `~/.claude-code-router/config.sqlite` (Windows `%APPDATA%\claude-code-router\config.sqlite`); legacy `config.json` only read once for migration. Do NOT write its config. Docs https://ccrdesk.top ; local copy `docs/src/content/docs/en/configuration/provider-deeplink.md`.
- Deep link (relevant!): `ccr://provider?name=Kenari&base_url=https%3A%2F%2Fkenari.id%2Fv1&protocol=openai_chat_completions&models=gpt-6-sol%2Cclaude-fable-5[&api_key=...][&icon=...][&source=...]`. `protocol` in `openai_chat_completions|openai_responses|anthropic_messages|gemini_generate_content|gemini_interactions`. Large configs: `payload=` (URL-encoded or base64url JSON) or `manifest=<https URL>` (HTTPS, JSON, no private hosts, < 128 KB) with `{"provider":{name,base_url,protocol,models[],icon,source,account{usage connectors}}}`. User confirms in a dialog before saving. Docs show `https://example.com/.well-known/ccr-provider.json` as the conventional manifest location, plus a `<ccr-provider-button>` web component (`https://cdn.ccrdesk.top/ccr-provider-buttons.js`) for provider sites. Parameter names are strict (no `baseUrl`/`apiKey` aliases).
- Agent Config profiles in CCR include Claude Code, Codex, Grok CLI, Kimi CLI, Kilo Code, OpenCode, Pi, ZCode, WorkBuddy... so CCR itself is a competing "configurator".

### 11. OmniRoute (diegosouzapw/OmniRoute)

- v3.8.51 (2026-09-30), MIT, ~74k stars. A local/self-hosted AI gateway (`npm i -g omniroute`, port 20128) with 350+ providers, NOT a coding harness. Relevant because it ships exactly the feature you are designing: `omniroute run <claude|codex|aider|goose|opencode|qwen|gemini>` launches the CLI with credentials injected per process (nothing written; Qwen/Gemini get a throwaway isolated home; `--dry-run`; `--api-key-env NAME`), and `omniroute setup-*` / `configure` write each tool's own config (codex profiles `~/.codex/<name>.config.toml`, claude `~/.claude/profiles/<name>/settings.json` via `CLAUDE_CONFIG_DIR`, opencode.json, continue config.yaml with `${{ secrets.X }}`, crush.json with `$VAR`, goose, aider, qwen `~/.qwen/settings.json` + `~/.qwen/.env`...). Per-target wiring table is in `bin/cli/cli-manifest.mjs`; docs `docs/guides/CLI-INTEGRATIONS.md` also records base-URL conventions (Claude Code: root without /v1; Cline/Goose/Aider: root; Qwen modelProviders: with /v1). Read it before finalizing kenari's per-harness table.

---

## Part 1b: other notable 2026 harnesses (GitHub, checked 2026-10-07; stars/licence from API)

| Harness | Repo | Stars | Licence | Latest | BYOK notes |
|---|---|---|---|---|---|
| OpenClaw | openclaw/openclaw | ~392k | MIT | v2026.9.8 (10-03) | personal agent platform; `OPENCLAW_CONFIG_PATH`, `OPENCLAW_STATE_DIR`, keys in `~/.openclaw/.env`; ACP via `openclaw acp` |
| Hermes Agent | NousResearch/hermes-agent | ~252k | MIT | v2026.9.24 | `hermes model`; `cli-config.yaml` `providers:` with `base_url`, `key_env`, `extra_headers`; `HERMES_HOME`; `--provider` flag; reads models.dev cache; ACP |
| OpenCode | anomalyco/opencode (was sst/opencode) | ~212k | MIT | v1.18.35 (10-06) | custom provider via opencode.json (`@ai-sdk/openai-compatible`); models.dev is its catalog |
| Pi | earendil-works/pi (was badlogic/pi-mono) | ~113k | MIT | v1.0.4 (10-05) | `models.json` in agent dir (`PI_CODING_AGENT_DIR`); `providers.<name>.{baseUrl,api,apiKey,models[{id,input,reasoning,...}]}`; `apiKey` supports `$NAME`/`${NAME}`/`!command`; `--api-key` runtime flag; binary `pi`; `curl -fsSL https://pi.dev/install.sh | sh` or `npm i -g @earendil-works/pi-coding-agent`; ACP only via `pi-acp` adapter |
| OpenAI Codex CLI | openai/codex | ~128k | Apache-2.0 | n/a here | `config.toml` model_providers; `CODEX_HOME`; `-c` overrides |
| Gemini CLI | google-gemini/gemini-cli | ~107k | Apache-2.0 | n/a here | Gemini-native only |
| Goose | aaif-goose/goose (moved from block/) | ~55k | Apache-2.0 | v1.53.0 (10-02) | `OPENAI_HOST`, `GOOSE_PROVIDER`, `GOOSE_MODEL` env |
| Cline | cline/cline | ~70k | Apache-2.0 | n/a | custom OpenAI-compatible |
| Aider | Aider-AI/aider | ~49k | Apache-2.0 | stale since 2026-05 | `OPENAI_API_BASE`, `--model openai/<id>` |
| Kilo Code | Kilo-Org/kilocode | ~27.5k | MIT | v7.8.3 (10-01) | opencode-derived |
| Crush | charmbracelet/crush | ~28.5k | FSL-1.1-MIT | v0.97.1 (09-29) | `crush.json` `openai-compat`, `$VAR` keys |
| Qwen Code | QwenLM/qwen-code | ~28k | Apache-2.0 | | `~/.qwen/settings.json` `modelProviders` |
| Continue / cn | continuedev/continue | ~36k | Apache-2.0 | | `config.yaml` with `${{ secrets.X }}` |
| Roo Code | RooCodeInc/Roo-Code | ~24k | Apache-2.0 | ARCHIVED 2026-05-15 | drop |
| Copilot CLI | github/copilot-cli | ~11k | proprietary | | ACP public preview; BYOK UNVERIFIED |
| Qoder CLI | docs.qoder.com | | closed | | wizard-only catalog BYOK (see iFlow) |
| Augment, Kiro, Junie, Poolside | various | | | | ACP agents; BYOK UNVERIFIED |

(Other sibling research files likely cover OpenCode/Codex/Goose/etc. in depth; entries here are only enough to rank.)

---

## Part 2: cross-cutting standards

### 2.1 Agent Client Protocol (ACP, Zed + JetBrains)

- Repo https://github.com/agentclientprotocol/agent-client-protocol (Apache-2.0, ~4.4k stars). Rust crate/schema releases: v1.10.2 (2026-10-01), schema-v1.24.1 (2026-09-30). Protocol v1 is stable; v2 exists in docs (`docs/protocol/v2`, "unstable-v2" features still landing in 1.9/1.10). Transport: JSON-RPC 2.0 over stdio (newline-delimited); streamable HTTP/WebSocket transport is an RFD.
- Model config: yes, via **Session Config Options** (stabilized, "Completed" RFD): agent returns `configOptions` in `session/new` with `category: "model"` (select), `thought_level`, `mode`, plus newly stabilized `model_config` category; client sets values with `session/set_config_option`. This selects among models the agent already knows; it does not carry provider credentials.
- Provider/endpoint config: **RFD "Configurable LLM Providers" (`providers/list`, `providers/set`, `providers/disable`) is only a DRAFT** (rfds/custom-llm-endpoint.mdx; revised 2026-04-19). `providers/set` takes `{providerId, apiType: "anthropic"|"openai"|"azure"|"vertex"|"bedrock"|string, baseUrl, headers}`; process-scoped, MUST NOT persist; capability `agentCapabilities.providers: {}`. No agent I checked advertises it yet (UNVERIFIED across all agents). It is the closest thing to a standard for exactly the kenari use-case, so design the CLI's internal model as `{providerId, apiType, baseUrl, headers}` to align.
- Also stable: ACP Agent Registry (RFD completed): manifest `<id>/agent.json` with `distribution: binary|npx|uvx`, license, icon; registry repo `agentclientprotocol/registry`.
- Agents implementing ACP (docs/get-started/agents.mdx): Factory Droid, Cursor (`agent acp`), Kimi (`kimi acp`), Mistral Vibe, OpenHands (`openhands acp`), Goose, OpenCode, Gemini CLI, Cline, Codex (via adapter), Claude Agent (via Zed adapter), Pi (via `pi-acp` adapter), Hermes Agent, OpenClaw, GitHub Copilot (preview), Qwen Code, Kiro, Junie, Qoder CLI, Augment, Poolside, fast-agent, etc. Amp, Warp, CCR not listed (UNVERIFIED for Amp).
- Takeaway: ACP does not help configure Kenari today; each agent still needs its own config. Optionally, once agents ship `providers/set`, a kenari ACP client shim could set it at session start.

### 2.2 models.dev (sst/models.dev, now anomalyco/models.dev)

- Repo https://github.com/sst/models.dev (redirects to anomalyco); API `https://models.dev/api.json` (also `models.json`, `catalog.json`, `model-schema.json`, `?type=` filter; logos `https://models.dev/logos/{provider}.svg`). 226 providers in live api.json.
- **Kenari IS already listed**: `providers/kenari/provider.toml`:
```toml
name = "Kenari"
npm = "@ai-sdk/openai-compatible"
env = ["KENARI_API_KEY"]
api = "https://kenari.id/v1"
doc = "https://kenari.id/docs"
```
  plus `logo.svg` and 60 model TOMLs. Models use `base_model = "anthropic/claude-fable-5"` inheritance (e.g. `[[reasoning_options]] type="effort" values=[...]`, `[cost] input=0 output=0`). Live api.json shows `limit {context: 1000000, output: 128000}`, `modalities.input [text,image,pdf]`, `canonical_model_id`. DRIFT: models.dev has 60 Kenari models vs 101 in live `GET /v1/models` (72 chat); 12 models in models.dev no longer exist live (e.g. `gemini-2-5-flash`, `glm-5-1`, `kimi-k2-6:free`, `nemotron-3-nano-30b-a3b`) and ~50 live ones are missing (e.g. `claude-opus-5-5`, `claude-sonnet-5-5`, `gpt-6-sol`, `gpt-6-astra`, `grok-4-7`, `gemini-3-8-flash`). Costs are 0 in models.dev (Kenari prices are IDR).
- Schema (packages/core/src/schema.ts): provider: `name`, `npm`, `env[]`, `api`, `doc`. Model: `name`, `description`, `family`, `attachment` (bool, = file/image input), `reasoning`, `reasoning_options[]` (`toggle` | `effort{values: none|minimal|low|medium|high|xhigh|max|default}` | `budget_tokens{min,max}`), `tool_call`, `interleaved` (`true` | `{field: reasoning_content|reasoning_details}`), `structured_output`, `temperature`, `knowledge`, `release_date`, `last_updated`, `modalities{input,output: text|audio|image|video|pdf}`, `open_weights`, `limit{context,input?,output}`, `cost{input,output,reasoning,cache_read,cache_write,input_audio,output_audio,tiers[]}`, `status` (alpha|beta|deprecated), `experimental.modes`, per-model `provider{npm,api,shape: responses|completions,body,headers}` override, `base_model` inheritance, `canonical_model_id` in output.
- Consequence for kenari CLI: a per-model `provider.npm`/`api` override makes it possible to publish Anthropic-protocol Kenari models (`@ai-sdk/anthropic`, `api = "https://kenari.id/v1"`?) in models.dev; today every Kenari model is only declared as OpenAI-compatible, so OpenCode/Kimi/etc. importing from models.dev use `/v1/chat/completions` even for Claude. Refresh the provider PR (add models, drop dead ones, fill real `limit.output`).
- Consumers: OpenCode (primary, "we also use it internally in opencode"; also Kilo CLI by derivation, UNVERIFIED), **Kimi Code CLI** (`DEFAULT_CATALOG_URL = https://models.dev/api.json`; `/provider` and `kimi provider catalog add`; bundled offline snapshot), **Pi** (hydrates its model catalog from models.dev, `pi.dev/models`), **Hermes Agent** (disk cache), **OpenClaw** (model catalog refresh), **CCR** (`scripts/generate-models-json.mjs` pulls api.json), OmniRoute (opt-in capability sync). Not used by Mistral Vibe or OpenHands CLI (grep 0 hits), Droid, Amp, Cursor (UNVERIFIED but no evidence).

### 2.3 Provider-config / gateway discovery conventions (2026)

No ratified standard found (web search for `.well-known` LLM provider discovery returned nothing). De-facto conventions to consider:
1. **CCR provider manifest**: `ccr://provider?...` deep link and `manifest=https://<host>/.well-known/ccr-provider.json` (or any HTTPS URL) with `{ "provider": { name, base_url, protocol, models[], icon, source, account{...} } }`; spec in CCR docs (see 10). Only CCR consumes it.
2. **Kimi Code custom registry** `api.json` in models.dev format (`kimi provider add <url>`), bearer-token-protected private registries supported.
3. **models.dev** `provider.toml` (`npm`, `env`, `api`) is the broadest shared catalog.
4. **ACP `providers/*` RFD** (draft; see 2.1) and ACP Agent Registry `agent.json`.
5. **`GET /v1/models` metadata**: the original OpenAI shape has only `id/object/created/owned_by`. Richer conventions: OpenRouter (`context_length`, `top_provider.max_completion_tokens`, `architecture.input_modalities`, `supported_parameters`, `pricing`), Anthropic (`GET /v1/models` now returns `max_input_tokens`, `max_tokens`, `capabilities{image_input,pdf_input,thinking{types},effort{low..xhigh,max},structured_outputs,...}`, `display_name`, `created_at`; https://platform.claude.com/docs/en/api/models/list). Kenari's live `/v1/models` already exposes `context_length`, `modalities{input,output}`, `reasoning`, `reasoning_options[]`, `reasoning_toggle`, `tool_call`, `endpoints`, `pricing` (IDR micro), `sunset_at`, `pricing_lines` - but NO max-output-token field and no per-model protocol hint (which of chat-completions / responses / messages the model supports). Adding `max_output_tokens` (or OpenRouter-style `top_provider.max_completion_tokens`) and a `protocols` array would let the kenari CLI fill Droid `maxOutputTokens`, Kimi `max_output_size`, and choose anthropic vs openai provider type without hardcoding.
6. Other: `llms.txt` (Amp, Qoder, Cursor docs publish it) for docs discovery only, not provider config.

---

## Design implications for the kenari CLI (summary)

1. Best process-scoped targets: Droid (`--settings file`), Kimi Code (`KIMI_MODEL_*` env, or `KIMI_CODE_HOME` temp dir + config.toml with `api_key_env`), Mistral Vibe (`VIBE_HOME` temp dir + `VIBE_*` envs; key via `api_key_env_var`), Pi (`PI_CODING_AGENT_DIR` + `models.json` with `${KENARI_API_KEY}`), OpenHands (`--override-with-envs`).
2. Persistent-config-only / GUI: Warp (UI), Trae IDE (UI), CCR (deep link), Cursor CLI (unsupported), Amp (account-side Model Routing; no local file), Qoder (catalog only), iFlow (dead).
3. Protocol mapping: Droid `provider` = `anthropic`/`openai`/`generic-chat-completion-api`; Kimi `type` = `anthropic`/`openai`/`openai_responses`; Vibe `api_style` = `anthropic`/`openai`/`openai-responses`; Amp custom URL formats = `chat-completions`/`responses`/`anthropic-messages`; CCR `protocol` = `anthropic_messages`/`openai_chat_completions`/`openai_responses`. Anthropic base URL is the host root (`https://kenari.id`) everywhere (SDK appends `/v1/messages`); OpenAI base is `https://kenari.id/v1`.
4. Env-reference syntaxes: Droid `${VAR}` (settings.json only); Kimi `api_key_env = "VAR"`; Vibe `api_key_env_var = "VAR"`; Pi `$VAR`/`${VAR}`/`!cmd`; OpenHands `LLM_API_KEY` with `--override-with-envs`; Trae Agent `OPENAI_API_KEY` env; OmniRoute-style Continue `${{ secrets.X }}`, Crush `$VAR`.
5. Per-model metadata coverage: Kimi (context, output(anthropic only), caps, efforts) > Vibe (context, images, thinking levels) > Pi (full) > Droid (maxOutputTokens, noImageSupport only) > others none. Kenari `/v1/models` lacks max output tokens; models.dev entry is stale (60 vs 101 models).
6. Kenari-side opportunities: refresh models.dev PR; publish a models.dev-format `api.json` registry (Kimi `kimi provider add`) and a CCR `ccr://provider` link/manifest; extend `/v1/models` with `max_output_tokens` and supported `protocols`.

## Key source URLs
- Factory BYOK https://docs.factory.com/model-independence/byok.md ; settings https://docs.factory.com/droid-cli/settings.md ; CLI ref https://docs.factory.com/droid-cli/cli-reference.md ; LATEST https://downloads.factory.ai/factory-cli/LATEST
- Amp docs index https://ampcode.com/llms.txt ; Model Routing https://ampcode.com/docs/markdown/customize/model-routing ; CLI settings https://ampcode.com/docs/markdown/cli/settings ; npm https://registry.npmjs.org/@ampcode/cli/latest ; terms https://ampcode.com/terms
- Kimi Code https://github.com/MoonshotAI/kimi-code (docs/en/configuration/{providers,env-vars,overrides,config-files}.md) ; archived https://github.com/MoonshotAI/kimi-cli
- OpenHands CLI https://github.com/OpenHands/OpenHands-CLI (README, openhands_cli/stores/agent_store.py)
- Mistral Vibe https://github.com/mistralai/mistral-vibe (README; vibe/core/config/models.py; vibe/core/llm/backend/generic.py)
- Cursor CLI https://cursor.com/docs/cli/reference/configuration.md , /parameters.md , /acp.md , /changelog.md ; forum https://forum.cursor.com/t/cursor-cli-custom-endpoint-and-api-key-support/129424
- Warp https://docs.warp.dev/agents/inference/custom-inference-endpoint/ ; https://github.com/warpdotdev/warp
- iFlow https://github.com/iflow-ai/iflow-cli ; Qoder https://docs.qoder.com/cli/custom-models
- Trae Agent https://github.com/bytedance/trae-agent
- CCR https://github.com/musistudio/claude-code-router (docs/src/content/docs/en/configuration/provider-deeplink.md, guides/cli.md, configuration/configuration-file.md)
- OmniRoute https://github.com/diegosouzapw/OmniRoute (docs/guides/CLI-INTEGRATIONS.md, bin/cli/cli-manifest.mjs)
- Pi https://github.com/earendil-works/pi (packages/coding-agent/docs/models.md, configuration.md)
- ACP https://github.com/agentclientprotocol/agent-client-protocol (docs/rfds/custom-llm-endpoint.mdx, docs/protocol/v1/session-config-options.mdx, docs/get-started/agents.mdx) ; https://agentclientprotocol.com
- models.dev https://github.com/sst/models.dev ; https://models.dev/api.json ; provider dir `providers/kenari/`
- Anthropic models list https://platform.claude.com/docs/en/api/models/list ; OpenRouter https://openrouter.ai/api/v1/models ; Kenari https://kenari.id/v1/models
