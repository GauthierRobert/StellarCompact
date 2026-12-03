# Spec — WebSocket / STOMP Protocol (live tick stream)

STOMP over WebSocket. The live spine of spectating and per-Sovereign perception.
Implemented by the Rust server: transport in `crates/server/src/stomp`, publishing by the match
actor in `crates/server/src/matches`.

## Handshake & identity

The STOMP endpoint is `/ws` (raw WebSocket; subprotocols `v12.stomp`/`v11.stomp`/`v10.stomp`).
The session identity is pinned **at the HTTP handshake**, never per-frame, and is trusted
thereafter:

```
ws://…/ws?access_token={jwt}&gameId={gameId}
```

- `access_token` → a JWT from `POST /api/auth/login` (see `rest-api.md`). When present it MUST
                verify (signature, issuer, expiry) or the upgrade is refused with **401**; its
                `sub` becomes the session principal (owner-view routing/authorization).
                Non-browser clients may send `Authorization: Bearer <jwt>` instead.
- no token   → anonymous spectator (public topics only).
- `principal` → **ignored**. (It was the unauthenticated stand-in of the first implementation;
                clients may still send it, it never grants identity.)
- `gameId`    → pinned into the session; scopes ownership **and owner-view delivery** so
                faction-1 in game A ≠ faction-1 in game B: a session receives owner views of
                the match it was opened for and of no other. Must be 1–64 chars of
                `[A-Za-z0-9_.-]` (else 400).

Server behaviour (Rust server, `crates/server/src/stomp`): STOMP 1.2 subset — CONNECT/STOMP,
SUBSCRIBE, UNSUBSCRIBE, SEND (to `/app/**` only), DISCONNECT, `receipt` headers, heart-beats
(server default `10000,10000`; a client that misses its negotiated heart-beat by 2× is closed).
SUBSCRIBE is **default deny**: only the destinations listed below exist. A denied SUBSCRIBE is
dropped silently; if it carried a `receipt` header it is answered with an `ERROR` frame carrying
that `receipt-id` (the session stays open). Protocol violations and exceeded limits get an
`ERROR` frame followed by a close. A client that cannot keep up has coalescible messages
dropped and is disconnected if it stays behind (it reconnects and resyncs over REST).

## Topics (server → client)

```
/topic/games/{gameId}/ticks          TickEvent     { tick, status, startedAt }
/topic/games/{gameId}/events          PublicEventMessage { type, parties[], systemId?, tick, seq, techId? }
                                        type ∈ { WarDeclared, TreatySigned, TreatyBroken, AllianceFormed,
                                                 SystemCaptured, BattleResolved, RouteEstablished,
                                                 RouteRaided, FactionEliminated, VictoryAchieved,
                                                 ColonyFounded, FirstContact, TechUnlocked,
                                                 RouteBlockaded, TradeCompleted, PlanetTerraformed,
                                                 VictoryImminent }
/topic/games/{gameId}/overlay         OverlayDelta  { asOfTick, changedSystems[] }   (thin pointer; resync detail via REST)
/user/queue/faction/{factionId}/view  WorldView     (OWNER-ONLY; the Sovereign's fog-filtered perception each tick)
```

`startedAt` is a server wall-clock millis stamp for client latency display only — it is
**never** an engine input (determinism, principle 1).

Publishing contract (per tick, in this order, and **only after the tick is committed** to the
match store — a tick that could not be committed is never visible on any topic):

1. `ticks` — one heartbeat `{ tick, status, startedAt }`. `tick` is the number of ticks resolved so
   far (the same number `GET /api/games/{id}` reports; on the concluding heartbeat it stays at the
   concluding tick and `status` is `CONCLUDED`). A heartbeat is also sent on every status change
   (`start`, `pause`, `resume`, a match paused by a failed commit), repeating the current tick.
   Coalescible: a client that falls behind may miss heartbeats.
2. `events` — one message per public event, in `(tick, seq)` order. `tick` is the tick that
   produced the event, `seq` its position within that tick: `(tick, seq)` is the event's identity,
   identical to `GET /api/games/{id}/events`, so a client de-duplicates and detects gaps exactly.
   **Never dropped**: a client that cannot take an event is disconnected instead (it reconnects
   and back-fills over REST from the last `(tick, seq)` it holds).
3. `overlay` — one pointer `{ asOfTick, changedSystems[] }`: `asOfTick` is the overlay revision
   (ticks committed so far), `changedSystems` the ids of the systems whose public overlay record
   changed in this tick (may be empty). Coalescible.
4. the owner views — see *Security*.

## Messages (client → server)

```
SUBSCRIBE /topic/games/{gameId}/events            spectate public stream (anyone)
SUBSCRIBE /topic/games/{gameId}/ticks             spectate tick heartbeats (anyone)
SUBSCRIBE /topic/games/{gameId}/overlay           spectate overlay-change pointers (anyone)
SUBSCRIBE /user/queue/faction/{factionId}/view    owner-only; gated server-side (see Security)
SEND      /app/games/{gameId}/spectate            { minX, minY, maxX, maxY }  (optional viewport hint)
```

`spectate` is accepted and **validated** (a known destination, a UUID game id, a body of at most
512 bytes that is empty or four finite numbers with `min ≤ max`); an invalid one is rejected (an
`ERROR` carrying the `receipt-id` when a receipt was requested). The bbox is advisory: overlay
pointers are a few bytes per tick and broadcast to every spectator of the match, and each client
fetches the delta for its own bbox over REST, so the server keeps nothing per session.

## Security — owner-only WorldView (the crux)

A non-owner MUST NOT subscribe to or receive another faction's view. Enforced
authoritatively server-side, defence-in-depth, with **default deny**:

1. **Subscription gate** — every `SUBSCRIBE` to `/user/queue/faction/{id}/view` is admitted ONLY
   if the session's **verified** principal is the stored owner of `(session gameId, factionId)`.
   Seat ownership is durable (it is stored with the seat) and is loaded on demand, so the gate
   gives the same answer after a restart or after an idle match left memory. Anything else is
   **denied** (no subscription created): an anonymous session, a seat nobody owns, a non-owner, a
   session opened for another game, the resolved `/queue/...` form, any unknown destination.
2. **User-destination routing** — the server publishes each view to the owner's principal only,
   and only to that principal's sessions **opened for the same match** (`/queue/faction/{id}/view`
   on the sessions whose handshake `gameId` is the match's id), so a non-owner session is
   physically never sent another faction's view even absent (1), and a principal that owns the
   same seat id in two matches gets each match's views only on the session of that match. The
   client destination is unchanged.

The per-faction view is always built through the authoritative `WorldViewBuilder` **with the
match's balance profile** (own state in full, everyone else fog-limited; the `rules` price list and
the profile-derived fields — `terraformReady`, `terraformsTo`, `canCapture`, `strength` — included;
shape: `agent-io-schema.md`), from the committed state of the tick, and only for owners that
currently hold a subscription. None of a view's fields appears on a public topic or REST read. Raw `GameState` is never serialised to any client. A seat without an
owner (a bot) has nothing published. The same view is readable by its owner over REST
(`GET /api/games/{id}/state?requester={factionId}`, `401`/`403` for anyone else).

## Public event kinds

Every event carries `{ type, parties[], systemId?, tick, seq }` (`TechUnlocked` adds `techId`).
Payload semantics per kind:

| `type` | `parties[]` | `systemId?` | emitted at (resolution step) |
| --- | --- | --- | --- |
| `WarDeclared` | `[declarer, target]` | — | DIPLOMATIC_STATE |
| `TreatySigned` | signatories | — | DIPLOMATIC_STATE |
| `TreatyBroken` | signatories | — | DIPLOMATIC_STATE |
| `AllianceFormed` | allied signatories | — | DIPLOMATIC_STATE |
| `SystemCaptured` | `[newOwner]` | captured system | COMBAT |
| `BattleResolved` | `[attacker, defender]` | system (assault/interception) or — | COMBAT |
| `RouteRaided` | `[raider, victim]` | — | INTERDICTION |
| `FirstContact` | `[discoverer, contacted]` | system where contact occurred | DEVELOPMENT (Explore reveal) |
| `TechUnlocked` | `[faction]` | — | DEVELOPMENT (research completes) |
| `ColonyFounded` | `[coloniser]` | colonised system | COLONISATION |
| `RouteEstablished` | `[owner]` | endpoint system | MARKET |
| `RouteBlockaded` | `[blockader, victim]` | the route endpoint under blockade | INTERDICTION |
| `TradeCompleted` | `[proposer, acceptor]` | — (the amounts stay private to the two) | MARKET |
| `PlanetTerraformed` | `[owner]` | system of the planet | DEVELOPMENT |
| `FactionEliminated` | `[eliminated]` | — | EVENTS |
| `VictoryImminent` | `[leader]` (one event per holder of a shared condition) | — | EVENTS |
| `VictoryAchieved` | `[winner]` | — | EVENTS |

The three exploration/development milestones (`FirstContact`, `TechUnlocked`, `ColonyFounded`)
were added by **E12-04** (P7d) so meaningful first-contact / tech / expansion milestones
surface to the spectator feed and galaxy overlay. They are emitted deterministically during
resolution (same seed + same action log ⇒ identical event stream, order included). The
engine `TechUnlocked` payload additionally carries the unlocked `techId` (public tech web);
`FirstContact` is recorded once per `(discoverer, system)` the first time a faction's Explore
reveals a system owned by a different faction (the pure-engine proxy for fog overlap).

`RouteBlockaded`, `TradeCompleted`, `PlanetTerraformed` and `VictoryImminent` came with the
mechanics completed in the Rust engine (`docs/game-design/11-rust-port-rule-fixes.md` §6).
`VictoryImminent` is emitted on the tick a hold on the active victory condition starts; the hold's
progress is read from `GET /api/games/{id}/state` (`victory.holds`, `rest-api.md`). Clients must
render an unknown `type` generically rather than drop it: the set only grows.

## Notes
- The heavy star **tiles** come over HTTP/CDN, NOT this socket. The socket carries only
  small, live deltas (tick heartbeats + events + thin overlay pointers + per-faction
  views). This keeps the live channel light at scale.
- The overlay message is a **thin pointer** (`asOfTick` + optionally changed system ids),
  not the heavy per-system overlay. Clients fetch detail for their bbox over REST.
- **Reconnect / lag resync:** the client resubscribes and requests
  `GET /api/galaxy/{gameId}/overlay?bbox=&sinceTick={lastAsOfTick}` over REST (E6-03) to
  resync only what changed after the last tick it saw. Events are never dropped (public
  record); overlay deltas may be coalesced under backpressure.
- **Wiring:** one actor (task) per running match resolves a tick, commits it to the match store in
  one transaction, and only then swaps the published read snapshot and fans the tick out to the
  public topics and each subscribed owner's queue. REST reads are served from that snapshot.
