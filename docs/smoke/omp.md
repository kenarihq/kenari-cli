# oh-my-pi (`omp`) smoke

`crates/kenari-harnesses/src/omp.rs`, verified against **oh-my-pi 19.4.1** (GitHub release `can1357/oh-my-pi` `v19.4.1`, binary `omp`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
curl -fsSL -o "$P/omp" https://github.com/can1357/oh-my-pi/releases/download/v19.4.1/omp-linux-x64
chmod +x "$P/omp"
"$P/omp" --version
```

## Key design points verified against 19.4.1 source and binary

- **Agent directory (`packages/utils/src/dirs.ts`, `packages/utils/src/env.ts`):** `omp` reads `PI_CODING_AGENT_DIR` (never `OMP_CODING_AGENT_DIR`) and `PI_CONFIG_DIR` (default `.omp`, never `OMP_CONFIG_DIR`) from the process environment. An active named profile (`OMP_PROFILE`, falling back to `PI_PROFILE` when `OMP_PROFILE` is unset; empty or `"default"` selects the default profile) overrides `PI_CODING_AGENT_DIR` to `~/<configDir>/profiles/<name>/agent`. After dotenv loading, `refreshDirsFromEnv()` honors a dotenv-supplied `PI_CODING_AGENT_DIR` (or `OMP_CODING_AGENT_DIR`, mirrored to `PI_*` inside `parseEnvFile`). On XDG-migrated Linux/macOS homes (`omp config init-xdg`), `agent.db` lives under `$XDG_DATA_HOME/omp` (or `$XDG_DATA_HOME/omp/profiles/<name>`).
- **Custom provider path and bare env var (`packages/coding-agent/src/config/model-registry.ts`, `resolve-config-value.ts`):** Custom providers live in `<agentDir>/models.yml`. `providers.kenari.apiKey` uses `$envExact` and takes a bare environment variable name with no leading `$` (`SharedCx::key_env`, R81), holding only the per-launch stand-in (`EnvValue::StandIn`, R90).
- **`auth: apiKey` for Anthropic Messages (`packages/coding-agent/src/config/custom-models.ts`):** Without `auth: apiKey`, `resolveCustomModelIsOAuth` sets `isOAuth: true` on `anthropic-messages`, cloaking requests as `claude-cli` with OAuth beta headers and a billing header in the system prompt. The `-e` / `pi.registerProvider` extension path hardcodes `providerAuth = undefined` in `model-registry.ts`, cannot disable OAuth cloaking, and conflicts with `--no-tools` and `--trusted-extension`.
- **SQLite credential precedence (`packages/ai/src/auth/cascade.ts`):** `models.yml`'s `providers.kenari.apiKey` calls `authStorage.setConfig`, which outranks stored credentials in SQLite `agent.db`. `agent.db` and `models.db` stay symlinked in the shadow home with no database copy or lock conflict.
- **Dotenv layers (`packages/utils/src/env.ts`, `packages/coding-agent/scripts/compile-binary.ts`):** Compiled binaries set `autoloadDotenv: false` (disabling Bun's built-in `.env`/`.env.local` autoloader), while npm/bun installs run Bun's autoloader on `<cwd>/.env` and `<cwd>/.env.local`. In both installs, `env.ts` eagerly parses `<cwd>/.env`, `<agentDir>/.env`, `<configRoot>/.env`, and `~/.env`, mirrors `OMP_*` to `PI_*` within each file, and fills any unset or empty variable in `Bun.env`. Kenari sets `OMP_PROFILE=default` (non-empty, blocking dotenv profile activation and overriding `PI_PROFILE`), owns `<agentDir>/.env` in the shadow stripping `KENARI_API_KEY` and all override variables in both `OMP_*`/`PI_*` spellings (with R74/R82 checks), and inspects `<cwd>/.env`, `<cwd>/.env.local`, `<configRoot>/.env`, and `~/.env` at Full detection (R82 fail-closed if unreadable, refusing launch if they assign `KENARI_API_KEY` or any guarded override).
- **Config overlay (`--config`), launch daemon, and auth broker (`packages/coding-agent/src/config/settings.ts`, `launch/services.ts`, `session/auth-broker-config.ts`):** A kenari-owned YAML overlay passed via `--config` outranks both global `config.yml` and project `.omp/config.yml`. It pins all 12 built-in chat/judge `modelRoles` (`default`, `smol`, `slow`, `vision`, `plan`, `commit`, `tiny`, `memory`, `task`, `advisor`, `widget`, `judge`) to `kenari/<model>`, disables `retry.modelFallback` and clears `retry.fallbackChains` with a `null` tombstone (so `#deepMerge` does not preserve lower-layer keys), disables `advisor.enabled`, disables `launch.enabled` and `launch.persist` (preventing the `launch` service path in `bash` from persisting shell env, including the stand-in, to `~/.omp/run/daemon/daemon.db`), clears `extensions` and `enabledModels`, and sets `images.questionRouting: active`. Because `resolveAuthBrokerConfig` reads `auth.broker.url` and `auth.broker.token` only from `OMP_AUTH_BROKER_*` env vars and persisted global `config.yml` / `config.yaml` (never from `--config` overlays and never `PI_AUTH_BROKER_*`; `ignoreLocalModelConfig` is only for `omp auth-gateway` server mode), the shadow also owns `config.yml` / `config.yaml` and removes `/auth/broker`, `/auth.broker.url`, and `/auth.broker.token`. Note that `OMP_CONFIG_FILES` and `OMP_*_MODEL` are not read from `process.env` (only mirrored from `OMP_*` to `PI_*` inside dotenv files).
- **Effort and Chat lineage compat (`packages/catalog/src/compat/resolve.ts`, `packages/ai/src/providers/openai-shared.ts`, `packages/coding-agent/src/thinking/levels.ts`):** Lineage rules give `qwen*` ids `thinkingFormat: "qwen"` (`enable_thinking` without `reasoning_effort`) and remap `kimi-k3*` levels through a host-independent `reasoning-effort-map` (`medium` -> `high`, etc.). Every Chat model therefore pins `compat.thinkingFormat: "openai"`, an identity `compat.reasoningEffortMap`, and (when `thinking` is emitted) an identity `thinking.effortMap`. On Anthropic Messages, `thinking.mode: "anthropic-adaptive"` is only emitted when the model advertises `xhigh` or `max`. Because `--thinking off` sends `minimal`/`low` on the wire and out-of-ladder levels are clamped client-side by `omp`, both `none` and out-of-ladder levels are refused when explicit and warned/omitted when saved (R80).
- **Loopback classification (`packages/catalog/src/compat/resolve.ts:392-394, 610-635`):** `PROXY_OPENAI_COMPAT_PROVIDERS` is hardcoded to `{ litellm, bifrost }`, so `omp` classifies the local router (`http://127.0.0.1:<port>/v1`) as a local OpenAI-compat backend (`toolSchemaFlavor: "grammar"` on non-Kimi Chat models, `clampOutputToModelMax: true`, `replayReasoningContent: true`). `models-config-schema-bundle.ts` does not expose those three fields in `OpenAICompatFields`, so they cannot be overridden in `models.yml`.
- **Guards and session resume (`packages/coding-agent/src/cli-commands.ts`, `flag-tables.ts`):** Subcommand detection mirrors `cli-commands.ts:418-501`, catching subcommands and aliases hoisted behind leading flags (`--offline auth`, `-p plugins install`, etc.) and allowing only plain launch, `launch`, `acp`, and top-level help/version. `--plugin-dir`, `--advisor`, `--models`, and session resume flags (`-c`, `-r`, `--resume`, `--restore`, `--session`, `--fork`, `--from-claude`, `--from-codex`) are refused; resume stays refused even with `--model` because resumed sessions can revive subagents or project scopes outside Kenari.

## Canary run

Taken 2026-12-02 via `sh ci/canary.sh --harness omp` (`20261202-181520-514877c3`, linux x86_64, 47 s), against a populated home (`omp models` creating `agent.db` and `models.db`, a colliding decoy `~/.omp/agent/models.yml` pointing at `http://127.0.0.1:9/v1`, and `OMP_PROFILE=decoy-profile` in the launch environment), plus wire, lineage effort, `agent.db` decoy, dotenv, config overlay precedence, and launch-daemon checks:

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed (`omp-linux-x64` verified against `SHA256SUMS.txt`) |
| version | pass | `19.4.1`, inside `>=19.4.1, <19.5.0` |
| exit | pass | exited 0 |
| gateway | pass | 1 POST, 200, `kn-****`, `X-Kenari-Client: kenari/0.1.0 omp/19.4.1` |
| request-body | pass | `/model=glm-5-2`, `/reasoning_effort=high` |
| stand-in | pass | held only in `KENARI_KEY_<hex>` |
| env-argv | pass | 1 process observed, none held the key or stand-in in argv |
| run-dir-files | pass | 9 run-directory files read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key or stand-in |
| run-dir-cleaned | pass | run directory empty after the session |
| omp-messages | pass | POST `/v1/messages` 200, `model=claude-fable-5`, `output_config.effort=high`, `ua="omp/19.4.1"`, no OAuth cloaking |
| omp-responses | pass | POST `/v1/responses` 200, `model=resp-canary-1`, `reasoning.effort=high` |
| omp-chat-lineage-effort | pass | `qwen3-coder` and `kimi-k3-test` both sent POST `/v1/chat/completions` 200 with `reasoning_effort=medium` and no `enable_thinking` |
| omp-agent-db-decoy | pass | `models.yml` `setConfig` beat planted `kenari` row (`decoy-sqlite-key`) in `agent.db` (POST 200) |
| omp-dotenv-control | pass | agent `.env` filtered in shadow (POST 200); external `~/.env` with `KENARI_API_KEY` refused before launch (0 POSTs) |
| omp-overlay-precedence | pass | plain `omp` failed against hostile global/project `config.yml` (`Code(1)`); kenari `--config` overlay + shadow `config.yml` beat both (POST 200 `model=glm-5-2`) |
| omp-launch-daemon | pass | tool call `bash(name=canary-probe)` refused by overlay (`Service launch is disabled`); `~/.omp/run` has no `daemon.db` and zero key/stand-in hits |
