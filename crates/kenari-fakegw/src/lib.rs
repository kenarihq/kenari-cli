//! A fake Kenari gateway for tests and the nightly canary (DESIGN.md §10). Serves
//! `GET /v1/models` from a fixture, answers `/v1/chat/completions`, `/v1/responses`
//! and `/v1/messages` (streaming and not) with scripted replies, including a tool
//! call and an image round trip, and records every request for assertions.
