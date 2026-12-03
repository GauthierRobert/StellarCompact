---
name: realtime-websocket
description: Use when implementing the live tick stream — the native STOMP 1.2 hub over WebSocket in the Rust server (backend/crates/server, `stomp` module), its topics, per-faction private WorldView delivery, public event broadcasting, overlay deltas, and the Angular STOMP client. Read BEFORE touching realtime transport. Keep this channel light; heavy tiles go over HTTP.
---

# Realtime WebSocket / STOMP

The socket is the live spine of spectating and per-Sovereign perception. It must stay **light at scale** — heavy star tiles go over HTTP/CDN, never here.

## Server implementation
`backend/crates/server/src/stomp/` — a native STOMP 1.2 subset over an axum WebSocket at `GET /ws` (no broker, no framework): `frame` (codec), `hub` (in-process broker, bounded per-session queues), `authz` (default-deny subscription gate + client→server message seam), `topics` (destination builders/parsers), `session` (per-connection task). Limits and heart-beats come from the `[stomp]` config section (`STELLAR_STOMP__*`). Identity is pinned by the STOMP `CONNECT` frame (`Authorization: Bearer <jwt>` header, or `passcode`); the URL is `/ws?gameId=<id>` and a token in the URL (`?access_token=`) is refused with 400. No token ⇒ anonymous spectator (smaller pool); a presented token that fails verification ⇒ ERROR + close, never a downgrade to anonymous. Sessions are capped per address / per principal and closed at `stomp.idle_timeout` even with `heart-beat:0,0`.

## Topics (server → client)
- `/topic/games/{gameId}/ticks` — tick/phase heartbeats
- `/topic/games/{gameId}/events` — public events (war, treaty, capture, battle, victory…) — the shared common knowledge that makes reputation work
- `/topic/games/{gameId}/overlay` — overlay deltas (changed systems/routes since last tick), optionally scoped to spectator bbox
- `/user/queue/faction/{factionId}/view` — owner-only WorldView each tick; gated at SUBSCRIBE and routed only to sessions whose verified principal owns the seat **and that were opened for that match** (`Hub::register_scoped` / `publish_to_user_in`: seat ids repeat across matches)

## Rules
1. **Deltas, not snapshots.** Overlay messages are diffs since last tick; resync via REST `overlay?sinceTick=` on reconnect.
2. **Fog of war enforced server-side** before anything is sent to a non-owner. Never broadcast hidden faction state.
3. **No star tiles over the socket.** Only small live deltas + events + per-faction views.
4. Scope overlay deltas to the spectator's camera bbox when provided (`/app/games/{gameId}/spectate { cameraBbox }`) to bound payload at scale.
5. Backpressure never reaches the tick loop: a lagging client loses coalescible messages (ticks, overlay pointers, per-tick views — `Delivery::BestEffort`, the next one supersedes it); events are never silently dropped (they're the public record) — a subscriber that cannot take one (`Delivery::Reliable`) is disconnected and resyncs over REST.
6. A tick is published only after it is committed to the match store.
7. **Spectator delay (`spectator.delay_ticks`).** Public topics and public REST reads are served from the match's *public* snapshot (`LiveMatch::public()`), which lags the authoritative one (`authoritative()`, crate-private) by N ticks while the match is unfinished; committed ticks wait in `matches::spectator`'s queue and are released in order (`publish_released`), all at once on conclusion. Only owner-only views read the authoritative snapshot. A new public surface must read `public()` — never the store head or the authoritative snapshot — and be added to the per-surface checks in `crates/server/tests/spectator_delay.rs`.

## References
- `docs/specs/websocket-protocol.md`, `docs/architecture/04-rust-backend.md` §4
- Cross-skill: `angular21-signals`, `agent-sovereign`.
