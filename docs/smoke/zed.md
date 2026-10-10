# Zed smoke

Evidence for `crates/kenari-harnesses/src/zed.rs`, 2026-10-10. **Zed was not run.** It is a windowed editor that needs a GPU and a display, and no headless mode loads settings and lists providers; so this page is the file-level canary the spec asks for GUI-only targets, plus what was read in the source. Strategy: PatchedFile `settings.json`; key placement: a paste.

## What was read, and where

Zed 1.23.x: `https://github.com/zed-industries/zed` at the commit of 2026-10-09 (the latest stable, `v1.23.2`, was tagged 2026-10-07). Sparse checkout of `docs/src/ai`, `crates/language_models`, `crates/settings_content`, `crates/paths`, `crates/open_ai`, `crates/anthropic`.

| Question | Answer, and the file it comes from |
|---|---|
| Where is the settings file? | Linux: `$FLATPAK_XDG_CONFIG_HOME` or `$XDG_CONFIG_HOME` or `~/.config`, plus `zed/settings.json`; macOS `~/.config/zed/settings.json`; Windows `%APPDATA%\Zed\settings.json` (`crates/paths/src/paths.rs`, `config_dir`). |
| Does Zed fetch the endpoint's model list? | No: `open_ai_compatible.rs` uses `available_models` only. The catalog is rendered into the file. |
| URL handling | OpenAI: `{api_url}/chat/completions` and `{api_url}/responses` (`open_ai/src/open_ai.rs:1215`, `responses.rs:863`), so `api_url` is `<origin>/v1`. Anthropic: `{api_url}/v1/messages` (`anthropic/src/anthropic.rs:483`), so `api_url` is the origin. |
| Required model fields | `name`, `max_tokens`; the capability booleans are required once the object is present (`settings_content/src/language_model.rs`: `OpenAiCompatibleModelCapabilities`, `AnthropicCompatibleModelCapabilities`). |
| Where is the key? | The system keychain (entered in Settings) or the environment variable `format!("{id}_API_KEY").to_case(UpperSnake)` (`provider/api_compatible.rs:31`); a non-empty variable wins over the keychain; the docs say "Do not put API keys in `settings.json`". |
| Can `custom_headers` carry the key? | No: Zed ignores an override of `Authorization` and of the other headers it manages (`use-api-access.md`, "Custom Headers"); and a provider with no stored key is unauthenticated, so its models are not offered. |
| What if a name is in both maps? | The `anthropic_compatible` entry is ignored with a warning (`language_models.rs`: "an `openai_compatible` provider with the same name exists"). Hence two ids. |
| Why not `kenari` as the id? | The id decides the variable. `kenari` reads `KENARI_API_KEY`, which a shell exporting the login key for kenari already sets, and a non-empty variable beats the keychain: the login key would reach Zed ahead of the child key. `kenari-zed` reads `KENARI_ZED_API_KEY`, `kenari-zed-messages` `KENARI_ZED_MESSAGES_API_KEY`. |

So the key is a paste (once per provider in use). `Env` is not offered: it names one variable and the two providers have two.

## The file-level run through the real binary

`docs/smoke/m4b-zed.sh` (needs `SMOKE`, `KBIN`, `GWBIN`, `FIXTURE`): the real `kenari`, the fake gateway on `127.0.0.1`, a stand-in `zed` on PATH that only answers `--version`, and a pseudo-terminal from `script(1)` for the paste (kenari shows a pasted key on a terminal only). HOME starts as the `zed/existing` canary: the default header comments, the user's own `agent`, `anthropic`, a `my-proxy` OpenAI-compatible provider with a comment, `theme` with a trailing comment, trailing commas, and a `keymap.json`. The pasted output:

```
## before
644 827f1fc5864e16cf ./.config/zed/keymap.json
644 737a8d0a220ee3c3 ./.config/zed/settings.json
stored in $SMOKE/h-zed/.kenari-home/config/credentials (mode 0600)
## harnesses
ID        NAME           TIER  LIFECYCLE    STATUS
zed       Zed            2     active       installed 1.23.2
## setup --persist zed, with no terminal: the key cannot be shown, so nothing is made
    kenari will show a new Kenari key for Zed once on this terminal, for you to paste into: Zed > Settings > AI > LLM Providers > kenari-zed and kenari-zed-messages > API key. It writes no key into any file of Zed.

error: Zed cannot be set up: it takes a key you paste, which kenari only shows on a terminal. Nothing was changed
## setup --persist zed, on a terminal
will be configured in place: Zed 1.23.2
  Zed 1.23.2

Zed
  edited $SMOKE/h-zed/.config/zed/settings.json
  do this yourself: Paste the Kenari key into: Zed > Settings > AI > LLM Providers > kenari-zed and kenari-zed-messages > API key (the same key in each: Zed keeps one key per provider)
after the paste, pick a Kenari model in the Agent Panel's model selector, or set agent.default_model in settings.json
Zed needs a context window for every model and Kenari publishes none for qwen3-8-max, so 128000 was written for it
ok: made a key for Zed: kn-2050… (kenari-cli · zed · smokehost)

Paste this key for Zed into: Zed > Settings > AI > LLM Providers > kenari-zed and kenari-zed-messages > API key


kenari does not write it into any file of Zed, and does not print it again. It is a separate key: `kenari remove` revokes it.
ok: setup finished
## settings.json: what changed (the user's lines are intact; no key anywhere)
28a29,1054
>       "kenari-zed": {
>         "api_url": "http://127.0.0.1:33452/v1",
>         "available_models": [
>           {
>             "name": "agnes-2-0-flash:free",
>             "display_name": "agnes-2-0-flash:free",
>             "max_tokens": 256000,
...
## the file as Zed would parse it (comments and trailing commas dropped)
openai_compatible my-proxy (the user's own, untouched)
openai_compatible kenari-zed http://127.0.0.1:33452/v1 64 models; first: agnes-2-0-flash:free ['chat_completions', 'images', 'interleaved_reasoning', 'max_tokens_parameter', 'parallel_tool_calls', 'prompt_cache_key', 'tools']
anthropic_compatible kenari-zed-messages http://127.0.0.1:33452 8 models; first: claude-fable-5 ['images', 'prompt_caching', 'tools']
## any kn- key in HOME outside kenari's own directory (there must be none: the key is pasted, never written)
(end of list)
## the server's view of the child
key_00000001 kenari-cli · zed · smokehost active
## doctor zed
ok    login           logged in with kn-1091…0911 ($SMOKE/h-zed/.kenari-home/config/credentials (mode 0600)), and the gateway accepts it
ok    keychain        not used: KENARI_CREDENTIAL_STORE=file keeps keys in $SMOKE/h-zed/.kenari-home/config/credentials
ok    target:zed      unchanged since kenari wrote it; still yours to do: Paste the Kenari key into: Zed > Settings > AI > LLM Providers > kenari-zed and kenari-zed-messages > API key (the same key in each: Zed keeps one key per provider)
ok    key:zed         its key kn-2050… (kenari-cli · zed · smokehost) is active on the server (never used)
ok    version:zed     Zed 1.23.2 is inside the tested range (>=1.23.0, <1.24.0)
10 ok, 0 to look at, 0 failed
## sync after the catalog shrinks to the rich fixture
Zed (zed): synced
  edited $SMOKE/h-zed/.config/zed/settings.json
  do this yourself: Paste the Kenari key into: Zed > Settings > AI > LLM Providers > kenari-zed-messages > API key
after the paste, pick a Kenari model in the Agent Panel's model selector, or set agent.default_model in settings.json
## an edit inside kenari's keys stops sync
warning: Zed (zed) was not synced: $SMOKE/h-zed/.config/zed/settings.json has values you changed after kenari wrote them, so kenari stopped and changed nothing:
  /language_models/anthropic_compatible/kenari-zed-messages/api_url
    before kenari: (not set)
    kenari wrote:  "http://127.0.0.1:33452"
    now:           "https://my.gateway"
Put your changes elsewhere, or run again with --force to overwrite them (a backup is kept).
## ... and so does remove, which leaves the record in place
Zed
warning: zed was not removed: $SMOKE/h-zed/.config/zed/settings.json has values you changed after kenari wrote them, so kenari stopped and changed nothing:
  /language_models/anthropic_compatible/kenari-zed-messages/api_url
    before kenari: (not set)
    kenari wrote:  "http://127.0.0.1:33452"
    now:           "https://my.gateway"
## remove zed
  edited $SMOKE/h-zed/.config/zed/settings.json
ok: revoked the key of zed: kn-2050… (kenari-cli · zed · smokehost)
ok: removed Zed
## after: byte for byte
IDENTICAL
```

Read: without a terminal setup stops before anything is made ("it takes a key you paste, which kenari only shows on a terminal. Nothing was changed"); on a terminal it merged the two providers into `settings.json` (the user's lines, comments and commas untouched), made the child key (`kenari-cli · zed · smokehost`), showed it once, and wrote it nowhere (`grep` over HOME finds no `kn-`). After the catalog shrank, `sync` kept only the Messages provider (the OpenAI one and its parent were taken away again); an edit inside kenari's keys stopped both `sync` and `remove` with the three-way diff and changed nothing; with the edit undone `remove` took the settings back, revoked the child, and the tree is `IDENTICAL`.

## Not verified

- That a running Zed accepts these entries. The settings types were read from source, not exercised.
- The click path in the paste instruction (Settings > AI > LLM Providers > provider > API key) is from Zed's docs.
- Zed's `settings.json` may be opened with the editor at the same time; Zed reloads it when it changes on disk.
