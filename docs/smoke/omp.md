# oh-my-pi (`omp`) smoke

`crates/kenari-harnesses/src/omp.rs`, verified against **oh-my-pi 19.4.1** (GitHub release `can1357/oh-my-pi` `v19.4.1`, binary `omp`), exercised by the canary recipe in `xtask/src/canary/recipe.rs` against `kenari-fakegw`. Preamble and conventions: [README.md](README.md).

## Install

```sh
curl -fsSL -o "$P/omp" https://github.com/can1357/oh-my-pi/releases/download/v19.4.1/omp-linux-x64
chmod +x "$P/omp"
"$P/omp" --version
```

## Key design points verified against 19.4.1 source and binary

- **Custom provider path (`packages/utils/src/dirs.ts`, `packages/coding-agent/src/config/model-registry.ts`):** Custom providers live in `$PI_CODING_AGENT_DIR/models.yml` (default `~/.omp/agent/models.yml`; config root defaults to `.omp`, movable via `PI_CONFIG_DIR` or `OMP_CONFIG_DIR`).
- **Bare env var name (`packages/coding-agent/src/config/resolve-config-value.ts`):** `providers.kenari.apiKey` uses `$envExact` and takes a bare environment variable name with no leading `$` (`SharedCx::key_env`, R81), holding only the per-launch stand-in (`EnvValue::StandIn`, R90).
- **`auth: apiKey` for Anthropic Messages (`packages/coding-agent/src/config/custom-models.ts`):** Without `auth: apiKey`, `resolveCustomModelIsOAuth` sets `isOAuth: true` on `anthropic-messages`, cloaking requests as `claude-cli` with OAuth beta headers and a billing header in the system prompt. The `-e` / `pi.registerProvider` extension path hardcodes `providerAuth = undefined` in `model-registry.ts`, cannot disable OAuth cloaking, and conflicts with `--no-tools` and `--trusted-extension`.
- **SQLite credential precedence (`packages/ai/src/auth/cascade.ts`):** `models.yml`'s `providers.kenari.apiKey` calls `authStorage.setConfig`, which outranks stored credentials in SQLite `agent.db` (verified against `omp` 19.4.1 with a planted `kenari` row in `agent.db`). `agent.db` and `models.db` stay symlinked in the shadow home with no database copy or lock conflict.
- **Environment isolation (`packages/utils/src/dirs.ts`, `packages/utils/src/env.ts`):** `OMP_PROFILE` / `PI_PROFILE` make `omp` ignore `PI_CODING_AGENT_DIR`; `env.ts` mirrors every `OMP_*` variable onto `PI_*` (so `OMP_CODING_AGENT_DIR` overwrites `PI_CODING_AGENT_DIR`); `OMP_AUTH_BROKER_URL` ignores local `models.yml`. Kenari unsets these variables (and their `OMP_*`/`PI_*` aliases) with a warning when inherited.
- **Effort (`packages/coding-agent/src/thinking/levels.ts`, `packages/ai/src/providers/`):** `omp` 19.4.1 forwards `minimal`, `low`, `medium`, `high`, `xhigh`, and `max` verbatim on Chat Completions (`reasoning_effort`) and Responses (`reasoning.effort`), and `low` through `max` verbatim on Anthropic Messages (`output_config.effort` under `anthropic-adaptive`). `--thinking off` sends `reasoning_effort: "minimal"` (Chat/Responses) or `output_config.effort: "low"` (Messages) instead of turning reasoning off, so Kenari's `none` effort is refused when explicit and warned/omitted when saved (R80).

## Canary run

Taken 2026-12-02 via `sh ci/canary.sh --harness omp` (`20261202-163740-f8255ef9`, linux x86_64, 33 s), against a populated home (`omp models` creating `agent.db` and `models.db`, a colliding decoy `~/.omp/agent/models.yml` pointing at `http://127.0.0.1:9/v1`, and `OMP_PROFILE=decoy-profile` in the launch environment):

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed (`omp-linux-x64` verified against `SHA256SUMS.txt`) |
| version | pass | `19.4.1`, inside `>=19.4.1, <19.5.0` |
| exit | pass | exited 0 |
| gateway | pass | 1 POST, 200, `kn-****`, `X-Kenari-Client: kenari/0.1.0 omp/19.4.1` |
| request-body | pass | `/model=glm-5-2`, `/reasoning_effort=high` |
| stand-in | pass | held only in `KENARI_KEY_<hex>` |
| env-argv | pass | 1 process observed, none held the key or stand-in in argv |
| run-dir-files | pass | 13 run-directory files read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key or stand-in |
| run-dir-cleaned | pass | run directory empty after the session |
