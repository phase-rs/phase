//! Server-authoritative tournament match hosting.
//!
//! Mirrors the draft match-hosting template ([`crate::draft_session`]) for
//! tournaments: it spawns a real [`crate::session::GameSession`] for each ready
//! pairing, records the `(tournament, pairing) -> game_code` binding, and — on
//! the game's server-verified terminal — the caller hands the result back to the
//! tournament core via [`lobby_broker::tournament::TournamentManager::report_result_system`]
//! ([`Self::tournament_for_game_code`] is that handoff's entry point).
//!
//! The tournament CORE (`lobby_broker::tournament`) stays free of `GameState`
//! and `game_code` by design; this server layer owns both. It asks the core
//! [`TournamentManager::hostable_pairings`] for readiness and never re-derives
//! it — the core is the single authority. Marking the pairing hosted
//! ([`TournamentManager::begin_hosting`]) is deliberately NOT done here: the
//! caller interposes the Full-runtime binding between game-start and the
//! durable host marker, so a game that fails to acquire a runtime identity is
//! torn down before any pairing is marked hosted (see the
//! [`crate::session::GameSession`] terminal's dependence on a persisted Full
//! identity). This module therefore creates and starts the game and returns the
//! spawn; the caller validates the runtime, then marks hosted and records the
//! binding, or rolls the game back.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::database::{CardDatabase, ComboTable};
use engine::game::deck_validation::validate_player_deck_for_format;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::match_config::{MatchConfig, MatchPhase, MatchType};
use engine::types::player::PlayerId;
use lobby_broker::protocol::TournamentView;
use lobby_broker::tournament::{HostablePairing, PairingId, TournamentManager, TournamentMeta};
use seat_reducer::types::DeckChoice;
use tracing::warn;

use crate::deck_resolve::{self, deck_data_from_payload};
use crate::reconnect::{ReconnectManager, SeatAbsence};
use crate::session::{FullSessionKey, GameSession, SessionManager};

/// How long a hosted table may stand with no entrant ever attaching before it
/// is reclaimed. Long enough for players polling between rounds to find their
/// table, short enough that a no-show pairing does not hold one of the shared
/// game slots.
pub const UNCLAIMED_TABLE_TTL: Duration = Duration::from_secs(10 * 60);

/// How long a pairing's later table ([`TableOpening::Rehost`] or
/// [`TableOpening::Claim`]) may stand with no entrant attaching. Its entrants
/// have already had a table, and a claimant was just granted their seat and
/// attaches at once; a table that sees nobody is reclaimed before it can hold a
/// shared slot for long.
pub const REOPENED_TABLE_TTL: Duration = Duration::from_secs(2 * 60);

/// How far past a seat's grace the sweep waits before it costs a match. A
/// return is admitted by the time it was received, so one that arrived just in
/// time may still be waiting for the session when its grace runs out.
const RETURN_IN_FLIGHT: Duration = Duration::from_secs(5);

/// Binds hosted tournament pairings to the game sessions serving them. The
/// tournament core is deliberately `game_code`-free (see `tournament.rs`
/// `begin_hosting`: "Freeing the live game is the server layer's concern (its
/// own `active_matches`). This manager also remembers which released bindings
/// the native server may recover after a result-less retirement.
#[derive(Debug, Default)]
pub struct TournamentHostingManager {
    /// `(tournament_code, pairing_id) -> the live game serving it`.
    active_matches: HashMap<(String, PairingId), HostedMatch>,
    /// Pairings waiting for their first table: the background worker hosts
    /// them as slots free. An entry leaves on bind, when its decks are refused
    /// ([`Self::drop_refused`]), or when it stops being ready.
    waiting: HashMap<String, HashSet<PairingId>>,
    /// Pairings whose table ended with no result after an entrant had sat at
    /// it, or was lost by the server: the background worker hosts them again,
    /// through [`Self::reopen_allowance`], so entrants who leave without a
    /// result do not get the event a stream of tables nobody sits at.
    rehosts: HashMap<String, HashSet<PairingId>>,
    /// Pairings whose last table was reclaimed because no entrant ever
    /// attached. Neither the background worker nor an accepted tournament
    /// action serves these, so a no-show pairing cannot refill the slot it
    /// just freed: only an entrant's own claim reopens one, through
    /// [`Self::reopen_allowance`]. There is deliberately no timed retry:
    /// hosting refreshes the event's inactivity clock, so one would keep an
    /// abandoned event alive.
    reclaimed: HashMap<String, HashSet<PairingId>>,
    /// Until when a reclaimed pairing's entrants may not reopen it, after a
    /// table their claim opened was reclaimed with nobody attached: as long
    /// as that table stood, so a client claiming in a loop leaves the slot
    /// free between its tables for another pairing's claimant.
    claim_cooldowns: HashMap<(String, PairingId), Instant>,
}

/// What opened a hosted table: how long it waits for an entrant, and which
/// reopen allowance it counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableOpening {
    /// The pairing's first table: it waits [`UNCLAIMED_TABLE_TTL`].
    First,
    /// The background worker hosting a pairing again after its table ended
    /// with no result: it waits [`REOPENED_TABLE_TTL`].
    Rehost,
    /// An entrant's claim reopening their own pairing: it waits
    /// [`REOPENED_TABLE_TTL`].
    Claim,
}

impl TableOpening {
    fn claim_window(self) -> Duration {
        match self {
            Self::First => UNCLAIMED_TABLE_TTL,
            Self::Rehost | Self::Claim => REOPENED_TABLE_TTL,
        }
    }
}

/// Whether any entrant has held a seat of a hosted table yet, including one
/// who has since left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAttendance {
    AwaitingEntrants,
    Attended,
}

impl TableAttendance {
    /// Read under `session`'s guard and the registry guard, as
    /// [`TableDisposition::judge`] reads its seats.
    pub fn read(session: &GameSession, reconnect: &ReconnectManager) -> Self {
        let attended = [PlayerId(0), PlayerId(1)].into_iter().any(|player| {
            SeatPresence::read(session, reconnect, player) != SeatPresence::NeverAttached
        });
        if attended {
            Self::Attended
        } else {
            Self::AwaitingEntrants
        }
    }
}

/// One live binding: the exact Full lifetime serving a pairing, and which
/// entrant holds which game seat in it. No seat secret is kept here. A grant
/// reads the credential from the live session itself
/// ([`HostedSeat::credential`]), so this map can never hold a stale copy.
#[derive(Debug, Clone)]
struct HostedMatch {
    key: FullSessionKey,
    seats: Vec<TournamentMatchSeat>,
    hosted_at: Instant,
    opening: TableOpening,
    /// As the hosted sweep last saw it ([`TournamentHostingManager::note_attendance`]).
    attendance: TableAttendance,
}

/// One live hosted table as the maintenance sweep examines it.
#[derive(Debug, Clone)]
pub struct HostedTable {
    pub code: String,
    pub pairing_id: PairingId,
    pub key: FullSessionKey,
    /// When a table no entrant has attached to is reclaimed: its opening's
    /// claim window after it was hosted.
    pub unclaimed_at: Instant,
}

/// Where one seat of a hosted table stands with its entrant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatPresence {
    /// A socket holds the seat.
    Attached,
    /// The entrant left; their absence says when their grace runs out.
    Away(SeatAbsence),
    /// No socket has held the seat since the table was created.
    NeverAttached,
}

impl SeatPresence {
    /// Read under `session`'s guard and the registry guard. A seat that leaves
    /// always gets a disconnect record, and only a return consumes it, so a
    /// disconnected seat without a record has never been attached.
    fn read(session: &GameSession, reconnect: &ReconnectManager, player: PlayerId) -> Self {
        if session
            .connected
            .get(usize::from(player.0))
            .copied()
            .unwrap_or(false)
        {
            return Self::Attached;
        }
        reconnect
            .absence(&session.game_code, player)
            .map_or(Self::NeverAttached, Self::Away)
    }
}

/// What the maintenance sweep does with a live hosted table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableDisposition {
    Keep,
    /// The match is already over; its result still has to be recorded.
    Decided {
        winner: Option<PlayerId>,
    },
    /// `loser`'s grace ran out while their opponent was at the table.
    Forfeit {
        loser: PlayerId,
    },
    /// Everyone who attached is gone for good. No result; host it again.
    Deserted,
    /// Nobody attached in time. No result, and no background re-host.
    Unclaimed,
}

impl TableDisposition {
    /// Judge `session`, the game of a `table` whose pairing is still being
    /// played. Call with both the session and registry guards held, so no seat
    /// changes hands during the decision.
    pub fn judge(
        session: &GameSession,
        reconnect: &ReconnectManager,
        table: &HostedTable,
        now: Instant,
    ) -> Self {
        if session.state.match_phase == MatchPhase::Completed {
            let winner = match session.state.waiting_for {
                WaitingFor::GameOver { winner } => winner,
                _ => None,
            };
            return Self::Decided { winner };
        }
        let seats = [PlayerId(0), PlayerId(1)].map(|p| SeatPresence::read(session, reconnect, p));
        Self::for_seats(seats, table.unclaimed_at, now)
    }

    /// Both seats, in `PlayerId` order. An entrant whose grace ran out forfeits
    /// to an opponent who was still at the table when it did, and that
    /// opponent leaving afterwards changes nothing. An opponent who had already
    /// left by then may yet return to win or lapse too. One who never came has
    /// not won, unless they turn up before the sweep closes the table.
    fn for_seats(seats: [SeatPresence; 2], unclaimed_at: Instant, now: Instant) -> Self {
        use SeatPresence::{Attached, Away, NeverAttached};
        let lapsed = |absence: SeatAbsence| now > absence.lapses_at + RETURN_IN_FLIGHT;
        let forfeits_to = |absence: SeatAbsence, opponent: SeatAbsence| {
            lapsed(absence) && opponent.left_at >= absence.lapses_at
        };
        match seats {
            [Attached, Attached] | [Attached, NeverAttached] | [NeverAttached, Attached] => {
                Self::Keep
            }
            [Away(absence), Attached] if lapsed(absence) => Self::Forfeit { loser: PlayerId(0) },
            [Attached, Away(absence)] if lapsed(absence) => Self::Forfeit { loser: PlayerId(1) },
            [Away(_), Attached] | [Attached, Away(_)] => Self::Keep,
            [Away(first), Away(second)] => {
                if forfeits_to(first, second) {
                    Self::Forfeit { loser: PlayerId(0) }
                } else if forfeits_to(second, first) {
                    Self::Forfeit { loser: PlayerId(1) }
                } else if lapsed(first) && lapsed(second) {
                    Self::Deserted
                } else {
                    Self::Keep
                }
            }
            [Away(absence), NeverAttached] | [NeverAttached, Away(absence)] => {
                if lapsed(absence) {
                    Self::Deserted
                } else {
                    Self::Keep
                }
            }
            [NeverAttached, NeverAttached] => {
                if now > unclaimed_at {
                    Self::Unclaimed
                } else {
                    Self::Keep
                }
            }
        }
    }
}

/// The game seat a tournament entrant holds in their live hosted match: what a
/// `ClaimHostedSeat` resolves to before the credential is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostedSeat {
    pub pairing_id: PairingId,
    pub full_key: FullSessionKey,
    pub your_player: PlayerId,
}

impl HostedSeat {
    /// The seat's current player token, read from `session`, the single
    /// authority for seat credentials. `None` unless `session` is this seat's
    /// exact Full lifetime and the seat holds a credential. A torn-down or
    /// re-created game under the same code never grants a seat of the
    /// lifetime it replaced.
    pub fn credential(&self, session: &GameSession) -> Option<String> {
        let runtime = session.full_runtime.as_ref()?;
        if runtime.key != self.full_key {
            return None;
        }
        session
            .player_tokens
            .get(usize::from(self.your_player.0))
            .filter(|token| !token.is_empty())
            .cloned()
    }
}

/// A spawned hosted tournament match.
#[derive(Debug, Clone)]
pub struct TournamentMatchSpawn {
    pub code: String,
    pub pairing_id: PairingId,
    pub game_code: String,
    /// One entry per seat, in pairing `players` order — seat `i` is
    /// `pairing.players[i]` and game `PlayerId(i)`, the mapping the game-over
    /// handoff inverts.
    pub seats: Vec<TournamentMatchSeat>,
}

/// What one pass over the ready pairings produced.
#[derive(Debug, Default)]
pub struct SpawnOutcome {
    pub spawns: Vec<TournamentMatchSpawn>,
    /// Pairings whose submitted decks cannot be played.
    pub refused: Vec<PairingId>,
}

/// Why a pairing got no game.
#[derive(Debug)]
enum SpawnError {
    /// A submitted deck is illegal or does not resolve.
    Decks(String),
    /// The server could not create or start the game.
    Game(String),
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decks(reason) | Self::Game(reason) => f.write_str(reason),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TournamentMatchSeat {
    pub player_key: String,
    pub game_player: PlayerId,
}

impl TournamentHostingManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// The game_code serving `(code, pairing_id)`, if one is live.
    pub fn game_code_for(&self, code: &str, pairing_id: PairingId) -> Option<&str> {
        self.active_matches
            .get(&(code.to_string(), pairing_id))
            .map(|hosted| hosted.key.game_code.as_str())
    }

    /// The seat `player_key` holds in the game bound to `(code, pairing_id)`.
    /// The caller names the pairing: it is the claimant's live hosted pairing
    /// as the tournament core resolves it
    /// ([`TournamentMeta::live_hosted_pairing`]), so a binding left behind by
    /// a settled pairing is never chosen. `player_key` must come from an
    /// authenticated credential (the broker's `HostedSeatClaim`), never from a
    /// payload.
    pub fn seat_for(
        &self,
        code: &str,
        pairing_id: PairingId,
        player_key: &str,
    ) -> Option<HostedSeat> {
        let hosted = self.active_matches.get(&(code.to_string(), pairing_id))?;
        hosted
            .seats
            .iter()
            .find(|seat| seat.player_key == player_key)
            .map(|seat| HostedSeat {
                pairing_id,
                full_key: hosted.key.clone(),
                your_player: seat.game_player,
            })
    }

    /// Fill each pairing's `game_code` in a view of tournament `code` from the
    /// live bindings. The core projects every `game_code` as `None`, because it
    /// is `game_code`-free by design. This server layer owns the binding and
    /// is the one place that supplies the code, but only for a pairing the
    /// core still plays on a hosted table ([`TournamentMeta::is_live_hosted`]):
    /// a pairing settled by a forfeit, or any pairing of a finished or unknown
    /// event, shows no code even while its binding remains. Every pairing is
    /// written, including those reset to `None`, so a view reused across sends
    /// cannot keep a code whose game is gone.
    pub fn overlay_game_codes(
        &self,
        meta: Option<&TournamentMeta>,
        code: &str,
        view: &mut TournamentView,
    ) {
        for pairing in &mut view.pairings {
            let live = meta
                .and_then(|meta| meta.pairing(pairing.id).map(|core| (meta, core)))
                .is_some_and(|(meta, core)| meta.is_live_hosted(core));
            pairing.game_code = live
                .then(|| self.game_code_for(code, pairing.id))
                .flatten()
                .map(str::to_string);
        }
    }

    /// Read-only code projection. Work belonging to a particular game
    /// lifetime uses [`Self::tournament_for_session`].
    pub fn tournament_for_game_code(&self, game_code: &str) -> Option<(String, PairingId)> {
        self.active_matches
            .iter()
            .find(|(_, hosted)| hosted.key.game_code == game_code)
            .map(|((code, pairing_id), _)| (code.clone(), *pairing_id))
    }

    /// The pairing bound to the exact Full game lifetime.
    pub fn tournament_for_session(&self, key: &FullSessionKey) -> Option<(String, PairingId)> {
        self.active_matches
            .iter()
            .find(|(_, active)| active.key == *key)
            .map(|((code, pairing_id), _)| (code.clone(), *pairing_id))
    }

    /// Forget a finished match's binding — called once its result has been
    /// handed back to the core, so the freed pairing can never re-resolve to a
    /// torn-down game. The core's `hosted` provenance is durable and untouched;
    /// only this server-layer binding is dropped.
    pub fn forget(&mut self, key: &FullSessionKey) -> Option<FullSessionKey> {
        let pairing = self.tournament_for_session(key)?;
        self.active_matches
            .remove(&pairing)
            .map(|hosted| hosted.key)
    }

    /// Record the `(tournament, pairing) -> game_code` binding for a spawned
    /// match. Called by the caller only AFTER the game's Full runtime is bound
    /// and the pairing is marked hosted, so a binding never outruns a live game.
    /// `seats` is the spawn's entrant-to-seat map, which seat claims resolve
    /// against.
    pub fn bind(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        key: FullSessionKey,
        seats: Vec<TournamentMatchSeat>,
    ) {
        self.bind_opened(code, pairing_id, key, seats, TableOpening::First);
    }

    /// [`Self::bind`], for a table `opening` opened.
    pub fn bind_opened(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        key: FullSessionKey,
        seats: Vec<TournamentMatchSeat>,
        opening: TableOpening,
    ) {
        for sets in [&mut self.waiting, &mut self.rehosts, &mut self.reclaimed] {
            remove_pairing(sets, code, pairing_id);
        }
        self.claim_cooldowns.remove(&(code.to_string(), pairing_id));
        self.active_matches.insert(
            (code.to_string(), pairing_id),
            HostedMatch {
                key,
                seats,
                hosted_at: Instant::now(),
                opening,
                attendance: TableAttendance::AwaitingEntrants,
            },
        );
    }

    /// Record what the hosted sweep saw of the exact table `key`'s seats. A
    /// table stays attended once seen so: only one nobody has sat at counts
    /// against [`Self::reopen_allowance`]. True when this is the first time
    /// an entrant is seen at the table.
    pub fn note_attendance(&mut self, key: &FullSessionKey, attendance: TableAttendance) -> bool {
        let Some(hosted) = self
            .active_matches
            .values_mut()
            .find(|hosted| hosted.key == *key)
        else {
            return false;
        };
        let first_seen = attendance == TableAttendance::Attended
            && hosted.attendance == TableAttendance::AwaitingEntrants;
        if first_seen {
            hosted.attendance = TableAttendance::Attended;
        }
        first_seen
    }

    /// Whether the exact table `key` is bound and no entrant has been seen at
    /// it yet.
    pub fn awaits_entrants(&self, key: &FullSessionKey) -> bool {
        self.active_matches.values().any(|hosted| {
            hosted.key == *key && hosted.attendance == TableAttendance::AwaitingEntrants
        })
    }

    /// How many tables `opening` may open for event `code` now, out of `free`
    /// table slots. A first table takes any free slot. A later one takes at
    /// most one, and only a slot no other event's first table is waiting for,
    /// and none while the event already holds a later table nobody has
    /// attached to that it would add to: a claim is held back by the event's
    /// unattended claimed table, so a claimant who never sits holds at most
    /// one slot; the worker's re-host is held back by either, so it never
    /// starves a claimant of their own pairing.
    pub fn reopen_allowance(&self, code: &str, opening: TableOpening, free: usize) -> usize {
        let holds_back: fn(TableOpening) -> bool = match opening {
            TableOpening::First => return free,
            TableOpening::Claim => |held| held == TableOpening::Claim,
            TableOpening::Rehost => |held| held != TableOpening::First,
        };
        let held_back = self.active_matches.iter().any(|((c, _), hosted)| {
            c == code
                && holds_back(hosted.opening)
                && hosted.attendance == TableAttendance::AwaitingEntrants
        });
        if held_back {
            return 0;
        }
        let others_waiting: usize = self
            .waiting
            .iter()
            .filter(|(c, _)| c.as_str() != code)
            .map(|(_, waiting)| waiting.len())
            .sum();
        usize::from(free > others_waiting)
    }

    /// The `ready` pairings of event `code` that would get their first table:
    /// none that is to be hosted again ([`Self::queue_rehost`]) or that was
    /// reclaimed.
    pub fn first_tables(&self, code: &str, ready: Vec<HostablePairing>) -> Vec<HostablePairing> {
        ready
            .into_iter()
            .filter(|pairing| !self.reopens(code, pairing.pairing_id))
            .collect()
    }

    /// Whether an entrant's claim may reopen pairing `pairing_id` of event
    /// `code` at `now`: false only while its cooldown, after a claimed table
    /// nobody attached to, runs.
    pub fn may_claim(&self, code: &str, pairing_id: PairingId, now: Instant) -> bool {
        self.claim_cooldowns
            .get(&(code.to_string(), pairing_id))
            .is_none_or(|until| now >= *until)
    }

    /// Whether pairing `pairing_id` of event `code` has had a table that
    /// ended with no result, so its next table is a later one.
    pub fn reopens(&self, code: &str, pairing_id: PairingId) -> bool {
        [&self.rehosts, &self.reclaimed]
            .into_iter()
            .any(|sets| sets.get(code).is_some_and(|set| set.contains(&pairing_id)))
    }

    /// How many more tables may be hosted. Tournaments share the server with
    /// ordinary rooms, and one event can ready many pairings at once, so hosted
    /// tables take at most half of the game ceiling. The floor of one lets a
    /// server capped at a single game still run an event, at the cost of its
    /// only slot.
    pub fn open_table_slots(&self, max_games: usize) -> usize {
        (max_games / 2)
            .max(1)
            .saturating_sub(self.active_matches.len())
    }

    /// Queue ready pairings before any attempt to host them, so one that gets
    /// no table, whatever the reason, is left to the background worker. An
    /// entry that stops being ready, for example because the players reported
    /// the result themselves, is dropped by [`Self::pending_rehost_matches`].
    /// A pairing that has had a table is skipped: it is hosted again only as a
    /// later table ([`Self::reopen_allowance`]).
    pub fn queue_waiting(&mut self, code: &str, pairings: impl IntoIterator<Item = PairingId>) {
        let waiting: Vec<_> = pairings
            .into_iter()
            .filter(|id| !self.reopens(code, *id))
            .collect();
        if !waiting.is_empty() {
            self.waiting
                .entry(code.to_string())
                .or_default()
                .extend(waiting);
        }
    }

    /// Stop retrying pairings whose submitted decks cannot be played. Retrying
    /// the same decks cannot succeed, and a replacement deck is an accepted
    /// tournament action, which queues a pairing waiting for its first table
    /// again. One that was to be hosted again is kept as reclaimed, so its
    /// next table is still a later one, reopened by a claim.
    pub fn drop_refused(&mut self, code: &str, refused: &[PairingId]) {
        for pairing_id in refused {
            remove_pairing(&mut self.waiting, code, *pairing_id);
            if remove_pairing(&mut self.rehosts, code, *pairing_id) {
                self.reclaimed
                    .entry(code.to_string())
                    .or_default()
                    .insert(*pairing_id);
            }
        }
    }

    /// Every live hosted table, for the maintenance sweep.
    pub fn tables(&self) -> Vec<HostedTable> {
        self.active_matches
            .iter()
            .map(|((code, pairing_id), hosted)| HostedTable {
                code: code.clone(),
                pairing_id: *pairing_id,
                key: hosted.key.clone(),
                unclaimed_at: hosted.hosted_at + hosted.opening.claim_window(),
            })
            .collect()
    }

    /// The seat `player_key` was given in the exact table `key`.
    pub fn player_in_session(&self, key: &FullSessionKey, player_key: &str) -> Option<PlayerId> {
        self.active_matches
            .values()
            .find(|hosted| hosted.key == *key)?
            .seats
            .iter()
            .find(|seat| seat.player_key == player_key)
            .map(|seat| seat.game_player)
    }

    /// Release the exact binding of a table nobody ever attached to, and hold
    /// its pairing back from the background re-host. A table a claim opened
    /// also starts the pairing's claim cooldown ([`Self::may_claim`]).
    pub fn reclaim_unclaimed(&mut self, retired: &FullSessionKey) -> Option<(String, PairingId)> {
        let key = self.tournament_for_session(retired)?;
        if let Some(hosted) = self.active_matches.remove(&key) {
            if hosted.opening == TableOpening::Claim {
                self.claim_cooldowns
                    .insert(key.clone(), Instant::now() + REOPENED_TABLE_TTL);
            }
        }
        self.reclaimed
            .entry(key.0.clone())
            .or_default()
            .insert(key.1);
        Some(key)
    }

    /// Release the exact binding of a game retired without a reported result.
    /// The trusted reaper hosts the freed pairing again, if it is still ready,
    /// as a later table ([`Self::reopen_allowance`]).
    pub fn queue_rehost(&mut self, retired: &FullSessionKey) -> Option<(String, PairingId)> {
        let key = self.tournament_for_session(retired)?;
        self.active_matches.remove(&key);
        self.rehosts.entry(key.0.clone()).or_default().insert(key.1);
        Some(key)
    }

    /// Every event with a pairing the background worker will host: one
    /// waiting for its first table, or one to host again.
    pub fn pending_rehost_tournaments(&self) -> Vec<String> {
        let mut codes: Vec<String> = self
            .waiting
            .keys()
            .chain(self.rehosts.keys())
            .cloned()
            .collect();
        codes.sort();
        codes.dedup();
        codes
    }

    /// The core owns pairing readiness. The shell also excludes any pairing
    /// that already has a live game.
    pub fn unserved_ready_matches(
        &self,
        code: &str,
        tournaments: &TournamentManager,
    ) -> Vec<HostablePairing> {
        tournaments
            .hostable_pairings(code)
            .into_iter()
            .filter(|pairing| self.game_code_for(code, pairing.pairing_id).is_none())
            .collect()
    }

    /// The background worker's pairings of event `code` that are still
    /// ready: those waiting for a first table, and those to host again.
    /// Entries live through transient creation failures and are removed on
    /// bind or when the core no longer has a ready pairing.
    pub fn pending_rehost_matches(
        &mut self,
        code: &str,
        tournaments: &TournamentManager,
    ) -> (Vec<HostablePairing>, Vec<HostablePairing>) {
        if !self.waiting.contains_key(code) && !self.rehosts.contains_key(code) {
            return (Vec::new(), Vec::new());
        }
        let ready = self.unserved_ready_matches(code, tournaments);
        let mut picked = [Vec::new(), Vec::new()];
        for (sets, picked) in [&mut self.waiting, &mut self.rehosts]
            .into_iter()
            .zip(picked.iter_mut())
        {
            let Some(set) = sets.get_mut(code) else {
                continue;
            };
            picked.extend(
                ready
                    .iter()
                    .filter(|pairing| set.contains(&pairing.pairing_id))
                    .cloned(),
            );
            set.retain(|id| ready.iter().any(|pairing| pairing.pairing_id == *id));
            if set.is_empty() {
                sets.remove(code);
            }
        }
        let [waiting, rehosts] = picked;
        (waiting, rehosts)
    }

    /// Drop every binding for a whole tournament, except the tables in `keep`,
    /// and return the freed game runtime keys, so a lifecycle teardown
    /// (tournament expiry/deletion) can remove their sessions. A kept table is
    /// one whose retirement has not landed yet: it stays bound, so the hosted
    /// sweep retries it. The core's durable `hosted` provenance is untouched —
    /// this only releases the server-layer bindings and hands back the games to
    /// reap.
    pub fn forget_tournament(
        &mut self,
        code: &str,
        keep: &[FullSessionKey],
    ) -> Vec<FullSessionKey> {
        self.waiting.remove(code);
        self.rehosts.remove(code);
        self.reclaimed.remove(code);
        self.claim_cooldowns.retain(|(c, _), _| c != code);
        let keys: Vec<(String, PairingId)> = self
            .active_matches
            .iter()
            .filter(|((c, _), hosted)| c == code && !keep.contains(&hosted.key))
            .map(|(pairing, _)| pairing.clone())
            .collect();
        keys.into_iter()
            .filter_map(|key| self.active_matches.remove(&key))
            .map(|hosted| hosted.key)
            .collect()
    }

    /// Create and start games for the selected unserved ready matches. The
    /// caller holds the broker and hosting locks from selection through bind.
    /// For each pairing, legality-check and resolve both seats' decks, then
    /// create → join → start the game.
    ///
    /// The returned spawns are NOT yet hosted or bound — the caller interposes
    /// the Full-runtime binding, then marks each hosted and calls [`Self::bind`]
    /// (or rolls the game back). A pairing whose decks are illegal or fail to
    /// resolve is logged and returned as refused. One whose game fails to
    /// spawn, or that finds the server full, produces neither and stays queued.
    ///
    /// Capacity is enforced here against the live registry, before each
    /// insertion (mirroring the lobby create path): tournament hosting can never
    /// push the server past its configured game ceiling.
    pub fn spawn_ready_matches(
        code: &str,
        ready: Vec<HostablePairing>,
        game_mgr: &mut SessionManager,
        db: &Arc<CardDatabase>,
        combos: &ComboTable,
        max_games: usize,
    ) -> SpawnOutcome {
        let mut outcome = SpawnOutcome::default();
        for hostable in ready {
            // Capacity gate, checked against the live registry before each
            // create (each spawn increments `game_count`). Stop the whole tick
            // once full — further pairings would only fail the same way.
            if game_mgr.game_count() >= max_games {
                warn!(
                    tournament = %code,
                    limit = max_games,
                    "tournament match spawn skipped — server at game capacity"
                );
                break;
            }
            match spawn_one(code, &hostable, game_mgr, db, combos) {
                Ok(spawn) => outcome.spawns.push(spawn),
                Err(error) => {
                    if matches!(error, SpawnError::Decks(_)) {
                        outcome.refused.push(hostable.pairing_id);
                    }
                    warn!(
                        tournament = %code,
                        pairing = hostable.pairing_id,
                        %error,
                        "tournament match spawn skipped for pairing"
                    );
                }
            }
        }
        outcome
    }
}

/// Remove one pairing from a per-tournament set, dropping an emptied set.
fn remove_pairing(
    sets: &mut HashMap<String, HashSet<PairingId>>,
    code: &str,
    pairing_id: PairingId,
) -> bool {
    let Some(set) = sets.get_mut(code) else {
        return false;
    };
    let removed = set.remove(&pairing_id);
    if set.is_empty() {
        sets.remove(code);
    }
    removed
}

/// Legality-check → resolve decks → create → join → start the game for one
/// hostable pairing. Mirrors the per-pairing body of
/// `draft_session::spawn_match_games_for_round`. Does NOT mark the pairing
/// hosted: the caller does that only after binding a Full runtime, so a
/// runtime-init failure cannot strand a pairing in `ReportGate::Hosted`.
fn spawn_one(
    code: &str,
    hostable: &HostablePairing,
    game_mgr: &mut SessionManager,
    db: &Arc<CardDatabase>,
    combos: &ComboTable,
) -> Result<TournamentMatchSpawn, SpawnError> {
    // Hosted v1 is Swiss + head-to-head + Bo3 (the core's `is_hosted_eligible`
    // guarantees the two-seat shape), played on a standard constructed table.
    let match_config = MatchConfig {
        match_type: MatchType::Bo3,
        ..Default::default()
    };
    let format_config = FormatConfig::standard();

    // Deck legality is a trust-boundary gate: a submitted deck arrives from a
    // network peer, and submission only bounds-checks it (it does not legality-
    // check). Validate each seat against the hosted format BEFORE creating a
    // game, using the engine's deck authority — CR 100.2a (a constructed deck
    // holds no more than four of any card other than basic lands) and every
    // other format rule are enforced there, not re-derived here.
    for seat in &hostable.seats {
        let deck = &seat.deck;
        validate_player_deck_for_format(
            db,
            deck.clone().into(),
            &[],
            &format_config,
            Some(match_config.match_type),
            hostable.seats.len(),
        )
        .map_err(|reasons| {
            SpawnError::Decks(format!(
                "seat {} deck is not legal for {}: {}",
                seat.player_key,
                format_config.format.label(),
                reasons.join("; ")
            ))
        })?;
    }

    let decks = hostable
        .seats
        .iter()
        .map(|seat| deck_resolve::resolve_deck(db, combos, &seat.deck))
        .collect::<Result<Vec<_>, String>>()
        .map_err(SpawnError::Decks)?;

    // A submitted deck arrives as raw `DeckData`; each seat's provenance is
    // recovered from its resolved payload against the same database (mirrors the
    // draft spawn).
    let choice0 = DeckChoice::DeckList(Box::new(deck_data_from_payload(db, &decks[0])));
    let choice1 = DeckChoice::DeckList(Box::new(deck_data_from_payload(db, &decks[1])));

    let (game_code, _token0) = game_mgr
        .create_game_n_players(
            decks[0].clone(),
            Some(choice0),
            hostable.seats[0].display_name.clone(),
            None,
            2,
            match_config,
            Some(format_config),
        )
        .map_err(SpawnError::Game)?;

    // The manager created this game moments ago and no handle has been handed
    // out, so the synchronous exclusive accessor is the right one — `server-core`
    // stays free of `async` (mirrors the draft spawn).
    let started = game_mgr
        .session_exclusive(&game_code)
        .ok_or_else(|| format!("spawned game missing: {game_code}"))
        .and_then(|session| {
            let (token, _) = session.join_with_reservation(
                decks[1].clone(),
                Some(choice1),
                hostable.seats[1].display_name.clone(),
                None,
            )?;
            session
                .start_game(db)
                .map_err(|e| format!("start_game failed for {game_code}: {e:?}"))?;
            Ok(token)
        });
    let token1 = match started {
        Ok(token) => token,
        Err(error) => {
            // The pairing is retried, so a half-made game must not stay behind.
            game_mgr.remove_game(&game_code);
            return Err(SpawnError::Game(error));
        }
    };
    game_mgr.index_token(token1, &game_code);

    Ok(TournamentMatchSpawn {
        code: code.to_string(),
        pairing_id: hostable.pairing_id,
        game_code,
        seats: hostable
            .seats
            .iter()
            .enumerate()
            .map(|(i, seat)| TournamentMatchSeat {
                player_key: seat.player_key.clone(),
                game_player: PlayerId(i as u8),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    use engine::starter_decks::DeckData;
    use lobby_broker::tournament::{
        BracketShape, CreateTournamentRequest, MatchArity, ScoringPolicy,
    };
    use lobby_broker::BrokerEnv;

    /// Deterministic broker env for the hosting tests.
    struct FakeEnv {
        counter: Cell<u64>,
    }

    impl FakeEnv {
        fn new() -> Self {
            Self {
                counter: Cell::new(0),
            }
        }

        fn next(&self) -> u64 {
            let n = self.counter.get();
            self.counter.set(n + 1);
            n
        }
    }

    impl BrokerEnv for FakeEnv {
        fn now_ms(&self) -> u64 {
            1_000
        }
        fn new_token(&self) -> String {
            format!("tok{}", self.next())
        }
        fn new_game_code(&self) -> String {
            format!("G{}", self.next())
        }
    }

    /// A Swiss Bo3 tournament with round one paired and a legal Standard deck
    /// submitted by every player.
    fn ready_tournament(env: &FakeEnv, players: usize) -> TournamentManager {
        let arity = MatchArity::new(2).expect("valid arity");
        let mut mgr = TournamentManager::new();
        mgr.create_tournament(
            "T",
            CreateTournamentRequest {
                name: "Test Event".to_string(),
                arity,
                scoring: ScoringPolicy::default_for_arity(arity),
                bracket: BracketShape::Swiss,
                total_rounds: None,
                plus_rounds: None,
                format: None,
                match_type: None,
            },
            env,
        )
        .expect("create_tournament");
        let keys: Vec<_> = (0..players).map(|index| format!("p{index:02}")).collect();
        for key in &keys {
            mgr.join_tournament("T", key, key, env).expect("join");
        }
        mgr.generate_pairings("T", env).expect("round 1");
        let deck = DeckData {
            main_deck: vec!["Forest".to_string(); 60],
            sideboard: vec!["Forest".to_string(); 15],
            ..Default::default()
        };
        for key in keys {
            mgr.submit_deck("T", &key, deck.clone(), env).expect("deck");
        }
        mgr
    }

    /// Every shape of seat pair, in both seat orders. Times are minutes since
    /// the table was hosted; an absence is `(left, lapses)`.
    #[test]
    fn a_table_is_judged_by_both_seats() {
        use SeatPresence::{Attached, NeverAttached};

        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Verdict {
            Keep,
            FirstForfeits,
            Deserted,
            Unclaimed,
        }
        use Verdict::{Deserted, FirstForfeits, Keep, Unclaimed};

        let start = Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let unclaimed_at = start + UNCLAIMED_TABLE_TTL;
        let away = |left: u64, lapses: u64| {
            SeatPresence::Away(SeatAbsence {
                left_at: at(left),
                lapses_at: at(lapses),
            })
        };
        for (first, second, now, expected) in [
            (Attached, Attached, 60, Keep),
            // Waiting for a no-show, however long, is not a result.
            (Attached, NeverAttached, 60, Keep),
            (away(10, 12), Attached, 11, Keep),
            (away(10, 12), Attached, 13, FirstForfeits),
            // The opponent left only after the win was theirs, whether they
            // are still in their own grace or past it.
            (away(10, 12), away(12, 14), 13, FirstForfeits),
            (away(10, 12), away(13, 15), 20, FirstForfeits),
            // The opponent had already left: they may return, or lapse too.
            (away(10, 12), away(11, 13), 11, Keep),
            (away(10, 12), away(11, 14), 13, Keep),
            (away(10, 12), away(11, 13), 14, Deserted),
            // An opponent who never came has not won.
            (away(10, 12), NeverAttached, 11, Keep),
            (away(10, 12), NeverAttached, 13, Deserted),
            (NeverAttached, NeverAttached, 10, Keep),
            (NeverAttached, NeverAttached, 11, Unclaimed),
        ] {
            let verdict = |loser: u8| match expected {
                Keep => TableDisposition::Keep,
                FirstForfeits => TableDisposition::Forfeit {
                    loser: PlayerId(loser),
                },
                Deserted => TableDisposition::Deserted,
                Unclaimed => TableDisposition::Unclaimed,
            };
            assert_eq!(
                TableDisposition::for_seats([first, second], unclaimed_at, at(now)),
                verdict(0),
                "{first:?} / {second:?} at {now}"
            );
            assert_eq!(
                TableDisposition::for_seats([second, first], unclaimed_at, at(now)),
                verdict(1),
                "swapped: {first:?} / {second:?} at {now}"
            );
        }
        // A return received in time may still be waiting for the session.
        assert_eq!(
            TableDisposition::for_seats(
                [away(10, 12), Attached],
                unclaimed_at,
                at(12) + RETURN_IN_FLIGHT
            ),
            TableDisposition::Keep
        );
    }

    #[test]
    fn hosted_tables_take_at_most_half_the_game_ceiling() {
        let mut hosting = TournamentHostingManager::new();
        assert_eq!(hosting.open_table_slots(1), 1);
        assert_eq!(hosting.open_table_slots(4), 2);
        for pairing_id in 0..2 {
            hosting.bind(
                "T",
                pairing_id,
                FullSessionKey {
                    game_code: format!("GAME0{pairing_id}"),
                    generation: 1,
                },
                Vec::new(),
            );
        }
        assert_eq!(hosting.open_table_slots(4), 0);
        assert_eq!(hosting.open_table_slots(1), 0);
    }

    /// A reclaimed pairing is left out of every automatic table, a pairing
    /// whose table ended with no result is left to the background worker, and
    /// a new table or the event's end clears either mark.
    #[test]
    fn only_a_first_table_is_hosted_without_a_gate() {
        let env = FakeEnv::new();
        let tournaments = ready_tournament(&env, 4);
        let pairings: Vec<_> = tournaments
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .map(|pairing| pairing.id)
            .collect();
        let key = |generation: u64| FullSessionKey {
            game_code: "GAME01".to_string(),
            generation,
        };
        let mut hosting = TournamentHostingManager::new();

        hosting.bind("T", pairings[0], key(1), Vec::new());
        assert_eq!(hosting.reclaim_unclaimed(&key(2)), None);
        assert_eq!(
            hosting.reclaim_unclaimed(&key(1)),
            Some(("T".to_string(), pairings[0]))
        );
        assert_eq!(hosting.game_code_for("T", pairings[0]), None);
        assert!(hosting.reopens("T", pairings[0]));
        assert!(hosting.pending_rehost_tournaments().is_empty());
        let ready = hosting.unserved_ready_matches("T", &tournaments);
        assert_eq!(ready.len(), 2);
        let first = hosting.first_tables("T", ready);
        assert_eq!(
            first.iter().map(|p| p.pairing_id).collect::<Vec<_>>(),
            [pairings[1]],
            "an accepted action hosts only a first table"
        );
        hosting.queue_waiting("T", pairings.clone());
        assert_eq!(
            hosting.pending_rehost_matches("T", &tournaments),
            (first, Vec::new()),
            "the worker does not serve a reclaimed pairing"
        );

        hosting.bind("T", pairings[1], key(3), Vec::new());
        assert_eq!(
            hosting.queue_rehost(&key(3)),
            Some(("T".to_string(), pairings[1]))
        );
        let (waiting, rehosts) = hosting.pending_rehost_matches("T", &tournaments);
        assert!(waiting.is_empty());
        assert_eq!(
            rehosts.iter().map(|p| p.pairing_id).collect::<Vec<_>>(),
            [pairings[1]]
        );
        hosting.queue_waiting("T", [pairings[1]]);
        assert!(
            hosting.waiting.is_empty(),
            "a pairing to host again is not a first table"
        );

        hosting.bind_opened("T", pairings[0], key(4), Vec::new(), TableOpening::Claim);
        assert!(
            !hosting.reopens("T", pairings[0]),
            "a new table clears the mark"
        );
        hosting.reclaim_unclaimed(&key(4));
        hosting.forget_tournament("T", &[]);
        assert!(!hosting.reopens("T", pairings[0]));
        assert!(!hosting.reopens("T", pairings[1]));
        assert!(hosting.pending_rehost_tournaments().is_empty());
    }

    /// A claimed table nobody attached to starts its pairing's claim cooldown;
    /// a reclaimed first or re-hosted table does not, and a new table or the
    /// event's end clears it. A re-host whose decks are refused stays a later
    /// table.
    #[test]
    fn an_unattended_claimed_table_starts_a_claim_cooldown() {
        let key = |game: &str| FullSessionKey {
            game_code: game.to_string(),
            generation: 1,
        };
        let mut hosting = TournamentHostingManager::new();
        let now = Instant::now();
        hosting.bind("T", 1, key("GAME01"), Vec::new());
        hosting.reclaim_unclaimed(&key("GAME01"));
        hosting.bind_opened("T", 2, key("GAME02"), Vec::new(), TableOpening::Rehost);
        hosting.reclaim_unclaimed(&key("GAME02"));
        assert!(hosting.may_claim("T", 1, now));
        assert!(hosting.may_claim("T", 2, now));

        hosting.bind_opened("T", 1, key("GAME03"), Vec::new(), TableOpening::Claim);
        hosting.reclaim_unclaimed(&key("GAME03"));
        assert!(!hosting.may_claim("T", 1, Instant::now()));
        assert!(hosting.may_claim("T", 1, Instant::now() + REOPENED_TABLE_TTL));
        assert!(hosting.may_claim("U", 1, now), "per event");
        hosting.bind_opened("T", 1, key("GAME04"), Vec::new(), TableOpening::Claim);
        assert!(hosting.may_claim("T", 1, now), "a new table clears it");
        hosting.reclaim_unclaimed(&key("GAME04"));
        hosting.forget_tournament("T", &[]);
        assert!(hosting.may_claim("T", 1, now), "the event's end clears it");

        hosting.bind("T", 3, key("GAME05"), Vec::new());
        hosting.queue_rehost(&key("GAME05"));
        hosting.drop_refused("T", &[3]);
        assert!(hosting.pending_rehost_tournaments().is_empty());
        assert!(
            hosting.reopens("T", 3),
            "a refused re-host stays a later table"
        );
    }

    /// A later table waits the short window. A claim is held back only by the
    /// event's unattended claimed table, a worker re-host by any unattended
    /// later table, and either takes only a slot no other event's first table
    /// is waiting for.
    #[test]
    fn a_later_table_is_admitted_one_at_a_time_after_other_events() {
        let key = |game: &str| FullSessionKey {
            game_code: game.to_string(),
            generation: 1,
        };
        let mut hosting = TournamentHostingManager::new();
        for opening in [TableOpening::Claim, TableOpening::Rehost] {
            assert_eq!(
                hosting.reopen_allowance("T", opening, 4),
                1,
                "one at a time"
            );
            assert_eq!(hosting.reopen_allowance("T", opening, 0), 0);
        }
        assert_eq!(hosting.reopen_allowance("T", TableOpening::First, 4), 4);

        // Another event's first table takes a scarce slot first.
        hosting.queue_waiting("U", [7]);
        for opening in [TableOpening::Claim, TableOpening::Rehost] {
            assert_eq!(hosting.reopen_allowance("T", opening, 1), 0);
            assert_eq!(hosting.reopen_allowance("T", opening, 2), 1);
        }
        assert_eq!(hosting.reopen_allowance("U", TableOpening::Rehost, 1), 1);
        hosting.waiting.clear();

        // An unattended re-host holds back the next re-host, not a claim.
        hosting.bind_opened("T", 1, key("GAME01"), Vec::new(), TableOpening::Rehost);
        let table = hosting
            .tables()
            .into_iter()
            .find(|table| table.key == key("GAME01"))
            .expect("bound");
        assert!(table.unclaimed_at <= Instant::now() + REOPENED_TABLE_TTL);
        assert_eq!(hosting.reopen_allowance("T", TableOpening::Rehost, 4), 0);
        assert_eq!(hosting.reopen_allowance("T", TableOpening::Claim, 4), 1);
        assert_eq!(hosting.reopen_allowance("U", TableOpening::Rehost, 4), 1);

        // An unattended claimed table holds back both.
        hosting.bind_opened("T", 2, key("GAME02"), Vec::new(), TableOpening::Claim);
        hosting.note_attendance(&key("GAME01"), TableAttendance::Attended);
        for opening in [TableOpening::Claim, TableOpening::Rehost] {
            assert_eq!(hosting.reopen_allowance("T", opening, 4), 0);
        }
        assert!(!hosting.note_attendance(&key("GAME02"), TableAttendance::AwaitingEntrants));
        assert!(hosting.awaits_entrants(&key("GAME02")));
        assert_eq!(hosting.reopen_allowance("T", TableOpening::Claim, 4), 0);
        assert!(
            hosting.note_attendance(&key("GAME02"), TableAttendance::Attended),
            "the first entrant seen"
        );
        assert!(!hosting.awaits_entrants(&key("GAME02")));
        assert!(!hosting.note_attendance(&key("GAME02"), TableAttendance::Attended));
        assert!(!hosting.note_attendance(&key("GAME02"), TableAttendance::AwaitingEntrants));
        assert!(!hosting.note_attendance(&key("GAME09"), TableAttendance::Attended));
        assert!(!hosting.awaits_entrants(&key("GAME09")));
        for opening in [TableOpening::Claim, TableOpening::Rehost] {
            assert_eq!(
                hosting.reopen_allowance("T", opening, 4),
                1,
                "attended stays attended"
            );
        }

        // A first table waits the full window.
        hosting.bind("T", 3, key("GAME03"), Vec::new());
        let first = hosting
            .tables()
            .into_iter()
            .find(|table| table.key == key("GAME03"))
            .expect("bound");
        assert!(first.unclaimed_at > Instant::now() + REOPENED_TABLE_TTL);
    }

    /// Forgetting a tournament keeps exactly the tables it is told to, still
    /// bound under their pairings, and frees the rest.
    #[test]
    fn forgetting_a_tournament_keeps_the_tables_it_is_told_to() {
        let env = FakeEnv::new();
        let tournaments = ready_tournament(&env, 4);
        let pairings = &tournaments.get("T").expect("t").pairings;
        let (kept, freed) = (pairings[0].id, pairings[1].id);
        let key = |generation: u64| FullSessionKey {
            game_code: format!("GAME0{generation}"),
            generation,
        };
        let mut hosting = TournamentHostingManager::new();
        hosting.bind("T", kept, key(1), Vec::new());
        hosting.bind("T", freed, key(2), Vec::new());
        hosting.bind("U", freed, key(3), Vec::new());

        assert_eq!(hosting.forget_tournament("T", &[key(1)]), vec![key(2)]);
        assert_eq!(
            hosting.tournament_for_session(&key(1)),
            Some(("T".to_string(), kept))
        );
        assert_eq!(hosting.tournament_for_session(&key(2)), None);
        assert_eq!(
            hosting.tournament_for_session(&key(3)),
            Some(("U".to_string(), freed)),
            "another tournament's tables are untouched"
        );
    }

    /// An empty card database cannot legality-check or resolve the submitted
    /// decks, so the ready pairing is skipped — no game is created. Because this
    /// layer no longer marks the pairing hosted (the caller does, only after a
    /// successful runtime bind), a failed spawn leaves nothing behind for a
    /// later tick (with a real DB) to retry around.
    #[test]
    fn spawn_skips_when_decks_fail_validation_or_resolution() {
        let env = FakeEnv::new();
        let tournaments = ready_tournament(&env, 2);
        let pairing_id = tournaments.get("T").expect("t").pairings[0].id;
        assert!(
            !tournaments.hostable_pairings("T").is_empty(),
            "the pairing is ready to host"
        );

        let hosting = TournamentHostingManager::new();
        let mut game_mgr = SessionManager::new();
        let db = Arc::new(CardDatabase::default());
        let combos = ComboTable::default();
        let outcome = TournamentHostingManager::spawn_ready_matches(
            "T",
            hosting.unserved_ready_matches("T", &tournaments),
            &mut game_mgr,
            &db,
            &combos,
            100,
        );

        assert!(
            outcome.spawns.is_empty(),
            "unresolvable decks spawn no game"
        );
        assert_eq!(outcome.refused, [pairing_id]);
        assert_eq!(game_mgr.game_count(), 0);
        assert_eq!(
            tournaments.hosting_generation("T", pairing_id),
            None,
            "server-core never marks a pairing hosted; the caller does that after a runtime bind"
        );
    }

    fn forest_db() -> Arc<CardDatabase> {
        Arc::new(
            CardDatabase::from_json_str(
                &serde_json::json!({
                    "forest": {
                        "name": "Forest",
                        "scryfall_oracle_id": "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6",
                        "mana_cost": {"type": "NoCost"},
                        "card_type": {
                            "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Forest"]
                        },
                        "legalities": {"standard": "legal"},
                        "keywords": [], "abilities": [], "triggers": [],
                        "static_abilities": [], "replacements": []
                    }
                })
                .to_string(),
            )
            .expect("the same legal deck can be resolved below capacity"),
        )
    }

    #[test]
    fn supplementary_gate_rejects_the_submitting_tournament_seat_before_spawn() {
        let env = FakeEnv::new();
        let mut pairing = ready_tournament(&env, 2)
            .hostable_pairings("T")
            .pop()
            .unwrap();
        let mut games = SessionManager::new();
        let db = forest_db();
        let combos = ComboTable::default();
        pairing.seats[1]
            .deck
            .sticker_sheets
            .push("Unknown sheet".into());
        let SpawnError::Decks(refusal) =
            spawn_one("T", &pairing, &mut games, &db, &combos).unwrap_err()
        else {
            panic!("an illegal deck is the entrant's to fix")
        };
        assert!(
            refusal.contains(&pairing.seats[1].player_key)
                && refusal.contains("Sticker sheets: unknown sheet"),
            "{refusal}"
        );
        assert_eq!(games.game_count(), 0);
        pairing.seats[1].deck.sticker_sheets.clear();
        spawn_one("T", &pairing, &mut games, &db, &combos).unwrap();
        assert_eq!(games.game_count(), 1);
    }

    #[test]
    fn tournament_submitted_sleeves_reach_the_hosted_game() {
        use engine::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};
        use serde_json::json;

        let env = FakeEnv::new();
        let db = forest_db();
        let combos = ComboTable::default();
        let hosting = TournamentHostingManager::new();
        for (sleeve, expected) in [
            (
                Some(json!({"type": "Pattern", "pattern": "Panel", "color": "#171E2A"})),
                Some(SleeveRef::Pattern {
                    pattern: SleevePattern::Panel,
                    color: SleeveColor::from_rgb(0x171e2a),
                }),
            ),
            (None, None),
            (
                Some(json!({"type": "Pattern", "pattern": "Future", "color": "#171e2a"})),
                None,
            ),
            (
                Some(json!({"type": "Pattern", "pattern": "Panel", "color": null})),
                None,
            ),
        ] {
            let mut tournaments = ready_tournament(&env, 2);
            let mut submitted =
                json!({"main_deck": vec!["Forest"; 60], "sideboard": vec!["Forest"; 15]});
            if let Some(sleeve) = sleeve {
                submitted["sleeve"] = sleeve;
            }
            tournaments
                .submit_deck("T", "p00", serde_json::from_value(submitted).unwrap(), &env)
                .unwrap();
            let mut game_mgr = SessionManager::new();
            let spawns = TournamentHostingManager::spawn_ready_matches(
                "T",
                hosting.unserved_ready_matches("T", &tournaments),
                &mut game_mgr,
                &db,
                &combos,
                1,
            )
            .spawns;
            let [spawn] = spawns.as_slice() else {
                panic!("expected one hosted pairing")
            };
            let session = game_mgr.try_session(&spawn.game_code).unwrap();
            for seat in &spawn.seats {
                let expected = if seat.player_key == "p00" {
                    expected
                } else {
                    None
                };
                let viewer = PlayerId(1 - seat.game_player.0);
                let state = crate::filter::filter_state_for_player(&session.state, viewer);
                assert_eq!(
                    *state.players[seat.game_player.0 as usize].sleeve.get(),
                    expected
                );
            }
        }
    }

    /// Capacity is enforced against the live registry: at the ceiling, no game
    /// is created even for a ready pairing.
    #[test]
    fn spawn_respects_game_capacity() {
        let env = FakeEnv::new();
        let tournaments = ready_tournament(&env, 4);
        assert_eq!(tournaments.hostable_pairings("T").len(), 2);
        let hosting = TournamentHostingManager::new();
        let db = forest_db();
        let combos = ComboTable::default();
        for (limit, expected_count) in [(0, 0), (1, 1), (3, 2)] {
            let mut game_mgr = SessionManager::new();
            let SpawnOutcome { spawns, refused } = TournamentHostingManager::spawn_ready_matches(
                "T",
                hosting.unserved_ready_matches("T", &tournaments),
                &mut game_mgr,
                &db,
                &combos,
                limit,
            );
            assert!(refused.is_empty(), "a full server refuses no deck");
            assert_eq!(spawns.len(), expected_count, "spawn count at limit {limit}");
            assert_eq!(
                game_mgr.game_count(),
                expected_count,
                "live games at limit {limit}"
            );
        }
    }

    #[test]
    fn recovery_selects_only_released_bindings_and_keeps_them_through_capacity_failure() {
        let env = FakeEnv::new();
        let mut tournaments = ready_tournament(&env, 4);
        let mut hosting = TournamentHostingManager::new();
        let ready = hosting.unserved_ready_matches("T", &tournaments);
        assert_eq!(ready.len(), 2);
        let pairing = ready[0].pairing_id;
        tournaments.begin_hosting("T", pairing, &env).unwrap();
        let old = game_key("OLD", 1);
        hosting.bind("T", pairing, old.clone(), Vec::new());

        assert_eq!(hosting.queue_rehost(&game_key("unrelated", 1)), None);
        assert!(hosting.pending_rehost_tournaments().is_empty());
        assert_eq!(hosting.queue_rehost(&old), Some(("T".to_string(), pairing)));
        assert_eq!(hosting.game_code_for("T", pairing), None);
        let (waiting, retry) = hosting.pending_rehost_matches("T", &tournaments);
        assert!(waiting.is_empty(), "a released binding is hosted again");
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].pairing_id, pairing);

        let mut games = SessionManager::new();
        let db = forest_db();
        let combos = ComboTable::default();
        let spawns =
            TournamentHostingManager::spawn_ready_matches("T", retry, &mut games, &db, &combos, 0)
                .spawns;
        assert!(spawns.is_empty());
        assert_eq!(games.game_count(), 0);
        assert_eq!(hosting.pending_rehost_tournaments(), ["T"]);
        let (_, retry) = hosting.pending_rehost_matches("T", &tournaments);
        let replacements =
            TournamentHostingManager::spawn_ready_matches("T", retry, &mut games, &db, &combos, 1)
                .spawns;
        assert_eq!(replacements.len(), 1);
        assert_eq!(replacements[0].pairing_id, pairing);
        assert_eq!(games.game_count(), 1);

        let replacement = game_key(&replacements[0].game_code, 2);
        hosting.bind("T", pairing, replacement.clone(), Vec::new());
        assert!(hosting.pending_rehost_tournaments().is_empty());
        assert_eq!(
            hosting.queue_rehost(&replacement),
            Some(("T".to_string(), pairing))
        );
        tournaments
            .report_result_system(
                "T",
                pairing,
                lobby_broker::tournament::PodOutcome::Draw,
                &env,
            )
            .unwrap();
        assert_eq!(
            hosting.pending_rehost_matches("T", &tournaments),
            (Vec::new(), Vec::new())
        );
        assert!(hosting.pending_rehost_tournaments().is_empty());
    }

    fn seats(keys: [&str; 2]) -> Vec<TournamentMatchSeat> {
        keys.iter()
            .enumerate()
            .map(|(i, key)| TournamentMatchSeat {
                player_key: key.to_string(),
                game_player: PlayerId(i as u8),
            })
            .collect()
    }

    /// A claim resolves only through the binding of the pairing it names, to
    /// the claimant's own seat, and only within the named tournament. A
    /// released binding, or another pairing's binding, grants nothing.
    #[test]
    fn seat_for_resolves_the_claimants_own_seat_in_the_named_binding() {
        let mut hosting = TournamentHostingManager::new();
        let key = game_key("GAME1", 3);
        hosting.bind("T", 7, key.clone(), seats(["p00", "p01"]));
        // An earlier binding that still seats p00, as a forfeited round-one
        // table would: it is never chosen for a claim naming pairing 7.
        hosting.bind("T", 3, game_key("STALE", 1), seats(["p00", "p02"]));
        hosting.bind("U", 2, game_key("GAME2", 1), seats(["p00", "q01"]));

        assert_eq!(
            hosting.seat_for("T", 7, "p01"),
            Some(HostedSeat {
                pairing_id: 7,
                full_key: key.clone(),
                your_player: PlayerId(1),
            })
        );
        let seat = hosting.seat_for("T", 7, "p00").unwrap();
        assert_eq!(seat.full_key, key, "the named pairing's game, not STALE");
        assert_eq!(seat.your_player, PlayerId(0));
        assert_eq!(
            hosting.seat_for("T", 7, "p02"),
            None,
            "seated only in another pairing"
        );
        assert_eq!(
            hosting.seat_for("T", 2, "q01"),
            None,
            "another event's binding"
        );
        assert_eq!(hosting.seat_for("T", 7, "absent"), None);
        assert_eq!(hosting.seat_for("U", 2, "p00").unwrap().pairing_id, 2);

        hosting.forget(&key);
        assert_eq!(hosting.seat_for("T", 7, "p01"), None);
    }

    /// The overlay is the one place a view learns its hosted game codes. It
    /// fills a pairing the core still plays on a hosted table, and nothing
    /// else: not a bound pairing the core never hosted, not one a forfeit
    /// settled, not any pairing of a finished or unknown event, and never
    /// another tournament's binding for the same pairing id.
    #[test]
    fn overlay_game_codes_tracks_live_hosted_pairings_only() {
        let env = FakeEnv::new();
        let mut tournaments = ready_tournament(&env, 4);
        let (first, second) = {
            let meta = tournaments.get("T").expect("tournament");
            assert_eq!(meta.pairings.len(), 2);
            (meta.pairings[0].id, meta.pairings[1].id)
        };
        tournaments.begin_hosting("T", first, &env).unwrap();

        let mut hosting = TournamentHostingManager::new();
        let key = game_key("GAME1", 1);
        hosting.bind("T", first, key.clone(), seats(["p00", "p01"]));
        hosting.bind("OTHER", second, game_key("GAME9", 1), Vec::new());
        let overlay =
            |hosting: &TournamentHostingManager, tournaments: &TournamentManager, code: &str| {
                let meta = tournaments.get("T").expect("tournament");
                let mut view = TournamentView::from(meta);
                hosting.overlay_game_codes(tournaments.get(code), "T", &mut view);
                view.pairings
                    .iter()
                    .map(|p| p.game_code.clone())
                    .collect::<Vec<_>>()
            };
        assert_eq!(
            overlay(&hosting, &tournaments, "T"),
            [Some("GAME1".to_string()), None]
        );
        assert_eq!(
            overlay(&hosting, &tournaments, "UNKNOWN"),
            [None, None],
            "no core record, no code"
        );

        // A binding the core does not consider hosted shows nothing.
        hosting.bind("T", second, game_key("GAME2", 1), Vec::new());
        assert_eq!(
            overlay(&hosting, &tournaments, "T"),
            [Some("GAME1".to_string()), None]
        );

        // A forfeit settles the hosted pairing; its binding remains.
        let dropped = tournaments.get("T").unwrap().pairings[0].players[1].clone();
        tournaments.drop_player("T", &dropped, &env).unwrap();
        assert_eq!(hosting.game_code_for("T", first), Some("GAME1"));
        assert_eq!(overlay(&hosting, &tournaments, "T"), [None, None]);

        hosting.forget(&key);
        assert_eq!(overlay(&hosting, &tournaments, "T"), [None, None]);
    }

    /// The credential is read from the live session and only from the exact
    /// lifetime the binding names. A session with another generation, or with
    /// no runtime yet, grants nothing.
    #[test]
    fn hosted_seat_credential_reads_only_the_bound_lifetime() {
        let env = FakeEnv::new();
        let tournaments = ready_tournament(&env, 2);
        let hosting = TournamentHostingManager::new();
        let ready = hosting.unserved_ready_matches("T", &tournaments);
        let mut games = SessionManager::new();
        let db = forest_db();
        let combos = ComboTable::default();
        let spawns =
            TournamentHostingManager::spawn_ready_matches("T", ready, &mut games, &db, &combos, 4)
                .spawns;
        assert_eq!(spawns.len(), 1);
        let spawn = &spawns[0];
        let session = games
            .session_exclusive(&spawn.game_code)
            .expect("spawned game");

        let seat = HostedSeat {
            pairing_id: spawn.pairing_id,
            full_key: game_key(&spawn.game_code, 5),
            your_player: PlayerId(1),
        };
        assert_eq!(seat.credential(session), None, "no runtime bound yet");

        session.full_runtime = Some(crate::session::FullRuntime {
            key: game_key(&spawn.game_code, 4),
            activation_epoch: None,
        });
        assert_eq!(seat.credential(session), None, "another lifetime");

        session.full_runtime = Some(crate::session::FullRuntime {
            key: seat.full_key.clone(),
            activation_epoch: None,
        });
        let token = seat.credential(session).expect("bound seat grants");
        assert_eq!(session.player_for_token(&token), Some(PlayerId(1)));
        let host = HostedSeat {
            your_player: PlayerId(0),
            ..seat.clone()
        };
        let host_token = host.credential(session).expect("both seats grant");
        assert_ne!(host_token, token, "each seat has its own credential");
        assert_eq!(session.player_for_token(&host_token), Some(PlayerId(0)));
    }

    fn game_key(code: &str, generation: u64) -> FullSessionKey {
        FullSessionKey {
            game_code: code.to_string(),
            generation,
        }
    }

    /// The `(tournament, pairing) <-> game_code` binding supports both lookups
    /// and is dropped by `forget`.
    #[test]
    fn map_reverse_lookup_and_forget() {
        let mut hosting = TournamentHostingManager::new();
        let previous = game_key("GAME1", 1);
        let current = game_key("GAME1", 2);
        hosting.bind("T", 7, current.clone(), Vec::new());

        assert_eq!(hosting.game_code_for("T", 7), Some("GAME1"));
        assert_eq!(
            hosting.tournament_for_game_code("GAME1"),
            Some(("T".to_string(), 7))
        );
        assert_eq!(hosting.tournament_for_game_code("absent"), None);

        assert_eq!(hosting.tournament_for_session(&previous), None);
        assert_eq!(hosting.queue_rehost(&previous), None);
        assert_eq!(hosting.forget(&previous), None);
        assert!(hosting.pending_rehost_tournaments().is_empty());
        assert_eq!(
            hosting.tournament_for_session(&current),
            Some(("T".to_string(), 7))
        );
        assert_eq!(hosting.forget(&current), Some(current));
        assert_eq!(hosting.game_code_for("T", 7), None);
        assert_eq!(hosting.tournament_for_game_code("GAME1"), None);
    }
}
