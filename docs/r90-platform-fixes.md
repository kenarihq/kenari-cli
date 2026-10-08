# R91 to R100: platform fixes

Status: 2026-10-08, branch `r90/fix-platform` (base `r90/integrate`). The platform half of the
review round in `docs/r90-key-boundary.md`: the router, the executor, the plan types and the
CLI's launch glue. The harness modules, DESIGN and the real-binary smokes are other branches;
this page is the contract they build on.

## What each decision became

| # | Where | What it does now |
|---|---|---|
| R91 | `kenari_exec::protect`, `shadow`, `launch` | `Protected::of(&Paths)` names kenari's config, state, cache and credential directories (and the v2 home, or only its two credential files under `KENARI_HOME`). A shadow mirror of a directory that holds one is built **without** it: the parents are real directories down to the hole, nothing in the hole is written back, a plan whose shadow `real` is or is inside one, or that owns a file in one, is refused. A plan that names one in a variable, argument, temp file or shadow file it writes (or gives a whole value that is a parent of one, `XDG_CONFIG_HOME=~/.config`) is refused before the run directory exists. The person's own arguments are theirs. Symlinked directories (a dotfile manager) are matched by name and by where they point. |
| R92 | `launch`, `probe::without_key_reporting`, `install::run` | The key anywhere in a value, not only a whole-value copy. An inherited variable (non-Unicode values included) is dropped with `note: not passing NAME to <harness>: ...` (the name, never the value; `KENARI_API_KEY` is dropped silently as before). A plan-made variable, temp file, shadow file, edit value or shell append that contains it refuses the launch as a kenari bug, naming the variable or file; a last scan of the resolved variables and arguments backs that up. Probe and install-command children get the same environment filter and are not run with the key in an argument. A file of the person's own that a merge starts from is theirs and is not refused. |
| R93 | `kenari_plan::CallerAuth`, `kenari_router`, `launch` | Two modes for routers with a native upstream, below. The key is attached only to a request that authenticated, in every mode except the documented `None` residual. |
| R94 | `launch::loopback_no_proxy`, `kenari_router::upstream` | The child's `NO_PROXY` and `no_proxy` are both the person's entries (either name, or the plan's) followed by the loopback names that are missing from them: `127.0.0.1,localhost,::1`. The router's own upstream connection uses `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` (either case, in that order) and `NO_PROXY` like `kenari-core`'s gateway client: a `CONNECT` tunnel, the TLS handshake to the gateway done by the router inside it. No implicit loopback exemption, as in the gateway client. An `https://` proxy works from R105 (see below); a SOCKS proxy is a start error naming the variable. |
| R95 | `kenari_router::Limits` | 10 s for a request head (hyper's header-read deadline, so an idle kept-alive connection is closed after the same time and a client reconnects), 256 open connections (one more is closed as it is accepted), 256 MiB of buffered request bodies across connections (a declared length is taken at once, an undeclared one as it arrives; over it: 503 with `Retry-After: 1`, the body unread). A response that is quiet for longer than the deadline is not cut. |
| R96 | `kenari_router::account` | `/v1/account/*`, `/v1/usage*`, `/api/*` and `/admin*` (and `/account*`), in any spelling a framework folds into them (percent escapes decoded repeatedly, `\` as `/`, empty and `.` segments dropped, `..` applied, case ignored), are answered 403 and never forwarded to the gateway, in every mode. Read from `kenari/engine/src/server.rs` and `api/mod.rs`: the key-authenticated account routes are `/v1/account/{quota,balance,keys,keys/:id}` and `/v1/usage{,/daily,/log}`; everything under `/api/` is the dashboard's session and admin surface. Two probes pass because Hermes sends them to any custom endpoint and the gateway answers 404: exactly `/api/v1/models` and `/api/tags` (R103; docs/smoke/hermes.md), nothing under or beside them. The path checked is the effective one, `Target::effective_path` (the upstream's base path, then the request's), so Codex's `/v1` base cannot turn `/usage/log` into `/v1/usage/log` unseen. On a router with a native upstream only a request that goes to Kenari is checked; a native request's paths are the provider's. |
| R97 | `kenari_router::proxy` | The router `insert`s every attribution header on a Kenari request, replacing whatever the harness sent under that name (one header, the plan's value). A native request is not attributed and keeps what the client sent. The ported M2 test is back, plus one for case and repeats. |
| R99 | `RouterInputs::user_args`, `launch::check_user_args` | The CLI hands the executor the person's passthrough arguments. One that contains `{{kenari:` is refused first, before any check that would call it a bug, with `argument N you passed to <harness> contains ... Remove it from that argument, then run the command again`. Never substituted. A placeholder in an argument the plan made is still a bug. |
| R100 | `kenari env`, `launch`, `describe` | `kenari env` and the command-line refusal describe the stand-in and the router (no `KENARI_API_KEY` promise). `kenari run --dry-run` says what the router demands of a caller per mode. `Expect: 100-continue` is tested on the accepted path (a `100 Continue`, then the answer, `expect` not forwarded), on the refused path (the 401 comes without a `100`, the body is never read) and on a native route. |

## Interface changes

- `kenari_plan::CallerAuth` has two more variants, `KenariCapability` and `KenariStandIn`
  (serialized `kenari-capability`, `kenari-stand-in`), and the methods `uses_stand_in()` and
  `uses_capability()`. `kenari_plan::CAPABILITY_HEADER` is `"x-kenari-capability"`.
  `CallerAuth::None` stays, documented as the residual (below).
- `kenari_router::start` is unchanged and reads the proxy from the environment. New:
  `start_with(spec, key, stand_in, attribution, catalog, events, StartOptions)`,
  `StartOptions { limits: Limits, proxy: UpstreamProxy }` (+ `StartOptions::from_env()`),
  `Limits { header_timeout, max_connections, max_buffered_bytes }` (+ `Default`),
  `UpstreamProxy::{none, from_env, from_lookup, through, endpoint, bypasses}`.
  `RouterHandle::capability_token` is now `Some` for `Capability` and `KenariCapability`.
- `kenari_exec::launch::RouterInputs` has a new field `user_args: &[String]` (use
  `..RouterInputs::default()`). The CLI sets it to the person's arguments.
- `kenari_exec::protect::Protected` (new), `Shadow::build_protected(spec, root, key,
  &Protected)`; `Shadow::build` is the old behaviour (nothing protected). `launch::Host` has a
  new field `protected`.
- `kenari_exec::probe::without_key` now drops a value that contains the key anywhere;
  `without_key_reporting` also returns the names dropped for that.
- Behaviour that tests of earlier rounds pinned and R92, R97 and R93 changed on purpose:
  `without_key_drops_the_named_variable_and_every_copy_of_the_key` (a substring is a copy now);
  `ordinary_arguments_and_key_shaped_environment_values_are_not_mistaken_for_a_key_on_argv`
  (its plan assigned the current key as an environment literal, which R92 refuses; it uses
  another key-shaped value now); the attribution tests of R90 item 3 ("a header the harness sent is
  kept") are replaced by their R97 opposites.

## The authenticator for Codex and Grok (R93, for `r90/harnesses`)

A router with a native upstream cannot ask a native request to authenticate (it carries the
harness's own provider credentials), so the two new modes check **only the requests the
router sends to Kenari**:

| Mode | A Kenari request must carry | A native request |
|---|---|---|
| `KenariCapability` | `x-kenari-capability: <token>` (403 otherwise) | not checked; the header is stripped; the token anywhere in it is refused |
| `KenariStandIn` | the stand-in in `Authorization: Bearer`, `x-api-key`, `api-key` or `x-goog-api-key` (401 otherwise) | not checked; a request that carries the stand-in anywhere is refused 401 and not forwarded |

An unauthenticated caller gets the same refusal whatever the planner thought (an unknown
`kenari/` model, a router without a key), so it learns nothing about the catalog. Neither
mode attaches the key to a request that did not authenticate. The executor refuses, before
anything is created and as a kenari bug, a plan whose router wants the stand-in (`StandIn`,
`KenariStandIn`) or the token (`Capability`, `KenariCapability`) and which does not hand it
over, a token on a command line (`Part::RouterToken` in an `Arg`), and the stand-in on one.
A launch with no key and a `Kenari*` mode starts (native-only Codex or Grok needs no login);
`StandIn` without a key is still `LoginRequired`.

**Codex** (`caller_auth: KenariCapability`). The token is delivered by a variable and a
provider setting that names the variable, so it is never on argv:

```rust
use kenari_plan::{Arg, CallerAuth, EnvValue, CAPABILITY_HEADER};

let var = cx.shared.key_env;                       // random per launch (R81); unused by Codex otherwise
plan = plan.env(var, EnvValue::RouterToken);       // the variable holds the token
plan.args.extend([
    Arg::Lit("-c".into()),
    Arg::Lit(format!(
        "model_providers.kenari_router.env_http_headers={{ \"{CAPABILITY_HEADER}\" = \"{var}\" }}"
    )),
]);
plan.router = Some(RouterSpec { caller_auth: CallerAuth::KenariCapability, /* as before */ ..spec });
```

Codex builds `X-Kenari-Capability` from the variable on every request of the provider, the
native ones included; the router strips it on both routes. The `-c` key is the one
`ModelProviderInfo::env_http_headers` documents (`http_headers` and `env_http_headers`); it
has to be confirmed against the pinned Codex range, and `GUARD` already refuses the user's
own `model_providers.` keys. If a Codex version has no such field, `CallerAuth::None` with
the reason in the module doc is the fallback.

**Grok.** With every slot on Kenari the plan already sets `XAI_API_KEY` to the stand-in
(`EnvValue::StandIn`) for API-key inference: use `CallerAuth::KenariStandIn`. A mixed Grok
sends its own login as the credential, and no way to add a header or a second credential to
its Kenari requests is known (Grok Build was not available to read, see its `GUARD`), so
it stays `CallerAuth::None`: a documented **local-user residual**, to be written in DESIGN §8
with the reason. `kenari run grok --dry-run` says so
(`any program on this machine may use the router for Kenari requests`).

`CallerAuth::None` therefore remains: it attaches the key to a Kenari request that proves
nothing, and is for a harness that cannot send an authenticator on a Kenari route. Nothing
else uses it.

## What this does not close

- A harness that reads arbitrary files of the same user (OpenCode `{file:...}`, a
  prompt-injected shell tool) can read kenari's credential store. R91 enforces only what
  kenari hands over; DESIGN §8 says the rest and recommends the keychain store (docs branch).
- The router's header deadline also closes a kept-alive connection that idles for 10 s.
  Every client in the matrix reconnects on a closed idle connection; a request sent in the
  instant it closes is the usual race of any keep-alive server.
- A mixed Grok (above) and any harness that cannot send an authenticator.
- The proxy must be `http://host:port` or `https://host:port` (CONNECT). SOCKS proxies are
  refused at start with the variable's name; the gateway client of `kenari-core` cannot use
  SOCKS either (its ureq build has no SOCKS feature). Neither client has a setting for a
  private CA: a proxy is verified against the bundled web roots. A TLS-inspecting proxy
  whose CA is not among them fails in both.
- A symlink inside a directory that a shadow links as a whole is not walked (R101): only the
  entries of the mirrored directory, and of the directories it has to open, are resolved
  before linking.

## Verification round (R101 to R106)

| # | Where | What |
|---|---|---|
| R101 | `kenari_exec::shadow::mirror`, `protect::Protected::reach` | Each entry is resolved before it is linked: `Reach::Inside` (a link, chain, relative link or dangling link into a protected directory) is left out and recorded as excluded, so nothing the session makes there is written back; `Reach::Contains` (a link to a directory that holds one) becomes a real directory mirrored with the hole, unless it leads back into a directory being mirrored or is nested past 16 levels, which are left out. A dangling link is followed by name (`follow_links`). |
| R102 | `kenari_exec::launch::plan_made_texts` | Besides string values, the scan reads the object keys at any depth, each pointer segment (unescaped) and an upsert's match field. The Hermes case (a catalog model id equal to the key) is pinned through the binary. The person's own merge source is still not scanned. |
| R103 | `kenari_router::proxy::Target::{effective_path, requests_account_path}`, `account::is_account_path` | The guard checks base path plus request path, in every mode; the exemption is the exact paths `/api/v1/models` and `/api/tags`. |
| R104 | `proxy::State::plan`, `upstream::Reservation` | `Reservation` owns an `Arc<Budget>` and moves into the blocking planner with the body; `plan` returns it with the plan. |
| R105 | `upstream::{Connector, Tunnel, Conn, UpstreamProxy::trusting}` | `https://` proxy: TLS to the proxy (bundled web roots, plus any DER added with `trusting`, which the product never does), `CONNECT` inside, the gateway's TLS inside the tunnel. |
| R106 | `tests/caller_edges.rs` | OPTIONS without an authenticator, and a pipelined keep-alive mix of valid and invalid authenticators; coverage only, the behaviour was already right. |
