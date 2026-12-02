# Codewhale smoke

`crates/kenari-harnesses/src/codewhale.rs`, verified against **Codewhale 0.10.4** (`codewhale-hq/Codewhale` commit `48669ad`, npm `codewhale@0.10.4`, binary `codewhale` / `codew`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
npm i --prefix "$P/codewhale" --no-audit --no-fund codewhale@0.10.4
"$P/codewhale/node_modules/.bin/codewhale" --version
```

## Key design points verified against 0.10.4 (`48669ad`) source

- **R61 guards (`crates/cli/src/lib.rs`, `crates/engine/src/runtime_options.rs`):** `--config` and `--profile` are long-only (`-c` is `--continue` and `-p` is `--prompt`, so neither short flag is guarded). `--provider`, `--api-key`, `--base-url`, and `--set` (TOML keyed guard on `provider`, `providers.*`, `base_url`, `api_key`, `auth_mode`, `profile`) are refused.
- **Override environment cleanup (`crates/paths/src/lib.rs`, `crates/config/src/env_overrides.rs`, `crates/runtime/src/config.rs`, `crates/tui/src/lib.rs`):** Removes all 21 preferred and legacy override variables (`CODEWHALE_*` and `DEEPSEEK_*`, including `DEEPSEEK_CONFIG_PATH`, `DEEPSEEK_PROFILE`, `DEEPSEEK_DEFAULT_TEXT_MODEL`, `DEEPSEEK_AUTH_MODE`, `CODEWHALE_API_KEY`, `DEEPSEEK_API_KEY`, `CODEWHALE_API_BASE`, and `CODEWHALE_CLI_API_KEY*`) with a notice. Drops unused `CODEWHALE_CONFIG`.
- **Shadow `config.toml` merge and credential safety (`crates/runtime/src/config.rs`):** Removes top-level `profile`, `base_url`, `api_key`, and `auth_mode`, strips every literal `api_key` across all tables via R82 `Depth::Full` inspection (so no second on-disk copy of an active key can land in the shadow), and sets `route_preferences_version = 1` so legacy `settings.toml` `default_provider` cannot override the plan's provider via `apply_saved_selection`.
- **Lock files (`crates/config/src/config_document.rs`, `crates/runtime/src/settings.rs`, `crates/util/src/lock.rs`):** Both `config.toml.lock` and `settings.toml.lock` are opened with `O_NOFOLLOW` and reject symlinks. Both are owned as real empty files in the shadow home.
- **Effort handling (`crates/engine/src/client/reasoning_effort.rs`, `responses.rs`, `anthropic.rs`, `crates/config/src/settings_schema.rs`):** `ProviderKind::Custom` sends no `reasoning_effort` over Chat Completions (`OpenAiChat`), so explicit effort is refused and saved effort is warned and omitted on Chat. Responses sends `body["reasoning"]["effort"]` and Anthropic sends `body["thinking"]`, accepting `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` (mapping `none` to `off`).
- **Project overlay protection (`crates/cli/src/lib.rs`, `crates/tui/src/lib.rs`):** Root `--model <id>` is placed before passthrough arguments, setting `environment_model_applied = true` so `<workspace>/.codewhale/config.toml` and `.deepseek/config.toml` cannot override kenari's chosen model (R65).
- **Context limits (`crates/config/src/provider_toml.rs`):** `context_window` and `model_context_windows` are deserialized as `u32`. Values above `u32::MAX` are omitted with a warning notice.
- **Populated-home and request-body canary:** `xtask/src/canary/recipe.rs` pre-populates `{home}/.codewhale/config.toml` (with decoy top-level overrides and provider literal keys), `settings.toml` (`default_provider = "openai"`), `config.toml.lock`, `settings.toml.lock`, and `{work}/.codewhale/config.toml` (`model = "wrong-project-model"`), then runs `kenari run codewhale --model claude-fable-5 --effort high -- exec --no-tools "say hi"`. Passing requires the fake gateway to record `/model = "claude-fable-5"` and `/thinking/type = "enabled"` under `StandInPolicy::EnvOnly(LaunchVar)`.

## Canary run

Taken 2026-12-02 via `sh ci/canary.sh --harness copilot-cli,dsh,codewhale` (`20261202-115041-717e4c3d`, linux x86_64, 9 s):

| Step | Result | Detail |
|---|---|---|
| version | pass | `0.10.4`, inside `>=0.10.4, <0.11.0` |
| exit | pass | exited 0 |
| gateway | pass | 1 POST, 200, `kn-****`, `X-Kenari-Client: kenari/0.1.0 codewhale/0.10.4` |
| request-body | pass | `/model=claude-fable-5, /thinking/type=enabled` |
| stand-in | pass | held only in `KENARI_KEY_<hex>` |
| env-argv | pass | 7 process(es) observed, none held the key or stand-in in argv |
| run-dir-files | pass | 18 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | run directory empty after the session |
