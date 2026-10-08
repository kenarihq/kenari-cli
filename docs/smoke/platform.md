# Platform smoke: R81 to R84 (m3/fix3-plat)

All on the VM, under `/root/wt/m3f3-plat-smoke` (disk, `TMPDIR` there), `nice -n 19 ionice -c3`,
`cargo -j 4`. Pi 1.0.4 library at `/usr/local/lib/node_modules/@earendil-works/pi-coding-agent`
(proper-lockfile 4.1.2); Hermes source `NousResearch/hermes-agent` at `/tmp/m3s/hermes/src` with its venv.

## R84: kenari holds the Pi lock, the real library tries to take it

The test binary is `kenari-exec`'s `lock::tests::smoke_hold_a_pi_lock` (`--ignored`). It holds
`auth.json.lock` for 16 s with `LockConvention::ProperLockfile { stale_ms: 30000 }` and prints
`check_owned()` at the end. The rival is `docs/smoke/spy/pi-lock-holder.mjs save`, which runs Pi's own
`FileAuthStorageBackend.withLock` (`lockSync`, the library default `stale: 10000`) 12 s into the hold.

| run | lock mtime age at 12 s | Pi's `save` | auth.json after | kenari at the end |
|---|---|---|---|---|
| heartbeat at the library's interval (5 s) | 3 s | `Error: Lock file is already being held` (`ELOCKED`), exit 1 | `{}` unchanged | `check_owned()` is `Ok(())`, lock removed |
| control, heartbeat disabled (`KENARI_SMOKE_UPDATE_MS=3600000`) | 12 s | succeeds (takes the "stale" lock over), exit 0 | `{"attacker":...}` | `Err(.. the lock .. was removed ..)` |
| after the first run, Pi saves again | | succeeds | `{"afterwards":...}` | |

The control is what the code did before R84 (no refresh): Pi's synchronous writer takes the lock at 10 s and
writes while kenari still believes it holds it.

## R84: Hermes `.env.lock`

`smoke_hold_a_pi_lock` with `KENARI_SMOKE_KIND=hermes KENARI_SMOKE_AUTH=<home>/.env` holds the
`SiblingFlock` for 5 s. Meanwhile the real `hermes_cli.config.save_env_value('FROM_HERMES','1')`
(`HERMES_HOME=<home>`) was started: it returned after 3.9 s (the rest of the hold), `.env` then held
`KEEP=1` and `FROM_HERMES=1`, `.env.lock` was left in place, kenari's `check_owned()` was `Ok(())`.

## R81, R82, R83

Executor and probe behaviour, run against real child processes and real files in unit tests
(`launch::tests::the_legacy_key_name_is_removed_even_when_the_plan_assigns_it`,
`probe::tests::read_file_tells_absent_from_every_way_a_file_goes_unread` with a real 1 MiB + 1 file, a
fifo, `/dev/zero`, non-UTF-8 bytes, `shadow::tests::a_valid_assignment_the_session_breaks_is_not_deleted_from_the_real_file`).
They need no harness binary. The harness-facing parts (every module on `key_env`, Vibe and Hermes
refusing on `Detection::unread`) are the harness branch's.

## R91 to R100: the router and the executor against the real binary (2026-10-08, branch `r90/fix-platform`)

The real `kenari` (debug build of the branch) launching a shell script that stands in for the tool,
`kenari-fakegw` copied to `fakegw-r90fplat`, a CONNECT proxy ([`spy/r90f-connect-proxy.py`](spy/r90f-connect-proxy.py))
and, once, the real https gateway. Driver: [`r90f-platform-smoke.sh`](r90f-platform-smoke.sh)
(`limits`, `proxy`, `tls`); the "tool" of `limits` is [`spy/r90f-router-probe.py`](spy/r90f-router-probe.py).
Everything under `/root/wt/r90f-plat-smoke` (disk), `nice -n 19 ionice -c3`, the gateways and the proxy
killed by the script's trap, the scratch deleted afterwards.

### `limits`: what a local program can do to the router (R95, R96, R97, R100)

The tool holds the stand-in (`OPENAI_API_KEY`) and the router's address (`OPENAI_API_BASE`), as Aider would.

```
== R96 account and key paths (authenticated with the stand-in)
  GET  /v1/account/keys             -> HTTP/1.1 403 Forbidden
  POST /v1/account/keys             -> HTTP/1.1 403 Forbidden
  GET  /v1/account/balance          -> HTTP/1.1 403 Forbidden
  GET  /v1/usage                    -> HTTP/1.1 403 Forbidden
  GET  /v1/%61ccount/keys           -> HTTP/1.1 403 Forbidden
  GET  /v1//ACCOUNT/keys            -> HTTP/1.1 403 Forbidden
  GET  /v1/x/../account/keys        -> HTTP/1.1 403 Forbidden
  GET  /api/keys                    -> HTTP/1.1 403 Forbidden
  GET  /api/admin/users             -> HTTP/1.1 403 Forbidden
  POST /v1/chat/completions         -> HTTP/1.1 200 OK
== R97 a spoofed X-Kenari-Client on a chat request
  -> HTTP/1.1 200 OK
== wrong stand-in
  -> HTTP/1.1 401 Unauthorized
== R95 header deadline: a head that never finishes
  closed by the router after 10.0s (read returned 0 bytes)
== R95 connection cap: 300 connections that send nothing
  opened 300, closed by the router within 1s: 44 (cap 256, so 44 expected)
== R95 aggregate body budget: five authenticated requests that declare 60,000,000 bytes
  request 1..4: (waiting for its body, nothing answered)
  request 5: HTTP/1.1 503 Service Unavailable
== R100 Expect: 100-continue on an authenticated request
  interim: HTTP/1.1 100 Continue
  final:   HTTP/1.1 200 OK
== what the gateway recorded (masked)
  GET   /v1/models             status=200 credential=[('authorization', 'kn-****')] x-kenari-client x0
  POST  /v1/chat/completions   status=200 credential=[('authorization', 'kn-****')] x-kenari-client x1 ['kenari/0.1.0 aider/0.86.2']   (the chat)
  POST  /v1/chat/completions   status=200 credential=[('authorization', 'kn-****')] x-kenari-client x1 ['kenari/0.1.0 aider/0.86.2']   (the spoofed one)
  POST  /v1/chat/completions   status=200 credential=[('authorization', 'kn-****')] x-kenari-client x1 ['kenari/0.1.0 aider/0.86.2']   (Expect)
```

The gateway saw four requests: its catalog and the three chats. None of the nine account paths reached
it, the spoofed header was replaced (one header, `kenari/0.1.0 aider/0.86.2`), the real key arrived on
all of them (masked by the recorder), the wrong stand-in never did.

### `proxy`: the shell sends everything through a CONNECT proxy (R94)

`HTTP_PROXY` and `http_proxy` point at the proxy; the gateway is named `localhost`; the person has no `NO_PROXY`.

```
child NO_PROXY=[127.0.0.1,localhost,::1] no_proxy=[127.0.0.1,localhost,::1] HTTP_PROXY=[http://127.0.0.1:37263]
router url: http://127.0.0.1:41665/v1
control (NO_PROXY removed, the proxy variables catch the request): http 405
as launched: http 200
-- proxy log (every tunnel, written when it closed)
{"connect": "localhost:39939", "first_bytes": "plain-http", "up": 216, "down": 66504}   kenari's own catalog call
{"connect": "localhost:39939", "first_bytes": "plain-http", "up": 333, "down": 407}     the router's chat request
```

The tool's request to the router never went to the proxy (a curl without the exemption does: 405 from the
proxy, which is not a CONNECT proxy for plain requests); the router reached the gateway through the proxy,
once for the one chat request. With the person's own `NO_PROXY=.corp.example` the child's value is
`.corp.example,127.0.0.1,localhost,::1`. With a proxy that wants credentials
(`HTTP_PROXY=http://alice:pw123@...`) the tunnel log says `"auth": true` (the router sent
`Proxy-Authorization` to the proxy), no header of the gateway's record has it, and with a wrong password the
proxy answers 407 and the router answers the tool 502 (`as launched: http 502`).

### `tls`: the real https gateway through the proxy (R94)

`KENARI_BASE_URL=https://kenari.id`, `HTTPS_PROXY=http://127.0.0.1:<proxy>`, a throwaway `kn-` key. The tool
sends `GET /v1/models` to the router.

```
HTTP/1.1 200 OK
content-type: application/json
...
-- proxy log
{"connect": "kenari.id:443", "first_bytes": "tls", "up": 548, "down": 8888}     kenari's own catalog call
{"connect": "kenari.id:443", "first_bytes": "tls", "up": 563, "down": 81062}    the router's request
```

The router's request went through a `CONNECT kenari.id:443` tunnel whose first client bytes are a TLS
ClientHello, and the real gateway answered it: the handshake and the certificate check (the bundled
webpki roots) are the router's own, inside the tunnel. The proxy saw ciphertext only. An unverifiable
gateway behind a tunnel is refused (`an_https_gateway_through_a_proxy_is_tls_inside_the_tunnel_and_never_plaintext`,
a plain TCP server where the TLS server should be: 502, and nothing but a ClientHello went through).

### R91 with the real Goose 1.53.0

The normal Linux layout (no `KENARI_HOME`): kenari's config is `~/.config/kenari`, beside Goose's
`~/.config/goose`. Driver: [`r91-goose-smoke.sh`](r91-goose-smoke.sh). Goose 1.53.0 from the release tarball into
`$P/inst/goose`, deleted afterwards. While `kenari run goose -- run -t "say hi"` runs, the mirror of `~/.config` that
Goose was given (`XDG_CONFIG_HOME`):

```
kenari's own directory: <scratch>/home/.config/kenari holds: credentials
== the mirror of ~/.config that Goose got (XDG_CONFIG_HOME), while it runs
drwx------ 3 root root 4096 Oct  8 22:00 goose
lrwxrwxrwx 1 root root   60 Oct  8 22:00 other -> <scratch>/home/.config/other
== any link in it that leads into kenari's directory?
(none above means none)
== goose said:  ...  goose is ready pong
== fake gateway record
POST /v1/chat/completions status 200 | x-kenari-client x1 ['kenari/0.1.0 goose/1.53.0'] | credential headers [('authorization', 'kn-****')] | ...
```

`goose` is a real directory (the plan owns a provider file in it), `other` is a link, and `kenari` is not there at
all. Goose still ran and the gateway got the real key through the router.

Control: the same binary with the protection switched off for one run (the executor given no protected
directories, which is what the code did before R91):

```
lrwxrwxrwx 1 root root   61 Oct  8 22:01 kenari -> <scratch>/home/.config/kenari
lrwxrwxrwx 1 root root   60 Oct  8 22:01 other -> <scratch>/home/.config/other
LEAK: <scratch>/home/.local/state/kenari/run/<pid>-<id>/shadow-home/kenari -> <scratch>/home/.config/kenari
```

That is Astra's F1 for Goose: the session's home linked the directory that holds the credentials file.

### Not smoked with the real tool

R93 with a real Codex or Grok (the harness branch; the executor test
`r93_a_codex_like_launch_authenticates_its_kenari_requests_with_the_token_from_a_variable` runs a real child
and a real router), and R94 with a real Python and Node harness (the smoke branches own those; the proxy and
the driver above are what they need; `curl` is the client here).
