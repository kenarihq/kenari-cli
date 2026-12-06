# Canary report 2026-12-06

Host: linux x86_64. kenari 1.0.0-beta.3 (905a786). Every request went to a local `kenari-fakegw`; nothing was sent to a Kenari endpoint.

## Summary

20 harnesses: 18 passed, 1 blocked, 1 failed; 9 outside the tested range.

| Harness | Version | Range | Result | Failing step |
|---|---|---|---|---|
| claude | 2.1.337 | inside | pass |  |
| codex | 0.174.0 | outside | pass |  |
| grok | 1.0.104 | not verified | pass |  |
| opencode | 1.19.6 | inside | pass |  |
| kilo | 7.8.40 | inside | pass |  |
| crush | 0.105.0 | outside | pass |  |
| pi | 1.8.0 | outside | pass |  |
| kimi | 2.9.0 | outside | pass |  |
| vibe | 3.2.1 | outside | pass |  |
| droid | 1.28.0 | outside | pass |  |
| qwen | 0.29.4 | outside | pass |  |
| goose | n/a | n/a | fail | install |
| aider | 0.86.2 | inside | pass |  |
| hermes | n/a | n/a | blocked |  |
| cline | 3.0.76 | inside | pass |  |
| copilot-cli | 1.0.121 | outside | pass |  |
| dsh | 0.2.2-rc.5 | inside | pass |  |
| omp | 19.4.5 | inside | pass |  |
| junie | 26.11.4 | outside | pass |  |
| openclaw | 2026.12.3 | inside | pass |  |

## Details

### claude

Claude Code, version 2.1.337, tested range >=2.1.206, <2.2.0 (inside), 5 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/claude/node_modules/.bin |
| version | pass | 2.1.337 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/claude/node_modules/@anthropic-ai/claude-code/bin/claude.exe; inside the tested range >=2.1.206, <2.2.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 claude/2.1.337) |
| stand-in | pass | held by claude.exe (ANTHROPIC_AUTH_TOKEN) |
| env-argv | pass | 2 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 1 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### codex

Codex CLI, version 0.174.0, tested range >=0.144.1, <0.163.0 (outside), 7 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/codex/node_modules/.bin |
| version | pass | 0.174.0 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/codex/node_modules/@openai/codex/bin/codex.js; outside the tested range >=0.144.1, <0.163.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 codex/0.174.0) |
| stand-in | pass | held by codex (KENARI_KEY_906FD471318E210F) |
| env-argv | pass | 2 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 3 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### grok

Grok Build, version 1.0.104, tested range none yet (not verified), 5 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/grok/script-home/bin |
| version | pass | 1.0.104 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/grok/script-home/.grok/downloads/grok-linux-x86_64; no tested range yet |
| exit | pass | the session exited 0 |
| gateway | pass | 2 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 grok/1.0.104) |
| stand-in | pass | held by grok-linux-x86_ (GROK_CONFIG, XAI_API_KEY) |
| env-argv | pass | 1 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 1 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### opencode

OpenCode, version 1.19.6, tested range >=1.18.35, <1.20.0 (inside), 13 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/opencode/node_modules/.bin |
| version | pass | 1.19.6 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/opencode/node_modules/opencode-ai/bin/opencode.exe; inside the tested range >=1.18.35, <1.20.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 2 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 opencode/1.19.6) |
| stand-in | pass | held by opencode.exe (KENARI_KEY_65B35CCF791CF336, KENARI_KEY_65B35CCF791CF336) |
| env-argv | pass | 2 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 1 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### kilo

Kilo, version 7.8.40, tested range >=7.8.3, <7.9.0 (inside), 24 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/kilo/node_modules/.bin |
| version | pass | 7.8.40 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/kilo/node_modules/@kilocode/cli/bin/kilo; inside the tested range >=7.8.3, <7.9.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 kilo/7.8.40) |
| stand-in | pass | held by node (KENARI_KEY_7B4652B015D62B51, KENARI_KEY_7B4652B015D62B51), .kilo (KENARI_KEY_7B4652B015D62B51, KENARI_KEY_7B4652B015D62B51) |
| env-argv | pass | 4 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 1 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |
| setup | pass | `kenari setup --persist` exited 0 |
| plain-run | pass | the plain run exited 0 |
| child-key | pass | 1 POST(s), all 200, with child key key_00000001 |
| login-key-absent | pass | no file under HOME held the login key |
| remove | pass | `kenari remove` exited 0 |
| byte-identical | pass | every file is as it was before setup (mode and content), nothing left behind |
| revoked | pass | 1 child key(s) revoked by `remove` |

- after remove, files of the app still hold a kn- key (the app's own copies, not kenari's): .local/share/kilo/kilo.db

### crush

Crush, version 0.105.0, tested range >=0.97.1, <0.99.0 (outside), 32 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/crush/node_modules/.bin |
| version | pass | 0.105.0 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/crush/node_modules/@charmland/crush/run-crush.js; outside the tested range >=0.97.1, <0.99.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 2 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 crush/0.105.0) |
| stand-in | pass | held by node (KENARI_KEY_4FDAA04F36E24A69, KENARI_KEY_4FDAA04F36E24A69), crush (KENARI_KEY_4FDAA04F36E24A69, KENARI_KEY_4FDAA04F36E24A69) |
| env-argv | pass | 3 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 5 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### pi

Pi, version 1.8.0, tested range >=1.0.4, <1.2.0 (outside), 8 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/pi/node_modules/.bin |
| version | pass | 1.8.0 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js; outside the tested range >=1.0.4, <1.2.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 pi/1.8.0) |
| stand-in | pass | held by pi (KENARI_KEY_2C7F2DFF87DEDB75, KENARI_KEY_2C7F2DFF87DEDB75) |
| env-argv | pass | 2 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 4 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### kimi

Kimi Code, version 2.9.0, tested range >=2.1.1, <2.2.0 (outside), 11 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/kimi/node_modules/.bin |
| version | pass | 2.9.0 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/kimi/node_modules/@moonshot-ai/kimi-code/dist/main.mjs; outside the tested range >=2.1.1, <2.2.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 kimi/2.9.0) |
| stand-in | pass | held by kimi-code (KENARI_KEY_97A7027DC997075E, KENARI_KEY_97A7027DC997075E), bash (KENARI_KEY_97A7027DC997075E, KENARI_KEY_97A7027DC997075E) |
| env-argv | pass | 3 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 20 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### vibe

Mistral Vibe, version 3.2.1, tested range >=2.26.0, <2.27.0 (outside), 14 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/vibe/uv-bin |
| version | pass | 3.2.1 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/vibe/uv-tools/mistral-vibe/bin/vibe; outside the tested range >=2.26.0, <2.27.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 vibe/3.2.1) |
| stand-in | pass | held by vibe-rs (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), vibe-app-server (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), gcc (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), collect2 (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), ld (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), git (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), vibe-background (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102), git (KENARI_KEY_7DE7BF97CB72D102, KENARI_KEY_7DE7BF97CB72D102) |
| env-argv | pass | 8 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 64 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### droid

Factory Droid, version 1.28.0, tested range >=0.235.0, <0.239.0 (outside), 9 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/droid/bin |
| version | pass | 1.28.0 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/droid/bin/droid; outside the tested range >=0.235.0, <0.239.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 droid/1.28.0) |
| stand-in | pass | held by droid (KENARI_KEY_7DEC468CE3B2E749, KENARI_KEY_7DEC468CE3B2E749), sh (KENARI_KEY_7DEC468CE3B2E749, KENARI_KEY_7DEC468CE3B2E749), git (KENARI_KEY_7DEC468CE3B2E749, KENARI_KEY_7DEC468CE3B2E749) |
| env-argv | pass | 4 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 2 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### qwen

Qwen Code, version 0.29.4, tested range >=0.25.0, <0.26.0 (outside), 8 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/qwen/node_modules/.bin |
| version | pass | 0.29.4 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/qwen/node_modules/@qwen-code/qwen-code/cli-entry.js; outside the tested range >=0.25.0, <0.26.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 2 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 qwen/0.29.4) |
| stand-in | pass | held by node (KENARI_KEY_B8BB7A347B0138B1, KENARI_KEY_B8BB7A347B0138B1), rg (KENARI_KEY_B8BB7A347B0138B1, KENARI_KEY_B8BB7A347B0138B1), git (KENARI_KEY_B8BB7A347B0138B1, KENARI_KEY_B8BB7A347B0138B1), git (KENARI_KEY_B8BB7A347B0138B1, KENARI_KEY_B8BB7A347B0138B1) |
| env-argv | pass | 4 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 2 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### goose

Goose, version n/a, tested range >=1.53.0, <1.55.0 (n/a), 31 s.

| Step | Result | Detail |
|---|---|---|
| install | fail | curl https://github.com/aaif-goose/goose/releases/latest/download/goose-x86_64-unknown-linux-musl.tar.gz exited with status 22: $ curl https://github.com/aaif-goose/goose/releases/latest/download/goose-x86_64-unknown-linux-musl.tar.gz curl: (22) The requested URL returned error: 404 curl: (22) The requested URL returned error: 404 curl: (22) The requested URL returned error: 404 curl: (22) The requested URL returned error: 404 curl: (22) The requested URL returned error: 404 curl: (22) The requested URL returned error: 404 |

### aider

Aider, version 0.86.2, tested range >=0.86.0, <0.87.0 (inside), 12 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/aider/uv-bin |
| version | pass | 0.86.2 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/aider/uv-tools/aider-chat/bin/aider; inside the tested range >=0.86.0, <0.87.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 aider/0.86.2) |
| stand-in | pass | held by aider (AIDER_OPENAI_API_KEY, OPENAI_API_KEY) |
| env-argv | pass | 2 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 3 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### hermes

Hermes Agent, version n/a, tested range >=0.21.6, <0.22.0 (n/a), 36 s.

| Step | Result | Detail |
|---|---|---|
| install | blocked | no release of the last 4 installs upstream: v0.23.6: uv: browser-harness==0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 depends on browser-harness==0.1.13; v0.23.5: uv: browser-harness==0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 depends on browser-harness==0.1.13; v0.23.4: uv: browser-harness==0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 depends on browser-harness==0.1.13; v0.23.3: uv: browser-harness==0.1.13 depends on pillow==12.3.0 and hermes-agent==0.0.0 depends on browser-harness==0.1.13 |

### cline

Cline CLI, version 3.0.76, tested range >=3.0.69, <3.1.0 (inside), 19 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/cline/wrapper |
| version | pass | 3.0.76 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/cline/wrapper/cline; inside the tested range >=3.0.69, <3.1.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 cline/3.0.76) |
| stand-in | pass | held in the run directory: 13996-810f41e27e515024/providers.json |
| env-argv | pass | 5 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 2 run-directory file(s) read, none held the key |
| world-files | pass | no file of the scratch world held the key |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### copilot-cli

GitHub Copilot CLI, version 1.0.121, tested range >=1.0.118, <1.0.120 (outside), 36 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/copilot-cli/node_modules/.bin |
| version | pass | 1.0.121 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/copilot-cli/node_modules/@github/copilot/npm-loader.js; outside the tested range >=1.0.118, <1.0.120 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 copilot-cli/1.0.121) |
| request-body | pass | /model=glm-5-2 |
| stand-in | pass | held only in expected env by node (COPILOT_PROVIDER_API_KEY), MainThread (COPILOT_PROVIDER_API_KEY), gh (COPILOT_PROVIDER_API_KEY), gh (COPILOT_PROVIDER_API_KEY), gh (COPILOT_PROVIDER_API_KEY), gh (COPILOT_PROVIDER_API_KEY), gh (COPILOT_PROVIDER_API_KEY) |
| env-argv | pass | 9 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 17 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key or stand-in |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |
| precedence-control | pass | without shadow (exit 0), COPILOT_PROVIDER_* beat populated providers.json (1 POST(s) reached the gateway); shadow neutralizes providers.json defensively |

### dsh

DeepSeek Harness, version 0.2.2-rc.5, tested range >=0.2.2-rc.5, <0.3.0 (inside), 47 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/tools/node24/bin, /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/dsh/node_modules/.bin |
| version | pass | 0.2.2-rc.5 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js; inside the tested range >=0.2.2-rc.5, <0.3.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 2 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 dsh/0.2.2-rc.5) |
| request-body | pass | /model=glm-5-2 |
| stand-in | pass | held only in expected env by MainThread (KENARI_KEY_E82D12F092B63A3B) |
| env-argv | pass | 2 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 2 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key or stand-in |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |

### omp

oh-my-pi, version 19.4.5, tested range >=19.4.1, <19.5.0 (inside), 46 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/omp/bin |
| version | pass | 19.4.5 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/omp/bin/omp; inside the tested range >=19.4.1, <19.5.0 |
| exit | pass | the session exited 0 |
| gateway | pass | 1 POST(s), all 200 with the kn-**** credential and one attribution header (kenari/1.0.0-beta.3 omp/19.4.5) |
| request-body | pass | /model=glm-5-2, /reasoning_effort=high |
| stand-in | pass | held only in expected env by omp (KENARI_KEY_4FA100C1942A6DF8) |
| env-argv | pass | 1 process(es) observed, none held the key in its environment or arguments |
| run-dir-files | pass | 5 run-directory file(s) read, none held the key or stand-in |
| output | pass | captured session output held no stand-in |
| world-files | pass | no file of the scratch world held the key or stand-in |
| run-dir-cleaned | pass | kenari's run directory is empty after the session |
| omp-messages | pass | POST /v1/messages 200, model=claude-fable-5, output_config.effort=high, ua="omp/19.4.5", no OAuth cloaking |
| omp-responses | pass | POST /v1/responses 200, model=resp-canary-1, reasoning.effort=high |
| omp-chat-lineage-effort | pass | qwen3-coder and kimi-k3-test both sent POST /v1/chat/completions 200 with reasoning_effort=medium and no enable_thinking |
| omp-agent-db-decoy | pass | models.yml setConfig beat planted kenari row (decoy-sqlite-key) in agent.db (POST 200) |
| omp-dotenv-control | pass | plain omp failed on agent .env OMP_AUTH_BROKER_URL; kenari stripped both broker and KENARI_API_KEY (DOTENV_CHECK key=unset broker=unset); ~/.env, .env.development, and unparsed agent .env refused (0 POSTs) |
| omp-overlay-precedence | pass | plain omp loaded all 4 extensions and failed on auth.broker; kenari --config + --no-extensions + shadow config.yml blocked all 4 extensions, cleared decoy modelRoles.default without --model (POST 200 model=agnes-2-0-flash:free), kept real config.yml byte-for-byte intact, and warned (POST 200 model=glm-5-2) |
| omp-launch-daemon | pass | tool call bash(name=canary-probe) refused by --config overlay over both global and project config.yml (Service launch is disabled); ~/.omp/run has no daemon.db, zero key/stand-in hits, and no broker warning when config.yml has no auth.broker |
| omp-guards-control | pass | passthrough --model and --cwd refused before launch (0 POSTs) |

### junie

Junie CLI, version 26.11.4, tested range >=26.10.0, <26.11.0 (outside), 9 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/junie/script-home/.local/bin |
| version | pass | 26.11.4 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/junie/script-home/.local/bin/junie; outside the tested range >=26.10.0, <26.11.0 |
| setup | pass | `kenari setup --persist` exited 0 |
| plain-run | pass | the plain run exited with status 1; only its request to the gateway is judged (child-key) |
| child-key | pass | 7 POST(s), all 200, with child key key_00000001 |
| login-key-absent | pass | no file under HOME held the login key |
| remove | pass | `kenari remove` exited 0 |
| byte-identical | pass | every file is as it was before setup (mode and content), nothing left behind |
| revoked | pass | 1 child key(s) revoked by `remove` |

- the plain run output, last lines: at '/sys/fs/cgroup' seems to have moved to '/../../jupyter-children', detected limits won't be accurate Junie 26.11.4 (4231.3) (pid=16241): log file: /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/worlds/junie-persist/home/.junie/logs/log-2026-12-06_121349-pid-16241.log Authenticated successfully [38;5;203m? The model returned an unexpected response format. Try again or switch to a different model.[0m Junie failed with the message: Failed to build 'issue.md.junie_standalone'
- wrote /home/kwjob/.junie outside the prefix; moved it into the quarantine /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/quarantine/junie, which is removed with the prefix

### openclaw

OpenClaw, version 2026.12.3, tested range >=2026.9.0, <2026.13.0 (inside), 40 s.

| Step | Result | Detail |
|---|---|---|
| install | pass | latest release installed; PATH gets /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/tools/node24/bin, /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/openclaw/node_modules/.bin |
| version | pass | 2026.12.3 at /var/lib/kw-bare/jobs/20261206-120436-905a786c/src/target/canary/inst/openclaw/node_modules/openclaw/openclaw.mjs; inside the tested range >=2026.9.0, <2026.13.0 |
| setup | pass | `kenari setup --persist` exited 0 |
| plain-run | pass | the plain run exited 0 |
| child-key | pass | 1 POST(s), all 200, with child key key_00000001 |
| login-key-absent | pass | no file under HOME held the login key |
| remove | pass | `kenari remove` exited 0 |
| byte-identical | pass | every file is as it was before setup (mode and content), nothing left behind |
| revoked | pass | 1 child key(s) revoked by `remove` |
