# Hosted matches 2c — secure delivery / join

**Status:** decisions D1–D3 and the sequence resolved 2026-12-10 (see *Resolved decisions*). 2c-i is built as recorded in *2c-i as built*, which supersedes the reservation design in §2, the D2 resolution and the wire contract below. 2c-ii is built as recorded in *2c-ii as built*, which supersedes D3's backoff.
**As of:** `upstream/main` @ `f0fba5dfde` (2b merged as PR #11277, merge commit `a370cbff45`)
**Author:** Claude Opus 4.8 (with Rajah)
**Predecessors:** 2a (deck submission, #9397, merged) · 2b (server-authoritative hosting spawn + game-over handoff + lifecycle teardown, #11277, merged)

## Goal

Make server-hosted tournament matches actually joinable, and **lift the 2b spawn fence**. After 2b, a Full server can spawn a hosted game for a ready Swiss/H2H/Bo3 pairing, bind its Full runtime, and report the result — but the two seat credentials are discarded (`crates/server-core/src/tournament_hosting.rs:298` `_token0`, `:311` `token1` indexed but never delivered), nobody can attach, and so the whole spawn path is gated off by `ServerContext::hosted_match_spawning = false` (`crates/phase-server/src/main.rs:1115`). 2c delivers seat access to the paired entrants, then flips the fence on with a safety net for games that still go unclaimed.

## The hard constraint (read this first)

Tournaments have **no push channel** — entrants learn state by polling `GetTournament { code }` (`crates/lobby-broker/src/broker.rs:1069`), which is **unauthenticated** (keyed by code only) and answered with the shared `TournamentView`. The detail view also rides `TournamentUpdate`, **one payload fanned to every subscriber**.

Two tests enforce that the broadcast view carries **no secret**:
- `tournament_views_never_carry_a_token` (`crates/lobby-broker/src/protocol.rs:3542`)
- `broadcast_tournament_messages_never_carry_a_token` (`crates/lobby-broker/src/protocol.rs:3565`)

The `PairingView::report_gate` field (`crates/lobby-broker/src/protocol.rs:1727`) already documents the pattern this design must follow: *a per-viewer answer cannot ride the broadcast, so the view carries only the shared, non-secret fact and the client composes it with its own credential map.* The second test's own comment notes the escape hatch: `TournamentCreated` / `TournamentJoined` are **point replies** (`ToSelf`) and legitimately carry a secret.

**So:** a join credential may never go on `PairingView`/`TournamentUpdate`. Discovery (a non-secret fact) can; authorization (a secret, or a credential-bound action) must travel a per-player channel.

## Design

Split into discovery and authorization, mirroring `report_gate`.

### 1. Discovery — `game_code` on the broadcast view (non-secret)

Add `game_code: Option<String>` to `PairingView` — `Some` once the pairing is hosted and the game is live, `None` otherwise. A game code is **not** a secret (both seats share it; it names a room, it does not grant entry), so it passes both invariant tests. This is the shared fact that tells a polling entrant "your pairing is hosted; a seat is waiting." The core stays `GameState`-free: the server layer (`TournamentHostingManager`, which already owns the `(tournament, pairing) → game_code` binding) supplies the code when the broker projects the view.

- Open question **D1**: does the core `TournamentManager` project the code (needs the server-layer binding passed in at projection time), or does the `phase-server` shell splice it into the view after the broker returns it? The core is deliberately `game_code`-free today (2b kept the binding in `server-core::TournamentHostingManager`). Leaning: **shell splices**, to preserve that boundary — the broker emits the view, the shell overlays `game_code` from the hosting manager before send. Needs a clean seam so both the `TournamentUpdate` broadcast and the `GetTournament` reply get the overlay.

### 2. Authorization — R5 reservation-binding to the entrant's tournament identity

Today `spawn_one` creates the game and immediately **joins** seat 1 with no reservation (`join_with_reservation(.., None)`), seating a ghost and discarding tokens. Instead:

- **Reserve, don't join.** At spawn, create the game with both seats **open and reserved** (`SeatReservation`, `crates/server-core/src/session.rs:403` / `reserve_seat` `:2369`), one reservation per entrant, **bound to that entrant's tournament player identity** (the player key the pairing already names). Store the binding `(game_code, seat) ↔ player_key` in the hosting manager. Neither seat is occupied until the real entrant attaches.
- **Join via a new authenticated claim.** Add a point-reply message — working name `ClaimHostedSeat { code, player_token }` → `HostedSeatGranted { game_code, reservation_token, your_seat }` (ToSelf). The broker authenticates `player_token` against the tournament entrant (same `authorize_player` path `SubmitTournamentDeck` uses), looks up that entrant's reserved seat, and returns the reservation token **privately**. The client then runs the ordinary Full-game join with that reservation token (`join_with_reservation`), which the reservation binds to the correct seat.
  - This keeps every secret on a point reply (the existing, test-sanctioned channel) and reuses the existing reservation machinery end to end. No new secret ever touches a broadcast.
- Open question **D2**: alternative — bind the reservation directly to the tournament `player_token` so the entrant joins the Full game by presenting their **tournament** credential, with no separate `reservation_token` minted or delivered at all. Simpler wire surface (no new secret-bearing message), but it couples the Full-game join path to tournament identity, which the Full-game layer knows nothing about today. Leaning: **the `ClaimHostedSeat` point reply** (D2-no), because it keeps the Full-game join path identity-agnostic (it still just takes a reservation token) and confines all tournament coupling to the one new broker handler. Flagged for Matt — this is the central protocol decision.

### 3. Lift the fence

With delivery in place, flip `hosted_match_spawning` to `true` in the production `ServerContext` literal (`crates/phase-server/src/main.rs:3218`) — one line — so the `AcceptedAction` trigger and the background re-host both run. The flag and the fence regression (`fenced_hosting_spawns_no_game_for_an_accepted_action`) stay; the test's fenced server simply continues to assert the off state. (Do **not** delete the flag — it remains the kill switch.)

### 4. Bounded unclaimed-session reclamation (Matt's paired requirement)

Lifting the fence re-opens the availability surface 2b fenced: a spawned game that **no entrant ever claims** must not hold a shared game slot indefinitely, and the result-less re-host loop must not recreate it forever. Add a **bounded unclaimed-session expiry**: a hosted game with **zero seats ever attached** past a short interval (minutes, not the 7-day tournament-inactivity clock) is reclaimed — session removed, binding forgotten. Crucially, reclamation must **suppress the re-host** for that pairing (unlike the abandon path, which intentionally re-hosts), so recovery does not immediately refill the slot — Matt's explicit "background recovery does not continually recreate them."
- Open question **D3**: where the "never attached" signal lives. 2b's `initialize_tournament_match_runtime` sets `connected.fill(false)` and does not arm reconnect expiry (a never-connected seat is not a disconnect). Candidate: a per-hosted-game `spawned_at` + "any seat ever connected" bit in the hosting manager, swept by the existing background reaper (`run_background_reaper`); reclaim when `now - spawned_at > UNCLAIMED_TTL && never_attached`. Needs a distinct marker so a reclaimed pairing is tombstoned against immediate re-host (e.g., don't re-host a pairing whose last spawn was reclaimed-unclaimed, until some backoff or a new tournament mutation).

### 5. The deferred end-to-end test

2b's test drives the spawn + the terminal through the production contest path but **fakes** attachment. 2c adds the real path: two sockets authenticate as the two entrants, each `ClaimHostedSeat` → join their reserved seat → play to a terminal → assert the result reports to standings and the binding is released. Plus: an unclaimed game is reclaimed within the TTL and its slot freed; a wrong-entrant `ClaimHostedSeat` is refused.

## Wire contract

As planned: adding `game_code` to `PairingView` and the claim messages is a lobby protocol change, to be bumped through the `protocol_versions` registry. `PairingView.game_code` is `Option`, so older clients deserialize fine (additive).

As built: the change is recorded as `protocol/changes/9929d797-58a8-4b95-a8a4-a97d50db70e3.json` (surfaces `full` and `lobby`; `minimumLobby` unchanged). `game_code` is omitted when unset. A server that predates the claim answers it with a bare `Error`, which the correlated client ignores, so a claim against such a server times out.

## Seam inventory

| Concern | Seam (`upstream/main` @ `f0fba5dfde`) |
|---|---|
| Spawn reserves instead of joins | `crates/server-core/src/tournament_hosting.rs:245` `spawn_one` (`:298`/`:311` discarded tokens) |
| Reservation machinery | `crates/server-core/src/session.rs:2369` `reserve_seat`, `:2408` `join_with_reservation`, `:403` `SeatReservation` |
| Discovery field | `crates/lobby-broker/src/protocol.rs:1727` `PairingView` (mirror `report_gate`) |
| View projection / overlay | `crates/lobby-broker/src/broker.rs:651` `tournament_view`, `:1069` `handle_get_tournament`, `TournamentUpdate` emitters |
| Point-reply secret precedent | `TournamentJoined` / `TournamentCreated` (ToSelf) |
| Entrant authentication | the `authorize_player` path used by `SubmitTournamentDeck` |
| Fence flip | `crates/phase-server/src/main.rs:3218` (production `ServerContext` literal) |
| Reclamation sweep | `crates/phase-server/src/main.rs` `run_background_reaper` + the hosting manager |
| No-secret invariants (guardrail) | `crates/lobby-broker/src/protocol.rs:3542`, `:3565` |

## Proposed build sequence (likely 2 PRs)

1. **2c-i — delivery/join (wire):** `game_code` on `PairingView` + overlay; `ClaimHostedSeat`/`HostedSeatGranted`; spawn reserves-not-joins with identity-bound reservations; protocol bump; unit + broker tests. **Fence stays off.**
2. **2c-ii — lift + reclaim:** bounded unclaimed-session reclamation + re-host suppression; flip `hosted_match_spawning` on; the full end-to-end test. Fence lifts only once reclamation proves out.

Splitting keeps the wire change (what Matt scrutinizes hardest) reviewable on its own, and makes "turn hosting on" a separate, auditable step gated on the safety net existing.

## Open decisions for review

- **D1** — `game_code` overlay: core projects vs shell splices (lean: shell splices, keep core `game_code`-free).
- **D2** — join authorization: new `ClaimHostedSeat` point reply (lean) vs bind reservation directly to the tournament token (simpler wire, more coupling).
- **D3** — reclamation signal + re-host suppression: how "never attached" and "reclaimed, do not re-host" are tracked.
- **Sequence** — one PR or the 2c-i / 2c-ii split above (lean: split).

## Resolved decisions (2026-12-10, Rajah)

Every decision took the doc's lean:

- **D1: shell splices.** `phase-server` overlays `game_code` from `TournamentHostingManager` onto `PairingView` after the broker projects it, at one shared seam that covers both the `TournamentUpdate` broadcast and the `GetTournament` reply. The core `TournamentManager` stays `game_code`-free.
- **D2: `ClaimHostedSeat` point reply.** The entrant authenticates with their tournament `player_token` (the `authorize_player` path) and receives `HostedSeatGranted { game_code, reservation_token, your_seat }` as a ToSelf reply. They then join through the unchanged, identity-agnostic `join_with_reservation`. (Superseded as built: the grant carries the seat's own credential and the client attaches with `Reconnect`; see *2c-i as built*.)
- **D3: reaper + tombstone.** The hosting manager keeps `spawned_at` and an "ever attached" bit for each hosted game. `run_background_reaper` reclaims a game when `now - spawned_at > UNCLAIMED_TTL` (minutes) and no seat ever attached. A reclaimed pairing is tombstoned against re-hosting until a new tournament mutation or a backoff expires. The detailed design happens when 2c-ii is planned.
- **Sequence: split.** 2c-i (wire and delivery, fence off), then 2c-ii (reclamation, fence lift, end-to-end test).

## 2c-i as built: one correction to the design

§2 planned "reserve, don't join", with reservations bound to entrants and a reservation token delivered by the claim. The code rules that out: `reserve_seat` refuses once a game has started, reservations expire after 120 s (`PUBLIC_SEAT_RESERVATION_MS`), and `join_with_reservation` takes a deck from the joiner. A hosted game is created **and started** by the server with the entrants' submitted decks, so no seat is left open to reserve. Instead:

- **The spawn is unchanged.** Both seats are filled at spawn with server-held decks, and each seat keeps its own game player token. `bind` now also records the spawn's entrant → seat map. No secret is copied into the hosting manager.
- **The claim returns the seat's own credential.** `ClaimHostedSeat { code, player_token, request_id }` is a `LobbyClientMessage` with a required `TournamentRequestId`. The broker authenticates it (`authorize_player`, so the claimed seat is always the presenter's own), resolves the entrant's live hosted pairing through the tournament core (`TournamentMeta::live_hosted_pairing`, so a pairing settled by a forfeit or any pairing of a finished event grants nothing), and returns a `HostedSeatClaim` to its adapter. The Full shell resolves the seat in that pairing's binding only (`TournamentHostingManager::seat_for`). After the lobby and hosting guards are released, it re-checks under the session guard that the session is still registered and its Full key is still the active one, then reads the token from the live session, which is the single authority (`HostedSeat::credential`, exact `FullSessionKey` only). It answers `HostedSeatGranted { request_id, code, pairing_id, game_code, full_key, player_token, your_player }` to the claimant only. Every refusal is `HostedSeatRefused { request_id, code, reason }`, and a claim whose fields fail their bounds is answered with that `request_id`'s `TournamentActionRejected`. The lobby-worker never hosts games, so it refuses every authenticated claim.
- **Attach uses the existing `Reconnect { game_code, player_token, full_key }`.** It already admits a never-connected seat (`ReconnectResult::NotFound`).
- **A hosted table cannot be abandoned.** Seat zero's credential would otherwise carry host authority, so `AbandonGame` is refused for any game with a hosting binding; the entrant concedes instead. Reconnect, concession and ordinary host abandonment are unchanged.

D2's substance is unchanged: the secret travels only in a point reply, and the Full-game join path stays identity-agnostic.

**D1 as built.** `overlay_hosted_game_codes` runs on every outbound of a broker dispatch (`dispatch_broker_msg`) and fills every `TournamentView`-bearing frame (`TournamentCreated`, `TournamentJoined`, `TournamentUpdate`, `TournamentActionAck`), only for pairings the core still treats as live on a hosted table (`TournamentMeta::is_live_hosted`). The hosting lock is taken (lobby → hosting) only when such a frame or a claim is present. Paths that are not dispatches send no hosted code: the expiry sweep forgets its bindings anyway, and spawn and game-over send no view. (Superseded by 2c-ii, *Live views*.)

**Not in 2c-i.** Frontend UI that calls `claimHostedSeatOver` and attaches (the RPC and types are in place). A `TournamentUpdate` broadcast after a spawn, so subscribers learn the code without polling. Everything in 2c-ii.

## 2c-ii as built: hosting on, with unattended tables bounded

`hosted_match_spawning` is on for a Full server shared by several players; the flag stays as the kill switch. It is off under `--single-user` (the desktop shell), whose store keeps one active game: a table there would replace the player's saved game. A maintenance sweep (`sweep_hosted_tables`, on the existing 10-second reaper tick) owns the end of every hosted table that cannot finish by being played. The ordinary disconnect sweep skips hosted tables.

**Disconnect rules (2026-12-10, Rajah).** `TableDisposition` in `server-core` decides from both seats' presence, read under the session and registry guards:

| Seats | Result |
|---|---|
| One past grace, the other at the table when it ran out (even if they left afterwards) | The absent entrant forfeits the match. The engine's `DisconnectedForfeit` sets the score, so games already won are kept. |
| One past grace, the other already gone by then but still inside their own grace | Wait. The second entrant either returns and wins, or lapses too. |
| Both past grace, the second having left before the first one's ran out | No result; the pairing is re-hosted. |
| One past grace, the other never attached | No result; re-hosted. An entrant who never came does not win, unless they turn up before the sweep closes the table. |
| One at the table, the other never attached | Kept. A drop settles it: either entrant can drop out of the event, each with their own token. |
| Neither ever attached, table older than `UNCLAIMED_TABLE_TTL` (10 minutes) | No result and not a loss; the table is reclaimed. |

The sweep waits five seconds past a grace before acting on it, because a return that arrived in time may still be waiting for the game.

**Share of the server.** Hosted tables take at most half of the game ceiling, so one large event cannot keep ordinary rooms from opening. The exception is a server capped at one game, where a table may take the only slot. A round is dealt four tables at a time, releasing the lobby between batches.

"Never attached" needs no stored bit: a seat that leaves always has a disconnect record, so a disconnected seat without one was never held.

**Reclaimed pairings (D3 as built).** Only a pairing's first table opens automatically and waits the full `UNCLAIMED_TABLE_TTL`. Every later table goes through the event's reopen allowance (`reopen_allowance`) and waits only `REOPENED_TABLE_TTL` (2 minutes), so entrants who never sit, or who sit and leave with no result, cannot keep their event on the hosted share:

- A table that ended with no result after an entrant had sat at it is hosted again by the background worker as a later table. The worker holds at most one such table per event that no entrant has attached to.
- A reclaimed pairing (nobody ever attached) is not hosted again by the worker or by an accepted tournament action. Only either entrant's `ClaimHostedSeat` reopens it, and the claim is answered with the grant for the new table. A claim is held back only by the event's own unattended claimed table, so the worker's re-hosts never starve a claimant, and by the pairing's own claim cooldown: after a claimed table nobody attached to, that pairing waits `REOPENED_TABLE_TTL` before it can be claimed again, so a client claiming in a loop leaves the slot free between its tables for another pairing's claimant. A claim only reopens a pairing that has already had a table; first tables come from accepted actions and the worker's retries.
- The hosted sweep records attendance on each tick, so a held-back table waits until an entrant of the first has sat down, or that table is reclaimed.
- A later table takes only a slot that no other event's first table is waiting for.

A claim the allowance does not admit is refused, changes nothing, and may be repeated. Opening a pairing's first table counts as event activity (`begin_hosting`), and any table counts again once the hosted sweep first sees an entrant at it (`note_hosted_play`); opening a later table does not count. So tables nobody sits at cannot keep an idle event from being abandoned, and a match being played on a reopened table keeps its event live. The planned timed backoff is built only as the claim cooldown above: there is no automatic timed re-host of a reclaimed pairing, which would host tables nobody asked for.

A pairing to be hosted again whose decks are then refused is kept as reclaimed, so it gets a table again only through a claim, not a replacement deck. Its decks were legal when it was first hosted, so this needs a deck to become unplayable between tables.

**Live views.** Subscribers get a `TournamentUpdate` when a table appears (with its `game_code`), when one closes without a result, and when the server records a hosted result, as they do for a player's own report.

**Idle tables.** The 24-hour cleanup of saved sessions renews the rows of live hosted tables first, so an entrant still waiting for their opponent does not lose the table's identity.

**Settled pairings.** A table whose pairing the tournament settled by a drop's forfeit is closed by the same sweep, and its seated entrants are shown that result. An event cannot be completed while a pairing is unresolved, so a live table meets the end of its event only through the inactivity expiry. That expiry keeps each table's binding until the table is retired through the result handoff below, which ends its match with no result, commits that terminal for the exact Full generation and sends it to anyone seated, before the game leaves memory. Neither a returning entrant nor a restart brings the table back. A finish already holding the game reaches the handoff first or second: first, and its result is recorded and the expiry finds no table; second, and it meets the ended event and ends with no result too. If that commit fails and the generation is still active, the match is left as the database has it: the settlement was only staged, so a game still in progress is still being played in memory, and a returning entrant attaches to it. The table stays bound, and the hosted sweep retries the retirement through the same handoff on every tick until it lands. That also covers a table whose match was already over in memory, from a disconnect forfeit, concession or action whose own terminal could not be written. Every hosted table's Full generation is created with its durable origin (`hosted_tables`: the tournament and pairing, keyed by the exact generation, written in the key's own transaction), and the terminal commit removes it. Startup reads it with the snapshot itself. Tournaments live in memory, so a restart has ended every event: a restored generation with an origin is never resumed, terminalized with its own result or treated as an ordinary game. It is bound again with no event behind it, and the hosted sweep, run once before the server serves and then on every tick, ends it with no result through the same handoff, even when its saved snapshot already shows the match over. Until that retirement lands, a returning entrant can attach to the table, as in the same process, and any end it reaches goes through the same handoff with no result. A restart whose read of the active sessions fails restores nothing, and leaves the rows for the next one, under the same stale-session cleanup as every active game.

**Result handoff.** Every game end at a table the tournament still binds goes through one commit, `commit_full_terminal`. (The one exception is a bound table whose session is gone, which has no terminal to commit.) It reads the pairing's standing, commits the terminal, decides from one database read whether the game is retired, and records the result (or queues, reclaims or forgets the table) in one lobby → hosting critical section; a drop and an event's expiry change the standing under the lobby guard too. If the pairing was settled first, the settled outcome (the bracket's winner, or no result for an event that ended) is staged with the engine's `apply_trusted_match_settlement` on a copy of the session's match, and the terminal is built from that copy. The session takes the settlement only once the terminal is committed, and the caller publishes it in place of the game's own completion frame; a commit that fails leaves the session as it was. So the result-bearing update, the terminal, its final views and a later reconnect all carry the bracket's outcome; the game log keeps what the games did. A drop that lands after the handoff leaves the recorded result in place. A terminal whose commit landed still retires the session and its routes even when none of its deliveries can be read back: retirement follows the commit, not the deliveries, and a returning entrant reads the stored result.

**Engine fix.** `apply_trusted_match_forfeit` left the interrupted decision's interaction slot bound after the match ended, which failed a debug assertion on the next state update. It now reconciles the slots.

**Known limits.**
- A table stands for as long as either entrant stays connected, even if nobody plays, until a drop settles the pairing or the event expires. Each entrant can drop out with their own token.
- The web client has no screen that submits a tournament deck or claims a seat, so no pairing made through it becomes hostable until that UI ships.
- A pairing that finds no free table slot waits for the background worker, which hosts it when one opens. It stays manually reportable meanwhile. From the moment the table appears, only the server reports the match, so a pair who started playing elsewhere can no longer report their own result. They play the hosted table or one of them concedes or drops. Settle this before the web UI ships, for example by hosting a waiting pairing only when one of its entrants claims it.
- Waiting pairings have no other priority. One event's first table can take a freed slot ahead of another event's that has waited longer; only a later table yields to other events.
- The allowance is per event, not per connection: one connection holding several events' tokens can hold one unattended later table in each of them.
- Tournaments and hosting bindings live in memory, so a restart ends the event, and each of its tables ends with no result ("Tournament ended"), as above. Ordinary games are restored as before.
