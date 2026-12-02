# oh-my-pi (`omp`) smoke

`crates/kenari-harnesses/src/omp.rs`, verified against `can1357/oh-my-pi` release `v19.4.1` (`omp/19.4.1`).

## Mechanism (read from `v19.4.1` source and checked on the binary)

- Custom providers live in `$PI_CODING_AGENT_DIR/models.yml` (default `~/.omp/agent/models.yml`; config root name defaults to `.omp`, movable via `PI_CONFIG_DIR` or `OMP_CONFIG_DIR`).
- `providers.kenari.apiKey` takes a bare environment variable name with no leading `$` (`resolveConfigValue` / `$envExact` in `packages/coding-agent/src/config/resolve-config-value.ts`). Kenari writes the per-launch variable (`SharedCx::key_env`, R81) holding the launch's stand-in (`EnvValue::StandIn`, R90).
- `providers.kenari.auth: apiKey` is required: without it, `resolveCustomModelIsOAuth` (`packages/coding-agent/src/config/custom-models.ts`) sets `isOAuth: true` on `anthropic-messages`, cloaking requests as `claude-cli` with OAuth beta headers and a billing header in the system prompt. (The `-e` / `pi.registerProvider` extension path passes `providerAuth = undefined` in `model-registry.ts`, cannot disable OAuth cloaking, and conflicts with `--no-tools` and `--trusted-extension`.)
- `models.yml`'s `providers.kenari.apiKey` calls `authStorage.setConfig`, which outranks stored credentials in SQLite `agent.db` (`packages/ai/src/auth/cascade.ts`, verified on `omp` 19.4.1 with a planted `kenari` row in `agent.db`). `agent.db` and `models.db` stay symlinked in the shadow home with no database copy or lock conflict.
- `packages/utils/src/dirs.ts` ignores `PI_CODING_AGENT_DIR` when `OMP_PROFILE` or `PI_PROFILE` is set; `packages/utils/src/env.ts` mirrors every `OMP_*` variable onto `PI_*`; auth-broker mode (`OMP_AUTH_BROKER_URL`) ignores local `models.yml`. Kenari unsets these variables (and their `OMP_*`/`PI_*` aliases) with a warning when inherited.
- Effort: `omp` 19.4.1 forwards `minimal`, `low`, `medium`, `high`, `xhigh`, and `max` verbatim on Chat Completions (`reasoning_effort`) and Responses (`reasoning.effort`), and `low` through `max` verbatim on Anthropic Messages (`output_config.effort` under `anthropic-adaptive`). `--thinking off` sends `reasoning_effort: "minimal"` (Chat/Responses) or `output_config.effort: "low"` (Messages) instead of turning reasoning off, so Kenari's `none` effort is refused when explicit and warned/omitted when saved (R80).

## Canary run

To be populated from `sh ci/canary.sh --harness omp`.
