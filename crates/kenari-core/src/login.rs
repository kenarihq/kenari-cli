//! `kenari login`: the loopback OAuth + PKCE flow, ported from kenarihq/cli
//! `src/oauth.js` and `loginLoopback`/`exchangeCode`/`finishLogin` in `src/cli.js`.
//! Also `--api-key`: a masked prompt on a TTY, one line from stdin otherwise, and a
//! key passed on argv is rejected.
