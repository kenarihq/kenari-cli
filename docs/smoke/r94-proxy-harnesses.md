# R94: a proxied shell, real Aider and real OpenCode

Taken 2026-10-08, branch `r90/fix-harn`: **aider-chat 0.86.2** (uv, Python 3.12 in the prefix) and
**opencode-ai 1.18.35** (npm), the `kenari` binary from this branch, `kenari-fakegw` as the
gateway (plain http on `127.0.0.1`), and a CONNECT proxy
([`spy/r90f-connect-proxy.py`](spy/r90f-connect-proxy.py), Python stdlib, logs targets only) that
refuses and logs anything that is not a `CONNECT`. The shell exports `HTTP_PROXY`, `HTTPS_PROXY`
and `ALL_PROXY` (and the lower-case names) at the proxy and **no `NO_PROXY`**. Driver:
[`r94-proxy-harness-smoke.sh`](r94-proxy-harness-smoke.sh).

The gateway is on loopback and the router honours the proxy for it exactly as the gateway client
of `kenari-core` does (no implicit loopback exemption), so the upstream hop is observable in the
proxy's log as a `CONNECT 127.0.0.1:<gateway port>` with plain HTTP inside; the router's own
address is told apart from the gateway's by port.

## Through kenari

```text
$ r94-proxy-harness-smoke.sh aider
### aider  aider 0.86.2   HTTP_PROXY=HTTPS_PROXY=ALL_PROXY=http://127.0.0.1:43629 (proxy), NO_PROXY unset
### fake gateway: 127.0.0.1:42163        ### router: 127.0.0.1:44289
### kenari exit: 0
  POST /v1/chat/completions status=200 credential={'authorization': 'kn-****'} x-kenari-client='kenari/0.1.0 aider/0.86.2'
### proxy log
  {"connect": "127.0.0.1:42163", "first_bytes": "plain-http", "up": 216, "down": 66504}      <- kenari's catalog fetch
  {"connect": "raw.githubusercontent.com:443", "first_bytes": "tls", ...}                     <- Aider's own metadata fetch
  {"connect": "127.0.0.1:42163", "first_bytes": "plain-http", "up": 3449, "down": 885}        <- the router's POST to the gateway
### proxy saw: 3 CONNECT, 0 plain proxied request(s) it refused
###   requests for the router's address (127.0.0.1:44289): 0
###   CONNECT to the gateway (127.0.0.1:42163): 2

$ r94-proxy-harness-smoke.sh opencode
### opencode  1.18.35 ...  ### fake gateway: 127.0.0.1:45463   ### router: 127.0.0.1:35923
### kenari exit: 0                                         (OpenCode printed "pong")
  POST /v1/chat/completions status=200 credential={'authorization': 'kn-****'} x-kenari-client='kenari/0.1.0 opencode/1.18.35'   (x2)
### proxy log
  {"connect": "127.0.0.1:45463", "first_bytes": "plain-http", "up": 216, "down": 66504}
  {"connect": "registry.npmjs.org:443", "first_bytes": "tls", ...}                            <- OpenCode's own package fetch
  {"connect": "127.0.0.1:45463", "first_bytes": "plain-http", "up": 42957, "down": 1799}
### proxy saw: 3 CONNECT, 0 plain proxied request(s) it refused
###   requests for the router's address (127.0.0.1:35923): 0
###   CONNECT to the gateway (127.0.0.1:45463): 2
```

Both harnesses reached the router directly (the proxy never saw a request for the router's port,
and refused nothing), and the router reached the gateway through the proxy. The key arrived at
the gateway masked, once as `Authorization: Bearer kn-...`, with one attribution header. The two
other CONNECT targets (`raw.githubusercontent.com`, `registry.npmjs.org`) are the harnesses' own
traffic to the internet, which is what a proxy is for.

## Controls: the harness alone, same shell

Without kenari, with the harness pointed straight at the fake gateway on loopback and the same
variables, both harnesses send the loopback request to the proxy:

```text
$ r94-proxy-harness-smoke.sh control-aider
  {"refused": "POST", "target": "http://127.0.0.1:33753/v1/chat/completions"}   (x9, Aider retries)
### proxy saw: 2 CONNECT, 9 plain proxied request(s) it refused ... CONNECT to the gateway: 0
(gateway record: 0 POST)

$ r94-proxy-harness-smoke.sh control-opencode
  {"refused": "POST", "target": "http://127.0.0.1:33453/v1/chat/completions"}   (x2)
Error: Method Not Allowed
(gateway record: 0 POST)
```

So both harnesses honour `HTTP_PROXY` for loopback, and the loopback names kenari adds to the
child's `NO_PROXY` are what keep a proxied person's launch working (before R94 this was the
Fable F1 and Astra F5 regression).

## Not run

- `https://` and SOCKS proxies: the router refuses them at start, naming the variable (platform
  smoke, [platform.md](platform.md)).
- A gateway on a non-loopback address: the router's upstream rule is the same for every address;
  the loopback gateway was used, with the two hops told apart by port.
