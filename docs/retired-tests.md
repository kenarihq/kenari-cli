# Retired and re-homed JS test cases

DESIGN.md §11.2: every case of the Node CLI's suite is ported under its own name (in
snake_case, with its lesson comment) or listed here with the reason. This file is
organised by Rust crate; each milestone branch adds its own section.

## kenari-router (`crates/kenari-router`)

Ported in `tests/v2_router.rs` (all 20 behavioural cases of `test/v2-router.test.js`),
`tests/contract.rs` (the three router cases of `test/contract.test.js`) and the unit
tests in `src/claude/tests.rs` and `src/hooks/tests.rs` (`claudeRoutesEverySlot needs
every slot, not just one` and `grokRoutesEverySlot` from
`test/v2-runtime-supervisor.test.js`).

| JS case | Status | Why |
|---|---|---|
| `router isolates native and Kenari model, auth, headers, and token rewrites` | ported, one assertion retired | The case also asserted that `max_tokens` 32000 became 128000 through a `compatibility` rule. `src/cli.js` never passed `compatibility` to `startRouter` (it is not in `routerOptions`), so the rule never ran outside this test. It is not ported; the Rust case asserts the Kenari body keeps `max_tokens` untouched. If the gateway ever needs the raise, it is a hook, not a router option. |
| `router child exits when wrapper parent IPC closes` | retired | There is no child process: the router runs on a thread of the `kenari` process. Its lifetime is the `RouterHandle`'s. Replaced by `dropping_the_handle_stops_the_router` and `shutdown_closes_open_connections_including_a_stream_in_flight` in `tests/transport.rs`. |
| `router child strips eval-only parent arguments` | retired | It tested `sanitizeForkExecArgv`, which exists only to fork a Node child. Nothing to port. |
| `Claude adapter only detects installation and never edits settings` (`test/claude.test.js`) | not a router case | Harness detection. Belongs to `kenari-harnesses` (`Harness::detect`), where the M3 port covers it. |
| `Grok adapter only detects installation and never edits config` (`test/grok.test.js`) | not a router case | Same. |
| `Codex adapter only detects installation and never edits config`, `Codex catalog uses gateway reasoning options, including explicit empty options` (`test/codex.test.js`) | not router cases | Detection and the rewrite of Codex's `model_catalog_json` are harness plan work (`kenari-harnesses`, `LaunchPlan::temp_files`). The router only serves the Grok model list. |

### Ported in M2 review round (R40)

The twelve `Claude remap: *` cases of `test/v2-runtime-supervisor.test.js:289-306` are
ported under their own names in `src/claude/tests.rs`, `claude_remap_<label>`:
`kenari_prefix_is_already_routed`, `mixed_main_class_full_id_stays_native`,
`mixed_auxiliary_full_id_remaps_when_family_is_fixed`,
`mixed_bare_alias_remaps_when_family_is_fixed`, `mixed_alias_with_1m_suffix_remaps`,
`mixed_native_family_stays_native_even_as_auxiliary`,
`mixed_best_prefers_fable_when_fable_is_fixed`, `mixed_opusplan_without_hints_uses_opus`,
`mixed_opusplan_plan_agent_uses_opus` (sends the capitalised `Plan`, as the JS did),
`mixed_opusplan_execution_uses_sonnet`,
`all_kenari_remaps_a_leftover_built_in_id_without_hints` and
`all_kenari_remaps_an_unrecognized_id_to_main`. They use the JS role tables
(`REMAP_ROLES`, `ALL_FIXED`). The existing matrix tests stay: they cover cells the JS
table does not.

### Behaviour that changed on purpose

| Was | Now | Why |
|---|---|---|
| The Node router answered `HEAD`/`GET /api/hello` locally for every harness (`router.js`). | Only the `claude` hook set answers it (`RouterHooks::answers_warmup_probe`). For Codex, Grok and `passthrough` the path is forwarded like any other. | The probe is Claude Code's. Answering it for another harness would hide a real `/api/hello` of that harness's provider and skip the capability check. |
| A body that did not parse as JSON, whatever its content type, went native untouched. | A body that fails to parse is a 400 `request body is not valid JSON` when its content type is JSON or absent (R37). A body that declares another type still goes untouched. | serde_json refuses nesting past 128 levels, which `JSON.parse` accepts. The old rule sent such a Kenari request to the native provider. |
| A native route forwarded whatever credential the harness sent. | A Kenari key (the current one in any header, or a `kn-` shaped token in an auth header) on a native route is a 401 (R34). | A harness logged in with a Kenari key would hand it to OpenAI, Anthropic or xAI. |
| The trace line's `path` was the path and query. | The path only (R40). | A harness may put a credential in `?api_key=`. |

`test/claude.test.js`, `test/grok.test.js` and `test/codex.test.js` contain no remap
cases. The Claude remap matrix lives in `test/v2-router.test.js` and is ported in full,
at two levels: through the real proxy (`tests/v2_router.rs`) and as pure functions
(`src/claude/tests.rs`, which adds every request class, `best`, `opusplan`, the `[1m]`
marker and the all-Kenari family map).

## kenari-harnesses (`crates/kenari-harnesses`)

DESIGN.md §11.2: every case of the Node CLI's suite (`kenarihq/cli`, `test/*.js`) becomes a Rust test with the same name in snake_case and its lesson comment, or is deliberately retired with a reason, listed here. This file covers the three harness modules, `claude`, `codex` and `grok` (`crates/kenari-harnesses/src/{claude,codex,grok}/tests.rs`). Other branches add their own sections.

## Ported

Rust names are the JS names in snake_case. A role-per-test loop in JS (`for (const role of ...)`) is one Rust test per role, generated by a macro.

### `claude.test.js`, `codex.test.js`, `grok.test.js`

| JS case | Rust test |
|---|---|
| Claude adapter only detects installation and never edits settings | `claude::tests::claude_adapter_only_detects_installation_and_never_edits_settings` |
| Codex adapter only detects installation and never edits config | `codex::tests::codex_adapter_only_detects_installation_and_never_edits_config` |
| Grok adapter only detects installation and never edits config | `grok::tests::grok_adapter_only_detects_installation_and_never_edits_config` |
| Codex catalog uses gateway reasoning options, including explicit empty options | `codex::tests::codex_catalog_uses_gateway_reasoning_options_including_explicit_empty_options` |

### `v2-runtime-supervisor.test.js`

| JS case | Rust test |
|---|---|
| Claude {main,opus,sonnet,haiku,fable,subagents} role maps independently | `claude_{main,opus,sonnet,haiku,fable,subagents}_role_maps_independently` |
| Codex {main,review,subagents} role maps independently | `codex_{main,review,subagents}_role_maps_independently` |
| Claude launch layers only fixed roles and removes credential environment | `claude_launch_layers_only_fixed_roles_and_removes_credential_environment` |
| Claude launch survives the documented manual environment and takes it over | `claude_launch_survives_the_documented_manual_environment_and_takes_it_over` |
| Claude credential stand-in: every slot on kenari, stand-in offered | `claude_credential_stand_in_every_slot_on_kenari` |
| Claude credential stand-in: every slot on kenari, no stand-in offered | `claude_credential_stand_in_is_a_placeholder_the_executor_fills_never_a_literal` (see below) |
| Claude credential stand-in: one native slot, stand-in offered | `claude_credential_stand_in_one_native_slot_gets_none` |
| Claude credential stand-in: every slot native, stand-in offered | `claude_credential_stand_in_every_slot_native_gets_none` |
| claudeRoutesEverySlot needs every slot, not just one | `claude_routes_every_slot_needs_every_slot_not_just_one` |
| Claude launch reports no override for an empty variable | `claude_launch_reports_no_override_for_an_empty_variable` |
| Claude launch sets FORCE and fallback only for the slots that need them | `claude_launch_sets_force_and_fallback_only_for_the_slots_that_need_them` |
| Claude all-Kenari stand-in uses AUTH_TOKEN interactively and API_KEY for --bare | `claude_all_kenari_stand_in_uses_auth_token_interactively_and_api_key_for_bare` |
| Claude settings conflicts name env keys and apiKeyHelper | `claude_settings_conflicts_name_env_keys_and_api_key_helper` |
| Codex launch injects temporary controls before original args | `codex_launch_injects_temporary_controls_before_original_args` |
| codexKenariModels removes OpenAI-private mode fields and matches dotted native slugs | `codex_kenari_models_removes_openai_private_mode_fields_and_matches_dotted_native_slugs` |
| Codex native upstream follows the active login method | `codex_native_upstream_follows_the_active_login_method` (against `detect`) |
| Codex native upstream override and API key fallback are deterministic | `codex_native_upstream_override_and_api_key_fallback_are_deterministic` (against `detect`) |
| Codex native upstream fails closed when login method is unknown | `codex_native_upstream_fails_closed_when_login_method_is_unknown` |
| Grok launch points the chat proxy at the router and pins the default model | `grok_launch_points_the_chat_proxy_at_the_router_and_pins_the_default_model` |
| Grok API-key native also overrides GROK_XAI_API_BASE_URL and keeps the user key | `grok_api_key_native_also_overrides_grok_xai_api_base_url_and_keeps_the_user_key` |
| grokRoutesEverySlot and env conflict reporting | `grok_routes_every_slot_and_env_conflict_reporting` |
| resolveGrokNativeBase prefers override, then auth.json, then XAI_API_KEY | `resolve_grok_native_base_prefers_override_then_auth_json_then_xai_api_key` (against `detect`) |

The "no stand-in offered" cell of the JS matrix tested a caller that did not pass a stand-in. A plan never carries one: it says `EnvValue::StandIn` and the executor invents the value per launch. The Rust test pins that instead (the plan holds a placeholder, never a literal, never the key).

### `cli.test.js` (launch-building parts)

| JS case | Rust test |
|---|---|
| the narrowing warning is per model, not per slot, and names the right tool | `claude::tests::the_narrowing_warning_is_per_model_not_per_slot_and_names_the_right_tool` |
| the narrowing warning names Codex when Codex is what is launching | `codex::tests::the_narrowing_warning_names_codex_when_codex_is_what_is_launching` |
| fixed slots print advertised effort capabilities and narrowing warning on stderr | `claude::tests::fixed_slots_print_advertised_effort_capabilities_and_narrowing_warning_on_stderr` |
| native-only wrapper prints no capability output | `claude::tests::native_only_wrapper_prints_no_capability_output` |
| two slots on different models each report their own capability, aligned | `claude::tests::two_slots_on_different_models_each_report_their_own_capability_aligned` |
| a launch that dies on a bad environment prints no capability advice first | `claude::tests::a_launch_that_dies_on_a_bad_environment_prints_no_capability_advice_first` |
| the documented manual environment is reported and taken over, not fatal | `claude::tests::the_documented_manual_environment_is_reported_and_taken_over_not_fatal` |
| Claude settings env and apiKeyHelper are reported and left untouched | `claude::tests::claude_settings_env_and_api_key_helper_are_reported_and_left_untouched` |
| configure pins effort per slot and refuses it on a native slot | `claude::tests::configure_pins_effort_per_slot_and_refuses_it_on_a_native_slot` (plan half) |
| the launch banner shows a pinned slot and warns only when the model cannot honor it | `claude::tests::the_launch_banner_shows_a_pinned_slot_and_warns_only_when_the_model_cannot_honor_it` |
| grok automation copies matching slots and rejects a mismatch | `grok::tests::grok_automation_copies_matching_slots_and_rejects_a_mismatch` (plan half) |
| all-Kenari Grok launches with only a Kenari login | `grok::tests::all_kenari_grok_launches_with_only_a_kenari_login` |
| native Grok still needs a Grok login | `grok::tests::native_grok_still_needs_a_grok_login` |
| Grok launch reports overridden Grok environment variables | `grok::tests::grok_launch_reports_overridden_grok_environment_variables` |
| fixed route validates catalog and writes namespaced config, unknown fixed model fails closed | `claude::tests::a_model_the_gateway_no_longer_lists_fails_closed` (the plan half: a fixed model must be in the catalog) |

The banner lines the Node CLI printed to stderr (`kenari: sonnet -> kenari/x  effort ...`, `kenari: warning: ...`) are `Notice`s on the plan, and the executor prints them (`note: ...`, `warning: ...`). The `kenari: ` prefix and the `warning: ` word are the executor's, so the tests match the text after them, and the multi-line wrapping of the long messages became one line each.

## Retired, with the reason

| JS case or assertion | Why |
|---|---|
| `Object.keys(adapter).sort() == ['detect','id','name']` in the three adapter cases | It pinned the shape of a JS object so that nothing but `detect` could be added. In Rust the `Harness` trait and the `Probe` trait are that guarantee: `Probe` has no way to write, so detection cannot edit a config, and the compiler checks the shape. The "never edits" half is kept (the config file is compared before and after). |
| Adapter `installed` meant "the config directory exists" | Detection now means "the binary is on PATH" (task spec, DESIGN.md §6.3). `claude_adapter_only_detects_installation...` keeps the config path half. |
| `routerUrl: 'http://127.0.0.1:9/'` with a trailing slash (Grok API-key case) | The router URL is `EnvValue::RouterUrl { suffix }`, built by the executor from the bound address, so a trailing slash cannot occur. |
| `native wrapper preserves original child exit code`, `wrapper requires configuration outside a TTY` | Exit codes are the executor's (`kenari-exec` launch tests); the TTY and configuration prompt are the CLI's. |

## Behaviour that changed on purpose

Not retired cases, but places where the port is not a transliteration.

- **Grok's override report names only what the launch replaces.** The Node CLI reported `GROK_MODELS_BASE_URL`, `GROK_XAI_API_BASE_URL` and `GROK_DEFAULT_MODEL` as ignored whenever they were set, including when a native main slot left the user's own `GROK_DEFAULT_MODEL` in force, which made the warning wrong. `a_users_own_default_model_still_applies_when_main_is_native_and_is_not_reported` and `a_chat_proxy_login_leaves_the_api_base_url_alone` pin the new rule.
- **Codex writes the merged model catalog only when a slot routes to Kenari** (a picker or a fixed model). The Node CLI wrote it whenever a model cache existed, even for an all-native setup, and failed that launch if `codex debug models` could not be read. `a_native_only_session_generates_no_catalog_and_names_no_model`.
- **Codex also refuses the attached short form `-cmodel_provider=...`** (clap accepts it, the Node CLI never looked for it). `unsafe_routing_overrides_are_refused`.
- **A fixed model the preset leaves out is still put in Codex's catalog**, so a slot fixed to it resolves. `a_fixed_model_the_preset_leaves_out_is_still_in_the_catalog`.

## Owned by other crates

Cases in the files above that are not about the three harness modules. Ported by the crate named, not here.

- **Router hooks** (`kenari-router`, the `claude`, `codex` and `grok` hook sets): the twelve `Claude remap: *` cases of `v2-runtime-supervisor.test.js` (`remapClaudeModel`, hint-aware remap, all-Kenari leftovers), and in `v2-router.test.js` the Claude 1m marker, warmup, remap matrix, `GET /v1/models` cases, the Grok `kenariCatalog` and server-tool injection cases, and the effort pin and observation cases.
- **Executor and launcher** (`kenari-exec`): `binaryCandidates`, `resolveBinary` (both Windows cases and the excluded-wrapper case), `spawnTarget`, the real `.cmd` shim, the two resize cases.
- **CLI, config and catalog** (`kenari`, `kenari-core`): everything else in `cli.test.js` (help, configure flows and the target picker, status, models, reset, logout, login, update, native-only automation), mapped case by case in the next section, and `v2-config-catalog.test.js` (ported by the core branch).

## kenari CLI and executor (`crates/kenari`, `crates/kenari-exec`): the wire branch

The integration of M2. Three JS files were left to it: `cli.test.js`, `contract.test.js` and `v2-runtime-supervisor.test.js`. Every case is below, with the Rust test that carries it or the reason it is gone. Where the plan half of a case lives in `kenari-harnesses`, the table says so; the CLI half is a test of the real binary with an isolated home and `kenari-fakegw`.

Files: `crates/kenari/tests/configure.rs` (the CLI half of `cli.test.js`), `crates/kenari/tests/e2e.rs` (the new end-to-end tests), `crates/kenari/src/cmd/configure/tests.rs` (flows with scripted answers), `crates/kenari-exec/src/launch/tests/router.rs` and `.../effort/tests.rs`.

### `cli.test.js`

All Rust names are the JS names in snake_case, in `tests/configure.rs`, unless another place is named.

| JS case | Rust test or reason |
|---|---|
| help exposes v2 surface and removed commands stay unknown | `help_exposes_v2_surface_and_removed_commands_stay_unknown`. A removed command is now `unknown command or harness`, since any word is tried as a harness id. |
| native-only automation needs no login or catalog | `native_only_automation_needs_no_login_or_catalog` (writes `config.toml` v3, not `config.json`). |
| non-interactive automation rejects partial roles | `non_interactive_automation_rejects_partial_roles`, and the same in `cmd::configure::tests` against `roles_from_flags`. |
| configure target picker defaults to all and maps every choice | `cmd::configure::tests::configure_target_picker_defaults_to_all_and_maps_every_choice` (a scripted prompt in place of the injected chooser). |
| configure target picker skips the prompt for one detected tool | `cmd::configure::tests::configure_target_picker_skips_the_prompt_for_one_detected_tool`. |
| non-interactive configure requires an explicit tool | `non_interactive_configure_requires_an_explicit_tool` (also: without `--yes` and without a terminal). |
| fixed route validates catalog and writes namespaced config | `fixed_route_validates_catalog_and_writes_namespaced_config`. The config is `[harness.codex.roles]` with a bare model id (no `kenari/` prefix, DESIGN.md §9); the cache is `cache/catalog.json`. |
| unknown fixed model fails closed | `unknown_fixed_model_fails_closed`, plus `cmd::configure::tests::a_fixed_model_the_catalog_does_not_list_is_refused_by_name`. |
| status JSON is offline and never prints credential | `status_json_is_offline_and_never_prints_credential`. The shape is `login.logged_in` and `login.key` (masked), not `"credential": "stored"`; the test also asserts that the gateway saw no request. |
| the narrowing warning is per model, not per slot, and names the right tool | `the_narrowing_warning_is_per_model_not_per_slot_and_names_the_right_tool` (plan half: `claude::tests::the_narrowing_warning_is_per_model_not_per_slot_and_names_the_right_tool`). Lines are `note: ...` and `warning: ...`, printed by the executor. |
| the narrowing warning names Codex when Codex is what is launching | `the_narrowing_warning_names_codex_when_codex_is_what_is_launching` (through the fake Codex, so detection, catalog and launch all run). |
| status renders effort record and distinguishes unreported from none | `status_renders_effort_record_and_distinguishes_unreported_from_none`. The record is `<state>/effort.json`, which the test writes, and `status --json` has `effort` as a list, newest first, not a map. |
| status omits effort when no record exists | `status_omits_effort_when_no_record_exists` (and an unreadable file counts as none). |
| models JSON uses reasoning options and limits | `models_json_uses_reasoning_options_and_limits`. The JSON is `ModelSpec`: `reasoning.efforts`, `max_output`, `context`. |
| models table renders unknown, unsupported, and advertised effort states | `models_table_renders_unknown_unsupported_and_advertised_effort_states`. The column is `high,xhigh` (no space) and the id has no `kenari/` prefix. |
| models table renders none as the level it is, not as the empty set | `models_table_renders_none_as_the_level_it_is_not_as_the_empty_set`. |
| reset leaves login but removes unused shared cache | `reset_leaves_login_but_removes_unused_shared_cache`, and `reset_keeps_the_cache_while_another_harness_still_routes_to_kenari` for the other branch of the rule. |
| logout deletes only the Kenari credential | `logout_deletes_only_the_kenari_credential`. |
| login flag matrix: every removed flag is rejected and stores nothing | `login_flag_matrix_every_removed_flag_is_rejected_and_stores_nothing`. `--stdin`, `--paste` and `--no-browser` are hidden flags that print the old "was removed, use `kenari login --api-key`" message (exit 1). A stray positional is a clap usage error (exit 2) instead of the old usage line. |
| loginApiKey: stores a valid key, rejects a malformed or empty one | `login_api_key_from_stdin_stores_the_key_and_masks_it`, `login_api_key_rejects_a_key_that_is_not_a_kenari_key`, `login_api_key_with_empty_stdin_says_no_key_was_entered` in `tests/cli.rs`. |
| the key prompt renders one mask character per key character, never the key | `kenari-core` `login::tests::masked_prompt_shows_one_star_per_character_and_never_the_key` and `masked_prompt_backspace_shrinks_the_row_and_ctrl_u_clears_it`. |
| askSecret resolves empty on EOF so an abandoned prompt fails loudly | `kenari-core` `login::tests::empty_or_closed_stdin_is_no_key_entered_not_a_silent_success`. |
| wrapper requires configuration outside a TTY | `wrapper_requires_configuration_outside_a_tty`. |
| fixed slots print advertised effort capabilities and narrowing warning on stderr | `fixed_slots_print_advertised_effort_capabilities_and_narrowing_warning_on_stderr` (all five cases). |
| native-only wrapper prints no capability output | `native_only_wrapper_prints_no_capability_output`. |
| native wrapper preserves original child exit code | `native_wrapper_preserves_original_child_exit_code`, and `e2e::a_native_only_claude_needs_no_login_and_keeps_the_exit_code` through the router. |
| two slots on different models each report their own capability, aligned | `two_slots_on_different_models_each_report_their_own_capability_aligned`. |
| a launch that dies on a bad environment prints no capability advice first | `a_launch_that_dies_on_a_bad_environment_prints_no_capability_advice_first`. |
| the documented manual environment is reported and taken over, not fatal | `the_documented_manual_environment_is_reported_and_taken_over_not_fatal`. |
| Claude settings env and apiKeyHelper are reported and left untouched | `claude_settings_env_and_api_key_helper_are_reported_and_left_untouched`. |
| configure pins effort per slot and refuses it on a native slot | `configure_pins_effort_per_slot_and_refuses_it_on_a_native_slot`, and the same name in `cmd::configure::tests`. |
| the launch banner shows a pinned slot and warns only when the model cannot honor it | `the_launch_banner_shows_a_pinned_slot_and_warns_only_when_the_model_cannot_honor_it`. |
| status marks a pinned level so it never silently disagrees with the session | `status_marks_a_pinned_level_so_it_never_silently_disagrees_with_the_session`, and `e2e::a_pinned_level_reaches_the_gateway_and_kenari_status_reports_it` from a real session. |
| kenari update refuses a git checkout | `update_never_replaces_a_source_build` in `tests/cli.rs`. The Rust binary is not an npm install, so it refuses a build from source and points at the installer, not "npm global install". |
| grok automation copies matching slots and rejects a mismatch | `grok_automation_copies_matching_slots_and_rejects_a_mismatch`. The config keeps `main` only: `subagents` always follows it, and an explicit equal copy is accepted. |
| all-Kenari Grok launches with only a Kenari login | `all_kenari_grok_launches_with_only_a_kenari_login`. |
| native Grok still needs a Grok login | `native_grok_still_needs_a_grok_login`. |
| Grok launch reports overridden Grok environment variables | `grok_launch_reports_overridden_grok_environment_variables`. |

### `contract.test.js`

The three router cases are `kenari-router`'s `tests/contract.rs` (see the router section above). Nothing else is in the file.

### `v2-runtime-supervisor.test.js`

The Claude, Codex and Grok launch cases are in `kenari-harnesses` (the harness section above). The twelve `Claude remap` cases are in `kenari-router`. The rest, which is the launcher, is in `kenari-exec`:

| JS case | Rust test or reason |
|---|---|
| binaryCandidates asks for the Windows extensions and leaves POSIX alone | `probe::tests::binary_candidates_asks_for_the_windows_extensions_and_leaves_posix_alone` |
| resolveBinary prefers the runnable Windows shim over the bare one | `probe::tests::resolve_binary_prefers_the_runnable_windows_shim_over_the_bare_one` |
| resolveBinary on Windows still accepts a bare name when it is the only candidate | `probe::tests::resolve_binary_on_windows_still_accepts_a_bare_name_when_it_is_the_only_candidate` |
| spawnTarget routes a script through the interpreter and everything else directly | Retired. R14: a `.cmd` or `.bat` is handed to std `Command` as it is, and std quotes batch arguments itself, so there is no `cmd.exe` line to build or test. Replaced by `probe::tests::a_cmd_shim_in_a_spaced_directory_gets_metacharacters_as_plain_text` (Windows). |
| a real .cmd shim runs, keeps its arguments and returns its exit code | `probe::tests::a_cmd_shim_in_a_spaced_directory_gets_metacharacters_as_plain_text` (Windows only, still unrun here). |
| a resize is forwarded on POSIX and withheld on Windows | `launch::tests::a_resize_is_forwarded_on_posix_and_withheld_on_windows` |
| a resize reaches a POSIX child and never reaches a Windows one | `launch::tests::a_resize_reaches_a_posix_child` (the Windows half is the previous case: the signal is not in the list, so it cannot be sent). |
| resolveBinary skips excluded wrapper and supervisor returns child exit code | `probe::tests::resolve_binary_skips_excluded_wrapper` and `launch::tests::the_supervisor_returns_the_childs_exit_code`. |

### Cases with no JS ancestor

The JS suite never ran the router, the harness and the CLI together. These do (`tests/e2e.rs`, a fake harness in `examples/fake_harness.rs`, the real binary, `kenari-fakegw` and a second upstream):

- `claude_routes_each_request_by_slot_swaps_only_the_kenari_credential_and_leaves_nothing_behind`
- `claude_with_every_slot_on_kenari_holds_a_stand_in_credential_and_never_reaches_the_native_provider`
- `claude_in_bare_mode_gets_the_stand_in_as_an_api_key`
- `a_pinned_level_reaches_the_gateway_and_kenari_status_reports_it`
- `trace_writes_one_redacted_line_per_request_to_a_private_file_and_says_where`
- `a_native_only_claude_needs_no_login_and_keeps_the_exit_code`
- `a_launch_that_needs_kenari_without_a_login_stops_before_the_harness_starts`
- `a_model_the_gateway_no_longer_lists_stops_the_launch_and_names_the_fix`
- `codex_routes_by_model_reads_a_merged_catalog_and_leaves_nothing_behind`
- `a_native_only_codex_writes_no_catalog_and_does_not_need_kenari`
- `codex_refuses_an_override_that_would_leave_the_router_before_starting_it`
- `harnesses_json_never_carries_the_native_codex_catalog`

In `kenari-exec`, `launch/tests/router.rs`: the router runs only while the harness does and its port is closed after (also when the harness exits with an error code, cannot be started, or a value cannot be resolved), the capability token reaches the harness and is demanded, a Kenari request leaves with the key and the attribution header and the effort is recorded, trace lines go to a private file, a router that cannot start fails the launch, a malformed key is refused. In `effort/tests.rs`: the record file (newest first, bounded to eight models, private, tolerant of damage).

Interactive flows, under a pseudo-terminal from `script(1)` (they do nothing when it is missing), in `tests/configure.rs`: `configure_asks_the_claude_roles_then_a_model_and_a_level_for_each_and_saves_them`, `configure_without_a_tool_asks_which_one_unless_only_one_is_installed`, `an_abandoned_prompt_fails_loudly_and_saves_nothing`, `a_launch_of_an_unconfigured_harness_in_a_terminal_configures_it_first_and_then_runs`. With scripted answers, in `cmd/configure/tests.rs`: every flow of the Node CLI's `configureClaude`, `configureCodex`, `configureGrok`, `configureAdvanced` and `pickFixedModel`.

### Behaviour that changed on purpose

- **Role flags need `--yes`.** The Node CLI read them only with `--yes` and ignored them otherwise, which made a typo in a script look honoured. Now it is an error (`role_flags_without_yes_are_refused_not_ignored`). A flag for a slot the harness does not have (`--opus` for Codex) is an error too, where the Node CLI ignored it.
- **`--model`, `--small-model` and `--effort` are refused for the three slot harnesses**, not ignored: a default model would silently send the main slot to Kenari (`the_model_flags_do_not_apply_to_a_harness_with_a_model_per_slot`).
- **A native-only launch does not load the model catalog**, so it needs neither a login nor the network (`a_native_only_claude_needs_no_login_and_keeps_the_exit_code`); the Node CLI loaded a cached one when it had it.
- **`--dry-run` of an unconfigured slot harness** shows the all-native plan instead of asking questions or failing (`a_dry_run_of_an_unconfigured_harness_asks_nothing_and_writes_nothing`).
- **The model list in the interactive picker follows the preset** (agentic by default) plus the model already chosen, where the Node CLI listed every catalog entry, embeddings and image models included.
