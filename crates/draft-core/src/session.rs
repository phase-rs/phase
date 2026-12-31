use std::collections::{BTreeMap, HashMap, HashSet};

use rand::seq::SliceRandom;
use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;

use engine::types::card_printing::{DeckPrinting, DeckSection};
use engine::types::player::PlayerId;

use crate::pack_source::PackSource;
use crate::pick_pass;
use crate::shared_stack;
use crate::types::*;
use crate::validation::{
    companion_has_drafted_copy_outside_deck, drafted_copies_outside_deck,
    validate_companion_eligibility, validate_limited_deck_with_companion_ownership,
    LimitedDeckError,
};
// Deep-path import by design: `engine::game::mod` re-exports `deck_validation`'s
// public surface, but this phase must not edit that file.
use engine::game::deck_validation::{draft_set_concessions_for, DraftSetConcessions};

impl DraftSession {
    /// Legacy Cube snapshots lack recoverable provenance and stay bounded to
    /// an empty source. Ordinary drafts continue to use booster products.
    pub fn booster_pack_pool_for_game(&self) -> Option<&[String]> {
        self.booster_pack_pool
            .as_deref()
            .or_else(|| matches!(self.config.source, DraftSource::Cube { .. }).then_some(&[][..]))
    }

    /// The round that pairings may next be generated for.
    ///
    /// Single authority. `AdvanceRound` deliberately leaves `current_round`
    /// untouched — it only opens the `Pairing` window — so `current_round` is
    /// always the last round whose pairings exist, and generating pairings is
    /// what commits the next one. Crate-internal on purpose: `view.rs`
    /// publishes its answer on `DraftPlayerView` so clients read it rather than
    /// re-deriving it; callers outside this crate must never recompute it.
    pub(crate) fn next_pairing_round(&self) -> u8 {
        self.current_round + 1
    }

    /// The seat of this session's only human, or `None` when the pod seats
    /// none or more than one.
    pub(crate) fn solo_seat(&self) -> Option<u8> {
        let mut humans = self
            .seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| matches!(seat, DraftSeat::Human { .. }));
        let (seat, _) = humans.next()?;
        if humans.next().is_some() {
            return None;
        }
        u8::try_from(seat).ok()
    }

    /// The seat of an explicitly local single-player draft (never a hosted
    /// multiplayer pod that happened to start with one human and bot fill).
    pub(crate) fn local_solo_seat(&self) -> Option<u8> {
        let procedure = self.kind.procedure();
        if procedure.post_draft_play == PostDraftPlay::CompleteImmediately
            && procedure.launch_capability() == DraftLaunchCapability::None
        {
            self.solo_seat()
        } else {
            None
        }
    }

    /// Whether this session accepts a `SubmitDeck` now: always while
    /// deckbuilding; between rounds only where the pod policy permits deck
    /// changes between matches (MTR 7.3); and in a solo event for as long as
    /// its matches are played outside the session. Single authority for the
    /// reducer and for `DraftPlayerView::deck_submission_open`.
    ///
    /// MTR 7.3 is tournament policy between players, and a solo event's every
    /// opponent is a bot. Its session moves on when the deck is in and takes no
    /// part in the matches, so it rests there for the whole run: a Quick draft
    /// at `Complete`, a Sealed event at a `Pairing` that never pairs. A pod that
    /// does pair its rounds follows its pod policy from its first pairing on,
    /// and a completed Commander draft (CR 903.13a) has gone on to its
    /// multiplayer game.
    pub(crate) fn deck_submission_open(&self) -> bool {
        match self.status {
            DraftStatus::Deckbuilding => true,
            DraftStatus::RoundComplete => self
                .config
                .pod_policy
                .permits_deck_changes_between_matches(),
            DraftStatus::Pairing => self.solo_seat().is_some() && self.pairings.is_empty(),
            DraftStatus::Complete => self.local_solo_seat().is_some(),
            DraftStatus::Lobby
            | DraftStatus::Drafting
            | DraftStatus::Review
            | DraftStatus::Paused
            | DraftStatus::MatchInProgress
            | DraftStatus::Abandoned => false,
        }
    }

    /// Whether this session takes a `StartDraft` now: only from its lobby.
    /// Single authority for `apply_start_draft`, `start_fifo` and every host
    /// reading that asks whether a start is still possible.
    pub fn start_draft_admission(&self) -> Result<(), DraftError> {
        if self.status != DraftStatus::Lobby {
            return Err(DraftError::InvalidTransition {
                from: self.status,
                action: "StartDraft".to_string(),
            });
        }
        Ok(())
    }

    /// Whether this session takes `ReportMatchResult { match_id, winner_seat }`
    /// now, answering the index of the pairing it would record. Single
    /// authority for `apply_report_match_result` and for every host offer of a
    /// result: the reducer asks this first and keeps only the mutation.
    pub fn match_result_admission(
        &self,
        match_id: &str,
        winner_seat: Option<u8>,
    ) -> Result<usize, DraftError> {
        if !matches!(
            self.status,
            DraftStatus::MatchInProgress | DraftStatus::RoundComplete
        ) {
            return Err(DraftError::InvalidTransition {
                from: self.status,
                action: "ReportMatchResult".to_string(),
            });
        }
        let pairing_idx = self
            .pairings
            .iter()
            .position(|p| p.match_id == match_id)
            .ok_or_else(|| DraftError::PairingNotFound {
                match_id: match_id.to_string(),
            })?;
        if self.pairings[pairing_idx].round != self.current_round {
            return Err(DraftError::PairingNotInCurrentRound {
                match_id: match_id.to_string(),
                current_round: self.current_round,
            });
        }
        if self.config.tournament_format == TournamentFormat::SingleElimination
            && winner_seat.is_none()
        {
            return Err(DraftError::MatchWinnerRequired {
                match_id: match_id.to_string(),
            });
        }
        if let Some(winner) = winner_seat {
            let pod_size = self.seats.len() as u8;
            if winner >= pod_size {
                return Err(DraftError::SeatOutOfRange {
                    seat: winner,
                    pod_size,
                });
            }
            if !self.pairings[pairing_idx]
                .players
                .contains(&seat_player_id(self, winner))
            {
                return Err(DraftError::SeatNotInPairing {
                    seat: winner,
                    match_id: match_id.to_string(),
                });
            }
        }
        Ok(pairing_idx)
    }

    /// Whether this session takes `AdvanceRound` now, answering the round the
    /// next pairings would open. Single authority for `apply_advance_round` and
    /// for the host's Advance offer.
    pub fn advance_round_admission(&self) -> Result<u8, DraftError> {
        if self.status != DraftStatus::RoundComplete {
            return Err(DraftError::InvalidTransition {
                from: self.status,
                action: "AdvanceRound".to_string(),
            });
        }
        Ok(self.next_pairing_round())
    }

    /// Whether this session takes `ReplaceSeatWithBot { seat }` now. Single
    /// authority for `apply_replace_seat_with_bot`; a host server adds its own
    /// rules after it.
    pub fn replace_seat_admission(&self, seat: u8) -> Result<(), DraftError> {
        let pod_size = self.seats.len() as u8;
        if seat >= pod_size {
            return Err(DraftError::SeatOutOfRange { seat, pod_size });
        }
        Ok(())
    }

    /// The time a FIFO session's next operation would observe at `now_ms`:
    /// never before the last time its core observed, through core's own clamp
    /// (the one `apply_at` applies). A legacy session has no core clock, so it
    /// has no reading.
    pub fn clock_reading(&self, now_ms: u64) -> Result<Option<u64>, DraftError> {
        match self.config.flow {
            DraftFlow::FifoAsync => crate::clock::clamped_now(self, now_ms).map(Some),
            DraftFlow::LegacyBarrier => Ok(None),
        }
    }

    /// The shared-stack state, or the error a session that should have one but
    /// does not deserves.
    ///
    /// EVERY read of `shared_stack` goes through here, so no call site unwraps.
    /// The `Err` answer is reachable only from a hand-built or corrupt session,
    /// which is why `validate_persisted_snapshot` refuses that shape at import.
    ///
    /// Every consumer of this accessor and of `shared_stack::refusal_for`, with
    /// its `None`/`Err` answer stated so no caller has to guess. Rows marked
    /// **A-ii** are the ones that DO NOT EXIST YET -- `DraftPlayerView` has no
    /// `shared_stack` field and `pick_status` is still its unchanged
    /// two-branch `if` -- so they state the contract the next phase must meet,
    /// not a call site a reader can go and find today:
    ///
    /// | Consumer | Answer when `shared_stack` is `None` |
    /// |---|---|
    /// | `shared_stack::apply_shared_stack_decision` | this `Err`, surfaced unchanged |
    /// | **A-ii** `view::filter_for_player` / `filter_for_spectator` | will publish `shared_stack: None`, identical to the status gate's answer |
    /// | **A-ii** the distribution-dispatched `pick_status` helper | will answer `PickStatus::NotDrafting` |
    /// | `shared_stack::forced_decision` | `None`, which is a correct answer and not an impossibility |
    /// | `server_core::draft_seats_needing_auto_pick` | an empty `Vec` -- no seat owes a decision on a session with no stack |
    /// | `server_core::pick_random_for_seat` | an `Err` that mutates nothing |
    /// | the wire payload guard | deliberately not a consumer: it can never see a session |
    pub fn shared_stack(&self) -> Result<&SharedStackState, DraftError> {
        self.shared_stack
            .as_ref()
            .ok_or_else(|| DraftError::InvalidSharedStackConfiguration {
                reason: "shared-stack state missing on a shared-stack session".to_string(),
            })
    }

    /// Create a new draft session in Lobby status.
    ///
    /// Timestamps are set to 0 -- callers set them externally since the pure
    /// reducer does not call the system clock.
    pub fn new(config: DraftConfig, seats: Vec<DraftSeat>, draft_code: String) -> Self {
        let pod_size = seats.len();
        DraftSession {
            booster_pack_pool: None,
            shared_stack: None,
            fifo: None,
            set_code: config.set_code.clone(),
            kind: config.kind,
            status: DraftStatus::Lobby,
            pass_direction: PassDirection::for_pack(0),
            current_pack_number: 0,
            pack_sizes: Vec::new(),
            pick_number: 0,
            seats_picked_this_round: SeatFlags::all_false(pod_size as u8),
            connected_seats: SeatFlags::all_true(pod_size as u8),
            packs_by_seat: vec![vec![]; pod_size],
            current_pack: vec![None; pod_size],
            current_pack_origins: vec![None; pod_size],
            pools: vec![vec![]; pod_size],
            pick_log: Vec::new(),
            removed_pick_log_cards: Vec::new(),
            submitted_decks: HashMap::new(),
            match_records: HashMap::new(),
            pairings: Vec::new(),
            current_round: 0,
            config,
            seats,
            draft_code,
            created_at: 0,
            updated_at: 0,
        }
    }

    /// Cards booster `pack_number` held when it was opened.
    ///
    /// The single read path for pack shape. Uses the sizes recorded at
    /// `StartDraft` when present, and falls back to the uniform
    /// `config.cards_per_pack` for snapshots written before per-pack sizes
    /// existed (and for sessions still in Lobby, which have opened nothing).
    pub fn cards_in_pack(&self, pack_number: u8) -> u8 {
        entry_for_pack(&self.pack_sizes, pack_number)
            .copied()
            .unwrap_or(self.config.cards_per_pack)
    }

    /// Cards a single seat opens across every booster of the session.
    pub fn total_pack_cards(&self) -> usize {
        if self.pack_sizes.is_empty() {
            return usize::from(self.config.pack_count) * usize::from(self.config.cards_per_pack);
        }
        self.pack_sizes.iter().copied().map(usize::from).sum()
    }

    /// The most selections a run of bot seats can apply from this state, plus
    /// one: the stop every bot loop keeps. Read from the core session alone and
    /// DERIVED from the state rather than chosen, so it tracks the real board
    /// instead of a magic constant. Each loop computes it once at entry and
    /// fails loudly when its run passes it; from a legal state no run does.
    ///
    /// **Shared stack.** With `U` undrafted cards (main stack plus every pile)
    /// and `n` piles, the bound is `U * (n + 1) + 1`. The proof, read off
    /// `shared_stack::apply_shared_stack_decision`:
    ///
    /// * `Phi = U * (n + 1) + (n - c)` is a non-negative integer (`c <= n - 1`,
    ///   so `n - c >= 1`) and STRICTLY DECREASES on every applied decision. A
    ///   `Take` or a final-pile `Decline` drops `U` by at least 1, costing at
    ///   least `n + 1`, while `(n - c)` can rise by at most `n - 1`; a non-final
    ///   `Decline` leaves `U` alone and drops `(n - c)` by exactly 1. So a run
    ///   terminates.
    /// * The bound is unreachable, by a tighter per-turn count: a turn's cursor
    ///   starts at 0 and advances by exactly 1 per non-final `Decline`, which
    ///   requires `cursor + 1 < n`, so a turn holds at most `n - 1` non-final
    ///   declines plus exactly one turn-ender -- **at most `n` decisions per
    ///   turn**. Every turn-ender drops `U` by at least 1 and the session leaves
    ///   `Drafting` the instant `U` reaches 0, so there are at most `U` turns.
    ///   Therefore `applied <= U * n < U * (n + 1) + 1`, with slack `U + 1`.
    ///
    /// MEASURED, for scale: a 2-seat 90-card pod gives `U = 90`, `n = 3`, a
    /// bound of 361, a theoretical ceiling of 270 and 74-77 actual decisions; a
    /// 4-seat pod's longest consecutive bot run was 9 decisions against a bound
    /// of 720. A shared-stack session with no stack state answers 1: there is
    /// nothing to drive.
    ///
    /// **Pick-and-pass and all-at-once.** Every card in a held pack (the legacy
    /// `current_pack`), a queued pack (each FIFO seat's queue) or an unopened
    /// pack, plus one. Each bot application drafts at least one card and returns
    /// none to a pack, because a bot spends no draft-effect card (a card such as
    /// Cogwork Librarian is what would return one); opening a round moves cards
    /// from unopened packs into queues or held packs without adding any. So a
    /// run makes at most as many applications as there are undrafted cards.
    pub fn bot_run_bound(&self) -> usize {
        match self.kind.procedure().distribution {
            PackDistribution::SharedStackPiles { .. } => {
                self.shared_stack.as_ref().map_or(1, |state| {
                    let undrafted =
                        state.main_stack.len() + state.piles.iter().map(Vec::len).sum::<usize>();
                    undrafted
                        .saturating_mul(state.piles.len() + 1)
                        .saturating_add(1)
                })
            }
            PackDistribution::PickAndPass | PackDistribution::AllAtOnce => {
                let held: usize = self
                    .current_pack
                    .iter()
                    .flatten()
                    .map(|pack| pack.0.len())
                    .sum();
                let queued: usize = self.fifo.as_ref().map_or(0, |fifo| {
                    fifo.seats
                        .iter()
                        .flat_map(|seat| &seat.queue)
                        .map(|queued| queued.pack.0.len())
                        .sum()
                });
                let unopened: usize = self
                    .packs_by_seat
                    .iter()
                    .flatten()
                    .map(|pack| pack.0.len())
                    .sum();
                held.saturating_add(queued)
                    .saturating_add(unopened)
                    .saturating_add(1)
            }
        }
    }

    /// Booster sizes for every pack of the session, in pack order. Derived so
    /// clients render progress without reconstructing pack shape themselves.
    pub fn pack_size_sequence(&self) -> Vec<u8> {
        (0..self.config.pack_count)
            .map(|pack| self.cards_in_pack(pack))
            .collect()
    }

    /// The set filling seat 0's boosters, in pack order.
    ///
    /// Uniform layouts assign the same set to every seat. Chaos has a
    /// seat-specific assignment, so callers that need another seat must use
    /// [`DraftSource::set_code_for_seat_and_pack`] rather than inferring it
    /// from this compatibility sequence.
    pub fn pack_set_code_sequence(&self) -> Vec<String> {
        (0..self.config.pack_count)
            .map(|pack| self.config.source.set_code_for_pack(pack))
            .collect()
    }

    /// CR 903.13b: pick STEPS in every booster of the session, in pack order.
    ///
    /// The per-pack counterpart of [`DraftProcedure::pick_steps_per_pack`].
    /// `pick_number` counts steps, not cards, so a progress display measures
    /// each booster against this rather than against
    /// [`Self::pack_size_sequence`] — a 14-card Commander pack is 7 steps. Both
    /// axes vary independently: multi-set drafts differ in cards per pack, and
    /// the kind's procedure decides how many cards one step takes.
    pub fn pack_pick_step_sequence(&self) -> Vec<u8> {
        let procedure = self.kind.procedure();
        (0..self.config.pack_count)
            .map(|pack| procedure.pick_steps_per_pack(self.cards_in_pack(pack)))
            .collect()
    }

    /// Validate the procedure and source invariants of a persisted draft event.
    ///
    /// This is intentionally an import/restore boundary check. Reducer-created
    /// sessions establish these properties at start and legacy `SeatFlags`
    /// snapshots remain compatible because their bitmap lengths are unrelated.
    pub fn validate_persisted_snapshot(&self) -> Result<(), DraftError> {
        match self.config.flow {
            DraftFlow::FifoAsync => return self.validate_fifo_snapshot(),
            DraftFlow::LegacyBarrier => self.validate_legacy_admission()?,
        }
        if self.kind != self.config.kind {
            return Err(DraftError::InvalidSealedSnapshot {
                reason: "session kind does not match configuration".to_string(),
            });
        }
        if let DraftSource::Set { layout } = &self.config.source {
            layout
                .validate_for_draft(self.seats.len() as u8, self.config.pack_count)
                .map_err(|reason| DraftError::InvalidPackSequence { reason })?;
        }
        let procedure = self.kind.procedure();
        // Same authority the reducer asks at `StartDraft`, asked again here
        // because an imported snapshot never passed through that path.
        procedure.validate_source(&self.config.source)?;
        let pod_size = self.seats.len() as u8;
        self.kind.admit_pod_size(
            &self.config.source,
            self.config.tournament_format,
            pod_size,
            AdmissionContext::Snapshot {
                flow: DraftFlow::LegacyBarrier,
            },
        )?;
        self.validate_pick_log()?;
        match procedure.distribution {
            PackDistribution::PickAndPass => return Ok(()),
            PackDistribution::AllAtOnce => {}
            // A shared-stack session's whole live state is `shared_stack`, so a
            // snapshot that claims to be drafting without one is not a
            // restorable session -- it is an unplayable one. THIS IS WHAT MAKES
            // A REDACTED PUBLIC BACKUP NON-RESUMABLE, deliberately: the
            // `POST /p2p-draft-backup` projection strips `shared_stack` at the
            // trust boundary, so the public copy fails here. The authoritative,
            // resumable copy stays in the host's IndexedDB snapshot, which is
            // the path that does resume a Winston pod. The alternative -- a
            // second serialization shape that retains counts without contents
            // -- needs two snapshot validity rules and a restored session whose
            // card conservation is knowingly false.
            PackDistribution::SharedStackPiles { pile_count } => {
                let piles = shared_stack::piles_needed(pile_count)?;
                let Some(state) = self.shared_stack.as_ref() else {
                    if self.status == DraftStatus::Drafting {
                        return Err(DraftError::InvalidSharedStackConfiguration {
                            reason: "a drafting shared-stack session must carry its stack"
                                .to_string(),
                        });
                    }
                    return Ok(());
                };
                if state.piles.len() != piles || state.inspected.len() != piles {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: format!("a shared-stack session has exactly {piles} piles"),
                    });
                }
                if usize::from(state.active_seat) >= self.seats.len()
                    || usize::from(state.cursor) >= piles
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "active seat and cursor must be in range".to_string(),
                    });
                }
                if state
                    .inspected
                    .iter()
                    .zip(state.piles.iter())
                    .any(|(seen, pile)| *seen > pile.len())
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "a seat cannot have inspected more cards than a pile holds"
                            .to_string(),
                    });
                }
                // One notice slot per seat, so the projection can index by
                // seat without a length test on every view build. An imported
                // snapshot is the only way a wrong length arrives: the field
                // carries `#[serde(default)]` for snapshots that predate it,
                // and an empty vector is exactly what that default produces --
                // so it is accepted and read as "no seat has a pending notice".
                if !state.forced_draws.is_empty() && state.forced_draws.len() != self.seats.len() {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "a shared-stack session keeps one forced-draw notice per seat"
                            .to_string(),
                    });
                }
                // The decision history's own rules. The capacity is what bounds
                // every view broadcast and every snapshot, so an import is the
                // one place an unbounded history could arrive from.
                if state.history.len() > SHARED_STACK_HISTORY_CAPACITY {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: format!(
                            "a shared-stack history keeps at most \
                             {SHARED_STACK_HISTORY_CAPACITY} decisions"
                        ),
                    });
                }
                // Both indices are addressed the way the record documents them:
                // `pile` is an engine pile index and `seat` is a seat index, so
                // an out-of-range one would make a consumer's lookup silently
                // wrong rather than loudly absent.
                if state
                    .history
                    .iter()
                    .any(|record| usize::from(record.pile) >= piles)
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "a history record names a pile the session does not have"
                            .to_string(),
                    });
                }
                if state
                    .history
                    .iter()
                    .any(|record| usize::from(record.seat) >= self.seats.len())
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "a history record names a seat the session does not have"
                            .to_string(),
                    });
                }
                // The SEAT-INDEXED VECTORS this arm is about to hand the
                // reducer. `apply_shared_stack_decision` indexes `session.pools`
                // raw to receive a taken pile, and `filter_for_player` indexes
                // it to publish a pool, so a snapshot with a short `pools` is
                // an index-out-of-bounds -- and `panic = "abort"` in the release
                // wasm profile makes that a dead client rather than an error.
                // The `AllAtOnce` arm reaches this check by falling through to
                // the shared per-seat block; this arm returns early, so it has
                // to ask for itself. `PickAndPass` returns `Ok(())` above and
                // gets no per-seat vector check at all -- pre-existing, and out
                // of scope here, but do not read this comment as covering it.
                if self.pools.len() != self.seats.len()
                    || self.config.pod_size as usize != self.seats.len()
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "per-seat vectors do not match the core seats".to_string(),
                    });
                }
                // `starting_seat` is the third seat-valued field, and the only
                // one the range checks above did not cover. `play_first_chooser`
                // computes `(starting_seat + 1) % 2` on it for a two-seat pod,
                // which overflows a `u8` at 255 -- a debug panic, and in release
                // a silently wrong chooser. It is not status-gated either, so
                // it runs for lobby and deckbuilding views too.
                if usize::from(state.starting_seat) >= self.seats.len() {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "the starting seat must be a seat the session has".to_string(),
                    });
                }
                // `inspected` is bounded above per pile, but the CONTRACT is
                // narrower: a seat has looked at piles up to the cursor and no
                // further. Without this a crafted snapshot sets
                // `inspected = [1, 3, 3]` at cursor 0 and the view hands the
                // active seat the contents of piles it has not reached -- the
                // exact over-reveal the counter exists to prevent. Both reducer
                // write sites maintain this for free; only an import can break it.
                if state
                    .inspected
                    .iter()
                    .skip(usize::from(state.cursor) + 1)
                    .any(|seen| *seen != 0)
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "a seat cannot have inspected a pile beyond its cursor".to_string(),
                    });
                }
                // AND THE SESSION MUST BE PLAYABLE. Everything above checks
                // shapes; this checks that the shapes describe a turn somebody
                // can take. A drafting snapshot with three empty piles and a
                // stocked stack passes every structural rule and is permanently
                // stuck: `refusal_for` answers `PileEmpty` to every take and
                // `NoGuaranteedCard` to every decline, `forced_decision` finds
                // nothing for the timeout sweep to apply, and the terminal
                // predicate is false because the stack is not empty.
                //
                // Asked through `forced_decision` rather than re-derived from
                // pile sizes, so this stays one question with one authority:
                // if the reducer would accept no decision at all from the
                // active seat, there is no session here to restore.
                if self.status == DraftStatus::Drafting
                    && shared_stack::forced_decision(state, state.active_seat).is_none()
                {
                    return Err(DraftError::InvalidSharedStackConfiguration {
                        reason: "a drafting shared-stack session must admit a legal decision"
                            .to_string(),
                    });
                }
                return Ok(());
            }
        }
        self.kind.admit_all_at_once(
            &self.config,
            Some(&self.set_code),
            AdmissionContext::Snapshot {
                flow: DraftFlow::LegacyBarrier,
            },
        )?;
        if self.status == DraftStatus::Drafting {
            return Err(DraftError::InvalidSealedSnapshot {
                reason: "sealed sessions cannot be in drafting status".to_string(),
            });
        }
        let seat_count = self.seats.len();
        if self.config.pod_size as usize != seat_count
            || self.pools.len() != seat_count
            || self.current_pack.len() != seat_count
            || self.packs_by_seat.len() != seat_count
        {
            return Err(DraftError::InvalidSealedSnapshot {
                reason: "per-seat vectors do not match the core seats".to_string(),
            });
        }
        let expected_pool_size = self.total_pack_cards();
        if self.status != DraftStatus::Lobby
            && self
                .pools
                .iter()
                .any(|pool| pool.len() != expected_pool_size)
        {
            return Err(DraftError::InvalidSealedSnapshot {
                reason:
                    "started sealed pools must contain exactly one card from each configured pack"
                        .to_string(),
            });
        }
        if self.status != DraftStatus::Lobby
            && (self.current_pack.iter().any(Option::is_some)
                || self.packs_by_seat.iter().any(|packs| !packs.is_empty()))
        {
            return Err(DraftError::InvalidSealedSnapshot {
                reason: "sealed packs must be retained only in player pools".to_string(),
            });
        }
        Ok(())
    }
}

/// Apply a draft action to the session, returning deltas or an error.
///
/// This is the main reducer: `apply(session, action) -> Result<Vec<DraftDelta>, DraftError>`.
/// A single action can produce multiple deltas (e.g., pick + pass + pack exhaustion + transition).
pub fn apply(
    session: &mut DraftSession,
    action: DraftAction,
    pack_source: Option<&dyn PackSource>,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session.config.flow == DraftFlow::FifoAsync {
        return Err(DraftError::ExplicitTimeRequired);
    }
    session.validate_legacy_admission()?;
    if action.is_fifo_only() {
        return Err(DraftError::IncompatibleFlow);
    }
    apply_existing(session, action, pack_source)
}

fn apply_existing(
    session: &mut DraftSession,
    action: DraftAction,
    pack_source: Option<&dyn PackSource>,
) -> Result<Vec<DraftDelta>, DraftError> {
    match action {
        DraftAction::Select { .. } | DraftAction::Control { .. } | DraftAction::AdvanceClock => {
            Err(DraftError::IncompatibleFlow)
        }
        DraftAction::StartDraft => apply_start_draft(session, pack_source),
        DraftAction::Pick {
            seat,
            card_instance_ids,
        } => pick_pass::apply_pick(session, seat, card_instance_ids),
        DraftAction::PickWithDraftEffect {
            seat,
            effect_card_instance_id,
            card_instance_ids,
        } => pick_pass::apply_pick_with_draft_effect(
            session,
            seat,
            effect_card_instance_id,
            card_instance_ids,
        ),
        DraftAction::SubmitDeck {
            seat,
            main_deck,
            commanders,
            companion,
            printings,
            copy_selection,
        } => apply_submit_deck(
            session,
            seat,
            main_deck,
            commanders,
            companion,
            printings,
            copy_selection,
        ),
        DraftAction::GeneratePairings => apply_generate_pairings(session),
        DraftAction::ReportMatchResult {
            match_id,
            winner_seat,
        } => apply_report_match_result(session, match_id, winner_seat),
        DraftAction::AdvanceRound => apply_advance_round(session),
        DraftAction::ReplaceSeatWithBot { seat, name } => {
            apply_replace_seat_with_bot(session, seat, name)
        }
        DraftAction::SetSeatConnected { seat, connected } => {
            apply_set_seat_connected(session, seat, connected)
        }
        DraftAction::SharedStackDecision {
            seat,
            pile,
            decision,
        } => shared_stack::apply_shared_stack_decision(session, seat, pile, decision),
    }
}

/// A FIFO operation has one atomic commit, including clocks and result events.
pub fn apply_at(
    session: &mut DraftSession,
    action: DraftAction,
    pack_source: Option<&dyn PackSource>,
    now_ms: u64,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session.config.flow == DraftFlow::LegacyBarrier {
        return apply(session, action, pack_source);
    }
    session.validate_persisted_snapshot()?;
    let now_ms = crate::clock::clamped_now(session, now_ms)?;
    let mut candidate = session.clone();
    candidate.fifo_mut()?.last_now_ms = now_ms;
    let deltas = match action {
        DraftAction::StartDraft => start_fifo(&mut candidate, pack_source, now_ms),
        DraftAction::Select {
            seat,
            prompt_id,
            picked_card_instance_ids,
            burned_card_instance_ids,
            effect_card_instance_ids,
        } => pick_pass::select_fifo(
            &mut candidate,
            seat,
            prompt_id,
            picked_card_instance_ids,
            burned_card_instance_ids,
            effect_card_instance_ids,
            pick_pass::SelectionTiming::Human,
        ),
        DraftAction::Control { control } => crate::clock::control(&mut candidate, control, now_ms),
        DraftAction::AdvanceClock => crate::clock::advance(&mut candidate, now_ms),
        DraftAction::Pick { .. } | DraftAction::PickWithDraftEffect { .. } => {
            Err(DraftError::IncompatibleFlow)
        }
        DraftAction::SharedStackDecision { .. } => Err(DraftError::IncompatibleFlow),
        DraftAction::SubmitDeck { .. }
        | DraftAction::GeneratePairings
        | DraftAction::ReportMatchResult { .. }
        | DraftAction::AdvanceRound
        | DraftAction::ReplaceSeatWithBot { .. }
        | DraftAction::SetSeatConnected { .. } => {
            apply_existing(&mut candidate, action, pack_source)
        }
    }?;
    if candidate != *session {
        candidate.fifo_mut()?.revision = crate::clock::increment(candidate.fifo_ref()?.revision)?;
        candidate.validate_persisted_snapshot()?;
        *session = candidate;
    }
    Ok(deltas)
}

impl DraftSession {
    /// Existing public constructors deliberately retain the legacy admission.
    pub fn validate_legacy_admission(&self) -> Result<(), DraftError> {
        if self.config.flow != DraftFlow::LegacyBarrier
            || self.fifo.is_some()
            || self.status == DraftStatus::Review
            || !self.config.selection_policy.is_default()
            || !self.config.clock_policy.is_default()
        {
            return Err(DraftError::IncompatibleFlow);
        }
        Ok(())
    }

    pub fn new_fifo(
        config: DraftConfig,
        seats: Vec<DraftSeat>,
        draft_code: String,
        session_id: DraftSessionId,
    ) -> Result<Self, DraftError> {
        if config.flow != DraftFlow::FifoAsync {
            return Err(DraftError::IncompatibleFlow);
        }
        validate_fifo_config(&config, seats.len(), AdmissionContext::Configuration)?;
        if !valid_draft_id(&session_id.0) {
            return Err(snapshot_error("invalid session id"));
        }
        let seat_count = seats.len();
        let mut session = Self::new(config, seats, draft_code);
        session.fifo = Some(FifoDraftState {
            session_id,
            revision: 0,
            last_now_ms: 0,
            seats: vec![FifoSeatState::default(); seat_count],
            packs: Default::default(),
            cards: Default::default(),
            removed: Vec::new(),
            returned_effects: Default::default(),
            review: None,
            paused: None,
        });
        session.validate_fifo_snapshot()?;
        Ok(session)
    }

    pub(crate) fn fifo_ref(&self) -> Result<&FifoDraftState, DraftError> {
        self.fifo
            .as_ref()
            .ok_or_else(|| snapshot_error("missing FIFO state"))
    }
    pub(crate) fn fifo_mut(&mut self) -> Result<&mut FifoDraftState, DraftError> {
        self.fifo
            .as_mut()
            .ok_or_else(|| snapshot_error("missing FIFO state"))
    }

    /// The sole pack reader; no FIFO tail card is actionable or shown (CR 905.1c / CR 903.13d).
    pub fn head_pack(&self, seat: u8) -> Option<&DraftPack> {
        match self.config.flow {
            DraftFlow::LegacyBarrier => self.current_pack.get(usize::from(seat))?.as_ref(),
            DraftFlow::FifoAsync => Some(
                &self
                    .fifo
                    .as_ref()?
                    .seats
                    .get(usize::from(seat))?
                    .queue
                    .front()?
                    .pack,
            ),
        }
    }

    pub fn head_metadata(&self, seat: u8) -> Option<&QueuedDraftPack> {
        self.fifo
            .as_ref()?
            .seats
            .get(usize::from(seat))?
            .queue
            .front()
    }

    fn validate_pick_log(&self) -> Result<(), DraftError> {
        if self.removed_pick_log_cards.len() > MAX_DRAFT_LOG_CARDS {
            return Err(snapshot_error("removed_pick_log_cards count exceeds bound"));
        }
        if self
            .removed_pick_log_cards
            .iter()
            .any(|card| !valid_draft_id(&card.instance_id))
        {
            return Err(snapshot_error(
                "removed_pick_log_cards contains invalid card id",
            ));
        }
        if self.pick_log.is_empty() {
            return Ok(());
        }
        if self.pick_log.len() != self.seats.len() {
            return Err(snapshot_error(
                "pick_log seat count does not match session seats",
            ));
        }
        for seat_log in &self.pick_log {
            if seat_log.len() > DRAFT_PICK_LOG_CAPACITY_PER_SEAT {
                return Err(snapshot_error("pick_log seat entry count exceeds capacity"));
            }
            for entry in seat_log {
                if entry.pack_instance_ids.len() > MAX_DRAFT_PICK_LOG_PACK_CARDS
                    || entry.picked_instance_ids.len() > MAX_DRAFT_PICK_LOG_PACK_CARDS
                {
                    return Err(snapshot_error("pick_log entry card count exceeds bound"));
                }
                if entry
                    .pack_instance_ids
                    .iter()
                    .chain(&entry.picked_instance_ids)
                    .any(|id| !valid_draft_id(id))
                {
                    return Err(snapshot_error("pick_log entry contains invalid card id"));
                }
            }
        }
        Ok(())
    }

    fn validate_fifo_snapshot(&self) -> Result<(), DraftError> {
        self.validate_pick_log()?;
        validate_fifo_config(
            &self.config,
            self.seats.len(),
            AdmissionContext::Snapshot {
                flow: DraftFlow::FifoAsync,
            },
        )?;
        if self.kind != self.config.kind || self.set_code != self.config.set_code {
            return Err(snapshot_error("session/config mismatch"));
        }
        let fifo = self.fifo_ref()?;
        if !valid_draft_id(&fifo.session_id.0)
            || fifo.revision > MAX_DRAFT_JSON_INTEGER
            || fifo.last_now_ms > MAX_DRAFT_JSON_INTEGER
        {
            return Err(snapshot_error("invalid FIFO identity/counter/time"));
        }
        let count = self.seats.len();
        if [
            fifo.seats.len(),
            self.pools.len(),
            self.packs_by_seat.len(),
            self.current_pack.len(),
            self.current_pack_origins.len(),
            self.connected_seats.len(),
            self.seats_picked_this_round.len(),
        ]
        .iter()
        .any(|len| *len != count)
        {
            return Err(snapshot_error("per-seat dimensions"));
        }
        if self.current_pack.iter().any(Option::is_some)
            || self.current_pack_origins.iter().any(Option::is_some)
            || (0..self.config.pod_size).any(|seat| self.seats_picked_this_round.get(seat))
            || self.pick_number != 0
            || self.shared_stack.is_some()
        {
            return Err(snapshot_error("FIFO contains legacy live authority"));
        }
        let phase = match self.status {
            DraftStatus::Drafting => Some(DraftActivePhase::Drafting),
            DraftStatus::Review => Some(DraftActivePhase::Review),
            DraftStatus::Paused => Some(
                fifo.paused
                    .ok_or_else(|| snapshot_error("paused phase missing"))?
                    .phase,
            ),
            DraftStatus::Lobby
            | DraftStatus::Deckbuilding
            | DraftStatus::Pairing
            | DraftStatus::MatchInProgress
            | DraftStatus::RoundComplete
            | DraftStatus::Complete
            | DraftStatus::Abandoned => None,
        };
        if (self.status == DraftStatus::Paused) != fifo.paused.is_some() {
            return Err(snapshot_error("paused status mismatch"));
        }
        let paused = fifo.paused;
        if self.status == DraftStatus::Lobby {
            if !fifo.packs.is_empty()
                || !fifo.cards.is_empty()
                || !fifo.removed.is_empty()
                || !fifo.returned_effects.is_empty()
                || fifo.review.is_some()
                || !self.pack_sizes.is_empty()
                || self.current_pack_number != 0
                || self.pools.iter().any(|pool| !pool.is_empty())
                || self.packs_by_seat.iter().any(|packs| !packs.is_empty())
                || fifo.seats.iter().any(|seat| {
                    !seat.queue.is_empty()
                        || seat.prompt.is_some()
                        || seat.generation != 0
                        || seat.completed_steps != 0
                        || seat.round_completed_steps != 0
                })
            {
                return Err(snapshot_error("Lobby contains generated draft state"));
            }
            return Ok(());
        }
        if fifo.packs.len() != count * usize::from(self.config.pack_count)
            || self.pack_sizes.len() != usize::from(self.config.pack_count)
        {
            return Err(snapshot_error("manifest dimensions"));
        }
        let mut catalog_ids = HashSet::new();
        for round in 0..self.config.pack_count {
            for seat in 0..self.config.pod_size {
                let id = DraftPackId(
                    u32::from(round) * u32::from(self.config.pod_size) + u32::from(seat),
                );
                let pack = fifo
                    .packs
                    .get(&id)
                    .ok_or_else(|| snapshot_error("manifest coordinate missing"))?;
                if pack.pack_id != id
                    || pack.opening_seat != seat
                    || pack.round != round
                    || pack.original_size == 0
                    || usize::from(pack.original_size) != pack.original_card_ids.len()
                {
                    return Err(snapshot_error("manifest pack identity/size"));
                }
                if seat == 0 && self.pack_sizes[usize::from(round)] != pack.original_size {
                    return Err(snapshot_error(
                        "compatibility pack size differs from manifest",
                    ));
                }
                for card_id in &pack.original_card_ids {
                    let card = fifo
                        .cards
                        .get(card_id)
                        .ok_or_else(|| snapshot_error("manifest physical card missing"))?;
                    if !valid_draft_id(card_id)
                        || card.card.instance_id != *card_id
                        || card.pack_id != id
                        || !catalog_ids.insert(card_id.as_str())
                    {
                        return Err(snapshot_error("manifest physical identity/origin"));
                    }
                }
            }
        }
        if catalog_ids.len() != fifo.cards.len() {
            return Err(snapshot_error("unregistered catalog card"));
        }
        let live_drafting = phase == Some(DraftActivePhase::Drafting);
        let reviewing = phase == Some(DraftActivePhase::Review);
        if self.kind.procedure().distribution == PackDistribution::AllAtOnce && phase.is_some() {
            return Err(snapshot_error("AllAtOnce has live draft phase"));
        }
        if (live_drafting || reviewing) && self.current_pack_number >= self.config.pack_count {
            return Err(snapshot_error("live round outside manifest"));
        }
        if !live_drafting && !reviewing && self.current_pack_number != self.config.pack_count {
            return Err(snapshot_error("postdraft round is not exhausted"));
        }
        let direction_round = if self.current_pack_number == self.config.pack_count {
            self.current_pack_number - 1
        } else {
            self.current_pack_number
        };
        if self.kind.procedure().distribution == PackDistribution::PickAndPass
            && self.pass_direction != PassDirection::for_pack(direction_round)
        {
            return Err(snapshot_error("pass direction/round mismatch"));
        }
        let next_unopened = if live_drafting || reviewing {
            self.current_pack_number + 1
        } else {
            self.config.pack_count
        };
        let mut owned = HashSet::new();
        let mut live_origins = HashSet::new();
        let mut live_pack_ids = HashSet::new();
        let mut live_returns = HashSet::new();
        for (seat_index, future) in self.packs_by_seat.iter().enumerate() {
            if future.len() != usize::from(self.config.pack_count - next_unopened) {
                return Err(snapshot_error("future pack dimensions"));
            }
            for (offset, pack) in future.iter().enumerate() {
                let round = usize::from(next_unopened) + offset;
                let id = DraftPackId(
                    u32::try_from(round * count + seat_index).expect("bounded coordinate"),
                );
                let original = &fifo.packs[&id];
                if pack
                    .0
                    .iter()
                    .map(|card| &card.instance_id)
                    .ne(original.original_card_ids.iter())
                {
                    return Err(snapshot_error("future pack order/origin"));
                }
                for card in &pack.0 {
                    validate_owned_card(fifo, &mut owned, card)?;
                }
            }
        }
        for (seat_index, seat) in fifo.seats.iter().enumerate() {
            if seat.generation > MAX_DRAFT_JSON_INTEGER
                || seat.completed_steps > fifo.cards.len() as u64
                || seat.round_completed_steps > seat.completed_steps
                || seat.generation > seat.completed_steps + 1
            {
                return Err(snapshot_error("progress/generation bounds"));
            }
            let round_supply: u64 = fifo
                .packs
                .values()
                .filter(|pack| {
                    pack.round == self.current_pack_number.min(self.config.pack_count - 1)
                })
                .map(|pack| u64::from(pack.original_size))
                .sum();
            if seat.round_completed_steps > round_supply {
                return Err(snapshot_error("round progress exceeds supply"));
            }
            if (!live_drafting && !seat.queue.is_empty()) || seat.queue.len() > count {
                return Err(snapshot_error("queue/status mismatch"));
            }
            for head in &seat.queue {
                let original = fifo
                    .packs
                    .get(&head.pack_id)
                    .ok_or_else(|| snapshot_error("unregistered live pack"))?;
                if head.opening_seat != original.opening_seat
                    || head.round != original.round
                    || head.original_size != original.original_size
                    || head.round != self.current_pack_number
                    || !live_origins.insert(head.opening_seat)
                    || !live_pack_ids.insert(head.pack_id)
                {
                    return Err(snapshot_error("live pack origin/round/identity"));
                }
                let size = head.pack.0.len();
                if size == 0
                    || size > usize::from(head.original_size)
                    || (size < usize::from(head.original_size)
                        && size <= usize::from(self.config.selection_policy.discard_threshold))
                {
                    return Err(snapshot_error("empty/oversized/discardable live pack"));
                }
                for card in &head.pack.0 {
                    validate_owned_card(fifo, &mut owned, card)?;
                    let returned = fifo.returned_effects.get(&card.instance_id);
                    if let Some(assignment) = returned {
                        if *assignment != head.pack_id
                            || card.draft_effect
                                != Some(engine::types::card::DraftEffect::AdditionalPick)
                        {
                            return Err(snapshot_error("counterfeit return membership"));
                        }
                        live_returns.insert(card.instance_id.as_str());
                    } else if fifo.cards[&card.instance_id].pack_id != head.pack_id {
                        return Err(snapshot_error("foreign card without return membership"));
                    }
                }
            }
            let head = self.head_metadata(u8::try_from(seat_index).expect("validated seat"));
            if let (true, Some(head)) = (live_drafting, head) {
                let prompt = seat
                    .prompt
                    .as_ref()
                    .ok_or_else(|| snapshot_error("missing head prompt"))?;
                if prompt.id.session_id != fifo.session_id
                    || usize::from(prompt.id.seat) != seat_index
                    || prompt.id.generation == 0
                    || prompt.id.generation != seat.generation
                    || prompt.pack_id != head.pack_id
                {
                    return Err(snapshot_error("prompt/head binding"));
                }
                match (
                    crate::clock::pick_duration(
                        self.config.clock_policy.pick,
                        seat.round_completed_steps,
                    ),
                    &prompt.clock,
                ) {
                    (None, None) => {}
                    (Some(duration), Some(clock)) => validate_scope(
                        clock,
                        &DraftClockTarget::Pick {
                            prompt_id: prompt.id.clone(),
                        },
                        paused,
                        duration,
                        fifo.last_now_ms,
                    )?,
                    (None, Some(_)) | (Some(_), None) => {
                        return Err(snapshot_error("pick clock policy mismatch"))
                    }
                }
            } else if seat.prompt.is_some() {
                return Err(snapshot_error("prompt without actionable/frozen head"));
            }
        }
        if live_drafting && live_pack_ids.is_empty() {
            return Err(snapshot_error("undrained transition missing"));
        }
        if live_returns.len() != fifo.returned_effects.len() {
            return Err(snapshot_error("return membership has no live owner"));
        }
        for pool in &self.pools {
            for card in pool {
                validate_owned_card(fifo, &mut owned, card)?;
            }
        }
        for removed in &fifo.removed {
            let card = fifo
                .cards
                .get(&removed.card_instance_id)
                .ok_or_else(|| snapshot_error("unknown removed card"))?;
            if !fifo.packs.contains_key(&removed.pack_id)
                || (removed.pack_id != card.pack_id
                    && card.card.draft_effect
                        != Some(engine::types::card::DraftEffect::AdditionalPick))
                || fifo.packs[&removed.pack_id].round >= next_unopened
                || !owned.insert(removed.card_instance_id.as_str())
            {
                return Err(snapshot_error("invalid removed ownership/source"));
            }
            match self.kind.procedure().distribution {
                PackDistribution::AllAtOnce => {
                    return Err(snapshot_error("AllAtOnce cannot remove cards"));
                }
                PackDistribution::PickAndPass => {
                    let enabled = match removed.reason {
                        DraftRemovalReason::Burn => self.config.selection_policy.burns_per_pick > 0,
                        DraftRemovalReason::Threshold => {
                            self.config.selection_policy.discard_threshold > 0
                        }
                    };
                    if !enabled {
                        return Err(snapshot_error("removal reason is disabled by policy"));
                    }
                }
                PackDistribution::SharedStackPiles { .. } => {
                    return Err(DraftError::InvalidConfiguration {
                        reason: SHARED_STACK_HAS_NO_FIFO.to_string(),
                    });
                }
            }
        }
        if owned != catalog_ids {
            return Err(snapshot_error("physical card conservation"));
        }
        for (seat_index, (seat, pool)) in fifo.seats.iter().zip(&self.pools).enumerate() {
            match self.kind.procedure().distribution {
                PackDistribution::PickAndPass => {
                    // Each successful step grows the pool by at least one and
                    // by at most the kind's pick step: an AdditionalPick step
                    // drafts one card beyond it for each draft-effect card it
                    // returns, so it cannot create an unrecorded extra step.
                    let size = pool.len() as u64;
                    let maximum =
                        seat.completed_steps * u64::from(self.kind.procedure().cards_per_pick);
                    if size < seat.completed_steps || size > maximum {
                        return Err(snapshot_error("pool/progress contradiction"));
                    }
                }
                PackDistribution::AllAtOnce => {
                    if pool.iter().any(|card| {
                        usize::from(fifo.packs[&fifo.cards[&card.instance_id].pack_id].opening_seat)
                            != seat_index
                    }) {
                        return Err(snapshot_error("AllAtOnce pool origin mismatch"));
                    }
                    if seat.completed_steps != 0
                        || seat.round_completed_steps != 0
                        || seat.generation != 0
                    {
                        return Err(snapshot_error("AllAtOnce contains pick progress"));
                    }
                }
                PackDistribution::SharedStackPiles { .. } => {
                    return Err(DraftError::InvalidConfiguration {
                        reason: SHARED_STACK_HAS_NO_FIFO.to_string(),
                    });
                }
            }
        }
        match (reviewing, &fifo.review) {
            (true, Some(review)) => {
                if self.config.clock_policy.review_duration_ms == 0
                    || review.exhausted_round != self.current_pack_number
                    || review.next_round != next_unopened
                    || review.next_round >= self.config.pack_count
                {
                    return Err(snapshot_error("Review round mismatch"));
                }
                validate_scope(
                    &review.clock,
                    &DraftClockTarget::Review {
                        next_round: review.next_round,
                    },
                    paused,
                    self.config.clock_policy.review_duration_ms,
                    fifo.last_now_ms,
                )?;
            }
            (false, None) => {}
            (true, None) | (false, Some(_)) => {
                return Err(snapshot_error("Review status mismatch"))
            }
        }
        Ok(())
    }
}

fn validate_owned_card<'a>(
    fifo: &'a FifoDraftState,
    owned: &mut HashSet<&'a str>,
    card: &'a DraftCardInstance,
) -> Result<(), DraftError> {
    if !fifo
        .cards
        .get(&card.instance_id)
        .is_some_and(|original| original.card == *card)
        || !owned.insert(card.instance_id.as_str())
    {
        return Err(snapshot_error("duplicate/mismatched physical ownership"));
    }
    Ok(())
}

fn validate_scope(
    clock: &DraftClock,
    target: &DraftClockTarget,
    paused: Option<DraftPausedState>,
    duration: u32,
    now: u64,
) -> Result<(), DraftError> {
    if &clock.target != target {
        return Err(snapshot_error("clock scope mismatch"));
    }
    match (clock.state, paused) {
        (DraftClockState::Running { deadline_ms }, None)
            if deadline_ms <= MAX_DRAFT_JSON_INTEGER
                && deadline_ms.saturating_sub(now) <= u64::from(duration) =>
        {
            Ok(())
        }
        (DraftClockState::Frozen { remaining_ms }, Some(_))
            if remaining_ms <= u64::from(duration) =>
        {
            Ok(())
        }
        (DraftClockState::Running { .. } | DraftClockState::Frozen { .. }, _) => {
            Err(snapshot_error("clock status/bounds mismatch"))
        }
    }
}

pub(crate) fn snapshot_error(reason: impl Into<String>) -> DraftError {
    DraftError::InvalidSnapshot {
        reason: reason.into(),
    }
}

/// A shared stack is dealt as piles, never passed as packs, so it has no
/// FIFO queue, burns, discard threshold, Review or pick clock (product policy;
/// Winston has no CR section).
const SHARED_STACK_HAS_NO_FIFO: &str = "a shared-stack distribution never runs the FIFO flow";

fn validate_fifo_config(
    config: &DraftConfig,
    seat_count: usize,
    context: AdmissionContext,
) -> Result<(), DraftError> {
    let invalid = |reason: &str| DraftError::InvalidConfiguration {
        reason: reason.to_string(),
    };
    let count = u8::try_from(seat_count).map_err(|_| invalid("seat count exceeds u8"))?;
    if count == 0 || count != config.pod_size {
        return Err(invalid("pod size mismatch"));
    }
    let procedure = config.kind.procedure();
    config
        .kind
        .admit_pod_size(&config.source, config.tournament_format, count, context)?;
    if config.pack_count == 0 || config.pack_count > MAX_PACK_COUNT || config.cards_per_pack == 0 {
        return Err(invalid("invalid pack dimensions"));
    }
    if config.source.set_code() != config.set_code {
        return Err(invalid("source code mismatch"));
    }
    if let DraftSource::Set { layout } = &config.source {
        layout
            .validate_for_draft(count, config.pack_count)
            .map_err(|reason| DraftError::InvalidPackSequence { reason })?;
    }
    config.clock_policy.validate()?;
    match procedure.distribution {
        PackDistribution::PickAndPass => {}
        PackDistribution::AllAtOnce => {
            // `validate_fifo_snapshot` compares the session's label with the
            // configuration's after this check, and a new FIFO session takes its
            // label from the configuration, so no session label is passed here.
            config.kind.admit_all_at_once(config, None, context)?;
            if !config.selection_policy.is_default() || config.clock_policy.review_duration_ms != 0
            {
                return Err(invalid("AllAtOnce policy"));
            }
        }
        PackDistribution::SharedStackPiles { .. } => {
            return Err(invalid(SHARED_STACK_HAS_NO_FIFO));
        }
    }
    Ok(())
}

fn start_fifo(
    session: &mut DraftSession,
    source: Option<&dyn PackSource>,
    now_ms: u64,
) -> Result<Vec<DraftDelta>, DraftError> {
    session.start_draft_admission()?;
    validate_fifo_config(
        &session.config,
        session.seats.len(),
        AdmissionContext::Configuration,
    )?;
    let source = source.ok_or_else(|| DraftError::InvalidConfiguration {
        reason: "StartDraft requires a PackSource".into(),
    })?;
    let mut rng = ChaCha20Rng::seed_from_u64(session.config.rng_seed);
    let pod_size = session.config.pod_size;
    let packs = generate_start_packs(session, source, &mut rng, pod_size)?;
    if packs.len() != session.seats.len()
        || packs
            .iter()
            .any(|row| row.len() != usize::from(session.config.pack_count))
    {
        return Err(snapshot_error("generated matrix dimensions"));
    }
    let seat_count = session.seats.len();
    let fifo = session.fifo_mut()?;
    for (seat, row) in packs.iter().enumerate() {
        for (round, pack) in row.iter().enumerate() {
            let size = u8::try_from(pack.0.len())
                .ok()
                .filter(|size| *size > 0)
                .ok_or_else(|| snapshot_error("generated empty or oversized pack"))?;
            let pack_id = DraftPackId(
                u32::try_from(round * seat_count + seat)
                    .map_err(|_| snapshot_error("pack id overflow"))?,
            );
            let mut ids = Vec::with_capacity(pack.0.len());
            for card in &pack.0 {
                if !valid_draft_id(&card.instance_id)
                    || fifo
                        .cards
                        .insert(
                            card.instance_id.clone(),
                            DraftCardProvenance {
                                pack_id,
                                card: card.clone(),
                            },
                        )
                        .is_some()
                {
                    return Err(snapshot_error("generated invalid or duplicate physical id"));
                }
                ids.push(card.instance_id.clone());
            }
            fifo.packs.insert(
                pack_id,
                DraftPackProvenance {
                    pack_id,
                    opening_seat: u8::try_from(seat).expect("validated seats"),
                    round: u8::try_from(round).expect("validated rounds"),
                    original_size: size,
                    original_card_ids: ids,
                },
            );
        }
    }
    session.pack_sizes = packs[0]
        .iter()
        .map(|pack| u8::try_from(pack.0.len()).expect("validated size"))
        .collect();
    session.packs_by_seat = packs;
    let mut deltas = vec![DraftDelta::DraftStarted];
    match session.kind.procedure().distribution {
        PackDistribution::AllAtOnce => {
            session.pools = session
                .packs_by_seat
                .iter_mut()
                .map(|packs| packs.drain(..).flat_map(|pack| pack.0).collect())
                .collect();
            session.current_pack_number = session.config.pack_count;
            session.status = DraftStatus::Deckbuilding;
            deltas.push(DraftDelta::TransitionedTo {
                status: session.status,
            });
        }
        PackDistribution::PickAndPass => open_fifo_round(session, 0, now_ms)?,
        PackDistribution::SharedStackPiles { .. } => {
            return Err(DraftError::InvalidConfiguration {
                reason: SHARED_STACK_HAS_NO_FIFO.to_string(),
            });
        }
    }
    Ok(deltas)
}

pub(crate) fn open_fifo_round(
    session: &mut DraftSession,
    round: u8,
    now_ms: u64,
) -> Result<(), DraftError> {
    session.current_pack_number = round;
    // CR 905.1b / CR 903.13c: the first and third rounds pass left, the second passes right.
    session.pass_direction = PassDirection::for_pack(round);
    session.status = DraftStatus::Drafting;
    session.fifo_mut()?.review = None;
    for seat in 0..session.seats.len() {
        if session.packs_by_seat[seat].is_empty() {
            return Err(snapshot_error("missing unopened pack"));
        }
        let pack = session.packs_by_seat[seat].remove(0);
        let pack_id = DraftPackId(
            u32::from(round) * u32::from(session.config.pod_size)
                + u32::try_from(seat).expect("validated seat"),
        );
        let original = session
            .fifo_ref()?
            .packs
            .get(&pack_id)
            .ok_or_else(|| snapshot_error("missing pack provenance"))?
            .clone();
        let target = &mut session.fifo_mut()?.seats[seat];
        target.round_completed_steps = 0;
        target.queue.push_back(QueuedDraftPack {
            pack_id,
            opening_seat: original.opening_seat,
            round,
            original_size: original.original_size,
            pack,
        });
    }
    crate::clock::reconcile_prompts(session, now_ms)
}

pub(crate) fn finish_fifo_round(
    session: &mut DraftSession,
    now_ms: u64,
) -> Result<Vec<DraftDelta>, DraftError> {
    if session
        .fifo_ref()?
        .seats
        .iter()
        .any(|seat| !seat.queue.is_empty())
    {
        crate::clock::reconcile_prompts(session, now_ms)?;
        return Ok(Vec::new());
    }
    crate::clock::reconcile_prompts(session, now_ms)?;
    let exhausted_round = session.current_pack_number;
    let next_round = exhausted_round
        .checked_add(1)
        .ok_or(DraftError::InvalidClockBounds)?;
    if next_round == session.config.pack_count {
        session.current_pack_number = next_round;
        session.status = DraftStatus::Deckbuilding;
        return Ok(vec![DraftDelta::TransitionedTo {
            status: session.status,
        }]);
    }
    let duration = session.config.clock_policy.review_duration_ms;
    if duration == 0 {
        open_fifo_round(session, next_round, now_ms)?;
        Ok(vec![DraftDelta::PackExhausted {
            new_pack_number: next_round,
        }])
    } else {
        let clock =
            crate::clock::running(DraftClockTarget::Review { next_round }, now_ms, duration)?;
        session.fifo_mut()?.review = Some(DraftReviewState {
            exhausted_round,
            next_round,
            clock,
        });
        session.status = DraftStatus::Review;
        Ok(vec![DraftDelta::TransitionedTo {
            status: session.status,
        }])
    }
}

/// Independently retained legacy facts. Absence is not permission to guess a
/// lost deadline, sparse-window progress, or a custom physical ID's origin.
#[derive(Debug, Clone)]
pub struct LegacyUpgradeContext {
    pub session_id: DraftSessionId,
    pub now_ms: u64,
    pub clock_policy: DraftClockPolicy,
    pub paused: Option<DraftPausedState>,
    pub pending_clock: Option<DraftClockState>,
    pub provenance: Option<Vec<DraftPackProvenance>>,
    pub progress: Option<Vec<LegacySeatProgress>>,
}

#[derive(Debug, Clone, Copy)]
pub struct LegacySeatProgress {
    pub total: u64,
    pub round: u64,
}

/// Upgrade a borrowed legacy save without consuming another pick or editing
/// its bytes. New FIFO generation never decodes identity from physical IDs.
pub fn upgrade_legacy_snapshot(
    source: &DraftSession,
    context: LegacyUpgradeContext,
) -> Result<DraftSession, DraftError> {
    source.validate_persisted_snapshot()?;
    if source.config.flow == DraftFlow::FifoAsync
        || source.kind.procedure().distribution == PackDistribution::AllAtOnce
    {
        return Ok(source.clone());
    }
    validate_fifo_config(
        &source.config,
        source.seats.len(),
        AdmissionContext::Snapshot {
            flow: DraftFlow::FifoAsync,
        },
    )?;
    context.clock_policy.validate()?;
    // `new_fifo` below checks the session id and refuses an invalid one as a
    // snapshot error, the same refusal a fresh FIFO session gets.
    if context.now_ms > MAX_DRAFT_JSON_INTEGER {
        return Err(DraftError::InvalidClockBounds);
    }
    if source.status != DraftStatus::Paused && context.paused.is_some() {
        return Err(snapshot_error("legacy paused evidence/status mismatch"));
    }
    let count = source.seats.len();
    if [
        source.pools.len(),
        source.current_pack.len(),
        source.packs_by_seat.len(),
    ]
    .iter()
    .any(|len| *len != count)
        || (!source.current_pack_origins.is_empty() && source.current_pack_origins.len() != count)
        || (!source.connected_seats.is_empty() && source.connected_seats.len() != count)
        || (!source.seats_picked_this_round.is_empty()
            && source.seats_picked_this_round.len() != count)
    {
        return Err(snapshot_error("legacy per-seat dimensions"));
    }
    let mut config = source.config.clone();
    config.flow = DraftFlow::FifoAsync;
    config.clock_policy = context.clock_policy;
    let mut result = DraftSession::new_fifo(
        config,
        source.seats.clone(),
        source.draft_code.clone(),
        context.session_id,
    )?;
    result.booster_pack_pool = source.booster_pack_pool.clone();
    result.pick_log = source.pick_log.clone();
    result.removed_pick_log_cards = source.removed_pick_log_cards.clone();
    if source.status == DraftStatus::Lobby {
        if source.pools.iter().any(|pool| !pool.is_empty())
            || source.current_pack.iter().any(Option::is_some)
            || source.packs_by_seat.iter().any(|packs| !packs.is_empty())
            || source.pick_number != 0
            || source.current_pack_number != 0
            || !source.pack_sizes.is_empty()
        {
            return Err(snapshot_error("legacy Lobby contains generated cards"));
        }
        result.created_at = source.created_at;
        result.updated_at = source.updated_at;
        result.fifo_mut()?.last_now_ms = context.now_ms;
        if !source.connected_seats.is_empty() {
            result.connected_seats = source.connected_seats.clone();
        }
        result.validate_persisted_snapshot()?;
        return Ok(result);
    }
    let mut inventory = BTreeMap::new();
    for card in source
        .packs_by_seat
        .iter()
        .flatten()
        .flat_map(|pack| &pack.0)
        .chain(
            source
                .current_pack
                .iter()
                .flatten()
                .flat_map(|pack| &pack.0),
        )
        .chain(source.pools.iter().flatten())
    {
        if !valid_draft_id(&card.instance_id)
            || inventory
                .insert(card.instance_id.clone(), card.clone())
                .is_some()
        {
            return Err(snapshot_error("legacy duplicate/invalid physical id"));
        }
    }
    let provenance = match context.provenance {
        Some(packs) => packs,
        None => recover_legacy_provenance(source, &inventory)?,
    };
    {
        let fifo = result.fifo_mut()?;
        for pack in provenance {
            for id in &pack.original_card_ids {
                let card = inventory
                    .get(id)
                    .ok_or_else(|| snapshot_error("legacy evidence contains absent card"))?;
                if fifo
                    .cards
                    .insert(
                        id.clone(),
                        DraftCardProvenance {
                            pack_id: pack.pack_id,
                            card: card.clone(),
                        },
                    )
                    .is_some()
                {
                    return Err(snapshot_error("legacy evidence duplicates card"));
                }
            }
            if fifo.packs.insert(pack.pack_id, pack).is_some() {
                return Err(snapshot_error("legacy evidence duplicates pack"));
            }
        }
        if fifo.cards.len() != inventory.len() {
            return Err(snapshot_error("legacy evidence omits card"));
        }
        fifo.last_now_ms = context.now_ms;
    }
    // Complete inventory determines each original size. Historical scalars are
    // checks against that evidence; a seat-zero Chaos size cannot replace it.
    result.pack_sizes = (0..source.config.pack_count)
        .map(|round| {
            result
                .fifo_ref()?
                .packs
                .get(&DraftPackId(
                    u32::from(round) * u32::from(source.config.pod_size),
                ))
                .map(|pack| pack.original_size)
                .ok_or_else(|| snapshot_error("legacy provenance missing coordinate"))
        })
        .collect::<Result<_, _>>()?;
    if !source.pack_sizes.is_empty() && source.pack_sizes != result.pack_sizes {
        return Err(snapshot_error("legacy size evidence contradicts snapshot"));
    }
    let chaos = matches!(
        source.config.source,
        DraftSource::Set {
            layout: SetLayout::Chaos { .. }
        }
    );
    if !chaos
        && result
            .fifo_ref()?
            .packs
            .values()
            .any(|pack| pack.original_size != source.cards_in_pack(pack.round))
    {
        return Err(snapshot_error(
            "legacy original size contradicts uniform source",
        ));
    }
    result.pools = source.pools.clone();
    result.packs_by_seat = source.packs_by_seat.clone();
    result.submitted_decks = source.submitted_decks.clone();
    result.match_records = source.match_records.clone();
    result.pairings = source.pairings.clone();
    result.current_round = source.current_round;
    result.created_at = source.created_at;
    result.updated_at = source.updated_at;
    if !source.connected_seats.is_empty() {
        result.connected_seats = source.connected_seats.clone();
    }
    result.status = source.status;
    result.current_pack_number = source.current_pack_number;
    result.pass_direction = source.pass_direction;
    let active = match source.status {
        DraftStatus::Drafting => true,
        DraftStatus::Paused => {
            if context.paused.map(|paused| paused.phase) != Some(DraftActivePhase::Drafting) {
                return Err(snapshot_error("legacy paused phase is unknown"));
            }
            true
        }
        DraftStatus::Lobby | DraftStatus::Review => {
            return Err(snapshot_error("invalid legacy upgrade status"))
        }
        DraftStatus::Deckbuilding
        | DraftStatus::Pairing
        | DraftStatus::MatchInProgress
        | DraftStatus::RoundComplete
        | DraftStatus::Complete
        | DraftStatus::Abandoned => false,
    };
    if !active
        && (source
            .current_pack
            .iter()
            .any(|pack| pack.as_ref().is_some_and(|pack| !pack.0.is_empty()))
            || source.packs_by_seat.iter().any(|packs| !packs.is_empty()))
    {
        return Err(snapshot_error("legacy postdraft still owns live packs"));
    }
    let derived_progress = context.progress.is_none();
    let progress = match context.progress {
        Some(progress) if progress.len() == count => progress,
        Some(_) => return Err(snapshot_error("legacy progress dimensions")),
        None => {
            if chaos || inventory.values().any(|card| card.draft_effect.is_some()) {
                return Err(snapshot_error(
                    "legacy sparse/effect progress requires retained evidence",
                ));
            }
            let procedure = source.kind.procedure();
            let completed_rounds = source.current_pack_number.min(source.config.pack_count);
            let prior: u64 = (0..completed_rounds)
                .map(|round| u64::from(procedure.pick_steps_per_pack(source.cards_in_pack(round))))
                .sum();
            (0..source.config.pod_size)
                .map(|seat| {
                    let step = if active {
                        u64::from(source.pick_number)
                            + u64::from(source.seats_picked_this_round.get(seat))
                    } else {
                        0
                    };
                    LegacySeatProgress {
                        total: prior + step,
                        round: if active {
                            step
                        } else {
                            u64::from(procedure.pick_steps_per_pack(
                                source.cards_in_pack(source.config.pack_count - 1),
                            ))
                        },
                    }
                })
                .collect()
        }
    };
    if source.seats_picked_this_round.is_empty()
        && active
        && (source.pick_number != 0
            || source.current_pack_number != 0
            || source.pools.iter().any(|pool| !pool.is_empty()))
    {
        return Err(snapshot_error("missing legacy bitmap is ambiguous"));
    }
    for (seat, evidence) in progress.iter().enumerate() {
        if evidence.round > evidence.total || evidence.total > inventory.len() as u64 {
            return Err(snapshot_error("invalid legacy progress evidence"));
        }
        if derived_progress && active {
            let expected_pool = (0..source.current_pack_number)
                .map(|round| usize::from(source.cards_in_pack(round)))
                .sum::<usize>()
                + (usize::from(source.pick_number)
                    + usize::from(source.seats_picked_this_round.get(seat as u8)))
                    * usize::from(source.kind.procedure().cards_per_pick);
            if source.pools[seat].len() != expected_pool {
                return Err(snapshot_error(
                    "legacy skipped/singleton progress needs evidence",
                ));
            }
        }
        let state = &mut result.fifo_mut()?.seats[seat];
        state.completed_steps = evidence.total;
        state.round_completed_steps = evidence.round;
        state.generation = evidence.total;
    }
    if active {
        if source.current_pack_number >= source.config.pack_count {
            return Err(snapshot_error("legacy live round out of bounds"));
        }
        let mut pending = Vec::new();
        let mut passed = Vec::new();
        for seat in 0..source.config.pod_size {
            let Some(pack) = source.current_pack[usize::from(seat)]
                .as_ref()
                .filter(|pack| !pack.0.is_empty())
            else {
                continue;
            };
            let stored_origin = source
                .current_pack_origins
                .get(usize::from(seat))
                .copied()
                .flatten();
            let inferred: HashSet<_> = pack
                .0
                .iter()
                .filter(|card| card.draft_effect.is_none())
                .map(|card| {
                    result.fifo.as_ref().expect("initialized").cards[&card.instance_id].pack_id
                })
                .collect();
            let pack_id = match stored_origin {
                Some(origin) if origin < source.config.pod_size => DraftPackId(
                    u32::from(source.current_pack_number) * u32::from(source.config.pod_size)
                        + u32::from(origin),
                ),
                Some(_) => return Err(snapshot_error("legacy origin out of bounds")),
                None if inferred.len() == 1 => *inferred.iter().next().expect("one origin"),
                None => return Err(snapshot_error("legacy live pack origin is ambiguous")),
            };
            let original = result
                .fifo_ref()?
                .packs
                .get(&pack_id)
                .ok_or_else(|| snapshot_error("unknown legacy current origin"))?
                .clone();
            for card in &pack.0 {
                if result.fifo_ref()?.cards[&card.instance_id].pack_id != pack_id {
                    if card.draft_effect != Some(engine::types::card::DraftEffect::AdditionalPick) {
                        return Err(snapshot_error("legacy current origin contradicts cards"));
                    }
                    result
                        .fifo_mut()?
                        .returned_effects
                        .insert(card.instance_id.clone(), pack_id);
                }
            }
            let queued = QueuedDraftPack {
                pack_id,
                opening_seat: original.opening_seat,
                round: original.round,
                original_size: original.original_size,
                pack: pack.clone(),
            };
            if source.seats_picked_this_round.get(seat) {
                passed.push((
                    source
                        .pass_direction
                        .next_seat(seat, source.config.pod_size),
                    queued,
                ));
            } else {
                pending.push((seat, queued));
            }
        }
        let pending_seats: HashSet<_> = pending.iter().map(|(seat, _)| *seat).collect();
        for (seat, pack) in pending.into_iter().chain(passed) {
            result.fifo_mut()?.seats[usize::from(seat)]
                .queue
                .push_back(pack);
        }
        result.status = DraftStatus::Drafting;
        crate::clock::reconcile_prompts(&mut result, context.now_ms)?;
        for seat in pending_seats {
            let policy = result.config.clock_policy.pick;
            let prompt = result.fifo_mut()?.seats[usize::from(seat)]
                .prompt
                .as_mut()
                .expect("pending head");
            if policy != PickClockPolicy::Off {
                let state = context
                    .pending_clock
                    .ok_or_else(|| snapshot_error("legacy remaining clock is unknown"))?;
                prompt.clock.as_mut().expect("timed head").state = match (source.status, state) {
                    (DraftStatus::Drafting, DraftClockState::Running { .. })
                    | (DraftStatus::Paused, DraftClockState::Frozen { .. }) => state,
                    _ => return Err(snapshot_error("legacy clock evidence/status mismatch")),
                };
            } else if context.pending_clock.is_some() {
                return Err(snapshot_error(
                    "legacy Off clock contradicts timer evidence",
                ));
            }
        }
        if source.status == DraftStatus::Paused {
            // Pending clocks already contain their retained frozen interval;
            // newly exposed heads freeze their newly issued full duration.
            for seat in &mut result.fifo_mut()?.seats {
                if let Some(clock) = seat
                    .prompt
                    .as_mut()
                    .and_then(|prompt| prompt.clock.as_mut())
                {
                    if let DraftClockState::Running { deadline_ms } = clock.state {
                        clock.state = DraftClockState::Frozen {
                            remaining_ms: deadline_ms.saturating_sub(context.now_ms),
                        };
                    }
                }
            }
            result.fifo_mut()?.paused = context.paused;
            result.status = DraftStatus::Paused;
        } else if result
            .fifo_ref()?
            .seats
            .iter()
            .all(|seat| seat.queue.is_empty())
        {
            finish_fifo_round(&mut result, context.now_ms)?;
        }
    } else {
        result.current_pack_number = result.config.pack_count;
    }
    result.validate_persisted_snapshot()?;
    Ok(result)
}

fn recover_legacy_provenance(
    source: &DraftSession,
    inventory: &BTreeMap<String, DraftCardInstance>,
) -> Result<Vec<DraftPackProvenance>, DraftError> {
    let mut groups: BTreeMap<(u8, u8), BTreeMap<u8, String>> = BTreeMap::new();
    for id in inventory.keys() {
        // Only the historical in-tree generator shape: prefix-seat-round-card.
        // Splitting from the right preserves hyphenated source prefixes.
        let mut parts = id.rsplitn(4, '-');
        let ordinal = parts
            .next()
            .and_then(|part| part.parse::<u8>().ok())
            .ok_or_else(|| snapshot_error("custom legacy ids require provenance"))?;
        let round = parts
            .next()
            .and_then(|part| part.parse::<u8>().ok())
            .ok_or_else(|| snapshot_error("custom legacy ids require provenance"))?;
        let seat = parts
            .next()
            .and_then(|part| part.parse::<u8>().ok())
            .ok_or_else(|| snapshot_error("custom legacy ids require provenance"))?;
        let prefix = parts
            .next()
            .ok_or_else(|| snapshot_error("legacy physical prefix missing"))?;
        let expected = match &source.config.source {
            DraftSource::Cube { .. } => "cube".to_string(),
            DraftSource::Set { .. } => source.config.source.set_code_for_seat_and_pack(seat, round),
        };
        if seat >= source.config.pod_size
            || round >= source.config.pack_count
            || !prefix.eq_ignore_ascii_case(&expected)
            || groups
                .entry((round, seat))
                .or_default()
                .insert(ordinal, id.clone())
                .is_some()
        {
            return Err(snapshot_error(
                "legacy physical coordinates contradict source",
            ));
        }
    }
    if groups.len() != usize::from(source.config.pod_size) * usize::from(source.config.pack_count) {
        return Err(snapshot_error(
            "legacy original pack inventory is incomplete",
        ));
    }
    groups
        .into_iter()
        .map(|((round, seat), ids)| {
            let size = u8::try_from(ids.len())
                .ok()
                .filter(|size| *size > 0)
                .ok_or_else(|| snapshot_error("legacy pack size invalid"))?;
            if ids.keys().copied().ne(0..size) {
                return Err(snapshot_error("legacy original ordinals are incomplete"));
            }
            Ok(DraftPackProvenance {
                pack_id: DraftPackId(
                    u32::from(round) * u32::from(source.config.pod_size) + u32::from(seat),
                ),
                opening_seat: seat,
                round,
                original_size: size,
                original_card_ids: ids.into_values().collect(),
            })
        })
        .collect()
}

/// Map seat index to PlayerId.
fn seat_player_id(session: &DraftSession, seat: u8) -> PlayerId {
    match &session.seats[seat as usize] {
        DraftSeat::Human { player_id, .. } => *player_id,
        DraftSeat::Bot { .. } => PlayerId(seat),
    }
}

/// Ensure a match record exists for the player, returning a mutable reference.
fn ensure_match_record(
    records: &mut HashMap<PlayerId, DraftMatchRecord>,
    player: PlayerId,
) -> &mut DraftMatchRecord {
    records.entry(player).or_insert(DraftMatchRecord {
        player,
        wins: 0,
        losses: 0,
        draws: 0,
        match_wins: 0,
        match_losses: 0,
    })
}

/// Swiss round count for an 8-player pod.
const SWISS_ROUNDS: u8 = 3;

fn apply_generate_pairings(session: &mut DraftSession) -> Result<Vec<DraftDelta>, DraftError> {
    // Guard: valid status for pairing generation
    let valid = matches!(
        session.status,
        DraftStatus::Deckbuilding | DraftStatus::Pairing | DraftStatus::RoundComplete
    );
    if !valid {
        return Err(DraftError::InvalidTransition {
            from: session.status,
            action: "GeneratePairings".to_string(),
        });
    }
    let procedure = session.kind.procedure();
    if procedure.post_draft_play != PostDraftPlay::TournamentPairings {
        return Err(DraftError::InvalidTransition {
            from: session.status,
            action: "GeneratePairings".to_string(),
        });
    }
    if !procedure.allows_pod_size(session.config.tournament_format, session.seats.len() as u8) {
        return Err(DraftError::UnsupportedTournamentSize {
            format: session.config.tournament_format,
            required: *procedure
                .allowed_pod_size_range(session.config.tournament_format)
                .start(),
            actual: session.seats.len() as u8,
        });
    }
    // Single authority. The round is derived, never supplied, so the old
    // `round != current_round + 1` guard is unreachable and is gone.
    let round = session.next_pairing_round();

    let mut rng =
        ChaCha20Rng::seed_from_u64(session.config.rng_seed ^ (round as u64 * 0xDEAD_BEEF));

    let (new_pairings, swiss_bye) = match session.config.tournament_format {
        TournamentFormat::Swiss => generate_swiss_pairings(session, round, &mut rng),
        TournamentFormat::SingleElimination => (generate_se_pairings(session, round), None),
    };

    for p in &new_pairings {
        session.pairings.push(p.clone());
    }
    // A Swiss bye counts as a match win for the unpaired player; without this credit an
    // odd-pod bye scores nothing and Swiss standings (sorted by match_wins) are wrong.
    if let Some(bye) = swiss_bye {
        ensure_match_record(&mut session.match_records, bye).match_wins += 1;
    }
    session.status = DraftStatus::MatchInProgress;
    session.current_round = round;

    Ok(vec![
        DraftDelta::PairingsGenerated { round },
        DraftDelta::TransitionedTo {
            status: DraftStatus::MatchInProgress,
        },
    ])
}

/// Backtracking search for a perfect matching of `pool` in standings order.
///
/// The first unpaired player tries partners in pool order (same-bracket
/// first, since the pool is flattened bracket-by-bracket); a dead end
/// backtracks instead of settling for a rematch. With `allow_rematch: false`
/// it succeeds iff a rematch-free perfect matching exists; with `true` it is
/// an always-succeeding first-fit (even pool). `prior` holds both
/// orientations of every earlier pairing. Recursion depth is bounded by the
/// pod size (≤ 8 seats → ≤ 4 frames), not by game input.
fn pair_pool_avoiding_rematches(
    pool: &[PlayerId],
    prior: &HashSet<(PlayerId, PlayerId)>,
    allow_rematch: bool,
    out: &mut Vec<(PlayerId, PlayerId)>,
) -> bool {
    let Some((&first, candidates)) = pool.split_first() else {
        return true;
    };
    for (i, &partner) in candidates.iter().enumerate() {
        if !allow_rematch && prior.contains(&(first, partner)) {
            continue;
        }
        let mut rest: Vec<PlayerId> = Vec::with_capacity(candidates.len() - 1);
        rest.extend_from_slice(&candidates[..i]);
        rest.extend_from_slice(&candidates[i + 1..]);
        out.push((first, partner));
        if pair_pool_avoiding_rematches(&rest, prior, allow_rematch, out) {
            return true;
        }
        out.pop();
    }
    false
}

/// Returns the round's pairings plus the bye player, if any. An odd pod leaves one player
/// unpaired; in Swiss that player takes a bye, which counts as a match win — the caller
/// credits it (`Some(pid)`). `None` when every player was paired.
fn generate_swiss_pairings(
    session: &DraftSession,
    round: u8,
    rng: &mut ChaCha20Rng,
) -> (Vec<DraftPairing>, Option<PlayerId>) {
    let seat_indices: Vec<u8> = session
        .seats
        .iter()
        .enumerate()
        .map(|(i, _)| i as u8)
        .collect();

    // Build player IDs and their match records
    let mut players_with_wins: Vec<(PlayerId, u8, u8)> = seat_indices
        .iter()
        .map(|&seat| {
            let pid = seat_player_id(session, seat);
            let record = session.match_records.get(&pid);
            let wins = record.map_or(0, |r| r.match_wins);
            (pid, wins, seat)
        })
        .collect();

    // Sort by match_wins descending to form brackets
    players_with_wins.sort_by_key(|p| std::cmp::Reverse(p.1));

    // Group by win count
    let mut brackets: Vec<Vec<(PlayerId, u8)>> = Vec::new();
    let mut current_wins = None;
    for (pid, wins, seat) in &players_with_wins {
        if current_wins != Some(*wins) {
            brackets.push(Vec::new());
            current_wins = Some(*wins);
        }
        brackets.last_mut().unwrap().push((*pid, *seat));
    }

    // Shuffle within each bracket
    for bracket in &mut brackets {
        bracket.shuffle(rng);
    }

    // Collect all prior opponent pairs for rematch avoidance
    let prior_pairs: HashSet<(PlayerId, PlayerId)> = session
        .pairings
        .iter()
        .flat_map(|p| [(p.players[0], p.players[1]), (p.players[1], p.players[0])])
        .collect();

    // Flatten the shuffled brackets into standings order. Partners are tried
    // in this order, so same-bracket pairings are still preferred — but a
    // dead end now backtracks instead of accepting an avoidable rematch
    // (the old head-first greedy's `unwrap_or(0)` paired a 4-pod's round 3
    // as two rematches even though the round-robin completion existed).
    let pool: Vec<PlayerId> = brackets
        .iter()
        .flat_map(|bracket| bracket.iter().map(|(pid, _)| *pid))
        .collect();

    let mut paired: Vec<(PlayerId, PlayerId)> = Vec::new();
    let mut bye: Option<PlayerId> = None;

    if pool.len().is_multiple_of(2) {
        if !pair_pool_avoiding_rematches(&pool, &prior_pairs, false, &mut paired) {
            // No rematch-free perfect matching exists (e.g. a 2-player pod
            // from round 2 on) — admit rematches; first-fit always succeeds
            // on an even pool.
            paired.clear();
            pair_pool_avoiding_rematches(&pool, &prior_pairs, true, &mut paired);
        }
    } else {
        // Odd pod: the bye goes as far down the standings as a rematch-free
        // matching of the remainder allows. Only if no candidate admits one
        // does the bottom seat take the bye and the rest pair with rematches.
        // The bye is reported to the caller so it can be credited as a
        // match win.
        for idx in (0..pool.len()).rev() {
            let mut rest = pool.clone();
            let cand = rest.remove(idx);
            paired.clear();
            if pair_pool_avoiding_rematches(&rest, &prior_pairs, false, &mut paired) {
                bye = Some(cand);
                break;
            }
        }
        if bye.is_none() {
            let mut rest = pool.clone();
            let cand = rest.pop().expect("odd pool is non-empty");
            paired.clear();
            pair_pool_avoiding_rematches(&rest, &prior_pairs, true, &mut paired);
            bye = Some(cand);
        }
    }

    // Generate DraftPairing structs
    let pairings = paired
        .iter()
        .enumerate()
        .map(|(table, (p1, p2))| DraftPairing {
            round,
            table: table as u8,
            players: [*p1, *p2],
            match_id: format!("r{round}-t{table}"),
            status: PairingStatus::Pending,
            winner: None,
        })
        .collect();

    (pairings, bye)
}

fn generate_se_pairings(session: &DraftSession, round: u8) -> Vec<DraftPairing> {
    if round == 1 {
        // Standard seeded bracket: highest seed against lowest, inward. This is
        // MTR bracket policy, not a Comprehensive Rules concept -- there is
        // deliberately no CR citation here.
        //
        // Reproduces the previous hardcoded `[(0, 7), (1, 6), (2, 5), (3, 4)]`
        // EXACTLY at `n == 8`, and yields `[(0, 3), (1, 2)]` at `n == 4`, which
        // is what a 4-seat single-elimination pod needs. The old literal
        // panicked below eight seats.
        //
        // An odd `n` would drop the middle seat, and that is unreachable:
        // `allowed_pod_size_range` forces `pod_size == max_pod_size` under
        // `SingleElimination`; the only `TournamentPairings` kinds are
        // Premier / Traditional / Sealed / Winston (Quick and CommanderDraft
        // are `CompleteImmediately`); their max pod sizes are 8, 8, 8, 4, all
        // even; and `apply_generate_pairings` guards `seats.len()` against that
        // same range.
        let n = session.seats.len() as u8;
        let bracket_pairs: Vec<(u8, u8)> = (0..n / 2).map(|i| (i, n - 1 - i)).collect();
        bracket_pairs
            .iter()
            .enumerate()
            .map(|(table, (a, b))| {
                let p1 = seat_player_id(session, *a);
                let p2 = seat_player_id(session, *b);
                DraftPairing {
                    round,
                    table: table as u8,
                    players: [p1, p2],
                    match_id: format!("r{round}-t{table}"),
                    status: PairingStatus::Pending,
                    winner: None,
                }
            })
            .collect()
    } else {
        // Pair winners of adjacent matches from the previous round
        let prev_round = round - 1;
        let prev_pairings: Vec<&DraftPairing> = session
            .pairings
            .iter()
            .filter(|p| p.round == prev_round && p.status == PairingStatus::Complete)
            .collect();

        let winners: Vec<PlayerId> = prev_pairings
            .iter()
            .filter_map(|p| p.result_winner(&session.match_records))
            .collect();

        // Pair adjacent winners
        winners
            .chunks(2)
            .enumerate()
            .filter_map(|(table, chunk)| {
                if chunk.len() == 2 {
                    Some(DraftPairing {
                        round,
                        table: table as u8,
                        players: [chunk[0], chunk[1]],
                        match_id: format!("r{round}-t{table}"),
                        status: PairingStatus::Pending,
                        winner: None,
                    })
                } else {
                    None
                }
            })
            .collect()
    }
}

fn apply_match_record_result(
    records: &mut HashMap<PlayerId, DraftMatchRecord>,
    players: [PlayerId; 2],
    winner: Option<PlayerId>,
) {
    match winner {
        Some(winner_pid) => {
            let loser_pid = if players[0] == winner_pid {
                players[1]
            } else {
                players[0]
            };
            ensure_match_record(records, winner_pid).match_wins += 1;
            ensure_match_record(records, winner_pid).wins += 1;
            ensure_match_record(records, loser_pid).match_losses += 1;
            ensure_match_record(records, loser_pid).losses += 1;
        }
        None => {
            for pid in players {
                ensure_match_record(records, pid).draws += 1;
            }
        }
    }
}

fn undo_match_record_result(
    records: &mut HashMap<PlayerId, DraftMatchRecord>,
    players: [PlayerId; 2],
    winner: Option<PlayerId>,
) {
    match winner {
        Some(winner_pid) => {
            let loser_pid = if players[0] == winner_pid {
                players[1]
            } else {
                players[0]
            };
            if let Some(record) = records.get_mut(&winner_pid) {
                record.match_wins = record.match_wins.saturating_sub(1);
                record.wins = record.wins.saturating_sub(1);
            }
            if let Some(record) = records.get_mut(&loser_pid) {
                record.match_losses = record.match_losses.saturating_sub(1);
                record.losses = record.losses.saturating_sub(1);
            }
        }
        None => {
            for pid in players {
                if let Some(record) = records.get_mut(&pid) {
                    record.draws = record.draws.saturating_sub(1);
                }
            }
        }
    }
}

fn apply_report_match_result(
    session: &mut DraftSession,
    match_id: String,
    winner_seat: Option<u8>,
) -> Result<Vec<DraftDelta>, DraftError> {
    let pairing_idx = session.match_result_admission(&match_id, winner_seat)?;

    let players = session.pairings[pairing_idx].players;
    let previous_status = session.pairings[pairing_idx].status;
    let previous_winner = session.pairings[pairing_idx].result_winner(&session.match_records);
    let winner_pid = winner_seat.map(|winner| seat_player_id(session, winner));

    if previous_status == PairingStatus::Complete {
        undo_match_record_result(&mut session.match_records, players, previous_winner);
    }

    session.pairings[pairing_idx].status = PairingStatus::Complete;
    session.pairings[pairing_idx].winner = winner_pid;
    apply_match_record_result(&mut session.match_records, players, winner_pid);

    let mut deltas = vec![DraftDelta::MatchResultRecorded {
        match_id,
        winner_seat,
    }];

    // Check if all pairings for the current round are complete
    let current_round = session.current_round;
    let all_complete = session
        .pairings
        .iter()
        .filter(|p| p.round == current_round)
        .all(|p| p.status == PairingStatus::Complete);

    if all_complete {
        // Determine if tournament is over
        let tournament_over = match session.config.tournament_format {
            TournamentFormat::Swiss => current_round >= SWISS_ROUNDS,
            TournamentFormat::SingleElimination => {
                // SE is over when only 1 player remains (round 3 for 8 players)
                let round_pairings: Vec<_> = session
                    .pairings
                    .iter()
                    .filter(|p| p.round == current_round)
                    .collect();
                round_pairings.len() == 1 // Final match
            }
        };

        if tournament_over {
            session.status = DraftStatus::Complete;
            deltas.push(DraftDelta::TransitionedTo {
                status: DraftStatus::Complete,
            });
        } else {
            session.status = DraftStatus::RoundComplete;
            deltas.push(DraftDelta::TransitionedTo {
                status: DraftStatus::RoundComplete,
            });
        }
    }

    Ok(deltas)
}

fn apply_advance_round(session: &mut DraftSession) -> Result<Vec<DraftDelta>, DraftError> {
    let new_round = session.advance_round_admission()?;
    session.status = DraftStatus::Pairing;

    Ok(vec![DraftDelta::RoundAdvanced { new_round }])
}

fn apply_replace_seat_with_bot(
    session: &mut DraftSession,
    seat: u8,
    name: Option<String>,
) -> Result<Vec<DraftDelta>, DraftError> {
    session.replace_seat_admission(seat)?;

    // NO distribution dispatch here, deliberately. A shared-stack pod admits a
    // bot seat exactly as every other distribution does: the seat is driven by
    // `draft_wasm::resolve_shared_stack_bot_turns`, whose decisions go through
    // `shared_stack::refusal_for` like any seat's. The refusal this arm used to
    // return (`SharedStackRequiresHumanSeats`) is gone, so a mid-draft swap is
    // no longer the seam a start-time guard had to be defended at.
    session.seats[seat as usize] = DraftSeat::Bot {
        name: name.unwrap_or_else(|| format!("Seat {}", seat + 1)),
    };

    let mut deltas = vec![DraftDelta::SeatReplacedWithBot { seat }];
    // A bot seat submits no deck, so replacing the last human yet to submit
    // completes deckbuilding exactly as that human's own submission would.
    if session.status == DraftStatus::Deckbuilding {
        complete_deckbuilding_if_every_human_submitted(session, &mut deltas);
    }
    Ok(deltas)
}

/// Mark a human seat as connected or disconnected. The new flag becomes the
/// authoritative source for `DraftPlayerView.seats[*].connected` via
/// [`crate::view::filter_for_player`]. Bot seats reject — flipping a bot
/// connection bit is nonsensical (bots are always connected by construction).
fn apply_set_seat_connected(
    session: &mut DraftSession,
    seat: u8,
    connected: bool,
) -> Result<Vec<DraftDelta>, DraftError> {
    let pod_size = session.seats.len() as u8;
    if seat >= pod_size {
        return Err(DraftError::SeatOutOfRange { seat, pod_size });
    }
    if matches!(session.seats[seat as usize], DraftSeat::Bot { .. }) {
        return Err(DraftError::SeatIsBot { seat });
    }
    session.connected_seats.ensure_len(pod_size, true);
    session.connected_seats.set(seat, connected);
    Ok(vec![DraftDelta::SeatConnectionChanged { seat, connected }])
}

/// Deals every seat's boosters from `rng` and latches the source's original
/// pool, which games launched from this draft open boosters from (see
/// `DraftSession::booster_pack_pool_for_game`). Both StartDraft flows deal here.
fn generate_start_packs(
    session: &mut DraftSession,
    source: &dyn PackSource,
    rng: &mut dyn rand::RngCore,
    seat_count: u8,
) -> Result<Vec<Vec<DraftPack>>, DraftError> {
    let packs = source.generate_packs(rng, &session.config, seat_count)?;
    session.booster_pack_pool = source.booster_pack_pool();
    Ok(packs)
}

fn apply_start_draft(
    session: &mut DraftSession,
    pack_source: Option<&dyn PackSource>,
) -> Result<Vec<DraftDelta>, DraftError> {
    session.start_draft_admission()?;

    let seat_count = session.seats.len() as u8;
    let procedure = session.kind.procedure();

    if let DraftSource::Set { layout } = &session.config.source {
        layout
            .validate_for_draft(seat_count, session.config.pack_count)
            .map_err(|reason| DraftError::InvalidPackSequence { reason })?;
    }
    // The procedure's own verdict on the source shape, asked before anything is
    // generated or dealt. `validate_for_draft` above checks a layout against the
    // pod's dimensions; this checks it against the distribution that will consume
    // it, which is a question no layout can answer about itself.
    procedure.validate_source(&session.config.source)?;

    // The kind's seat-count admission; see DraftKind::admit_pod_size.
    session.kind.admit_pod_size(
        &session.config.source,
        session.config.tournament_format,
        seat_count,
        AdmissionContext::Configuration,
    )?;
    // The session's kind and its configuration's kind must agree on how packs
    // reach the seats; a mismatched pair is a corrupt configuration. Testing the
    // two distributions for disagreement is equivalent to the previous pair of
    // `== DraftKind::Sealed` tests *because* Sealed is currently the only
    // `AllAtOnce` kind, so "exactly one is Sealed" is "the distributions differ".
    // Stating the invariant once, rather than enumerating the pairs that violate
    // it, leaves the match below exhaustive over a single axis: a new
    // `PackDistribution` is an `E0004` here with exactly one arm to decide.
    if procedure.distribution != session.config.kind.procedure().distribution {
        return Err(DraftError::InvalidSealedConfiguration {
            reason: "session kind does not match configuration".to_string(),
        });
    }
    match procedure.distribution {
        PackDistribution::AllAtOnce => {
            session.kind.admit_all_at_once(
                &session.config,
                Some(&session.set_code),
                AdmissionContext::Configuration,
            )?;
        }
        PackDistribution::SharedStackPiles { pile_count } => {
            // A distribution that deals no piles has no turn to take: refused
            // HERE, in the pre-flight arm beside the pack-count and deck-size
            // refusals, so nothing is generated or dealt before the answer is
            // known. Unreachable for `Winston` (`pile_count: 3`); it is the
            // next `SharedStackPiles` row that would otherwise reach
            // `inspected[0] = piles[0].len()` below with an empty `piles` and
            // panic inside `StartDraft`.
            shared_stack::piles_needed(pile_count)?;
            // NO seat scan here, deliberately. A shared-stack pod admits BOT
            // SEATS: a bot's turn is driven by
            // `draft_wasm::resolve_shared_stack_bot_turns`, which reads only
            // `view::filter_for_player`'s projection and submits ordinary
            // `DraftAction::SharedStackDecision`s through
            // `shared_stack::refusal_for`. There is therefore no seat-composition
            // rule left to enforce at start time, and the `human_seats` scalar
            // (`2` for Winston) is a per-kind default rather than an authority --
            // see `DraftProcedure::human_seats`.
            if session.config.pack_count != procedure.packs_per_player
                || session.config.min_deck_size != procedure.min_deck_size
            {
                return Err(DraftError::InvalidSharedStackConfiguration {
                    reason: format!(
                        "shared-stack drafts require {} packs per seat and a {}-card minimum deck",
                        procedure.packs_per_player, procedure.min_deck_size
                    ),
                });
            }
        }
        PackDistribution::PickAndPass => {}
    }

    let pack_source = pack_source.expect("StartDraft requires a PackSource");
    let pod_size = seat_count;
    let mut rng = ChaCha20Rng::seed_from_u64(session.config.rng_seed);

    let all_packs = generate_start_packs(session, pack_source, &mut rng, pod_size)?;

    // Record the shape of the boosters the source actually produced, in pack
    // order. Every seat opens the same set in the same pack round, so seat 0's
    // packs describe the session. Both distributions consume `all_packs` below,
    // and picking mutates the packs from there on, so this is the only moment
    // the original sizes are observable.
    session.pack_sizes = all_packs
        .first()
        .map(|seat_packs| {
            seat_packs
                .iter()
                .map(|pack| u8::try_from(pack.0.len()).unwrap_or(u8::MAX))
                .collect()
        })
        .unwrap_or_default();

    match procedure.distribution {
        // Every pack goes straight to its own seat; there is no pick step, so
        // the event opens directly in deckbuilding.
        PackDistribution::AllAtOnce => {
            let packs_per_seat = usize::from(procedure.packs_per_player);
            if all_packs.len() != session.seats.len()
                || all_packs.iter().any(|packs| packs.len() != packs_per_seat)
            {
                return Err(DraftError::InvalidSealedConfiguration {
                    reason: "pack source did not generate six packs per seat".to_string(),
                });
            }
            let pools = all_packs
                .into_iter()
                .map(|packs| packs.into_iter().flat_map(|pack| pack.0).collect())
                .collect();
            session.pools = pools;
            session.current_pack.fill(None);
            session.current_pack_origins.fill(None);
            session.packs_by_seat.iter_mut().for_each(Vec::clear);
            session.status = DraftStatus::Deckbuilding;
            return Ok(vec![
                DraftDelta::DraftStarted,
                DraftDelta::TransitionedTo {
                    status: DraftStatus::Deckbuilding,
                },
            ]);
        }
        // Every pack is opened without looking at the contents and shuffled
        // into one shared face-down main stack, which is then dealt through
        // `pile_count` take-or-decline piles. WotC "Casual Formats": "the two
        // players each supply three booster packs, which they open without
        // looking at the contents". No CR -- see
        // `PackDistribution::SharedStackPiles`.
        PackDistribution::SharedStackPiles { pile_count } => {
            let packs_per_seat = usize::from(procedure.packs_per_player);
            if all_packs.len() != session.seats.len()
                || all_packs.iter().any(|packs| packs.len() != packs_per_seat)
            {
                return Err(DraftError::InvalidSharedStackConfiguration {
                    reason: format!("pack source did not generate {packs_per_seat} packs per seat"),
                });
            }
            // Seat-major, then pack-major, then index order. Deterministic and
            // RNG-free: the shuffle below is what makes the stack unpredictable,
            // so the flatten order must not be a second source of entropy.
            let mut main_stack: Vec<DraftCardInstance> = all_packs
                .into_iter()
                .flat_map(|seat_packs| seat_packs.into_iter().flat_map(|pack| pack.0))
                .collect();
            // The same single authority the pre-flight arm above already
            // asked, so the `piles[0]` indexing below rests on a refusal
            // rather than on a comment.
            let piles_needed = shared_stack::piles_needed(pile_count)?;
            if main_stack.len() < piles_needed {
                return Err(DraftError::InsufficientCards {
                    available: main_stack.len(),
                    required: piles_needed,
                });
            }

            // THE STREAM'S CONSUMPTION ORDER IS PART OF THE CONTRACT, because
            // three draws share one `ChaCha20Rng`: `generate_packs` above, then
            // the shuffle, then the starting-seat draw. SWAPPING THE LAST TWO
            // changes both the stack order and the starting seat for a given
            // seed, which is why `same_seed_yields_same_stack_and_starting_seat`
            // pins a golden pair rather than only asserting determinism.
            main_stack.shuffle(&mut rng);
            let starting_seat = rng.random_range(0..seat_count);

            // The LAST element is the top, so seeding pile `i` in ascending `i`
            // is "deal the top card onto each pile in turn".
            let mut piles: Vec<Vec<DraftCardInstance>> = vec![Vec::new(); piles_needed];
            for pile in piles.iter_mut() {
                pile.push(
                    main_stack
                        .pop()
                        .expect("the stack holds at least `pile_count` cards"),
                );
            }
            let mut inspected = vec![0usize; piles_needed];
            // First write site of the `inspected` contract: at turn start the
            // active seat is looking at pile 0. Index 0 exists because
            // `shared_stack::piles_needed` refused a zero-pile row above, in
            // the pre-flight arm.
            inspected[0] = piles[0].len();

            session.shared_stack = Some(SharedStackState {
                main_stack,
                piles,
                starting_seat,
                active_seat: starting_seat,
                cursor: 0,
                inspected,
                decisions: 0,
                history: Vec::new(),
                forced_draws: vec![None; usize::from(seat_count)],
            });
            session.status = DraftStatus::Drafting;
            return Ok(vec![DraftDelta::DraftStarted]);
        }
        PackDistribution::PickAndPass => {}
    }

    session
        .current_pack_origins
        .resize(usize::from(pod_size), None);
    for (seat, mut seat_packs) in all_packs.into_iter().enumerate() {
        // First pack goes to current_pack, rest go to packs_by_seat
        session.current_pack[seat] = Some(seat_packs.remove(0));
        session.current_pack_origins[seat] = Some(seat as u8);
        session.packs_by_seat[seat] = seat_packs;
    }

    session.status = DraftStatus::Drafting;
    session.pass_direction = PassDirection::for_pack(0);
    session.current_pack_number = 0;
    session.pick_number = 0;
    // Reset per-round pick tracking; `connected_seats` is left intact so any
    // pre-draft disconnects persist into the drafting phase.
    session.seats_picked_this_round = SeatFlags::all_false(pod_size);

    Ok(vec![DraftDelta::DraftStarted])
}

/// CR 903.13e + CR 903.13f(3): the deck-construction concessions this session's
/// booster sets make, LATCHED from `config.source` at session creation and
/// never re-derived from pool contents.
///
/// Pool contents are not evidence of the grant IN EITHER DIRECTION: the
/// CR 903.13e filler cards are themselves PRINTED in the granting sets' draft
/// boosters, so a drafted copy does not prove a grant, and a pool without one
/// does not disprove it. `config.source` carries the only authority
/// CR 903.13e names -- what the DRAFT CONTAINED.
///
/// `pub(crate)`, NOT private: `view.rs`'s two builders call it. It must not
/// become `pub` -- outside draft-core the concessions are consumed from the
/// published view field, never re-derived.
pub(crate) fn session_concessions(session: &DraftSession) -> DraftSetConcessions {
    draft_set_concessions_for(concession_set_codes(session))
}

/// CR 903.13e + CR 903.13f(3): every set whose draft boosters this session
/// CONTAINED, LATCHED from `config.source` at session creation. EMPTY when the
/// rules concede nothing -- a cube (which contains no draft boosters from any
/// set) and every kind outside CR 903.13's scope.
///
/// The single authority for "which sets did this draft contain". Both
/// `session_concessions` above and `view::filter_for_player`'s published
/// `draft_set_codes` read it, so the two can never disagree about a cube.
///
/// Both rules live in CR 903.13, which scopes them to Commander Draft, so every
/// other kind concedes nothing. Both `match`es are wildcard-free: a sixth
/// `DraftKind`, or a third `DraftSource`, must state its answer.
///
/// PLURAL, and that is the rules-correct shape rather than a convenience.
/// CR 903.13e/f condition each grant on whether "the draft contained draft
/// boosters from" a named set, so a multi-set Commander Draft satisfies each
/// named set's condition independently: a CMM+CLB draft concedes The Prismatic
/// Piper AND Faceless One, and grants the CR 903.13f(3) partner ability because
/// it contained Commander Masters boosters. Returning one representative code
/// would drop the other set's grant; returning none would drop both. The union
/// is taken by `draft_set_concessions_for`, which reads containment only -- so
/// pack ORDER, repetition and casing cannot move the answer.
///
/// Distinct, in first-appearance order: a set names its condition once however
/// many boosters it filled. This is a latched list of what the draft contained,
/// not a per-pack sequence -- `DraftSource::set_code_for_pack` owns that axis.
pub(crate) fn concession_set_codes(session: &DraftSession) -> Vec<&str> {
    match session.kind {
        DraftKind::CommanderDraft => match &session.config.source {
            DraftSource::Set { .. } => session.config.source.actual_set_codes(),
            // A cube contains no draft boosters from any set.
            DraftSource::Cube { .. } => Vec::new(),
        },
        // CR 903.13e is scoped to Commander Draft, so every kind outside
        // CR 903.13 concedes nothing -- including `Winston`, which carries no
        // CR section at all.
        DraftKind::Quick
        | DraftKind::Premier
        | DraftKind::Traditional
        | DraftKind::Sealed
        | DraftKind::Winston => Vec::new(),
    }
}

/// CR 702.139a/b: the companion half of deck-submission validation, which needs
/// the card database `apply` does not carry. A submission path that holds one
/// (draft-wasm's host/local/recovered submits) MUST call this before `apply` so
/// an ineligible designation is refused before the reducer mutates and before
/// the draft acknowledges or advances; it reads the session's own
/// `min_deck_size`, the same minimum match admission measures Yorion against.
/// A submission without a companion has nothing to check. The submitted
/// `commanders` are the Commander-deck context (CR 903.11a).
pub fn check_submission_companion(
    session: &DraftSession,
    db: Option<&engine::database::CardDatabase>,
    main_deck: &[String],
    commanders: &[String],
    companion: Option<&str>,
) -> Result<(), DraftError> {
    let Some(companion) = companion else {
        return Ok(());
    };
    // CR 903.3: a kind whose decks require commanders builds Commander decks,
    // so admission measures the companion with the commanders in context.
    let uses_commander = session.kind.procedure().commanders_required > 0;
    validate_companion_eligibility(
        db,
        main_deck,
        commanders,
        uses_commander,
        companion,
        session.config.min_deck_size,
    )
    .map_err(|error| DraftError::ValidationFailed {
        errors: vec![error],
    })
}

/// Project physical copies in selection order, coalescing only adjacent equal
/// annotations within each name's stream.
pub fn project_main_printings<'a>(
    copies: impl IntoIterator<Item = &'a DraftCardInstance>,
) -> Vec<DeckPrinting> {
    let mut rows: Vec<DeckPrinting> = Vec::new();
    let mut last_by_name = HashMap::new();
    for card in copies {
        let name = card.name.as_str();
        let Some(printing) = &card.printing else {
            last_by_name.remove(name);
            continue;
        };
        if let Some(&index) = last_by_name.get(name) {
            let row: &mut DeckPrinting = &mut rows[index];
            if row.printing == *printing {
                row.count += 1;
                continue;
            }
        }
        last_by_name.insert(name, rows.len());
        rows.push(DeckPrinting {
            section: DeckSection::MainDeck,
            name: name.to_owned(),
            count: 1,
            printing: printing.clone(),
        });
    }
    rows
}

fn bind_main_deck_copies<'a>(
    pool: &'a [DraftCardInstance],
    addable_cards: &DeckAddableCards,
    main_deck: &[String],
    selection: &[Option<String>],
) -> Result<Vec<Option<&'a DraftCardInstance>>, DraftError> {
    let invalid = |reason: &str| DraftError::InvalidConfiguration {
        reason: reason.to_owned(),
    };
    validate_copy_selection_bounds(selection, MAX_LOCAL_DECK_COPY_SELECTION).map_err(invalid)?;
    if selection.len() != main_deck.len() {
        return Err(invalid("copy selection must cover every main-deck slot"));
    }

    let mut available: HashMap<_, _> = pool
        .iter()
        .map(|card| (card.instance_id.as_str(), card))
        .collect();
    let mut copies = Vec::with_capacity(selection.len());
    for (name, slot) in main_deck.iter().zip(selection) {
        match slot {
            Some(id) => {
                let card = available.remove(id.as_str()).ok_or_else(|| {
                    invalid("selected copy is missing from the seat's pool or was already used")
                })?;
                if card.name != *name {
                    return Err(invalid("selected copy does not match its main-deck name"));
                }
                copies.push(Some(card));
            }
            None if addable_cards.is_addable(name) => copies.push(None),
            None => return Err(invalid("virtual copy is not an addable card")),
        }
    }
    Ok(copies)
}

impl From<&DraftCardInstance> for AcceptedPhysicalCopy {
    fn from(card: &DraftCardInstance) -> Self {
        Self {
            instance_id: card.instance_id.clone(),
            name: card.name.clone(),
            printing: card.printing.clone(),
        }
    }
}

/// Prepare a deck against its seat's pool without changing pod state.
pub fn prepare_deck_submission(
    session: &DraftSession,
    seat: u8,
    main_deck: Vec<String>,
    commanders: Vec<String>,
    companion: Option<String>,
    mut printings: Vec<DeckPrinting>,
    copy_selection: Option<Vec<Option<String>>>,
) -> Result<DraftDeckSubmission, DraftError> {
    let pod_size = session.seats.len() as u8;
    if seat >= pod_size {
        return Err(DraftError::SeatOutOfRange { seat, pod_size });
    }

    // CR 702.124g: "no partner ability or combination of partner abilities can
    // ever let a player have more than two commanders." Pure arithmetic on the
    // payload -- it needs neither the deck nor the pool, so it belongs here
    // rather than in the pool validator. This is a second, independent
    // authority to the server's wire guard: a payload arriving by any other
    // route (draft-wasm's local/P2P submit, a future transport) is still bound.
    if commanders.len() > MAX_COMMANDER_DESIGNATIONS {
        return Err(DraftError::ValidationFailed {
            errors: vec![LimitedDeckError::TooManyCommanders {
                designated: commanders.len(),
                maximum: MAX_COMMANDER_DESIGNATIONS,
            }],
        });
    }

    let pool = &session.pools[seat as usize];
    let pool_names: Vec<_> = pool.iter().map(|card| card.name.clone()).collect();
    let copies = copy_selection
        .as_deref()
        .map(|selection| {
            if session.kind.procedure().commanders_required > 0 {
                return Err(DraftError::InvalidConfiguration {
                    reason: "explicit copy selection is unavailable in Commander Draft".into(),
                });
            }
            bind_main_deck_copies(pool, &session.config.addable_cards, &main_deck, selection)
        })
        .transpose()?;

    // CR 100.4b + CR 702.139a: copies outside the bound main deck form the
    // sideboard and supply the physical companion designation. The same
    // partition authority the workspace's deck registration reads.
    let sideboard = copies.as_ref().map(|slots| {
        drafted_copies_outside_deck(
            pool,
            slots.iter().flatten().map(|card| card.instance_id.as_str()),
        )
    });
    let companion_index = companion
        .as_deref()
        .zip(sideboard.as_ref())
        .and_then(|(name, cards)| cards.iter().position(|card| card.name == name));
    let unowned_companion = companion.as_deref().filter(|&name| !match &sideboard {
        Some(_) => companion_index.is_some(),
        None => companion_has_drafted_copy_outside_deck(&pool_names, &main_deck, name),
    });

    // CR 903.13e: the grant is latched from what the draft contained, never
    // re-derived from what the pool happens to hold.
    let concessions = session_concessions(session);

    if let Err(errors) = validate_limited_deck_with_companion_ownership(
        &main_deck,
        &pool_names,
        &session.config.addable_cards,
        session.config.min_deck_size,
        &concessions.fillers,
        &commanders,
        // CR 903.3: the floor is the kind's, read from the procedure table.
        // This is the line that makes the value kind-derived rather than
        // assumed -- `0` for every kind whose decks are not Commander decks
        // (the four CR 905.1a kinds and `Winston`), `1` for CommanderDraft.
        usize::from(session.kind.procedure().commanders_required),
        unowned_companion,
    ) {
        return Err(DraftError::ValidationFailed { errors });
    }

    // Fresh draft submissions carry owner art only.
    for row in &mut printings {
        row.printing.finish = None;
    }

    let main_printings = copies
        .as_ref()
        .map(|slots| project_main_printings(slots.iter().flatten().copied()));
    if let Some(canonical) = &main_printings {
        let mut remaining = HashMap::<&str, u32>::new();
        for name in &main_deck {
            *remaining.entry(name).or_default() += 1;
        }
        for row in canonical {
            *remaining.entry(&row.name).or_default() -= row.count;
        }
        printings.retain_mut(|row| {
            if row.section == DeckSection::MainDeck {
                let count = remaining.get_mut(row.name.as_str());
                let Some(count) = count else {
                    return false;
                };
                row.count = row.count.min(*count);
                *count -= row.count;
            }
            row.count > 0
        });
    }

    let accepted_copy_partition =
        copies
            .zip(sideboard)
            .map(|(slots, sideboard)| AcceptedCopyPartition {
                main_slots: slots
                    .into_iter()
                    .map(|slot| slot.map(AcceptedPhysicalCopy::from))
                    .collect(),
                sideboard: sideboard
                    .into_iter()
                    .map(AcceptedPhysicalCopy::from)
                    .collect(),
                companion_index,
            });
    Ok(DraftDeckSubmission {
        seat,
        main_deck,
        // CR 903.3: snapshotted, not re-derived. A later pool change
        // must never silently re-designate this seat's commander(s).
        commanders,
        companion,
        printings,
        main_printings,
        accepted_copy_partition,
    })
}

fn apply_submit_deck(
    session: &mut DraftSession,
    seat: u8,
    main_deck: Vec<String>,
    commanders: Vec<String>,
    companion: Option<String>,
    printings: Vec<DeckPrinting>,
    copy_selection: Option<Vec<Option<String>>>,
) -> Result<Vec<DraftDelta>, DraftError> {
    if !session.deck_submission_open() {
        return Err(DraftError::InvalidTransition {
            from: session.status,
            action: "SubmitDeck".to_string(),
        });
    }

    let submission = prepare_deck_submission(
        session,
        seat,
        main_deck,
        commanders,
        companion,
        printings,
        copy_selection,
    )?;
    let player_id = match &session.seats[seat as usize] {
        DraftSeat::Human { player_id, .. } => *player_id,
        DraftSeat::Bot { .. } => PlayerId(seat),
    };
    session.submitted_decks.insert(player_id, submission);

    let mut deltas = vec![DraftDelta::DeckSubmitted { seat }];

    // Only deckbuilding completes on the last submission. A revision, between
    // rounds (MTR 7.3) or between a solo event's matches, never moves the
    // session; a pod's host still advances the round.
    if session.status != DraftStatus::Deckbuilding {
        return Ok(deltas);
    }

    complete_deckbuilding_if_every_human_submitted(session, &mut deltas);
    Ok(deltas)
}

/// Deckbuilding completes once every human seat has submitted a deck: the
/// pod moves on by its procedure's post-draft play, recorded in `deltas`.
/// Read by the last submission and by the replacement of the last human yet
/// to submit; called only in `Deckbuilding`.
fn complete_deckbuilding_if_every_human_submitted(
    session: &mut DraftSession,
    deltas: &mut Vec<DraftDelta>,
) {
    // Check if all human seats have submitted
    let human_count = session
        .seats
        .iter()
        .filter(|s| matches!(s, DraftSeat::Human { .. }))
        .count();

    let submitted_human_count = session
        .seats
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s, DraftSeat::Human { .. }))
        .filter(|(i, _)| {
            let pid = match &session.seats[*i] {
                DraftSeat::Human { player_id, .. } => *player_id,
                DraftSeat::Bot { .. } => unreachable!(),
            };
            session.submitted_decks.contains_key(&pid)
        })
        .count();

    if submitted_human_count >= human_count {
        // Tournament-shaped events transition to Pairing for in-session play.
        // Quick Draft (1 human) completes directly, and CR 903.13a puts
        // Commander Draft in the same shape: "a draft ... followed by a
        // multiplayer game" — the game is arranged outside the draft session,
        // not as a bracket inside it.
        let next_status = match session.kind.procedure().post_draft_play {
            PostDraftPlay::CompleteImmediately => DraftStatus::Complete,
            PostDraftPlay::TournamentPairings => DraftStatus::Pairing,
        };
        session.status = next_status;
        deltas.push(DraftDelta::TransitionedTo {
            status: next_status,
        });
    }
}

#[cfg(test)]
#[path = "session_fifo_tests.rs"]
mod fifo_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_source::FixturePackSource;
    // The one-set row of the concession table. The production latch reads the
    // UNION (`draft_set_concessions_for`); these rows assert the union against
    // its parts, so they need the per-set answer too.
    use engine::game::deck_validation::draft_set_concessions;

    #[test]
    fn submit_deck_keeps_printing_art_and_strips_finish() {
        use engine::types::card_printing::{CardPrinting, DeckSection};

        let (mut session, _) = test_session(2);
        session.status = DraftStatus::Deckbuilding;
        let art = CardPrinting::owner("m21", "260");
        let mut printing = art.clone();
        printing.finish = Some(serde_json::json!("etched"));

        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: vec!["Plains".into(); 40],
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: vec![DeckPrinting {
                    section: DeckSection::MainDeck,
                    name: "Plains".into(),
                    count: 2,
                    printing,
                }],
            },
            None,
        )
        .unwrap();

        assert!(deltas.contains(&DraftDelta::DeckSubmitted { seat: 0 }));
        let rows = &session.submitted_decks[&PlayerId(0)].printings;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].printing.set_code, art.set_code);
        assert_eq!(rows[0].printing.collector_number, art.collector_number);
        assert_eq!(rows[0].printing.finish, None);
    }

    #[test]
    fn submitted_printings_replace_atomically_and_clear_on_empty_resubmission() {
        use engine::types::card_printing::{CardPrinting, DeckSection};
        let (mut session, _) = test_session(2);
        session.status = DraftStatus::Deckbuilding;
        let submission = |name: &str, set: Option<&str>| DraftAction::SubmitDeck {
            seat: 0,
            main_deck: vec![name.into(); 40],
            commanders: Vec::new(),
            companion: None,
            copy_selection: None,
            printings: set
                .into_iter()
                .map(|set| DeckPrinting {
                    section: DeckSection::MainDeck,
                    name: name.into(),
                    count: 2,
                    printing: CardPrinting::owner(set, "001"),
                })
                .collect(),
        };
        for (name, set) in [
            ("Plains", Some("lea")),
            ("Island", Some("leb")),
            ("Island", Some("2ed")),
            ("Island", None),
        ] {
            let action = submission(name, set);
            let DraftAction::SubmitDeck {
                main_deck,
                commanders,
                printings,
                ..
            } = action.clone()
            else {
                unreachable!()
            };
            let deltas = apply(&mut session, action, None).unwrap();
            assert!(deltas.contains(&DraftDelta::DeckSubmitted { seat: 0 }));
            assert_eq!(session.status, DraftStatus::Deckbuilding);
            assert_eq!(
                session.submitted_decks[&PlayerId(0)],
                DraftDeckSubmission {
                    seat: 0,
                    main_deck,
                    commanders,
                    companion: None,
                    printings,
                    main_printings: None,
                    accepted_copy_partition: None,
                },
                "accepted resubmission replaces names and printings, including empty clearing"
            );
        }
        apply(&mut session, submission("Plains", Some("lea")), None).unwrap();
        let before = session.submitted_decks.clone();
        assert!(apply(&mut session, submission("Not in pool", Some("bad")), None).is_err());
        assert_eq!(
            session.submitted_decks, before,
            "invalid names preserve the prior submission"
        );
        session.status = DraftStatus::Pairing;
        assert!(apply(&mut session, submission("Island", None), None).is_err());
        assert_eq!(
            session.submitted_decks, before,
            "invalid transition preserves the prior submission"
        );
    }

    #[test]
    fn cube_booster_pool_captures_original_entries_before_picks_and_restores() {
        for sentinel in ["Undealt A", "Undealt B"] {
            let (mut session, fixture) = test_session(2);
            session.config.source = DraftSource::Cube {
                id: "custom-cube".into(),
                name: "Same label".into(),
            };
            session.config.pack_count = 1;
            session.config.cards_per_pack = 2;
            let mut cards = fixture
                .generate_pack(&mut ChaCha20Rng::seed_from_u64(1), 0, 0)
                .0;
            cards[0].name = sentinel.into();
            cards[1].name = cards[2].name.clone();
            let expected: Vec<_> = cards.iter().map(|card| card.name.clone()).collect();
            let source = crate::cube::CubePackSource::new(cards);
            apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
            assert_eq!(session.current_pack[0].as_ref().unwrap().0.len(), 2);
            assert_eq!(session.booster_pack_pool.as_ref(), Some(&expected));
            assert!(expected.len() > session.total_pack_cards() * 2);
            assert!(
                expected.iter().any(|name| !session
                    .current_pack
                    .iter()
                    .flatten()
                    .flat_map(|pack| &pack.0)
                    .any(|card| &card.name == name)),
                "original source includes entries absent from all dealt packs"
            );
            let picked = session.current_pack[0].as_ref().unwrap().0[0]
                .instance_id
                .clone();
            apply(
                &mut session,
                DraftAction::Pick {
                    seat: 0,
                    card_instance_ids: vec![picked],
                },
                None,
            )
            .unwrap();
            assert_eq!(session.pools[0].len(), 1);
            let mut restored: DraftSession =
                serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
            for status in [
                DraftStatus::Drafting,
                DraftStatus::Deckbuilding,
                DraftStatus::Complete,
            ] {
                restored.status = status;
                let view = crate::view::filter_for_player(&restored, 0);
                assert_eq!(view.status, status);
                let json = serde_json::to_value(view).unwrap();
                assert!(json.get("booster_pack_pool").is_none());
                let spectator_json = serde_json::to_value(crate::view::filter_for_spectator(
                    &restored,
                    SpectatorVisibility::Public,
                ))
                .unwrap();
                assert!(spectator_json.get("booster_pack_pool").is_none());
                assert_eq!(
                    restored.booster_pack_pool_for_game(),
                    Some(expected.as_slice())
                );
            }
        }
    }

    #[test]
    fn failed_cube_start_does_not_latch_a_source_and_sets_have_no_pool() {
        let (mut session, fixture) = test_session(2);
        session.config.source = DraftSource::Cube {
            id: "cube".into(),
            name: "Cube".into(),
        };
        let too_small = crate::cube::CubePackSource::new(Vec::new());
        assert!(matches!(
            apply(&mut session, DraftAction::StartDraft, Some(&too_small)),
            Err(DraftError::InsufficientCards { .. })
        ));
        assert_eq!(session.status, DraftStatus::Lobby);
        assert_eq!(session.booster_pack_pool, None);
        assert_eq!(session.booster_pack_pool_for_game(), Some(&[][..]));
        let (mut ordinary, _) = test_session(2);
        apply(&mut ordinary, DraftAction::StartDraft, Some(&fixture)).unwrap();
        assert_eq!(ordinary.status, DraftStatus::Drafting);
        assert_eq!(ordinary.booster_pack_pool_for_game(), None);
    }

    fn test_session(pod_size: u8) -> (DraftSession, FixturePackSource) {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..pod_size)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 14,
        };
        let session = DraftSession::new(config, seats, "TEST-001".to_string());
        (session, source)
    }

    /// A source whose boosters differ in size by pack number — the shape a
    /// multi-set draft produces when its sets have different MTGJSON booster
    /// sizes. Sizes shorter than the pack count repeat their last entry, the
    /// same rule the rest of the pack-ordered sequences follow.
    struct MixedSizePackSource {
        sizes: Vec<u8>,
    }

    impl PackSource for MixedSizePackSource {
        fn generate_pack(
            &self,
            _rng: &mut dyn rand::RngCore,
            seat: u8,
            pack_number: u8,
        ) -> DraftPack {
            let size = entry_for_pack(&self.sizes, pack_number)
                .copied()
                .unwrap_or(0);
            DraftPack(
                (0..size)
                    .map(|i| DraftCardInstance {
                        instance_id: format!("MIX-{seat}-{pack_number}-{i}"),
                        name: format!("Mixed {seat}-{pack_number}-{i}"),
                        set_code: "MIX".to_string(),
                        collector_number: format!("{}", i + 1),
                        printing: None,
                        rarity: "common".to_string(),
                        colors: Vec::new(),
                        cmc: 0,
                        type_line: String::new(),
                        land_kind: None,
                        draft_effect: None,
                    })
                    .collect(),
            )
        }
    }

    #[test]
    fn starting_a_draft_records_the_size_of_every_booster_it_opened() {
        let (mut session, _) = test_session(2);
        session.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["AAA".to_string(), "BBB".to_string(), "AAA".to_string()],
            },
        };
        let source = MixedSizePackSource {
            sizes: vec![15, 14, 15],
        };

        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        assert_eq!(session.pack_sizes, vec![15, 14, 15]);
        assert_eq!(session.cards_in_pack(0), 15);
        assert_eq!(session.cards_in_pack(1), 14);
        assert_eq!(session.total_pack_cards(), 44);
        assert_eq!(
            session.pack_set_code_sequence(),
            vec!["AAA".to_string(), "BBB".to_string(), "AAA".to_string()]
        );
    }

    #[test]
    fn a_session_with_no_recorded_pack_sizes_falls_back_to_the_uniform_size() {
        // Snapshots written before per-pack sizes were recorded leave the
        // sequence empty; the uniform config value still describes them.
        let (session, _) = test_session(2);

        assert!(session.pack_sizes.is_empty());
        assert_eq!(session.cards_in_pack(0), 14);
        assert_eq!(session.cards_in_pack(2), 14);
        assert_eq!(session.total_pack_cards(), 42);
    }

    #[test]
    fn a_mixed_size_sealed_pool_satisfies_the_snapshot_invariant() {
        let (mut session, _) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = SEALED_PACK_COUNT;
        session.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["AAA".to_string(); 3]
                    .into_iter()
                    .chain(vec!["BBB".to_string(); 3])
                    .collect(),
            },
        };
        session.set_code = session.config.source.set_code();
        session.config.set_code = session.set_code.clone();
        let source = MixedSizePackSource {
            sizes: vec![15, 15, 15, 14, 14, 14],
        };

        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        assert_eq!(session.status, DraftStatus::Deckbuilding);
        assert_eq!(session.total_pack_cards(), 87);
        assert!(session.pools.iter().all(|pool| pool.len() == 87));
        // The uniform scalar would have expected 6 × 14 = 84 and rejected this.
        session
            .validate_persisted_snapshot()
            .expect("a mixed-size sealed pool is valid");
    }

    #[test]
    fn sealed_atomically_allocates_six_packs_per_seat_and_enters_deckbuilding() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;

        let deltas = apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        assert_eq!(session.status, DraftStatus::Deckbuilding);
        assert_eq!(session.pools.len(), 2);
        assert!(session.pools.iter().all(|pool| pool.len() == 84));
        assert!(session.current_pack.iter().all(Option::is_none));
        assert!(session.packs_by_seat.iter().all(Vec::is_empty));
        assert_eq!(
            deltas,
            vec![
                DraftDelta::DraftStarted,
                DraftDelta::TransitionedTo {
                    status: DraftStatus::Deckbuilding,
                },
            ]
        );
    }

    #[test]
    fn sealed_rejects_cube_source_without_mutating_pools() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        session.config.source = DraftSource::Cube {
            id: "cube".to_string(),
            name: "Cube".to_string(),
        };

        let before = session.pools.clone();
        assert_eq!(
            apply(&mut session, DraftAction::StartDraft, Some(&source)),
            Err(DraftError::SealedRequiresSetSource)
        );
        assert_eq!(session.status, DraftStatus::Lobby);
        assert_eq!(session.pools, before);
    }

    #[test]
    fn tournament_size_limits_apply_to_sealed_boundaries() {
        for (format, pod_size, accepted) in [
            (TournamentFormat::Swiss, 1, false),
            (TournamentFormat::Swiss, 2, true),
            (TournamentFormat::Swiss, 8, true),
            (TournamentFormat::Swiss, 9, false),
            (TournamentFormat::SingleElimination, 7, false),
            (TournamentFormat::SingleElimination, 8, true),
            (TournamentFormat::SingleElimination, 9, false),
        ] {
            let (mut session, source) = test_session(pod_size);
            session.kind = DraftKind::Sealed;
            session.config.kind = DraftKind::Sealed;
            session.config.pack_count = 6;
            session.config.tournament_format = format;

            assert_eq!(
                apply(&mut session, DraftAction::StartDraft, Some(&source)).is_ok(),
                accepted,
                "{format:?} with {pod_size} seats"
            );
        }
    }

    #[test]
    fn quick_cube_allows_single_and_large_pods() {
        for pod_size in [1, 9, 16] {
            let (mut session, source) = test_session(pod_size);
            session.kind = DraftKind::Quick;
            session.config.kind = DraftKind::Quick;
            session.config.source = DraftSource::Cube {
                id: "cube".to_string(),
                name: "Cube".to_string(),
            };

            assert!(
                apply(&mut session, DraftAction::StartDraft, Some(&source)).is_ok(),
                "Quick Cube with {pod_size} seats should start"
            );
        }
    }

    /// `test_session(pod_size)` with `edit` applied to the lobby.
    fn edited_session(
        pod_size: u8,
        edit: impl FnOnce(&mut DraftSession),
    ) -> (DraftSession, FixturePackSource) {
        let (mut session, source) = test_session(pod_size);
        edit(&mut session);
        (session, source)
    }

    /// Turn a `test_session` lobby into a Commander Draft lobby.
    fn make_commander_draft(session: &mut DraftSession) {
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        session.config.min_deck_size = 60;
    }

    /// Turn a `test_session` lobby into a Sealed lobby opening six packs.
    fn make_sealed(session: &mut DraftSession) {
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
    }

    fn local_cube() -> DraftSource {
        DraftSource::Cube {
            id: "cube".to_string(),
            name: "cube".to_string(),
        }
    }

    /// Legacy `StartDraft` reports every seat-count and Sealed admission
    /// refusal with its exact error (variant, fields and reason text), leaves
    /// the lobby in `Lobby`, and keeps its check order wherever two checks
    /// could both refuse one lobby.
    #[test]
    fn legacy_start_draft_admission_refusals_keep_their_exact_errors() {
        // The admitted siblings come first: each of these lobbies starts.
        let admitted = [
            ("Premier, two seats", test_session(2)),
            (
                "Premier, eight seats, single elimination",
                edited_session(8, |s| {
                    s.config.tournament_format = TournamentFormat::SingleElimination;
                }),
            ),
            (
                "Quick cube, one seat",
                edited_session(1, |s| {
                    s.kind = DraftKind::Quick;
                    s.config.kind = DraftKind::Quick;
                    s.config.source = local_cube();
                }),
            ),
            ("Sealed, two seats", edited_session(2, make_sealed)),
        ];
        for (label, (mut session, source)) in admitted {
            assert!(
                apply(&mut session, DraftAction::StartDraft, Some(&source)).is_ok(),
                "{label} should start"
            );
            assert_ne!(session.status, DraftStatus::Lobby, "{label}");
        }

        let dimension_refusal = DraftError::InvalidSealedConfiguration {
            reason: "sealed requires six packs and a 40-card minimum deck".to_string(),
        };
        let label_refusal = DraftError::InvalidSealedConfiguration {
            reason: "set source and session codes must match".to_string(),
        };
        let refused = [
            (
                "Commander Draft, two seats",
                edited_session(2, make_commander_draft),
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::CommanderDraft,
                    required: 3,
                    actual: 2,
                },
            ),
            (
                "Premier, one seat",
                test_session(1),
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::Premier,
                    required: 2,
                    actual: 1,
                },
            ),
            (
                "Premier, nine seats",
                test_session(9),
                DraftError::UnsupportedTournamentSize {
                    format: TournamentFormat::Swiss,
                    required: 2,
                    actual: 9,
                },
            ),
            (
                "Premier, four seats, single elimination",
                edited_session(4, |s| {
                    s.config.tournament_format = TournamentFormat::SingleElimination;
                }),
                DraftError::UnsupportedTournamentSize {
                    format: TournamentFormat::SingleElimination,
                    required: 8,
                    actual: 4,
                },
            ),
            (
                "Premier cube, one seat",
                edited_session(1, |s| s.config.source = local_cube()),
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::Premier,
                    required: 2,
                    actual: 1,
                },
            ),
            (
                "Sealed from a cube",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = local_cube();
                }),
                DraftError::SealedRequiresSetSource,
            ),
            (
                "Sealed whose source names another set",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = DraftSource::single_set("OTHER");
                }),
                label_refusal.clone(),
            ),
            (
                "Sealed whose session label names another set",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.set_code = "OTHER".to_string();
                }),
                label_refusal.clone(),
            ),
            (
                "Sealed with three packs",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.pack_count = 3;
                }),
                dimension_refusal.clone(),
            ),
            (
                "Sealed with a 41-card minimum deck",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.min_deck_size = 41;
                }),
                dimension_refusal.clone(),
            ),
            // Lobbies that two checks could refuse: the earlier check reports.
            (
                "Sealed cube, one seat: seat count before the Sealed checks",
                edited_session(1, |s| {
                    make_sealed(s);
                    s.config.source = local_cube();
                }),
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::Sealed,
                    required: 2,
                    actual: 1,
                },
            ),
            (
                "Sealed cube, three packs: source before dimensions",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = local_cube();
                    s.config.pack_count = 3;
                }),
                DraftError::SealedRequiresSetSource,
            ),
            (
                "Sealed naming another set, three packs: label before dimensions",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = DraftSource::single_set("OTHER");
                    s.config.pack_count = 3;
                }),
                label_refusal.clone(),
            ),
            (
                "Sealed session, Premier configuration",
                edited_session(2, |s| s.kind = DraftKind::Sealed),
                DraftError::InvalidSealedConfiguration {
                    reason: "session kind does not match configuration".to_string(),
                },
            ),
            (
                "Sealed session, Premier configuration, one seat: seat count before kinds",
                edited_session(1, |s| s.kind = DraftKind::Sealed),
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::Sealed,
                    required: 2,
                    actual: 1,
                },
            ),
            (
                "nine seats, two-seat Chaos layout: layout before seat count",
                edited_session(9, |s| s.config.source = chaos_layout(2)),
                DraftError::InvalidPackSequence {
                    reason: "Chaos assignments must contain 9 seats, got 2".to_string(),
                },
            ),
            (
                "Winston, five seats, Chaos layout: source verdict before seat count",
                edited_session(5, |s| {
                    s.kind = DraftKind::Winston;
                    s.config.kind = DraftKind::Winston;
                    s.config.source = chaos_layout(5);
                }),
                DraftError::InvalidSharedStackConfiguration {
                    reason: CHAOS_LAYOUT_REFUSAL.to_string(),
                },
            ),
        ];
        for (label, (mut session, source), error) in refused {
            assert_eq!(
                apply(&mut session, DraftAction::StartDraft, Some(&source)),
                Err(error),
                "{label}"
            );
            assert_eq!(session.status, DraftStatus::Lobby, "{label}");
        }
    }

    /// Legacy persisted-snapshot validation reports every seat-count and Sealed
    /// admission refusal with its exact error, and keeps its check order
    /// wherever two checks could both refuse one snapshot.
    #[test]
    fn legacy_snapshot_admission_refusals_keep_their_exact_errors() {
        // The admitted siblings come first: each of these snapshots validates.
        let admitted = [
            ("Premier, two seats", test_session(2)),
            (
                "Quick cube, one seat",
                edited_session(1, |s| {
                    s.kind = DraftKind::Quick;
                    s.config.kind = DraftKind::Quick;
                    s.config.source = local_cube();
                }),
            ),
            (
                "Commander Draft, three seats, single elimination",
                edited_session(3, |s| {
                    make_commander_draft(s);
                    s.config.tournament_format = TournamentFormat::SingleElimination;
                }),
            ),
            ("Sealed, two seats", edited_session(2, make_sealed)),
        ];
        for (label, (session, _)) in admitted {
            assert_eq!(session.validate_persisted_snapshot(), Ok(()), "{label}");
        }

        let pod_refusal = DraftError::InvalidSealedSnapshot {
            reason: "pod size does not satisfy the draft procedure".to_string(),
        };
        let label_refusal = DraftError::InvalidSealedSnapshot {
            reason: "set source and session codes must match".to_string(),
        };
        let dimension_refusal = DraftError::InvalidSealedSnapshot {
            reason: "sealed requires six packs and a 40-card minimum deck".to_string(),
        };
        let refused = [
            ("Premier, nine seats", test_session(9), pod_refusal.clone()),
            (
                "Commander Draft, two seats",
                edited_session(2, make_commander_draft),
                pod_refusal.clone(),
            ),
            (
                "Premier, four seats, single elimination",
                edited_session(4, |s| {
                    s.config.tournament_format = TournamentFormat::SingleElimination;
                }),
                pod_refusal.clone(),
            ),
            (
                "Sealed from a cube",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = local_cube();
                }),
                DraftError::SealedRequiresSetSource,
            ),
            (
                "Sealed whose source names another set",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = DraftSource::single_set("OTHER");
                }),
                label_refusal.clone(),
            ),
            (
                "Sealed whose session label names another set",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.set_code = "OTHER".to_string();
                }),
                label_refusal.clone(),
            ),
            (
                "Sealed with three packs",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.pack_count = 3;
                }),
                dimension_refusal.clone(),
            ),
            (
                "Sealed with a 41-card minimum deck",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.min_deck_size = 41;
                }),
                dimension_refusal.clone(),
            ),
            // Snapshots that two checks could refuse: the earlier check reports.
            (
                "Sealed cube, one seat: seat count before the Sealed checks",
                edited_session(1, |s| {
                    make_sealed(s);
                    s.config.source = local_cube();
                }),
                pod_refusal.clone(),
            ),
            (
                "Sealed cube, three packs: source before dimensions",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = local_cube();
                    s.config.pack_count = 3;
                }),
                DraftError::SealedRequiresSetSource,
            ),
            (
                "Sealed naming another set, three packs: label before dimensions",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.source = DraftSource::single_set("OTHER");
                    s.config.pack_count = 3;
                }),
                label_refusal.clone(),
            ),
            (
                "drafting Sealed, three packs: dimensions before status",
                edited_session(2, |s| {
                    make_sealed(s);
                    s.config.pack_count = 3;
                    s.status = DraftStatus::Drafting;
                }),
                dimension_refusal.clone(),
            ),
            (
                "Sealed session, Premier configuration, nine seats: kinds before seat count",
                edited_session(9, |s| s.kind = DraftKind::Sealed),
                DraftError::InvalidSealedSnapshot {
                    reason: "session kind does not match configuration".to_string(),
                },
            ),
            (
                "nine seats, two-seat Chaos layout: layout before seat count",
                edited_session(9, |s| s.config.source = chaos_layout(2)),
                DraftError::InvalidPackSequence {
                    reason: "Chaos assignments must contain 9 seats, got 2".to_string(),
                },
            ),
            (
                "Winston, five seats, Chaos layout: source verdict before seat count",
                edited_session(5, |s| {
                    s.kind = DraftKind::Winston;
                    s.config.kind = DraftKind::Winston;
                    s.config.source = chaos_layout(5);
                }),
                DraftError::InvalidSharedStackConfiguration {
                    reason: CHAOS_LAYOUT_REFUSAL.to_string(),
                },
            ),
        ];
        for (label, (session, _), error) in refused {
            assert_eq!(session.validate_persisted_snapshot(), Err(error), "{label}");
        }
    }

    #[test]
    fn sealed_rejects_mismatched_set_code_before_generating_packs() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        session.config.source = DraftSource::single_set("OTHER".to_string());

        assert!(matches!(
            apply(&mut session, DraftAction::StartDraft, Some(&source)),
            Err(DraftError::InvalidSealedConfiguration { .. })
        ));
        assert_eq!(session.status, DraftStatus::Lobby);
    }

    #[test]
    fn sealed_snapshot_rejects_retained_packs_but_allows_legacy_seat_flags() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        session.seats_picked_this_round = SeatFlags::default();
        session.connected_seats = SeatFlags::default();
        assert!(session.validate_persisted_snapshot().is_ok());

        session.packs_by_seat[0].push(DraftPack(Vec::new()));
        assert!(matches!(
            session.validate_persisted_snapshot(),
            Err(DraftError::InvalidSealedSnapshot { .. })
        ));
    }

    #[test]
    fn sealed_snapshot_rejects_started_pool_with_wrong_card_count() {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        session.pools[0].pop();

        assert!(matches!(
            session.validate_persisted_snapshot(),
            Err(DraftError::InvalidSealedSnapshot { .. })
        ));
    }

    #[test]
    fn sealed_snapshot_rejects_session_and_configuration_kind_mismatch() {
        let (mut session, _) = test_session(2);
        session.kind = DraftKind::Sealed;

        assert!(matches!(
            session.validate_persisted_snapshot(),
            Err(DraftError::InvalidSealedSnapshot { .. })
        ));
    }

    #[test]
    fn sealed_snapshot_rejects_invalid_tournament_size_and_drafting_status() {
        let (mut session, _source) = test_session(1);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        assert!(matches!(
            session.validate_persisted_snapshot(),
            Err(DraftError::InvalidSealedSnapshot { .. })
        ));

        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Sealed;
        session.config.kind = DraftKind::Sealed;
        session.config.pack_count = 6;
        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        session.status = DraftStatus::Drafting;
        assert!(matches!(
            session.validate_persisted_snapshot(),
            Err(DraftError::InvalidSealedSnapshot { .. })
        ));
    }

    #[test]
    fn persisted_snapshot_uses_the_procedure_pod_size_policy_for_every_kind() {
        let (session, _) = test_session(9);
        assert!(matches!(
            session.validate_persisted_snapshot(),
            Err(DraftError::InvalidSealedSnapshot { .. })
        ));

        let (mut commander, _) = test_session(3);
        commander.kind = DraftKind::CommanderDraft;
        commander.config.kind = DraftKind::CommanderDraft;
        commander.config.tournament_format = TournamentFormat::SingleElimination;
        assert!(commander.validate_persisted_snapshot().is_ok());
    }

    #[test]
    fn new_session_starts_in_lobby() {
        let (session, _) = test_session(8);
        assert_eq!(session.status, DraftStatus::Lobby);
        assert_eq!(session.seats.len(), 8);
        assert_eq!(session.pools.len(), 8);
        assert!(session.pools.iter().all(|p| p.is_empty()));
        assert!(session.current_pack.iter().all(|p| p.is_none()));
        assert_eq!(session.draft_code, "TEST-001");
    }

    #[test]
    fn start_draft_transitions_to_drafting() {
        let (mut session, source) = test_session(8);
        let deltas = apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();

        assert_eq!(session.status, DraftStatus::Drafting);
        assert_eq!(deltas, vec![DraftDelta::DraftStarted]);
        // Each seat should have a current pack with 14 cards
        for pack in &session.current_pack {
            assert!(pack.is_some());
            assert_eq!(pack.as_ref().unwrap().0.len(), 14);
        }
        // Each seat should have 2 remaining packs in packs_by_seat
        for seat_packs in &session.packs_by_seat {
            assert_eq!(seat_packs.len(), 2);
        }
    }

    #[test]
    fn start_draft_on_non_lobby_returns_error() {
        let (mut session, source) = test_session(8);
        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        // Try again -- should fail
        let result = apply(&mut session, DraftAction::StartDraft, Some(&source));
        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Drafting,
                ..
            })
        ));
    }

    #[test]
    fn submit_deck_on_deckbuilding_stores_submission() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;
        // Give seat 0 a pool of 42 cards
        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();

        let mut main_deck: Vec<String> = (0..23).map(|i| format!("Card {i}")).collect();
        main_deck.extend(std::iter::repeat_n("Plains".to_string(), 17));

        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        assert!(deltas.contains(&DraftDelta::DeckSubmitted { seat: 0 }));
        assert!(session.submitted_decks.contains_key(&PlayerId(0)));
    }

    #[test]
    fn submit_deck_invalid_too_few_cards() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;
        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();

        let main_deck: Vec<String> = (0..10).map(|i| format!("Card {i}")).collect();
        let result = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        );

        assert!(matches!(result, Err(DraftError::ValidationFailed { .. })));
    }

    #[test]
    fn submit_deck_all_submitted_quick_draft_transitions_to_complete() {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Quick,
            pod_size: 2,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats = vec![
            DraftSeat::Human {
                player_id: PlayerId(0),
                display_name: "Player 0".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 1".to_string(),
            },
        ];
        let mut session = DraftSession::new(config, seats, "TEST-QD".to_string());
        session.status = DraftStatus::Deckbuilding;

        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();

        let mut main_deck: Vec<String> = (0..23).map(|i| format!("Card {i}")).collect();
        main_deck.extend(std::iter::repeat_n("Plains".to_string(), 17));

        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();
        assert!(deltas.contains(&DraftDelta::TransitionedTo {
            status: DraftStatus::Complete,
        }));
        assert_eq!(session.status, DraftStatus::Complete);
    }

    #[test]
    fn submit_deck_all_submitted_premier_transitions_to_pairing() {
        let (mut session, _) = test_session(2);
        session.status = DraftStatus::Deckbuilding;

        for (seat, pool) in session.pools.iter_mut().enumerate().take(2) {
            *pool = (0..42)
                .map(|i| DraftCardInstance {
                    instance_id: format!("s{seat}-card-{i}"),
                    name: format!("Card {i}"),
                    set_code: "TST".to_string(),
                    collector_number: format!("{i}"),
                    printing: None,
                    rarity: "common".to_string(),
                    colors: Vec::new(),
                    cmc: 0,
                    type_line: String::new(),
                    land_kind: None,
                    draft_effect: None,
                })
                .collect();
        }

        let make_deck = || {
            let mut deck: Vec<String> = (0..23).map(|i| format!("Card {i}")).collect();
            deck.extend(std::iter::repeat_n("Plains".to_string(), 17));
            deck
        };

        // Seat 0 submits
        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: make_deck(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        // Seat 1 submits -- Premier draft transitions to Pairing
        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 1,
                main_deck: make_deck(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();
        assert!(deltas.contains(&DraftDelta::TransitionedTo {
            status: DraftStatus::Pairing,
        }));
        assert_eq!(session.status, DraftStatus::Pairing);
    }

    /// CR 903.13a: Commander Draft is "a draft ... followed by a multiplayer
    /// game", so the session ends at `Complete` and the game is arranged
    /// outside it — it must NOT enter an in-session tournament bracket.
    ///
    /// The sibling case (a Premier pod reaching `Pairing`) is
    /// `submit_deck_all_submitted_premier_transitions_to_pairing` above; the
    /// two together are what show this reads `post_draft_play` rather than
    /// having replaced one hardcoded status with another.
    #[test]
    fn commander_draft_completes_without_tournament_pairings() {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        // CR 903.13f(1): the Commander Draft pool floor.
        session.config.min_deck_size = 60;
        // 1 human + 3 bots, the kind's default seat shape.
        session.seats = vec![
            DraftSeat::Human {
                player_id: PlayerId(0),
                display_name: "Player 0".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 1".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 2".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 3".to_string(),
            },
        ];
        session.status = DraftStatus::Deckbuilding;
        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();

        // Positive reach-guard: the session really is in the state that makes
        // the terminal-status branch reachable, so `Complete` below cannot be
        // an artifact of a branch that never ran.
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        assert!(session.submitted_decks.is_empty());

        let mut main_deck: Vec<String> = (0..40).map(|i| format!("Card {i}")).collect();
        main_deck.extend(std::iter::repeat_n("Plains".to_string(), 20));

        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                // CR 903.3: a Commander deck designates a commander. `Card 0`
                // is in both `main_deck` (0..40) and this seat's pool (0..42),
                // so `CommanderNotInDeck` cannot fire. The row's subject is
                // unchanged -- only what makes a Commander deck legal is.
                commanders: vec!["Card 0".to_string()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        assert!(
            !session.submitted_decks.is_empty(),
            "reach-guard: the deck submission itself must have landed"
        );
        assert!(deltas.contains(&DraftDelta::TransitionedTo {
            status: DraftStatus::Complete,
        }));
        assert_eq!(session.status, DraftStatus::Complete);
        assert_ne!(session.status, DraftStatus::Pairing);
    }

    /// PF2 row 3c — the premise pin for the client's two-clock adapter stub.
    ///
    /// This is a PREMISE PIN, not a discriminating test: it asserts current,
    /// correct reducer behaviour and its value is identical on the fixed and
    /// unfixed client trees. Its job is to RED if a future edit changes the
    /// reducer out from under
    /// `client/src/adapter/__tests__/p2pDraftPodComplete.test.ts` and
    /// `client/src/pages/__tests__/DraftPodPage.podComplete.test.tsx`, whose
    /// stubs assert these transitions rather than measure them. Without it the
    /// stub's premise would be invented, and every row above it green against a
    /// fiction.
    ///
    /// Three of the four pinned halves are here; the fourth (the
    /// `TournamentPairings` split and the `MatchInProgress` transition) is
    /// `premier_pod_reaches_pairing_then_match_in_progress` below.
    ///
    /// Half (a) — `:895`'s outstanding-human gate: no transition while a human
    ///            seat has not submitted. This is what makes the client stub's
    ///            ACCUMULATING submitted-seat set a measured premise.
    /// Half (b) — `:902`: `PostDraftPlay::CompleteImmediately` yields
    ///            `Complete` (CR 903.13a — the game is arranged outside the
    ///            session, not as a bracket inside it).
    /// Half (c) — `:214-217`/`:218-223`: generating pairings for a `Complete`
    ///            session is REFUSED. This is the premise the client row
    ///            "emits a viewUpdated carrying Complete" rests its PRIMARY
    ///            assertion on: widen this admit set to include `Complete` and
    ///            that row silently stops discriminating, with nothing red.
    ///            `test_generate_pairings_wrong_status` above pins
    ///            `from: Lobby`, not `from: Complete`.
    #[test]
    fn commander_pod_reaches_complete_and_generate_pairings_is_refused() {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        // CR 903.13f(1): the Commander Draft deck floor.
        session.config.min_deck_size = 60;
        // TWO humans, so the outstanding-human gate has something to gate on.
        session.seats = vec![
            DraftSeat::Human {
                player_id: PlayerId(0),
                display_name: "Player 0".to_string(),
            },
            DraftSeat::Human {
                player_id: PlayerId(1),
                display_name: "Player 1".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 2".to_string(),
            },
            DraftSeat::Bot {
                name: "Bot 3".to_string(),
            },
        ];
        session.status = DraftStatus::Deckbuilding;
        for (seat, pool) in session.pools.iter_mut().enumerate().take(2) {
            *pool = (0..42)
                .map(|i| DraftCardInstance {
                    instance_id: format!("s{seat}-card-{i}"),
                    name: format!("Card {i}"),
                    set_code: "TST".to_string(),
                    collector_number: format!("{i}"),
                    printing: None,
                    rarity: "common".to_string(),
                    colors: Vec::new(),
                    cmc: 0,
                    type_line: String::new(),
                    land_kind: None,
                    draft_effect: None,
                })
                .collect();
        }

        let make_deck = || {
            let mut deck: Vec<String> = (0..40).map(|i| format!("Card {i}")).collect();
            deck.extend(std::iter::repeat_n("Plains".to_string(), 20));
            deck
        };

        // Reach guard: the terminal branch is reachable at all.
        assert_eq!(session.status, DraftStatus::Deckbuilding);

        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: make_deck(),
                // CR 903.3: a Commander deck designates a commander. `Card 0`
                // is in both `main_deck` (0..40) and this seat's pool (0..42),
                // so `CommanderNotInDeck` cannot fire. The row's subject is
                // unchanged -- only what makes a Commander deck legal is.
                commanders: vec!["Card 0".to_string()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        // HALF (a) — session.rs:895. Seat 1 is still outstanding, so nothing
        // transitions. The client stub projects exactly this.
        assert!(
            session.submitted_decks.contains_key(&PlayerId(0)),
            "reach-guard: seat 0's submission must have landed"
        );
        assert_eq!(session.status, DraftStatus::Deckbuilding);

        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 1,
                main_deck: make_deck(),
                // CR 903.3: a Commander deck designates a commander. `Card 0`
                // is in both `main_deck` (0..40) and this seat's pool (0..42),
                // so `CommanderNotInDeck` cannot fire. The row's subject is
                // unchanged -- only what makes a Commander deck legal is.
                commanders: vec!["Card 0".to_string()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        // HALF (b) — session.rs:902, assigned at :905.
        assert!(deltas.contains(&DraftDelta::TransitionedTo {
            status: DraftStatus::Complete,
        }));
        assert_eq!(session.status, DraftStatus::Complete);
        assert_ne!(session.status, DraftStatus::Pairing);

        // HALF (c) — session.rs:214-217 admits only
        // Deckbuilding | Pairing | RoundComplete, so :218-223 refuses this.
        let result = apply(&mut session, DraftAction::GeneratePairings, None);
        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Complete,
                ..
            })
        ));
    }

    /// PF2 row 3c, half (d) — the `TournamentPairings` arm of the same pin.
    ///
    /// Also a PREMISE PIN: (1) = (2) on both client trees. It pins the two
    /// reducer facts the client stub's clock (b) encodes — `session.rs:903`'s
    /// `Pairing` and `:254`'s overwrite to `MatchInProgress` — which is what
    /// makes "the FIRST viewUpdated after allDecksSubmitted carries Pairing" a
    /// measured claim rather than an invented one.
    #[test]
    fn premier_pod_reaches_pairing_then_match_in_progress() {
        let (mut session, _) = test_session(2);
        session.status = DraftStatus::Deckbuilding;
        for (seat, pool) in session.pools.iter_mut().enumerate().take(2) {
            *pool = (0..42)
                .map(|i| DraftCardInstance {
                    instance_id: format!("s{seat}-card-{i}"),
                    name: format!("Card {i}"),
                    set_code: "TST".to_string(),
                    collector_number: format!("{i}"),
                    printing: None,
                    rarity: "common".to_string(),
                    colors: Vec::new(),
                    cmc: 0,
                    type_line: String::new(),
                    land_kind: None,
                    draft_effect: None,
                })
                .collect();
        }

        let make_deck = || {
            let mut deck: Vec<String> = (0..23).map(|i| format!("Card {i}")).collect();
            deck.extend(std::iter::repeat_n("Plains".to_string(), 17));
            deck
        };

        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: make_deck(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        // The same outstanding-human gate (:895), on the other arm.
        assert_eq!(session.status, DraftStatus::Deckbuilding);

        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 1,
                main_deck: make_deck(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        // session.rs:903, assigned at :905.
        assert_eq!(session.status, DraftStatus::Pairing);

        // session.rs:254 — generating OVERWRITES Pairing with MatchInProgress,
        // and nothing else republishes Pairing. That is why the host must
        // broadcast BEFORE it generates.
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();
        assert_eq!(session.status, DraftStatus::MatchInProgress);
    }

    #[test]
    fn submit_deck_on_non_deckbuilding_returns_error() {
        let (mut session, _) = test_session(8);
        let result = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: vec![],
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        );
        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Lobby,
                ..
            })
        ));
    }

    /// A seat-0 basics-only deck: `test_session` pools are empty, so only the
    /// addable basics validate.
    fn basics_submission(name: &str) -> DraftAction {
        DraftAction::SubmitDeck {
            seat: 0,
            main_deck: vec![name.into(); 40],
            commanders: Vec::new(),
            copy_selection: None,
            printings: Vec::new(),
            companion: None,
        }
    }

    /// A pod between rounds whose seat 0 already submitted 40 Plains.
    fn round_complete_session(policy: PodPolicy) -> DraftSession {
        let (mut session, _) = test_session(2);
        session.config.pod_policy = policy;
        session.status = DraftStatus::Deckbuilding;
        apply(&mut session, basics_submission("Plains"), None).unwrap();
        session.status = DraftStatus::RoundComplete;
        session
    }

    #[test]
    fn casual_pod_accepts_a_deck_revision_between_rounds_without_moving_the_pod() {
        let mut session = round_complete_session(PodPolicy::Casual);

        let deltas = apply(&mut session, basics_submission("Island"), None).unwrap();

        assert_eq!(deltas, vec![DraftDelta::DeckSubmitted { seat: 0 }]);
        assert_eq!(
            session.submitted_decks[&PlayerId(0)].main_deck,
            vec!["Island".to_string(); 40],
            "MTR 7.3: the revision replaces the submission the next round reads"
        );
        assert_eq!(session.status, DraftStatus::RoundComplete);
    }

    #[test]
    fn competitive_pod_refuses_a_deck_revision_between_rounds() {
        // Reach guard: the identical payload is accepted in a Casual pod.
        let mut casual = round_complete_session(PodPolicy::Casual);
        assert!(apply(&mut casual, basics_submission("Island"), None).is_ok());

        let mut session = round_complete_session(PodPolicy::Competitive);
        let before = session.submitted_decks.clone();
        let result = apply(&mut session, basics_submission("Island"), None);

        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::RoundComplete,
                ..
            })
        ));
        assert_eq!(session.submitted_decks, before);
    }

    #[test]
    fn between_rounds_revision_is_validated_against_the_seat_pool() {
        let mut session = round_complete_session(PodPolicy::Casual);
        let before = session.submitted_decks.clone();

        let result = apply(&mut session, basics_submission("Not in pool"), None);

        assert!(matches!(result, Err(DraftError::ValidationFailed { .. })));
        assert_eq!(session.submitted_decks, before);
        assert_eq!(session.status, DraftStatus::RoundComplete);
    }

    #[test]
    fn casual_pod_refuses_a_deck_revision_outside_the_between_rounds_window() {
        // Reach guard: `round_complete_session` itself proves Casual accepts at
        // `RoundComplete` (the casual acceptance test covers the revision).
        for status in [DraftStatus::Pairing, DraftStatus::MatchInProgress] {
            let mut session = round_complete_session(PodPolicy::Casual);
            session.status = status;
            let before = session.submitted_decks.clone();

            let result = apply(&mut session, basics_submission("Island"), None);

            assert!(
                matches!(result, Err(DraftError::InvalidTransition { from, .. }) if from == status),
                "{status:?} must refuse SubmitDeck"
            );
            assert_eq!(session.submitted_decks, before);
        }
    }

    /// Seat 0 is the only human of `kind`, drafted, with 40 Plains submitted.
    fn solo_session_with_a_submitted_deck(kind: DraftKind) -> DraftSession {
        let (mut session, _) = test_session(2);
        session.kind = kind;
        session.config.kind = kind;
        session.seats[1] = DraftSeat::Bot {
            name: "Bot 1".to_string(),
        };
        session.status = DraftStatus::Deckbuilding;
        apply(&mut session, basics_submission("Plains"), None).unwrap();
        session
    }

    /// A solo event's matches are played outside its session, so its deck stays
    /// open between them on the default (Competitive) policy.
    #[test]
    fn a_solo_event_accepts_a_deck_revision_between_its_matches() {
        for (kind, resting) in [
            (DraftKind::Quick, DraftStatus::Complete),
            (DraftKind::Sealed, DraftStatus::Pairing),
        ] {
            let mut session = solo_session_with_a_submitted_deck(kind);
            assert_eq!(session.status, resting);
            assert!(crate::view::filter_for_player(&session, 0).deck_submission_open);

            for name in ["Island", "Swamp"] {
                let deltas = apply(&mut session, basics_submission(name), None).unwrap();
                assert_eq!(deltas, vec![DraftDelta::DeckSubmitted { seat: 0 }]);
                assert_eq!(
                    session.submitted_decks[&PlayerId(0)].main_deck,
                    vec![name.to_string(); 40]
                );
                assert_eq!(session.status, resting, "a revision never moves the event");
            }
            assert!(matches!(
                apply(&mut session, basics_submission("Not in pool"), None),
                Err(DraftError::ValidationFailed { .. })
            ));
        }
    }

    #[test]
    fn a_submitted_deck_stays_final_where_the_session_plays_on() {
        // Reach guard: the same sessions are open before the change under test.
        let solo = solo_session_with_a_submitted_deck(DraftKind::Sealed);
        assert!(solo.deck_submission_open());

        let mut second_human = solo.clone();
        second_human.seats[1] = DraftSeat::Human {
            player_id: PlayerId(1),
            display_name: "Player 1".to_string(),
        };
        assert!(!second_human.deck_submission_open());

        // A pod that pairs its rounds follows its pod policy from then on.
        let mut paired = solo;
        apply(&mut paired, DraftAction::GeneratePairings, None).unwrap();
        for status in [
            DraftStatus::MatchInProgress,
            DraftStatus::RoundComplete,
            DraftStatus::Pairing,
            DraftStatus::Complete,
        ] {
            paired.status = status;
            assert!(!paired.deck_submission_open(), "{status:?}");
        }

        // CR 903.13a: a completed Commander draft goes on to its game.
        let mut commander = solo_session_with_a_submitted_deck(DraftKind::Quick);
        assert!(commander.deck_submission_open());
        commander.kind = DraftKind::CommanderDraft;
        assert!(!commander.deck_submission_open());
    }

    #[test]
    fn test_swiss_pairings_8_players() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        let deltas = apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        assert!(deltas.contains(&DraftDelta::PairingsGenerated { round: 1 }));
        assert!(deltas.contains(&DraftDelta::TransitionedTo {
            status: DraftStatus::MatchInProgress,
        }));
        assert_eq!(session.status, DraftStatus::MatchInProgress);
        assert_eq!(session.current_round, 1);

        // Should have 4 pairings (8 players / 2)
        let round_pairings: Vec<_> = session.pairings.iter().filter(|p| p.round == 1).collect();
        assert_eq!(round_pairings.len(), 4);

        // All 8 players should be paired, no duplicates
        let mut paired_players: Vec<PlayerId> = round_pairings
            .iter()
            .flat_map(|p| p.players.iter().copied())
            .collect();
        paired_players.sort_by_key(|p| p.0);
        paired_players.dedup();
        assert_eq!(paired_players.len(), 8);
    }

    #[test]
    fn swiss_pairings_include_bot_filled_seats() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;
        for (seat, slot) in session.seats.iter_mut().enumerate().take(8).skip(2) {
            *slot = DraftSeat::Bot {
                name: format!("Bot {seat}"),
            };
        }

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let round_pairings: Vec<_> = session.pairings.iter().filter(|p| p.round == 1).collect();
        assert_eq!(round_pairings.len(), 4);
        let mut paired_players: Vec<PlayerId> = round_pairings
            .iter()
            .flat_map(|p| p.players.iter().copied())
            .collect();
        paired_players.sort_by_key(|p| p.0);
        paired_players.dedup();
        assert_eq!(paired_players, (0u8..8).map(PlayerId).collect::<Vec<_>>());
    }

    #[test]
    fn report_match_result_updates_bot_records() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;
        session.seats[7] = DraftSeat::Bot {
            name: "Bot 7".to_string(),
        };
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();
        let pairing = session
            .pairings
            .iter()
            .find(|p| p.players.contains(&PlayerId(7)))
            .unwrap()
            .clone();

        apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: pairing.match_id,
                winner_seat: Some(7),
            },
            None,
        )
        .unwrap();

        let record = session.match_records.get(&PlayerId(7)).unwrap();
        assert_eq!(record.match_wins, 1);
    }

    #[test]
    fn single_elimination_rejects_non_eight_player_pods() {
        let (mut session, _) = test_session(4);
        session.status = DraftStatus::Deckbuilding;
        session.config.tournament_format = TournamentFormat::SingleElimination;

        let result = apply(&mut session, DraftAction::GeneratePairings, None);

        assert!(matches!(
            result,
            Err(DraftError::UnsupportedTournamentSize {
                format: TournamentFormat::SingleElimination,
                required: 8,
                actual: 4,
            })
        ));
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        assert!(session.pairings.is_empty());
    }

    #[test]
    fn complete_immediately_procedure_never_generates_pairings() {
        let (mut session, _) = commander_session(3);
        session.status = DraftStatus::Deckbuilding;
        // Deckbuilding is normally valid for pairing generation, and this
        // procedure's Swiss range admits a three-seat pod. The rejection below
        // therefore depends specifically on the CompleteImmediately guard,
        // rather than on a terminal status or an unsupported bracket size.
        session.config.tournament_format = TournamentFormat::Swiss;
        assert_eq!(
            session.kind.procedure().post_draft_play,
            PostDraftPlay::CompleteImmediately
        );

        assert!(matches!(
            apply(&mut session, DraftAction::GeneratePairings, None),
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Deckbuilding,
                ..
            })
        ));
        assert!(session.pairings.is_empty());
    }

    #[test]
    fn test_swiss_rematch_avoidance() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        // Generate round 1
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        // Record all round 1 pairings as opponent pairs
        let round1_pairs: Vec<[PlayerId; 2]> = session
            .pairings
            .iter()
            .filter(|p| p.round == 1)
            .map(|p| p.players)
            .collect();

        // Complete all round 1 pairings with alternating winners
        for (i, pairing) in session
            .pairings
            .iter_mut()
            .filter(|p| p.round == 1)
            .enumerate()
        {
            pairing.status = PairingStatus::Complete;
            let winner = pairing.players[i % 2];
            pairing.winner = Some(winner);
            ensure_match_record(&mut session.match_records, winner).match_wins += 1;
            let loser = pairing.players[(i + 1) % 2];
            ensure_match_record(&mut session.match_records, loser).match_losses += 1;
        }

        session.status = DraftStatus::RoundComplete;

        // Generate round 2
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let round2_pairs: Vec<[PlayerId; 2]> = session
            .pairings
            .iter()
            .filter(|p| p.round == 2)
            .map(|p| p.players)
            .collect();

        // Verify no rematches (when avoidable)
        let mut rematch_count = 0;
        for r2 in &round2_pairs {
            for r1 in &round1_pairs {
                if (r2[0] == r1[0] && r2[1] == r1[1]) || (r2[0] == r1[1] && r2[1] == r1[0]) {
                    rematch_count += 1;
                }
            }
        }
        assert_eq!(
            rematch_count, 0,
            "round 2 should avoid rematches with 8 players"
        );
    }

    #[test]
    fn swiss_four_pod_round_three_completes_the_round_robin() {
        // #7937: with 4 players and 3 rounds every rematch is avoidable —
        // round 3 is exactly the two pairs that have not met yet. The
        // history is CRAFTED (not driven through the rng) so the forcing
        // shape holds in every shuffle order: the 2-win leader A has already
        // faced both 1-win players, so any head-first pick without
        // backtracking rematches deterministically. The only rematch-free
        // completion is A–D / B–C.
        let (mut session, _) = test_session(4);
        let [a, b, c, d] = [0u8, 1, 2, 3].map(|seat| seat_player_id(&session, seat));

        let mk = |round: u8, table: u8, players: [PlayerId; 2], winner: PlayerId| DraftPairing {
            round,
            table,
            players,
            match_id: format!("r{round}-t{table}"),
            status: PairingStatus::Complete,
            winner: Some(winner),
        };
        session.pairings = vec![
            mk(1, 0, [a, b], a),
            mk(1, 1, [c, d], c),
            mk(2, 0, [a, c], a),
            mk(2, 1, [b, d], b),
        ];
        for (pid, wins, losses) in [(a, 2, 0), (b, 1, 1), (c, 1, 1), (d, 0, 2)] {
            let record = ensure_match_record(&mut session.match_records, pid);
            record.match_wins = wins;
            record.match_losses = losses;
        }
        session.current_round = 2;
        session.status = DraftStatus::RoundComplete;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let round3: HashSet<(PlayerId, PlayerId)> = session
            .pairings
            .iter()
            .filter(|p| p.round == 3)
            .map(|p| {
                let [x, y] = p.players;
                if x.0 <= y.0 {
                    (x, y)
                } else {
                    (y, x)
                }
            })
            .collect();
        let want: HashSet<(PlayerId, PlayerId)> = [(a, d), (b, c)]
            .into_iter()
            .map(|(x, y)| if x.0 <= y.0 { (x, y) } else { (y, x) })
            .collect();
        assert_eq!(
            round3, want,
            "round 3 must be the round-robin completion A–D / B–C — anything \
             else contains an avoidable rematch"
        );
    }

    /// Crafted-history session for direct `generate_swiss_pairings` calls.
    /// Distinct win counts put every player in a singleton bracket, so the
    /// in-bracket shuffle is the identity and the pool order is exactly the
    /// standings order — the scenarios below are deterministic in every rng.
    fn crafted_swiss_session(
        pod_size: u8,
        wins: &[u8],
        prior_round_one: &[[usize; 2]],
    ) -> (DraftSession, Vec<PlayerId>) {
        let (mut session, _) = test_session(pod_size);
        let pids: Vec<PlayerId> = (0..pod_size)
            .map(|seat| seat_player_id(&session, seat))
            .collect();
        for (pid, &w) in pids.iter().zip(wins) {
            ensure_match_record(&mut session.match_records, *pid).match_wins = w;
        }
        session.pairings = prior_round_one
            .iter()
            .enumerate()
            .map(|(t, &[x, y])| DraftPairing {
                round: 1,
                table: t as u8,
                players: [pids[x], pids[y]],
                match_id: format!("r1-t{t}"),
                status: PairingStatus::Complete,
                winner: Some(pids[x]),
            })
            .collect();
        (session, pids)
    }

    fn unordered([x, y]: [PlayerId; 2]) -> (PlayerId, PlayerId) {
        if x.0 <= y.0 {
            (x, y)
        } else {
            (y, x)
        }
    }

    #[test]
    fn swiss_backtracks_when_the_first_legal_partner_dead_ends() {
        // Pool order A,B,C,D (wins 3/2/1/0); only C–D is prior. A's FIRST
        // legal partner is B, but pairing A–B leaves C–D as a forced
        // rematch — the search must back out and land on A–C / B–D. A
        // first-legal-partner greedy without backtracking cannot reach
        // this answer.
        let (session, p) = crafted_swiss_session(4, &[3, 2, 1, 0], &[[2, 3]]);
        let mut rng = ChaCha20Rng::seed_from_u64(7);
        let (pairings, bye) = generate_swiss_pairings(&session, 2, &mut rng);
        assert_eq!(bye, None);
        let got: HashSet<(PlayerId, PlayerId)> =
            pairings.iter().map(|pr| unordered(pr.players)).collect();
        let want = HashSet::from([unordered([p[0], p[2]]), unordered([p[1], p[3]])]);
        assert_eq!(
            got, want,
            "the dead end behind A–B must back out to A–C / B–D"
        );
    }

    #[test]
    fn swiss_two_player_round_two_admits_the_unavoidable_rematch() {
        // With two players every later round repeats the only possible
        // pair — the rematch-free search fails and the fallback must still
        // produce the pairing instead of an empty round.
        let (session, p) = crafted_swiss_session(2, &[1, 0], &[[0, 1]]);
        let mut rng = ChaCha20Rng::seed_from_u64(7);
        let (pairings, bye) = generate_swiss_pairings(&session, 2, &mut rng);
        assert_eq!(bye, None);
        assert_eq!(
            pairings.len(),
            1,
            "the unavoidable rematch must be admitted"
        );
        assert_eq!(unordered(pairings[0].players), unordered([p[0], p[1]]));
    }

    #[test]
    fn swiss_bye_walks_up_when_the_bottom_bye_forces_a_rematch() {
        // 3 players, wins 2/1/0, prior A–B. Handing the bye to bottom C
        // leaves A–B as a forced rematch, so the bye must walk up to B and
        // pair A–C fresh.
        let (session, p) = crafted_swiss_session(3, &[2, 1, 0], &[[0, 1]]);
        let mut rng = ChaCha20Rng::seed_from_u64(7);
        let (pairings, bye) = generate_swiss_pairings(&session, 2, &mut rng);
        assert_eq!(
            bye,
            Some(p[1]),
            "the bye walks past the bottom seat to keep the round rematch-free"
        );
        assert_eq!(pairings.len(), 1);
        assert_eq!(unordered(pairings[0].players), unordered([p[0], p[2]]));
    }

    /// V19. The bracket is seeded for ANY even pod, not just eight seats.
    ///
    /// The `n == 8` leg is an EXACT-EQUALITY regression against the literal the
    /// generalization replaced, seat for seat. The `n == 4` leg is the one a
    /// 4-seat single-elimination Winston pod needs: the old literal indexed
    /// seats 4..7 and panicked below eight.
    #[test]
    fn se_bracket_is_seeded_for_any_even_pod() {
        fn round_one_pairs(kind: DraftKind, pod_size: u8) -> Vec<(u8, u8)> {
            let (mut session, _) = test_session(pod_size);
            // `allowed_pod_size_range` forces `pod_size == max_pod_size` under
            // single elimination, so the 4-seat bracket is reachable only for a
            // kind whose ceiling is 4 -- which is exactly why this row exists.
            session.kind = kind;
            session.config.kind = kind;
            session.config.tournament_format = TournamentFormat::SingleElimination;
            session.status = DraftStatus::Deckbuilding;
            apply(&mut session, DraftAction::GeneratePairings, None).unwrap();
            session
                .pairings
                .iter()
                .filter(|pairing| pairing.round == 1)
                .map(|pairing| (pairing.players[0].0, pairing.players[1].0))
                .collect()
        }

        assert_eq!(
            round_one_pairs(DraftKind::Premier, 8),
            vec![(0, 7), (1, 6), (2, 5), (3, 4)]
        );
        assert_eq!(round_one_pairs(DraftKind::Winston, 4), vec![(0, 3), (1, 2)]);
    }

    /// A started, drafting 2-seat Winston pod, built through the REAL reducer
    /// so its shared stack is the shape `StartDraft` produces rather than one
    /// a test invented.
    fn winston_started() -> DraftSession {
        let (mut session, source) = test_session(2);
        session.kind = DraftKind::Winston;
        session.config.kind = DraftKind::Winston;
        apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect("a human-only Winston pod starts");
        assert_eq!(session.status, DraftStatus::Drafting);
        session
    }

    /// The import legs that keep a crafted snapshot from PANICKING the reducer
    /// or from restoring a session nobody can play.
    ///
    /// Every leg here is reachable only from `import_draft_session`, which
    /// parses client-supplied JSON — so each is a hostile snapshot refused,
    /// not an internal invariant restated. The last one is the interesting
    /// one: it is not a shape check at all. A drafting session with three
    /// empty piles and a stocked stack satisfies every structural rule above
    /// it and is permanently stuck, so playability is asked directly, through
    /// the same `forced_decision` the timeout sweep uses rather than by
    /// re-deriving anything from pile sizes.
    #[test]
    fn a_shared_stack_snapshot_that_would_panic_or_stall_is_refused_at_import() {
        let reason_for = |mutate: &dyn Fn(&mut DraftSession)| -> String {
            let mut session = winston_started();
            mutate(&mut session);
            match session
                .validate_persisted_snapshot()
                .expect_err("a snapshot the reducer could not survive is not restorable")
            {
                DraftError::InvalidSharedStackConfiguration { reason } => reason,
                other => panic!("expected InvalidSharedStackConfiguration, got {other:?}"),
            }
        };

        // `apply_shared_stack_decision` indexes `pools[seat]` raw, and so does
        // `filter_for_player`. A short vector is an index-out-of-bounds, which
        // the release wasm profile turns into an aborted client.
        assert!(reason_for(&|session| session.pools.clear()).contains("per-seat vectors"));

        // `play_first_chooser` computes `(starting_seat + 1) % 2`, which
        // overflows a `u8` at 255.
        assert!(reason_for(&|session| {
            session.shared_stack.as_mut().unwrap().starting_seat = 255;
        })
        .contains("starting seat"));

        // The `inspected` contract's own rule: a seat has looked at piles up to
        // its cursor and no further. Bounded-per-pile is not the same claim, and
        // the gap is an over-reveal — the view slices every pile by `inspected`.
        assert!(reason_for(&|session| {
            let state = session.shared_stack.as_mut().unwrap();
            state.cursor = 0;
            let ahead = state.piles[1].len();
            state.inspected[1] = ahead;
        })
        .contains("beyond its cursor"));

        // Structurally perfect and permanently unplayable: no take (every pile
        // empty) and no decline (nothing later to advance onto), so
        // `forced_decision` finds nothing for the sweep either.
        assert!(reason_for(&|session| {
            let state = session.shared_stack.as_mut().unwrap();
            let emptied: Vec<DraftCardInstance> =
                state.piles.iter_mut().flat_map(std::mem::take).collect();
            state.main_stack.extend(emptied);
            state.inspected.iter_mut().for_each(|seen| *seen = 0);
            state.cursor = 0;
        })
        .contains("must admit a legal decision"));

        // PAIRED POSITIVE, and it is what keeps the legs above from passing on
        // a session that was never valid: the real started pod restores.
        winston_started()
            .validate_persisted_snapshot()
            .expect("a real started Winston snapshot restores");
    }

    /// The forced-draw notice vector's own import rule, and the migration the
    /// reducer performs for the shape the rule deliberately lets through.
    ///
    /// Two legs, and the ACCEPTED one is the interesting half: `forced_draws`
    /// carries `#[serde(default)]`, so a snapshot written before the field
    /// existed arrives EMPTY and must load — but an empty vector would then
    /// no-op every `get_mut` for the rest of the pod, silently costing that
    /// draft its notices. So the import accepts it and the next decision grows
    /// it.
    #[test]
    fn a_forced_draw_notice_vector_is_held_to_the_seat_count_or_migrated() {
        // Refused: a length that is neither empty nor one slot per seat is a
        // corrupt snapshot, not an old one.
        let mut wrong_length = winston_started();
        wrong_length
            .shared_stack
            .as_mut()
            .expect("a started Winston session carries its stack")
            .forced_draws = vec![None; 5];
        assert!(matches!(
            wrong_length.validate_persisted_snapshot(),
            Err(DraftError::InvalidSharedStackConfiguration { .. })
        ));

        // Accepted, and then MIGRATED. An empty vector is what the serde
        // default produces for a pre-field snapshot.
        let mut legacy = winston_started();
        legacy
            .shared_stack
            .as_mut()
            .expect("a started Winston session carries its stack")
            .forced_draws = Vec::new();
        legacy
            .validate_persisted_snapshot()
            .expect("a snapshot that predates the field still loads");

        let seat = legacy.shared_stack.as_ref().unwrap().active_seat;
        let pile = legacy.shared_stack.as_ref().unwrap().cursor;
        apply(
            &mut legacy,
            DraftAction::SharedStackDecision {
                seat,
                pile,
                decision: SharedStackPileDecision::Take,
            },
            None,
        )
        .expect("the first decision after a legacy load applies");
        assert_eq!(
            legacy.shared_stack.as_ref().unwrap().forced_draws.len(),
            legacy.seats.len(),
            "the reducer grows the vector rather than no-opping on it forever"
        );
    }

    /// A dimensionally VALID `SetLayout::Chaos` for a `pod_size`-seat,
    /// 3-pack `test_session`, so `validate_for_draft` passes it through and
    /// the only thing left that can refuse it is the distribution.
    fn chaos_layout(pod_size: u8) -> DraftSource {
        DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["TST".to_string()],
                assignments: vec![vec!["TST".to_string(); 3]; usize::from(pod_size)],
            },
        }
    }

    /// A shared-stack draft takes a named pack sequence, never a Chaos
    /// assignment: the shuffle that builds the stack destroys the
    /// `(seat, round)` identity a Chaos layout exists to express, and the
    /// privacy it keeps would leave the players unable to learn what pool they
    /// are drafting.
    ///
    /// The PAIRED POSITIVE is the load-bearing half. The identical layout,
    /// pod, and pack source start a Premier pod, so the Winston refusal is
    /// demonstrably about the distribution and not about the layout's
    /// dimensions, the fixture pool, or the two-seat pod — every one of which
    /// `validate_for_draft` and the pod-size gate could otherwise be answering.
    #[test]
    fn a_shared_stack_draft_refuses_a_chaos_layout() {
        let (mut premier, source) = test_session(2);
        premier.config.source = chaos_layout(2);
        apply(&mut premier, DraftAction::StartDraft, Some(&source))
            .expect("a pick-and-pass pod still drafts a Chaos layout");

        let (mut winston, source) = test_session(2);
        winston.kind = DraftKind::Winston;
        winston.config.kind = DraftKind::Winston;
        winston.config.source = chaos_layout(2);
        match apply(&mut winston, DraftAction::StartDraft, Some(&source))
            .expect_err("a shared stack does not deal a Chaos assignment")
        {
            DraftError::InvalidSharedStackConfiguration { reason } => {
                assert!(
                    reason.contains("Chaos"),
                    "the refusal must name the layout it refused, got {reason}"
                );
            }
            other => panic!("expected InvalidSharedStackConfiguration, got {other:?}"),
        }
        // Refused BEFORE anything is dealt: nothing was generated, so no
        // shared stack exists and the pod is still in its lobby.
        assert!(winston.shared_stack.is_none());
        assert_eq!(winston.status, DraftStatus::Lobby);
    }

    /// The OTHER two source shapes a shared stack admits, so the refusal above
    /// is demonstrably about the Chaos layout and not about set-backed pools.
    ///
    /// A cube generates packs exactly as a set does and names no seats, which
    /// is why `draft-wasm`'s cube entry point lets a Winston pod run from one;
    /// this is that permission asserted against the authority that grants it.
    #[test]
    fn a_shared_stack_draft_takes_a_named_sequence_and_a_cube() {
        let winston = DraftKind::Winston.procedure();
        assert!(!winston.allows_chaos_layout());
        assert!(winston
            .validate_source(&DraftSource::single_set("TST"))
            .is_ok());
        assert!(winston
            .validate_source(&DraftSource::Cube {
                id: "cube-1".to_string(),
                name: "A Cube".to_string(),
            })
            .is_ok());
        // Every other kind keeps the layout, read off the procedure table
        // rather than listed here: a new pick-and-pass kind joins this leg
        // without editing it.
        for kind in [
            DraftKind::Premier,
            DraftKind::Traditional,
            DraftKind::Sealed,
        ] {
            assert!(
                kind.procedure().allows_chaos_layout(),
                "{kind:?} still draws its boosters per seat and round"
            );
        }
    }

    /// The same rule at the IMPORT boundary, which `StartDraft` never guards:
    /// `import_draft_session` parses client-supplied JSON, so a Chaos layout
    /// can reach a live shared-stack session without passing the reducer.
    #[test]
    fn a_shared_stack_snapshot_carrying_a_chaos_layout_is_refused_at_import() {
        // Paired positive first, so the refusal below is about the layout.
        let started = winston_started();
        started
            .validate_persisted_snapshot()
            .expect("a real started Winston snapshot restores");

        let mut swapped = winston_started();
        swapped.config.source = chaos_layout(2);
        assert!(matches!(
            swapped.validate_persisted_snapshot(),
            Err(DraftError::InvalidSharedStackConfiguration { .. })
        ));
    }

    /// Every corrupt-shared-stack leg of `validate_persisted_snapshot`, which
    /// is the IMPORT TRUST BOUNDARY: `import_draft_session` parses
    /// client-supplied JSON, so each leg here is a hostile snapshot refused
    /// rather than an internal invariant.
    ///
    /// The over-inspection leg is the hidden-information one, and it is why
    /// the whole set is asserted rather than only the missing-stack leg that
    /// `draft-wasm` already covers: `inspected[i] > piles[i].len()` is a
    /// snapshot claiming a seat saw cards the pile does not hold, which is an
    /// over-reveal the moment a view projects `revealed` from `inspected` --
    /// and a slice panic before that.
    #[test]
    fn a_corrupt_shared_stack_snapshot_is_refused_at_import() {
        // Paired positive FIRST, so every refusal below is demonstrably about
        // the corruption and not about Winston.
        winston_started()
            .validate_persisted_snapshot()
            .expect("a real started Winston snapshot restores");

        let reason_for = |mutate: &dyn Fn(&mut DraftSession)| -> String {
            let mut session = winston_started();
            mutate(&mut session);
            match session
                .validate_persisted_snapshot()
                .expect_err("a corrupt shared stack is not a restorable snapshot")
            {
                DraftError::InvalidSharedStackConfiguration { reason } => reason,
                other => panic!("expected InvalidSharedStackConfiguration, got {other:?}"),
            }
        };

        // A drafting session's whole live state is the stack.
        assert!(reason_for(&|session| session.shared_stack = None).contains("must carry its stack"));
        // The two vectors that must both be `pile_count` long -- the piles and
        // the per-pile inspected prefixes, which are indexed in lockstep.
        assert!(reason_for(&|session| {
            session.shared_stack.as_mut().unwrap().piles.pop();
        })
        .contains("exactly 3 piles"));
        assert!(reason_for(&|session| {
            session.shared_stack.as_mut().unwrap().inspected.pop();
        })
        .contains("exactly 3 piles"));
        // Out-of-range authorities: a cursor past the last pile and a seat
        // past the last seat.
        assert!(reason_for(&|session| {
            session.shared_stack.as_mut().unwrap().cursor = 3;
        })
        .contains("cursor must be in range"));
        assert!(reason_for(&|session| {
            session.shared_stack.as_mut().unwrap().active_seat = 2;
        })
        .contains("cursor must be in range"));
        // THE HIDDEN-INFORMATION LEG: a prefix longer than the pile it indexes.
        assert!(reason_for(&|session| {
            let state = session.shared_stack.as_mut().unwrap();
            state.inspected[1] = state.piles[1].len() + 1;
        })
        .contains("inspected more cards than a pile holds"));

        // The counter-case, so the missing-stack refusal above is keyed on
        // DRAFTING and not on the kind: a lobby snapshot legitimately has no
        // stack yet.
        let mut lobby = winston_started();
        lobby.shared_stack = None;
        lobby.status = DraftStatus::Lobby;
        lobby
            .validate_persisted_snapshot()
            .expect("a lobby snapshot carries no stack yet");
    }

    /// V22's snapshot half: a non-Winston session's serialized JSON carries NO
    /// `shared_stack` key at all, so `skip_serializing_if` keeps every existing
    /// snapshot byte-identical.
    #[test]
    fn non_winston_sessions_serialize_without_a_shared_stack_key() {
        let (mut session, source) = test_session(2);
        let json = serde_json::to_value(&session).unwrap();
        assert!(json.get("shared_stack").is_none());
        apply(&mut session, DraftAction::StartDraft, Some(&source)).unwrap();
        let started = serde_json::to_value(&session).unwrap();
        assert!(started.get("shared_stack").is_none());
        // Reach-guard: the serializer demonstrably ran and the session is live.
        assert_eq!(started["status"], "Drafting");
        // Paired positive: a Winston session DOES carry the key, so the absence
        // above is `skip_serializing_if` and not a missing field.
        let mut winston: DraftSession =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        winston.shared_stack = Some(SharedStackState {
            main_stack: Vec::new(),
            piles: vec![Vec::new(); 3],
            starting_seat: 0,
            active_seat: 0,
            cursor: 0,
            inspected: vec![0; 3],
            decisions: 0,
            history: Vec::new(),
            forced_draws: Vec::new(),
        });
        let winston_json = serde_json::to_value(&winston).unwrap();
        assert!(winston_json.get("shared_stack").is_some());
        let back: DraftSession =
            serde_json::from_str(&serde_json::to_string(&winston).unwrap()).unwrap();
        assert_eq!(back.shared_stack, winston.shared_stack);
    }

    #[test]
    fn test_se_bracket_8_players() {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size: 8,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::SingleElimination,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..8)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let mut session = DraftSession::new(config, seats, "SE-TEST".to_string());
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairings: Vec<_> = session.pairings.iter().filter(|p| p.round == 1).collect();
        assert_eq!(pairings.len(), 4);

        // Standard seeded bracket: 0v7, 1v6, 2v5, 3v4
        assert_eq!(pairings[0].players, [PlayerId(0), PlayerId(7)]);
        assert_eq!(pairings[1].players, [PlayerId(1), PlayerId(6)]);
        assert_eq!(pairings[2].players, [PlayerId(2), PlayerId(5)]);
        assert_eq!(pairings[3].players, [PlayerId(3), PlayerId(4)]);
    }

    #[test]
    fn single_elimination_advances_pairing_winners() {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::LegacyBarrier,
            selection_policy: crate::types::DraftSelectionPolicy::default(),
            clock_policy: crate::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size: 8,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::SingleElimination,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        };
        let seats: Vec<DraftSeat> = (0..8)
            .map(|i| DraftSeat::Human {
                player_id: PlayerId(i),
                display_name: format!("Player {i}"),
            })
            .collect();
        let mut session = DraftSession::new(config, seats, "SE-TEST".to_string());
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        for (match_id, winner_seat) in [("r1-t0", 7), ("r1-t1", 6), ("r1-t2", 2), ("r1-t3", 4)] {
            apply(
                &mut session,
                DraftAction::ReportMatchResult {
                    match_id: match_id.to_string(),
                    winner_seat: Some(winner_seat),
                },
                None,
            )
            .unwrap();
        }

        assert_eq!(session.status, DraftStatus::RoundComplete);

        apply(&mut session, DraftAction::AdvanceRound, None).unwrap();
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairings: Vec<_> = session.pairings.iter().filter(|p| p.round == 2).collect();
        assert_eq!(pairings.len(), 2);
        assert_eq!(pairings[0].players, [PlayerId(7), PlayerId(6)]);
        assert_eq!(pairings[1].players, [PlayerId(2), PlayerId(4)]);
    }

    #[test]
    fn single_elimination_rejects_match_without_winner() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;
        session.config.tournament_format = TournamentFormat::SingleElimination;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let result = apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: "r1-t0".to_string(),
                winner_seat: None,
            },
            None,
        );

        assert!(matches!(
            result,
            Err(DraftError::MatchWinnerRequired { .. })
        ));
    }

    #[test]
    fn test_report_result_updates_records() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .clone();
        let winner_pid = pairing.players[0];

        apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: "r1-t0".to_string(),
                winner_seat: Some(winner_pid.0),
            },
            None,
        )
        .unwrap();

        let winner_record = session.match_records.get(&winner_pid).unwrap();
        assert_eq!(winner_record.match_wins, 1);
        assert_eq!(winner_record.wins, 1);

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap();
        assert_eq!(pairing.winner, Some(winner_pid));
        let loser_pid = if pairing.players[0] == winner_pid {
            pairing.players[1]
        } else {
            pairing.players[0]
        };
        let loser_record = session.match_records.get(&loser_pid).unwrap();
        assert_eq!(loser_record.match_losses, 1);
        assert_eq!(loser_record.losses, 1);
    }

    #[test]
    fn report_match_result_replaces_previous_result() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .clone();
        let first_winner = pairing.players[0];
        let second_winner = pairing.players[1];

        apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: pairing.match_id.clone(),
                winner_seat: Some(first_winner.0),
            },
            None,
        )
        .unwrap();
        apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: pairing.match_id.clone(),
                winner_seat: Some(second_winner.0),
            },
            None,
        )
        .unwrap();

        let first_record = session.match_records.get(&first_winner).unwrap();
        assert_eq!(first_record.match_wins, 0);
        assert_eq!(first_record.match_losses, 1);
        assert_eq!(first_record.wins, 0);
        assert_eq!(first_record.losses, 1);

        let second_record = session.match_records.get(&second_winner).unwrap();
        assert_eq!(second_record.match_wins, 1);
        assert_eq!(second_record.match_losses, 0);
        assert_eq!(second_record.wins, 1);
        assert_eq!(second_record.losses, 0);

        let updated_pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == pairing.match_id)
            .unwrap();
        assert_eq!(updated_pairing.winner, Some(second_winner));
    }

    #[test]
    fn report_match_result_replaces_legacy_completed_result() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .clone();
        let first_winner = pairing.players[0];
        let second_winner = pairing.players[1];

        session
            .pairings
            .iter_mut()
            .find(|p| p.match_id == pairing.match_id)
            .unwrap()
            .status = PairingStatus::Complete;
        ensure_match_record(&mut session.match_records, first_winner).match_wins = 1;
        ensure_match_record(&mut session.match_records, first_winner).wins = 1;
        ensure_match_record(&mut session.match_records, second_winner).match_losses = 1;
        ensure_match_record(&mut session.match_records, second_winner).losses = 1;

        apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: pairing.match_id.clone(),
                winner_seat: Some(second_winner.0),
            },
            None,
        )
        .unwrap();

        let first_record = session.match_records.get(&first_winner).unwrap();
        assert_eq!(first_record.match_wins, 0);
        assert_eq!(first_record.wins, 0);
        assert_eq!(first_record.match_losses, 1);
        assert_eq!(first_record.losses, 1);

        let second_record = session.match_records.get(&second_winner).unwrap();
        assert_eq!(second_record.match_wins, 1);
        assert_eq!(second_record.wins, 1);
        assert_eq!(second_record.match_losses, 0);
        assert_eq!(second_record.losses, 0);
    }

    #[test]
    fn report_match_result_can_override_after_round_complete() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let results: Vec<(String, u8)> = session
            .pairings
            .iter()
            .filter(|p| p.round == 1)
            .map(|p| (p.match_id.clone(), p.players[0].0))
            .collect();

        for (match_id, winner_seat) in results {
            apply(
                &mut session,
                DraftAction::ReportMatchResult {
                    match_id,
                    winner_seat: Some(winner_seat),
                },
                None,
            )
            .unwrap();
        }

        assert_eq!(session.status, DraftStatus::RoundComplete);

        let pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == "r1-t0")
            .unwrap()
            .clone();

        apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: pairing.match_id.clone(),
                winner_seat: Some(pairing.players[1].0),
            },
            None,
        )
        .unwrap();

        assert_eq!(session.status, DraftStatus::RoundComplete);
        let updated_pairing = session
            .pairings
            .iter()
            .find(|p| p.match_id == pairing.match_id)
            .unwrap();
        assert_eq!(updated_pairing.winner, Some(pairing.players[1]));
    }

    #[test]
    fn report_match_result_rejects_non_current_round_pairing() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let results: Vec<(String, u8)> = session
            .pairings
            .iter()
            .filter(|p| p.round == 1)
            .map(|p| (p.match_id.clone(), p.players[0].0))
            .collect();

        for (match_id, winner_seat) in results {
            apply(
                &mut session,
                DraftAction::ReportMatchResult {
                    match_id,
                    winner_seat: Some(winner_seat),
                },
                None,
            )
            .unwrap();
        }

        apply(&mut session, DraftAction::AdvanceRound, None).unwrap();
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let result = apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: "r1-t0".to_string(),
                winner_seat: Some(0),
            },
            None,
        );

        assert!(matches!(
            result,
            Err(DraftError::PairingNotInCurrentRound { .. })
        ));
    }

    #[test]
    fn test_all_results_transitions_round_complete() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::Deckbuilding;

        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();

        let results: Vec<(String, u8)> = session
            .pairings
            .iter()
            .filter(|p| p.round == 1)
            .map(|p| (p.match_id.clone(), p.players[0].0))
            .collect();

        for (match_id, winner_seat) in results {
            apply(
                &mut session,
                DraftAction::ReportMatchResult {
                    match_id,
                    winner_seat: Some(winner_seat),
                },
                None,
            )
            .unwrap();
        }

        assert_eq!(session.status, DraftStatus::RoundComplete);
    }

    #[test]
    fn test_advance_round_from_round_complete() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::RoundComplete;
        session.current_round = 1;

        let deltas = apply(&mut session, DraftAction::AdvanceRound, None).unwrap();

        assert_eq!(session.status, DraftStatus::Pairing);
        assert!(deltas.contains(&DraftDelta::RoundAdvanced { new_round: 2 }));
    }

    #[test]
    fn test_advance_round_wrong_status() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::MatchInProgress;

        let result = apply(&mut session, DraftAction::AdvanceRound, None);
        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::MatchInProgress,
                ..
            })
        ));
    }

    #[test]
    fn test_replace_seat_with_bot() {
        let (mut session, _) = test_session(8);

        let deltas = apply(
            &mut session,
            DraftAction::ReplaceSeatWithBot {
                seat: 3,
                name: Some("Chandra".to_string()),
            },
            None,
        )
        .unwrap();

        assert!(deltas.contains(&DraftDelta::SeatReplacedWithBot { seat: 3 }));
        assert!(matches!(
            &session.seats[3],
            DraftSeat::Bot { name } if name == "Chandra"
        ));
    }

    #[test]
    fn test_replace_seat_out_of_range() {
        let (mut session, _) = test_session(8);

        let result = apply(
            &mut session,
            DraftAction::ReplaceSeatWithBot {
                seat: 10,
                name: None,
            },
            None,
        );
        assert!(matches!(
            result,
            Err(DraftError::SeatOutOfRange {
                seat: 10,
                pod_size: 8
            })
        ));
    }

    #[test]
    fn test_generate_pairings_wrong_status() {
        let (mut session, _) = test_session(8);
        // session is in Lobby status
        let result = apply(&mut session, DraftAction::GeneratePairings, None);
        assert!(matches!(
            result,
            Err(DraftError::InvalidTransition {
                from: DraftStatus::Lobby,
                ..
            })
        ));
    }

    #[test]
    fn test_report_result_pairing_not_found() {
        let (mut session, _) = test_session(8);
        session.status = DraftStatus::MatchInProgress;

        let result = apply(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id: "nonexistent".to_string(),
                winner_seat: Some(0),
            },
            None,
        );
        assert!(matches!(result, Err(DraftError::PairingNotFound { .. })));
    }

    // ── SetSeatConnected coverage ────────────────────────────────────────

    #[test]
    fn set_seat_connected_updates_state_and_emits_delta() {
        let (mut session, _) = test_session(4);

        let deltas = apply(
            &mut session,
            DraftAction::SetSeatConnected {
                seat: 1,
                connected: false,
            },
            None,
        )
        .unwrap();

        assert!(deltas.contains(&DraftDelta::SeatConnectionChanged {
            seat: 1,
            connected: false,
        }));
        assert!(!session.connected_seats.get(1));
        // The other seats remain connected (default true).
        assert!(session.connected_seats.get(0));
        assert!(session.connected_seats.get(2));

        // View now reflects the change.
        let view = crate::view::filter_for_player(&session, 0);
        assert!(!view.seats[1].connected);
        assert!(view.seats[0].connected);
    }

    #[test]
    fn set_seat_connected_out_of_range_errors() {
        let (mut session, _) = test_session(4);

        let result = apply(
            &mut session,
            DraftAction::SetSeatConnected {
                seat: 99,
                connected: false,
            },
            None,
        );
        assert!(matches!(
            result,
            Err(DraftError::SeatOutOfRange {
                seat: 99,
                pod_size: 4
            })
        ));
    }

    #[test]
    fn set_seat_connected_on_bot_seat_errors() {
        let (mut session, _) = test_session(4);
        session.seats[2] = DraftSeat::Bot {
            name: "TestBot".to_string(),
        };

        let result = apply(
            &mut session,
            DraftAction::SetSeatConnected {
                seat: 2,
                connected: false,
            },
            None,
        );
        assert!(matches!(result, Err(DraftError::SeatIsBot { seat: 2 })));
    }

    #[test]
    fn seat_flags_resize_preserves_existing_entries() {
        // SeatFlags::ensure_len uses Vec::resize semantics — existing entries
        // survive on grow, new slots default to the passed-in default.
        let mut flags = SeatFlags::all_false(2);
        flags.set(0, true);
        flags.ensure_len(4, true);

        assert!(flags.get(0)); // preserved
        assert!(!flags.get(1)); // preserved
        assert!(flags.get(2)); // new slot, default true
        assert!(flags.get(3)); // new slot, default true
    }

    #[test]
    fn swiss_bye_in_odd_pod_is_credited_a_match_win() {
        // Odd pod -> exactly one player takes a bye each round.
        let (mut session, _) = test_session(3);
        session.status = DraftStatus::Deckbuilding; // satisfy the pairing-generation guard
        apply_generate_pairings(&mut session).unwrap();

        // Three players: one two-player pairing plus one bye.
        assert_eq!(
            session.pairings.iter().filter(|p| p.round == 1).count(),
            1,
            "the two paired players get exactly one pairing",
        );
        let paired_players = session
            .pairings
            .iter()
            .find(|pairing| pairing.round == 1)
            .expect("round one pairing")
            .players;
        let bye = (0..session.seats.len() as u8)
            .map(|seat| seat_player_id(&session, seat))
            .find(|player| !paired_players.contains(player))
            .expect("one player is unpaired in a three-player pod");
        assert_eq!(
            session
                .match_records
                .get(&bye)
                .map(|record| record.match_wins),
            Some(1),
            "the specific unpaired player earns exactly one match win",
        );
        for paired_player in paired_players {
            assert_eq!(
                session
                    .match_records
                    .get(&paired_player)
                    .map_or(0, |record| record.match_wins),
                0,
                "a paired player must not receive the bye win",
            );
        }

        // With the round guard gone, a RoundComplete session generates the NEXT round.
        session.status = DraftStatus::RoundComplete;
        apply_generate_pairings(&mut session).expect("round two generates from RoundComplete");
        assert_eq!(
            session
                .pairings
                .iter()
                .filter(|pairing| pairing.round == 1)
                .count(),
            1,
            "generating round two must not append to round one",
        );
        assert_eq!(
            session
                .pairings
                .iter()
                .filter(|pairing| pairing.round == 2)
                .count(),
            1,
            "a three-player pod pairs exactly one table in round two",
        );
        assert_eq!(
            session
                .match_records
                .get(&bye)
                .map(|record| record.match_wins),
            Some(1),
            "the round-one bye is not re-credited by round-two generation",
        );
    }

    // ---------------------------------------------------------------------
    // CR 903.13e / CR 903.13f(3): the concession LATCH, and the reducer
    // wiring that consumes it.
    // ---------------------------------------------------------------------

    /// A Commander Draft session whose packs came from `set_code`.
    fn commander_draft_session(set_code: &str) -> DraftSession {
        let (mut session, _) = test_session(4);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        session.config.source = DraftSource::single_set(set_code);
        session
    }

    /// U7 row 10 -- set gating, asserted as a pair on one axis. Only the set
    /// code differs between the two halves, and the `Some` half is the reach
    /// guard: without it, "grants nothing" would be satisfied by a latch that
    /// hard-codes the default.
    #[test]
    fn commander_draft_latches_concessions_from_the_granting_set_only() {
        assert_eq!(
            session_concessions(&commander_draft_session("CMM")),
            draft_set_concessions("CMM"),
            "a CMM Commander Draft must concede exactly what CR 903.13e/f say CMM concedes"
        );
        assert!(
            !session_concessions(&commander_draft_session("CMM"))
                .fillers
                .is_empty(),
            "reach guard: CR 903.13e names Commander Masters as a granting set"
        );
        assert_eq!(
            session_concessions(&commander_draft_session("NEO")),
            DraftSetConcessions::default(),
            "CR 903.13e names no set outside its own list"
        );
    }

    /// Multi-set sources -- CR 903.13e/f condition each grant on what the draft
    /// CONTAINED, so a Commander Draft whose boosters came from several sets
    /// carries every grant those sets make.
    ///
    /// A repeated granting code is still one set, so it concedes exactly what
    /// the single-set draft does -- that half proves the latch reads set
    /// IDENTITY and not sequence length, and it is the shape a multi-set
    /// selection produces for an ordinary three-pack CMM draft.
    ///
    /// The mixed half is the rules-correct union: a CMM+CLB draft concedes The
    /// Prismatic Piper AND Faceless One, and keeps CR 903.13f(3)'s partner
    /// grant because it contained Commander Masters boosters. Both a latch that
    /// answers with pack 1's set (dropping CLB's filler) and one that refuses
    /// to answer when the sets disagree (dropping both) red here.
    ///
    /// Reachable: `create_multiplayer_draft` resolves its Commander pool input
    /// through `ResolvedSetSelection`, which builds `DraftSource::Set` from the
    /// host's whole pack sequence.
    #[test]
    fn a_mixed_set_commander_draft_concedes_every_contained_sets_grants() {
        let mut repeated = commander_draft_session("CMM");
        repeated.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["CMM".to_string(), "cmm".to_string(), "CMM".to_string()],
            },
        };
        assert_eq!(
            session_concessions(&repeated),
            draft_set_concessions("CMM"),
            "one set named three times is still one set, casing included"
        );

        let mut mixed = commander_draft_session("CMM");
        mixed.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["CMM".to_string(), "CLB".to_string(), "CMM".to_string()],
            },
        };
        assert_eq!(
            session_concessions(&mixed),
            draft_set_concessions_for(["CMM", "CLB"]),
            "CR 903.13e: the draft contained both sets, so both grants stand"
        );
        assert_eq!(
            session_concessions(&mixed).fillers.len(),
            2,
            "reach guard: CMM and CLB name DIFFERENT cards, so the union holds two"
        );
        assert_eq!(
            session_concessions(&mixed).partner_grant,
            draft_set_concessions("CMM").partner_grant,
            "CR 903.13f(3): the draft contained Commander Masters boosters"
        );
    }

    #[test]
    fn chaos_commander_concessions_use_assignments_not_unselected_candidates() {
        let mut session = commander_draft_session("CMM");
        session.config.source = DraftSource::Set {
            layout: SetLayout::Chaos {
                candidate_codes: vec!["CMM".to_string(), "CLB".to_string()],
                assignments: vec![
                    vec!["CLB".to_string(); 3],
                    vec!["CLB".to_string(); 3],
                    vec!["CLB".to_string(); 3],
                    vec!["CLB".to_string(); 3],
                ],
            },
        };

        assert_eq!(concession_set_codes(&session), vec!["CLB"]);
    }

    /// The latched set codes are what the draft CONTAINED -- distinct, and
    /// scoped to Commander Draft. This is the value `filter_for_player`
    /// publishes, so it is asserted at its own seam rather than only through
    /// the concessions it feeds.
    #[test]
    fn the_latched_set_codes_are_the_distinct_sets_a_commander_draft_contained() {
        let mut mixed = commander_draft_session("CMM");
        mixed.config.source = DraftSource::Set {
            layout: SetLayout::UniformByRound {
                codes: vec!["CMM".to_string(), "CLB".to_string(), "cmm".to_string()],
            },
        };
        assert_eq!(
            concession_set_codes(&mixed),
            vec!["CMM", "CLB"],
            "a set names its CR 903.13e condition once however many boosters it filled"
        );

        let mut cube = commander_draft_session("CMM");
        cube.config.source = DraftSource::Cube {
            id: "cube-1".to_string(),
            name: "Cube".to_string(),
        };
        assert!(
            concession_set_codes(&cube).is_empty(),
            "a cube contains no draft boosters from any set"
        );

        let mut premier = commander_draft_session("CMM");
        premier.kind = DraftKind::Premier;
        assert!(
            concession_set_codes(&premier).is_empty(),
            "CR 903.13 scopes both rules to Commander Draft"
        );
    }

    /// U7 row 11 -- wrong draft kind. CR 903.13e lives in CR 903.13, which
    /// scopes it to Commander Draft; the same set code under a Premier draft
    /// concedes nothing.
    #[test]
    fn a_premier_draft_of_a_granting_set_concedes_nothing() {
        let mut session = commander_draft_session("CMM");
        session.kind = DraftKind::Premier;
        session.config.kind = DraftKind::Premier;
        assert_eq!(
            session_concessions(&session),
            DraftSetConcessions::default()
        );
    }

    /// U7 row 12 -- cube source. A cube contains no draft boosters from any
    /// set, so it exercises the `None`-shaped arm of the latch's inner match.
    #[test]
    fn a_cube_commander_draft_concedes_nothing() {
        let mut session = commander_draft_session("CMM");
        session.config.source = DraftSource::Cube {
            id: "CMM".to_string(),
            name: "A cube that happens to be named for the set".to_string(),
        };
        assert_eq!(
            session_concessions(&session),
            DraftSetConcessions::default(),
            "the authority is what the DRAFT CONTAINED, not what the source is called"
        );
    }

    /// Seat a Commander Draft in deckbuilding with a `pool_size`-card pool for
    /// seat 0, none of which is the filler.
    fn deckbuilding_commander_draft(set_code: &str, pool_size: usize) -> DraftSession {
        let mut session = commander_draft_session(set_code);
        session.status = DraftStatus::Deckbuilding;
        session.config.min_deck_size = 60;
        session.pools[0] = (0..pool_size)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: set_code.to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();
        session
    }

    /// U7 row 13 -- end to end through the reducer. This is the assertion that
    /// proves the latch is WIRED into `apply_submit_deck` and not merely
    /// defined: the accept and the reject differ only in the filler count, and
    /// a latch that never reached the validator would accept both.
    #[test]
    fn submit_deck_applies_the_latched_filler_grant() {
        let filler = draft_set_concessions("CMM").fillers.remove(0);

        let deck_with = |copies: usize| {
            let mut deck: Vec<String> = (0..60 - copies).map(|i| format!("Card {i}")).collect();
            deck.extend(std::iter::repeat_n(filler.card_name.clone(), copies));
            deck
        };
        let designations = vec![filler.card_name.clone(), filler.card_name.clone()];

        // Two added copies, both designated -> accepted.
        let mut session = deckbuilding_commander_draft("CMM", 60);
        let deltas = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: deck_with(2),
                commanders: designations.clone(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();
        assert!(deltas.contains(&DraftDelta::DeckSubmitted { seat: 0 }));

        // Three -> rejected by CR 903.13e's cap.
        let mut session = deckbuilding_commander_draft("CMM", 60);
        let result = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: deck_with(3),
                commanders: designations,
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        );
        assert!(
            matches!(result, Err(DraftError::ValidationFailed { .. })),
            "expected ValidationFailed, got {result:?}"
        );
    }

    /// The designation is SNAPSHOTTED onto the submission record, not dropped
    /// at the reducer seam. Without this, everything above could pass while
    /// the P9 handoff received an empty list.
    #[test]
    fn submit_deck_snapshots_the_designation_onto_the_submission() {
        let filler = draft_set_concessions("CMM").fillers.remove(0);
        let mut session = deckbuilding_commander_draft("CMM", 60);
        let mut main_deck: Vec<String> = (0..59).map(|i| format!("Card {i}")).collect();
        main_deck.push(filler.card_name.clone());

        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: vec![filler.card_name.clone()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .unwrap();

        assert_eq!(
            session.submitted_decks[&PlayerId(0)].commanders,
            vec![filler.card_name],
            "the designation must survive the reducer, not be dropped at it"
        );
    }

    /// U9 row 8b -- the REDUCER bound (CR 702.124g), independent of any wire
    /// guard. This is the half that proves a payload arriving by a route the
    /// server never sees -- draft-wasm's local/P2P submit, a future transport
    /// -- is still bounded. Written off the constant, never the literal 3.
    #[test]
    fn submit_deck_rejects_more_than_max_commander_designations() {
        let mut session = deckbuilding_commander_draft("CMM", 60);
        let main_deck: Vec<String> = (0..60).map(|i| format!("Card {i}")).collect();
        let over_bound: Vec<String> = (0..=MAX_COMMANDER_DESIGNATIONS)
            .map(|i| format!("Card {i}"))
            .collect();

        let result = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: main_deck.clone(),
                commanders: over_bound,
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        );
        let Err(DraftError::ValidationFailed { errors }) = result else {
            panic!("expected ValidationFailed, got {result:?}");
        };
        assert!(
            errors.iter().any(|e| matches!(
                e,
                LimitedDeckError::TooManyCommanders { maximum, .. }
                    if *maximum == MAX_COMMANDER_DESIGNATIONS
            )),
            "expected TooManyCommanders, got {errors:?}"
        );

        // Paired positive reach-guard: exactly the bound is accepted, so the
        // rejection above cannot pass by the whole path being closed.
        let mut session = deckbuilding_commander_draft("CMM", 60);
        let at_bound: Vec<String> = (0..MAX_COMMANDER_DESIGNATIONS)
            .map(|i| format!("Card {i}"))
            .collect();
        assert!(apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: at_bound,
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .is_ok());
    }

    /// U9 row 9 -- the WIRING of the CR 702.124h multiset guard: that
    /// `apply_submit_deck` surfaces it as `DraftError::ValidationFailed`
    /// rather than swallowing it. The RULE itself (that the comparison is a
    /// multiset and not a membership test) is asserted one layer down, in
    /// `validation.rs`, where `validate_limited_deck` is directly callable and
    /// the `(0,2,2)`/`(0,1,2)` pair isolates the single axis. Neither
    /// substitutes for the other: this test passes under a membership
    /// implementation, and that one passes with the guard unwired from here.
    #[test]
    fn submit_deck_rejects_a_designation_the_deck_does_not_contain() {
        let mut session = deckbuilding_commander_draft("CMM", 60);
        let main_deck: Vec<String> = (0..60).map(|i| format!("Card {i}")).collect();

        let result = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: main_deck.clone(),
                commanders: vec!["Card 999".to_string()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        );
        let Err(DraftError::ValidationFailed { errors }) = result else {
            panic!("expected ValidationFailed, got {result:?}");
        };
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, LimitedDeckError::CommanderNotInDeck { .. })),
            "expected CommanderNotInDeck, got {errors:?}"
        );

        // Paired positive: the same shape with a name the deck does contain.
        let mut session = deckbuilding_commander_draft("CMM", 60);
        assert!(apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck,
                commanders: vec!["Card 0".to_string()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .is_ok());
    }
    // -------------------------------------------------------------------
    // PF3 / U23 — CR 903.13a + CR 800.1: the kind's seat floor, enforced in
    // the reducer, which is the path every entry point actually takes.
    // -------------------------------------------------------------------

    /// A `CommanderDraft` session with `pod_size` seats, still in `Lobby`.
    fn commander_session(pod_size: u8) -> (DraftSession, FixturePackSource) {
        let (mut session, source) = test_session(pod_size);
        session.kind = DraftKind::CommanderDraft;
        session.config.kind = DraftKind::CommanderDraft;
        // CR 903.13f(1): the Commander Draft deck floor.
        session.config.min_deck_size = 60;
        (session, source)
    }

    /// VM row 1 — the floor is READ FROM THE PROCEDURE TABLE, not hard-coded.
    ///
    /// Revert the `seat_count < procedure.min_pod_size` guard in
    /// `apply_start_draft` and the 2-seat Commander pod below starts happily.
    #[test]
    fn start_draft_refuses_a_pod_below_the_kinds_seat_floor() {
        let (mut session, source) = commander_session(2);
        let result = apply(&mut session, DraftAction::StartDraft, Some(&source));

        assert!(
            matches!(result, Err(DraftError::PodBelowMinimumSize { .. })),
            "CR 903.13a + CR 800.1: a 2-seat Commander pod is below the floor: {result:?}"
        );
        assert_eq!(
            session.status,
            DraftStatus::Lobby,
            "the refusal must leave the session un-started"
        );

        // Paired positive reach-guard: AT the floor the same session starts.
        // Without this, a guard that refused every pod would pass the negative.
        let (mut session, source) = commander_session(3);
        apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect("a 3-seat Commander pod is exactly at its floor");
        assert_ne!(session.status, DraftStatus::Lobby);

        // Hostile sibling — THE KIND AXIS. Premier's floor is 2 and Swiss
        // admits 2..=8, so a floor written as a kind-blind `>= 3` reds here.
        // This is the fixture that distinguishes "reads the procedure" from
        // "hard-codes 3".
        let (mut session, source) = test_session(2);
        apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect("a 2-seat Premier pod is at ITS floor and must still start");
    }

    /// VM row 2 — the error names the KIND, and the two size guards COEXIST.
    ///
    /// Reverting to `UnsupportedTournamentSize` reds the first assertion:
    /// a `TournamentFormat` payload is exactly the kind-blindness this guard
    /// exists to remove.
    #[test]
    fn the_seat_floor_error_names_the_kind_not_a_tournament_format() {
        let (mut session, source) = commander_session(2);
        let err = apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect_err("below the floor");
        assert!(
            matches!(
                err,
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::CommanderDraft,
                    required: 3,
                    actual: 2,
                }
            ),
            "the error must carry the kind and both counts: {err:?}"
        );

        // Multi-authority: a 1-seat Premier pod violates BOTH the kind floor
        // (min_pod_size 2) and Swiss's 2..=8 bracket. This pins the guard
        // ORDER this phase chose — the floor is the more fundamental
        // precondition, and it is kind-general where the bracket is scoped to
        // `PostDraftPlay::TournamentPairings`.
        let (mut session, source) = test_session(1);
        let err = apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect_err("below Premier's floor");
        assert!(
            matches!(
                err,
                DraftError::PodBelowMinimumSize {
                    kind: DraftKind::Premier,
                    required: 2,
                    actual: 1,
                }
            ),
            "{err:?}"
        );

        // Sibling that must NOT change: 9 seats PASSES the floor and trips the
        // bracket. The two guards coexist rather than alternate, which is what
        // makes them two rules and not two spellings of one.
        let (mut session, source) = test_session(9);
        let err = apply(&mut session, DraftAction::StartDraft, Some(&source))
            .expect_err("above Swiss's bracket");
        assert!(
            matches!(
                err,
                DraftError::UnsupportedTournamentSize {
                    format: TournamentFormat::Swiss,
                    actual: 9,
                    ..
                }
            ),
            "a 9-seat Premier pod must still report the BRACKET rule: {err:?}"
        );
    }

    // -------------------------------------------------------------------
    // PF3 / U26 — CR 903.3's designation floor, on the PRODUCTION path.
    // -------------------------------------------------------------------

    /// A session of `kind` parked in `Deckbuilding` with seat 0's pool seeded.
    fn deckbuilding_session(kind: DraftKind) -> DraftSession {
        let (mut session, _) = test_session(4);
        session.kind = kind;
        session.config.kind = kind;
        session.config.min_deck_size = kind.procedure().min_deck_size;
        session.status = DraftStatus::Deckbuilding;
        session.pools[0] = (0..42)
            .map(|i| DraftCardInstance {
                instance_id: format!("card-{i}"),
                name: format!("Card {i}"),
                set_code: "TST".to_string(),
                collector_number: format!("{i}"),
                printing: None,
                rarity: "common".to_string(),
                colors: Vec::new(),
                cmc: 0,
                type_line: String::new(),
                land_kind: None,
                draft_effect: None,
            })
            .collect();
        session
    }

    /// CR 100.4b: the copies outside an accepted exact-copy deck are the copies
    /// the workspace's registration (export, autosave) reports outside it,
    /// even when a drafted copy and an added copy share a name: the added
    /// Forest leaves the drafted twin in the sideboard on both paths.
    #[test]
    fn an_accepted_exact_copy_deck_and_its_registration_hold_the_same_sideboard() {
        use crate::workspace::{
            resolve_deck_registration, DeckRegistrationRoute, DraftRegistrationCopy,
            DraftRegistrationRequest, DraftRegistrationSlot,
        };

        let mut session = deckbuilding_session(DraftKind::Premier);
        for card in &mut session.pools[0][..2] {
            card.name = "Forest".to_string();
        }
        let ids: Vec<String> = session.pools[0]
            .iter()
            .map(|card| card.instance_id.clone())
            .collect();
        let drafted = |index: usize| ids[index].clone();
        // A drafted Forest, an added Forest, then 38 more drafted cards.
        let mut main_deck = vec!["Forest".to_string(), "Forest".to_string()];
        main_deck.extend((2..40).map(|index| session.pools[0][index].name.clone()));
        let mut selection = vec![Some(drafted(0)), None];
        selection.extend((2..40).map(|index| Some(drafted(index))));
        let mut slots = vec![
            DraftRegistrationSlot::Drafted {
                instance_id: drafted(0),
            },
            DraftRegistrationSlot::Added {
                instance_id: "added-forest".to_string(),
                name: "Forest".to_string(),
            },
        ];
        slots.extend((2..40).map(|index| DraftRegistrationSlot::Drafted {
            instance_id: drafted(index),
        }));
        let registration = |route| {
            resolve_deck_registration(&DraftRegistrationRequest {
                route,
                pool: session.pools[0]
                    .iter()
                    .map(|card| DraftRegistrationCopy {
                        instance_id: card.instance_id.clone(),
                        name: card.name.clone(),
                    })
                    .collect(),
                main_deck: slots.clone(),
            })
        };
        let exact = registration(DeckRegistrationRoute::ExactCopies);
        let by_name = registration(DeckRegistrationRoute::Names);

        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: main_deck.clone(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: Some(selection),
                printings: Vec::new(),
            },
            None,
        )
        .expect("the exact-copy deck submits");
        let accepted = session.submitted_decks[&PlayerId(0)]
            .accepted_copy_partition
            .as_ref()
            .expect("an exact-copy submission keeps its partition");
        let accepted_ids: Vec<String> = accepted
            .sideboard
            .iter()
            .map(|copy| copy.instance_id.clone())
            .collect();
        let accepted_names: Vec<String> = accepted
            .sideboard
            .iter()
            .map(|copy| copy.name.clone())
            .collect();

        assert_eq!(accepted_ids, vec![drafted(1), drafted(40), drafted(41)]);
        assert_eq!(exact.sideboard_instance_ids, accepted_ids);
        assert_eq!(exact.sideboard, accepted_names);
        assert_eq!(exact.main_deck, main_deck);
        // The names route, by contrast, counts the added Forest as the twin.
        assert_eq!(
            by_name.sideboard_instance_ids,
            vec![drafted(40), drafted(41)]
        );
    }

    /// CR 712.6a + CR 702.139a: Bala Ged Recovery // Bala Ged Sanctuary (front
    /// a {2}{G} Sorcery, "Return target card from your graveyard to your
    /// hand."; back a Land) has only its front face's characteristics in a
    /// starting deck, whichever face's name a Cube recorded. The builder's
    /// deck statistics and the submission's companion check read the same
    /// off-stack authority: with 39 Forests, either spelling is one
    /// mana-value-3 sorcery, so Gyruda, Doom of Depths ("Your starting deck
    /// contains only cards with even mana values.") is not an eligible
    /// companion. Real records from the committed integration card fixture.
    #[test]
    fn either_face_name_of_a_double_faced_card_counts_and_admits_as_its_front_face() {
        use crate::workspace::{
            analyze_workspace_deck, DraftWorkspaceDeckRequest, DraftWorkspaceVirtualCopy,
            DraftWorkspaceZone,
        };

        const GYRUDA: &str = "Gyruda, Doom of Depths";
        let db = engine::database::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .expect("the committed integration card fixture loads");
        let session = deckbuilding_session(DraftKind::Premier);
        let forests = |count: usize| vec!["Forest".to_string(); count];
        // Control: forty Forests meet Gyruda's condition because each has mana value 0.
        check_submission_companion(&session, Some(&db), &forests(40), &[], Some(GYRUDA))
            .expect("an all-land deck admits Gyruda");

        let mut statistics = Vec::new();
        for name in ["Bala Ged Recovery", "Bala Ged Sanctuary"] {
            let mut deck = vec![name.to_string()];
            deck.extend(forests(39));
            let refused = check_submission_companion(&session, Some(&db), &deck, &[], Some(GYRUDA));
            assert!(
                matches!(
                    &refused,
                    Err(DraftError::ValidationFailed { errors })
                        if errors == &[LimitedDeckError::IneligibleCompanion {
                            name: GYRUDA.to_string(),
                        }]
                ),
                "{name}: {refused:?}"
            );

            let mut copy = session.pools[0][0].clone();
            copy.name = name.to_string();
            let analysis = analyze_workspace_deck(
                &db,
                &DraftWorkspaceDeckRequest {
                    physical_deck: vec![copy],
                    virtual_deck: (0..39)
                        .map(|index| DraftWorkspaceVirtualCopy {
                            instance_id: format!("forest-{index}"),
                            name: "Forest".to_string(),
                            zone: DraftWorkspaceZone::Deck,
                        })
                        .collect(),
                    ..Default::default()
                },
            );
            statistics.push(analysis.statistics.expect("every Deck card resolves"));
        }
        assert_eq!(statistics[0], statistics[1]);
        assert_eq!((statistics[0].lands, statistics[0].spells), (39, 1));
        assert_eq!(statistics[0].curve, [0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(statistics[0].color_pips, [0, 0, 0, 0, 1]);
    }

    /// A deck of exactly `min_deck_size` cards drawn from that seeded pool,
    /// padded with basic lands (available in unlimited quantity).
    fn pooled_deck(min_deck_size: usize) -> Vec<String> {
        let mut deck: Vec<String> = (0..40).map(|i| format!("Card {i}")).collect();
        deck.extend(std::iter::repeat_n(
            "Plains".to_string(),
            min_deck_size - 40,
        ));
        deck
    }

    #[test]
    fn custom_cube_submission_keeps_its_configured_twenty_card_floor() {
        let deck = std::iter::repeat_n("Forest".to_string(), 20).collect::<Vec<_>>();
        let cube_session = |minimum| {
            let mut session = deckbuilding_session(DraftKind::Premier);
            session.config.source = DraftSource::Cube {
                id: "custom-cube".to_string(),
                name: "Twenty Card Cube".to_string(),
            };
            session.config.min_deck_size = minimum;
            session
        };

        let mut accepted = cube_session(20);
        let deltas = apply(
            &mut accepted,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: deck.clone(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .expect("the configured twenty-card Cube deck submits");
        assert!(deltas.contains(&DraftDelta::DeckSubmitted { seat: 0 }));
        assert_eq!(accepted.submitted_decks[&PlayerId(0)].main_deck, deck);

        for (minimum, source) in [
            (
                21,
                DraftSource::Cube {
                    id: "custom-cube".to_string(),
                    name: "Twenty Card Cube".to_string(),
                },
            ),
            (40, DraftSource::single_set("TST")),
        ] {
            let mut session = cube_session(minimum);
            session.config.source = source;
            let err = apply(
                &mut session,
                DraftAction::SubmitDeck {
                    seat: 0,
                    main_deck: deck.clone(),
                    commanders: Vec::new(),
                    companion: None,
                    copy_selection: None,
                    printings: Vec::new(),
                },
                None,
            )
            .expect_err("the session minimum must still be enforced");
            let DraftError::ValidationFailed { errors } = err else {
                panic!("expected ValidationFailed, got {err:?}");
            };
            assert!(errors.contains(&LimitedDeckError::TooFewCards {
                actual: 20,
                minimum
            }));
            assert!(session.submitted_decks.is_empty());
        }
    }

    /// VM row 9 — the PRODUCTION-PATH row for CR 903.3's floor.
    ///
    /// `validation.rs`'s rows enter at `validate_limited_deck` directly and so
    /// cannot see `session.rs`'s 7th argument at all: revert that argument to a
    /// literal `0` and every one of them stays green while real submissions
    /// silently accept an undesignated Commander deck. This row enters through
    /// `apply`, which is the entry real submissions use.
    #[test]
    fn apply_submit_deck_enforces_the_kinds_designation_floor() {
        let mut session = deckbuilding_session(DraftKind::CommanderDraft);
        let deck = pooled_deck(60);

        let err = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: deck.clone(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .expect_err("CR 903.3: a Commander deck must designate a commander");
        let DraftError::ValidationFailed { errors } = &err else {
            panic!("expected ValidationFailed, got {err:?}");
        };
        assert!(
            errors.contains(&LimitedDeckError::TooFewCommanders {
                designated: 0,
                minimum: 1,
            }),
            "{errors:?}"
        );
        assert!(
            session.submitted_decks.is_empty(),
            "the refusal must land before `submitted_decks.insert`"
        );

        // Paired positive reach-guard: one BACKED designation is accepted and
        // reaches the insert. Without it, a reducer that refused every
        // Commander submission would satisfy the negative above.
        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: deck,
                commanders: vec!["Card 0".to_string()],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .expect("one backed designation satisfies the floor");
        assert_eq!(session.submitted_decks.len(), 1);
    }

    /// VM row 9's hostile siblings — the KIND axis and the CAP axis.
    #[test]
    fn the_designation_floor_is_the_kinds_and_does_not_displace_the_cap() {
        // KIND axis: Premier's `commanders_required` is 0, so an empty
        // designation must still be accepted. This is what proves the value is
        // read from `session.kind.procedure()` rather than hardcoded to 1.
        let mut session = deckbuilding_session(DraftKind::Premier);
        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: pooled_deck(40),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .expect("CR 905.1a kinds designate no commander");
        assert_eq!(session.submitted_decks.len(), 1);

        // CAP axis: CR 702.124g's cap is raised by `apply_submit_deck`'s own
        // early `return`, upstream of the validator. Adding the floor must not
        // displace it.
        let mut session = deckbuilding_session(DraftKind::CommanderDraft);
        let err = apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: pooled_deck(60),
                commanders: vec![
                    "Card 0".to_string(),
                    "Card 1".to_string(),
                    "Card 2".to_string(),
                ],
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .expect_err("CR 702.124g: at most two commanders");
        let DraftError::ValidationFailed { errors } = &err else {
            panic!("expected ValidationFailed, got {err:?}");
        };
        assert!(
            errors.contains(&LimitedDeckError::TooManyCommanders {
                designated: 3,
                maximum: MAX_COMMANDER_DESIGNATIONS,
            }),
            "{errors:?}"
        );
    }

    /// A deck of forty basic lands: legal from any pool, since basics are
    /// addable in any number.
    fn basic_deck() -> Vec<String> {
        std::iter::repeat_n("Plains".to_string(), 40).collect()
    }

    fn replace(seat: u8) -> DraftAction {
        DraftAction::ReplaceSeatWithBot { seat, name: None }
    }

    fn completes_deckbuilding(deltas: &[DraftDelta]) -> bool {
        deltas
            .iter()
            .any(|delta| matches!(delta, DraftDelta::TransitionedTo { .. }))
    }

    /// A bot seat submits no deck, so the replacement of the last human yet
    /// to submit completes deckbuilding as that human's submission would: by
    /// the kind's post-draft play, with its transition recorded.
    #[test]
    fn replacing_the_last_human_yet_to_submit_completes_deckbuilding() {
        // Premier: tournament pairings follow. Seat 0 submits through the
        // reducer; seats 1 and 2 are replaced while seat 3 has yet to submit,
        // which leaves the pod deckbuilding; seat 3's replacement completes it.
        let mut session = deckbuilding_session(DraftKind::Premier);
        apply(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: basic_deck(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
        )
        .expect("seat 0's deck is legal");
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        for seat in [1, 2] {
            let deltas = apply(&mut session, replace(seat), None).unwrap();
            assert!(!completes_deckbuilding(&deltas));
            assert_eq!(session.status, DraftStatus::Deckbuilding);
        }
        let deltas = apply(&mut session, replace(3), None).unwrap();
        assert_eq!(session.status, DraftStatus::Pairing);
        assert_eq!(
            deltas,
            vec![
                DraftDelta::SeatReplacedWithBot { seat: 3 },
                DraftDelta::TransitionedTo {
                    status: DraftStatus::Pairing
                },
            ]
        );

        // Commander Draft: the pod completes, with no tournament pairings.
        let mut session = deckbuilding_session(DraftKind::CommanderDraft);
        session.submitted_decks.insert(
            PlayerId(0),
            DraftDeckSubmission {
                seat: 0,
                main_deck: Vec::new(),
                commanders: Vec::new(),
                companion: None,
                printings: Vec::new(),
                main_printings: None,
                accepted_copy_partition: None,
            },
        );
        for seat in [1, 2] {
            apply(&mut session, replace(seat), None).unwrap();
            assert_eq!(session.status, DraftStatus::Deckbuilding);
        }
        let deltas = apply(&mut session, replace(3), None).unwrap();
        assert_eq!(session.status, DraftStatus::Complete);
        assert!(deltas.contains(&DraftDelta::TransitionedTo {
            status: DraftStatus::Complete
        }));

        // Outside deckbuilding a replacement moves nothing, even when every
        // human left would have submitted.
        let mut session = deckbuilding_session(DraftKind::Premier);
        session.status = DraftStatus::Drafting;
        session.submitted_decks.insert(
            PlayerId(0),
            DraftDeckSubmission {
                seat: 0,
                main_deck: Vec::new(),
                commanders: Vec::new(),
                companion: None,
                printings: Vec::new(),
                main_printings: None,
                accepted_copy_partition: None,
            },
        );
        for seat in [1, 2, 3] {
            let deltas = apply(&mut session, replace(seat), None).unwrap();
            assert!(!completes_deckbuilding(&deltas));
        }
        assert_eq!(session.status, DraftStatus::Drafting);

        // The FIFO flow reaches the same check through `apply_at`: a two-seat
        // pod drafted to deckbuilding, seat 0's deck submitted, seat 1
        // replaced.
        let config = DraftConfig {
            flow: crate::types::DraftFlow::FifoAsync,
            clock_policy: crate::types::DraftClockPolicy {
                pick: crate::types::PickClockPolicy::Off,
                review_duration_ms: 0,
            },
            pod_size: 2,
            cards_per_pack: 2,
            pack_count: 1,
            ..test_session(2).0.config
        };
        let seats = (0..2)
            .map(|seat| DraftSeat::Human {
                player_id: PlayerId(seat),
                display_name: format!("Player {seat}"),
            })
            .collect();
        let mut session = DraftSession::new_fifo(
            config,
            seats,
            "TEST-FIFO".to_string(),
            crate::types::DraftSessionId("fifo-replace".to_string()),
        )
        .unwrap();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 2,
        };
        apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1000).unwrap();
        while session.status == DraftStatus::Drafting {
            let selection = (0..2)
                .find_map(|seat| crate::pick_pass::legal_auto_selection(&session, seat))
                .expect("a drafting seat owes a selection");
            apply_at(&mut session, selection, None, 1000).unwrap();
        }
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        apply_at(
            &mut session,
            DraftAction::SubmitDeck {
                seat: 0,
                main_deck: basic_deck(),
                commanders: Vec::new(),
                companion: None,
                copy_selection: None,
                printings: Vec::new(),
            },
            None,
            1000,
        )
        .unwrap();
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        let deltas = apply_at(&mut session, replace(1), None, 1000).unwrap();
        assert_eq!(session.status, DraftStatus::Pairing);
        assert!(completes_deckbuilding(&deltas));
    }

    /// The bot-run bound counts every undrafted card, plus one, on each
    /// distribution: a legacy pod's held and unopened packs, a FIFO pod's
    /// queued and unopened packs, a Sealed pod's unopened packs, and a shared
    /// stack's undrafted cards times its piles plus one. Each value is derived
    /// from its leg's own seats, boosters and cards.
    #[test]
    fn the_bot_run_bound_counts_every_undrafted_card_by_distribution() {
        // Legacy pick-and-pass: 8 seats x 3 boosters x 14 cards, the first
        // booster held, then one pick moves one card into a pool.
        let (mut legacy, source) = test_session(8);
        apply(&mut legacy, DraftAction::StartDraft, Some(&source)).unwrap();
        assert_eq!(legacy.current_pack.iter().flatten().count(), 8);
        assert_eq!(legacy.bot_run_bound(), 8 * 3 * 14 + 1);
        let picked = legacy.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        apply(
            &mut legacy,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![picked],
            },
            None,
        )
        .unwrap();
        assert_eq!(legacy.pools[0].len(), 1);
        assert_eq!(legacy.bot_run_bound(), 8 * 3 * 14);

        // FIFO pick-and-pass on the same config: the first booster is queued,
        // never held.
        let (lobby, source) = test_session(8);
        let mut config = lobby.config.clone();
        config.flow = crate::types::DraftFlow::FifoAsync;
        config.clock_policy = crate::types::DraftClockPolicy {
            pick: crate::types::PickClockPolicy::Fixed { duration_ms: 1000 },
            review_duration_ms: 0,
        };
        let mut fifo = DraftSession::new_fifo(
            config,
            lobby.seats.clone(),
            "TEST-FIFO".to_string(),
            DraftSessionId("bound".to_string()),
        )
        .unwrap();
        apply_at(&mut fifo, DraftAction::StartDraft, Some(&source), 1000).unwrap();
        assert!(fifo.current_pack.iter().all(Option::is_none));
        assert_eq!(
            fifo.fifo
                .as_ref()
                .unwrap()
                .seats
                .iter()
                .filter_map(|seat| seat.queue.front())
                .count(),
            8
        );
        assert_eq!(fifo.bot_run_bound(), 8 * 3 * 14 + 1);

        // All at once: a started Sealed pod holds every card in its pools. No
        // legal state holds a Sealed pack after the start, and the bound reads
        // state alone, so a hand-built lobby with one 14-card unopened pack
        // reaches the unopened term.
        let (mut sealed, source) = test_session(2);
        make_sealed(&mut sealed);
        let mut sealed_lobby = sealed.clone();
        apply(&mut sealed, DraftAction::StartDraft, Some(&source)).unwrap();
        assert!(sealed.pools.iter().all(|pool| !pool.is_empty()));
        assert_eq!(sealed.bot_run_bound(), 1);
        let pack = legacy.current_pack[1].clone().unwrap();
        assert_eq!(pack.0.len(), 14);
        sealed_lobby.packs_by_seat = vec![vec![pack]];
        assert_eq!(sealed_lobby.bot_run_bound(), 14 + 1);

        // Shared stack: two seats' 3 boosters of 14 cards, three piles.
        let winston = winston_started();
        assert_eq!(winston.shared_stack.as_ref().unwrap().piles.len(), 3);
        assert_eq!(winston.bot_run_bound(), 2 * 3 * 14 * 4 + 1);

        // A shared-stack session with no stack state yet: nothing to drive.
        let (mut winston_lobby, _) = test_session(2);
        winston_lobby.kind = DraftKind::Winston;
        winston_lobby.config.kind = DraftKind::Winston;
        assert!(winston_lobby.shared_stack.is_none());
        assert_eq!(winston_lobby.bot_run_bound(), 1);
    }

    /// The bot-run bound has one definition: no crate outside draft-core keeps
    /// a copy of either of its counts. Each copy is a line reading the unopened
    /// packs, or a line multiplying by the pile count.
    #[test]
    fn the_bot_run_bound_has_one_definition() {
        // Needles assembled with `format!`, as `draft_procedure_is_single_authority`
        // assembles its own, so no line of this crate matches them contiguously
        // (the walk skips this crate anyway).
        let unopened_read = format!(".packs_{}", "by_seat");
        let pile_count = format!(".piles.{}", "len()");
        let multiply = format!("saturating_{}", "mul");
        let caller = format!("bot_run_{}()", "bound");

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("crates/draft-core sits two levels under the workspace root");
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        let mut stack = vec![root.join("crates")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}")) {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name == "target") {
                        continue;
                    }
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    files.push(path);
                }
            }
        }
        files.sort();

        let server = "crates/server-core/src/draft_session.rs";
        let wasm = "crates/draft-wasm/src/lib.rs";
        let scheduler = "crates/phase-server/src/main.rs";
        let mut total_bytes = 0usize;
        let mut seen: HashSet<String> = HashSet::new();
        let mut callers: HashMap<String, usize> = HashMap::new();
        let mut unopened_copies: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut pile_copies: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for path in &files {
            let rel = path
                .strip_prefix(root)
                .expect("under the workspace root")
                .to_string_lossy()
                .replace('\\', "/");
            if rel.starts_with("crates/draft-core/") {
                continue;
            }
            let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
            total_bytes += text.len();
            *callers.entry(rel.clone()).or_default() += text.matches(&caller).count();
            for (index, line) in text.lines().enumerate() {
                if line.contains(&unopened_read) {
                    unopened_copies
                        .entry(rel.clone())
                        .or_default()
                        .push(index + 1);
                }
                if line.contains(&pile_count) && line.contains(&multiply) {
                    pile_copies.entry(rel.clone()).or_default().push(index + 1);
                }
            }
            seen.insert(rel);
        }

        // Reach guards: the walk read source, saw each caller's file, and each
        // caller reads the core bound.
        assert!(
            total_bytes > 0,
            "reach-guard: the walk read no source at all"
        );
        for file in [server, wasm, scheduler] {
            assert!(seen.contains(file), "reach-guard: the walk missed {file}");
        }
        assert!(
            callers[scheduler] >= 1,
            "reach-guard: the server's bot step does not read the core bound"
        );
        assert!(
            callers[wasm] >= 3,
            "reach-guard: draft-wasm's three bot-loop callers do not all read the core bound"
        );

        // Each caller's copy fails its own assertion.
        assert_eq!(
            unopened_copies.get(server),
            None,
            "the server's bot step keeps a copy of the bound"
        );
        assert_eq!(
            pile_copies.get(server),
            None,
            "the server's bot step keeps a copy of the bound"
        );
        assert_eq!(
            unopened_copies.get(wasm),
            None,
            "draft-wasm's local FIFO batch keeps a copy of the bound"
        );
        assert_eq!(
            pile_copies.get(wasm),
            None,
            "draft-wasm's shared-stack turns keep a copy of the bound"
        );
        assert!(
            unopened_copies.is_empty() && pile_copies.is_empty(),
            "the bot-run bound must be read from DraftSession::bot_run_bound, but a copy \
             survives at: unopened {unopened_copies:?}, piles {pile_copies:?}"
        );
    }

    /// A two-seat FIFO Premier pod drafted to deckbuilding through the real
    /// reducer, at core time 1000.
    fn drafted_fifo_pod() -> DraftSession {
        let config = DraftConfig {
            flow: crate::types::DraftFlow::FifoAsync,
            clock_policy: crate::types::DraftClockPolicy {
                pick: crate::types::PickClockPolicy::Off,
                review_duration_ms: 0,
            },
            pod_size: 2,
            cards_per_pack: 2,
            pack_count: 1,
            ..test_session(2).0.config
        };
        let seats = (0..2)
            .map(|seat| DraftSeat::Human {
                player_id: PlayerId(seat),
                display_name: format!("Player {seat}"),
            })
            .collect();
        let mut session = DraftSession::new_fifo(
            config,
            seats,
            "TEST-FIFO".to_string(),
            crate::types::DraftSessionId("fifo-admission".to_string()),
        )
        .unwrap();
        let source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 2,
        };
        apply_at(&mut session, DraftAction::StartDraft, Some(&source), 1000).unwrap();
        while session.status == DraftStatus::Drafting {
            let selection = (0..2)
                .find_map(|seat| crate::pick_pass::legal_auto_selection(&session, seat))
                .expect("a drafting seat owes a selection");
            apply_at(&mut session, selection, None, 1000).unwrap();
        }
        assert_eq!(session.status, DraftStatus::Deckbuilding);
        session
    }

    /// Runs `action` through the reducer `session`'s flow uses, on a copy, and
    /// keeps only whether it was taken: the legacy reducer below its admission
    /// wrapper (so a status the wrapper refuses still reaches the reducer), and
    /// the FIFO reducer through `apply_at`.
    fn reducer_takes(
        session: &DraftSession,
        action: DraftAction,
        source: Option<&dyn PackSource>,
    ) -> Result<(), DraftError> {
        let mut probe = session.clone();
        match session.config.flow {
            DraftFlow::LegacyBarrier => apply_existing(&mut probe, action, source).map(|_| ()),
            DraftFlow::FifoAsync => apply_at(&mut probe, action, source, 1000).map(|_| ()),
        }
    }

    /// Each match id a result check can name in `session`: every pairing's,
    /// and one no pairing holds.
    fn every_match_id(session: &DraftSession) -> Vec<String> {
        session
            .pairings
            .iter()
            .map(|pairing| pairing.match_id.clone())
            .chain(std::iter::once("no-such-match".to_string()))
            .collect()
    }

    /// Every winner a result can name in `session`: a draw, every seat, and
    /// one seat out of range.
    fn every_winner(session: &DraftSession) -> Vec<Option<u8>> {
        std::iter::once(None)
            .chain((0..=session.seats.len() as u8).map(Some))
            .collect()
    }

    /// Eight legacy seats with round one reported and round two paired, in
    /// `format`, so a check can name a current and a past round's pairing.
    fn legacy_pod_in_round_two(format: TournamentFormat) -> DraftSession {
        let (mut session, _) = test_session(8);
        session.config.tournament_format = format;
        session.status = DraftStatus::Deckbuilding;
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();
        for pairing in session.pairings.clone() {
            apply(
                &mut session,
                DraftAction::ReportMatchResult {
                    match_id: pairing.match_id,
                    winner_seat: Some(pairing.players[0].0),
                },
                None,
            )
            .unwrap();
        }
        apply(&mut session, DraftAction::AdvanceRound, None).unwrap();
        apply(&mut session, DraftAction::GeneratePairings, None).unwrap();
        assert_eq!(session.current_round, 2);
        session
    }

    /// The FIFO pod at each status its own reducer reaches after drafting.
    fn fifo_pods_by_status() -> Vec<DraftSession> {
        let mut session = drafted_fifo_pod();
        let mut pods = vec![session.clone()];
        for seat in 0..2 {
            apply_at(
                &mut session,
                DraftAction::SubmitDeck {
                    seat,
                    main_deck: basic_deck(),
                    commanders: Vec::new(),
                    companion: None,
                    copy_selection: None,
                    printings: Vec::new(),
                },
                None,
                1000,
            )
            .unwrap();
        }
        assert_eq!(session.status, DraftStatus::Pairing);
        pods.push(session.clone());
        apply_at(&mut session, DraftAction::GeneratePairings, None, 1000).unwrap();
        assert_eq!(session.status, DraftStatus::MatchInProgress);
        pods.push(session.clone());
        let match_id = session.pairings[0].match_id.clone();
        apply_at(
            &mut session,
            DraftAction::ReportMatchResult {
                match_id,
                winner_seat: None,
            },
            None,
            1000,
        )
        .unwrap();
        assert_eq!(session.status, DraftStatus::RoundComplete);
        pods.push(session);
        pods
    }

    /// Every legacy pod a check is asked about: both formats, at every status.
    fn legacy_pods_by_status() -> Vec<DraftSession> {
        let mut pods = Vec::new();
        for format in [TournamentFormat::Swiss, TournamentFormat::SingleElimination] {
            let round_two = legacy_pod_in_round_two(format);
            for status in DraftStatus::ALL {
                let mut pod = round_two.clone();
                pod.status = status;
                pods.push(pod);
            }
        }
        pods
    }

    #[test]
    fn match_result_admission_is_what_the_reducer_takes() {
        let mut taken = 0;
        for session in legacy_pods_by_status()
            .into_iter()
            .chain(fifo_pods_by_status())
        {
            for match_id in every_match_id(&session) {
                for winner_seat in every_winner(&session) {
                    let predicate = session
                        .match_result_admission(&match_id, winner_seat)
                        .map(|_| ());
                    let reducer = reducer_takes(
                        &session,
                        DraftAction::ReportMatchResult {
                            match_id: match_id.clone(),
                            winner_seat,
                        },
                        None,
                    );
                    assert_eq!(
                        predicate, reducer,
                        "{:?} {:?} {match_id} {winner_seat:?}",
                        session.config.flow, session.status
                    );
                    taken += usize::from(predicate.is_ok());
                }
            }
        }
        // Reach: results are taken on both flows, and a past round's pairing,
        // a stranger seat and a Single Elimination draw are refused above.
        assert!(taken > 0);
    }

    #[test]
    fn advance_round_admission_is_what_the_reducer_takes() {
        let mut taken = 0;
        for session in legacy_pods_by_status()
            .into_iter()
            .chain(fifo_pods_by_status())
        {
            let predicate = session.advance_round_admission();
            let reducer = reducer_takes(&session, DraftAction::AdvanceRound, None);
            assert_eq!(
                predicate.clone().map(|_| ()),
                reducer,
                "{:?} {:?}",
                session.config.flow,
                session.status
            );
            if let Ok(round) = predicate {
                assert_eq!(round, session.current_round + 1);
                taken += 1;
            }
        }
        assert!(taken >= 2, "a legacy and a FIFO pod advance");
    }

    #[test]
    fn replace_seat_admission_is_what_the_reducer_takes() {
        let mut taken = 0;
        for session in legacy_pods_by_status()
            .into_iter()
            .chain(fifo_pods_by_status())
        {
            for seat in 0..=session.seats.len() as u8 {
                let predicate = session.replace_seat_admission(seat);
                let reducer = reducer_takes(
                    &session,
                    DraftAction::ReplaceSeatWithBot { seat, name: None },
                    None,
                );
                assert_eq!(
                    predicate, reducer,
                    "{:?} {:?} seat {seat}",
                    session.config.flow, session.status
                );
                taken += usize::from(predicate.is_ok());
            }
        }
        assert!(taken > 0);
    }

    #[test]
    fn start_admission_is_what_both_start_reducers_take() {
        let (lobby, source) = test_session(2);
        let fifo_lobby = {
            let drafted = drafted_fifo_pod();
            DraftSession::new_fifo(
                drafted.config.clone(),
                drafted.seats.clone(),
                "TEST-FIFO".to_string(),
                crate::types::DraftSessionId("fifo-start".to_string()),
            )
            .unwrap()
        };
        let fifo_source = FixturePackSource {
            set_code: "TST".to_string(),
            cards_per_pack: 2,
        };
        let mut started = 0;
        // A started pod's statuses: each is refused before anything is dealt.
        for session in legacy_pods_by_status()
            .into_iter()
            .filter(|pod| pod.status != DraftStatus::Lobby)
        {
            let predicate = session.start_draft_admission();
            let reducer = reducer_takes(&session, DraftAction::StartDraft, Some(&source));
            assert_eq!(predicate, reducer, "legacy {:?}", session.status);
        }
        for (session, source) in [(lobby.clone(), &source), (fifo_lobby, &fifo_source)]
            .into_iter()
            .chain(
                fifo_pods_by_status()
                    .into_iter()
                    .map(|pod| (pod, &fifo_source)),
            )
        {
            let predicate = session.start_draft_admission();
            let reducer = reducer_takes(&session, DraftAction::StartDraft, Some(source));
            assert_eq!(
                predicate, reducer,
                "{:?} {:?}",
                session.config.flow, session.status
            );
            started += usize::from(predicate.is_ok());
        }
        assert_eq!(started, 2, "a legacy and a FIFO lobby start");
    }

    #[test]
    fn a_clock_reading_is_never_before_the_cores_last_observed_time() {
        let fifo = drafted_fifo_pod();
        let last = fifo.fifo.as_ref().unwrap().last_now_ms;
        assert_eq!(last, 1000);
        assert_eq!(fifo.clock_reading(last - 5), Ok(Some(last)));
        assert_eq!(
            fifo.clock_reading(last - 5),
            crate::clock::clamped_now(&fifo, last - 5).map(Some)
        );
        assert_eq!(fifo.clock_reading(last + 5), Ok(Some(last + 5)));
        assert_eq!(
            fifo.clock_reading(last + 5),
            crate::clock::clamped_now(&fifo, last + 5).map(Some)
        );
        assert_eq!(
            fifo.clock_reading(u64::MAX),
            Err(DraftError::InvalidClockBounds)
        );
        let (legacy, _) = test_session(2);
        assert_eq!(legacy.clock_reading(last), Ok(None));
    }

    #[test]
    fn validate_persisted_snapshot_checks_pick_log_bounds_and_upgrade_preserves_log() {
        let (mut legacy, source) = test_session(2);
        apply(&mut legacy, DraftAction::StartDraft, Some(&source)).unwrap();
        let first = legacy.current_pack[0].as_ref().unwrap().0[0]
            .instance_id
            .clone();
        apply(
            &mut legacy,
            DraftAction::Pick {
                seat: 0,
                card_instance_ids: vec![first],
            },
            None,
        )
        .unwrap();
        assert!(legacy.validate_persisted_snapshot().is_ok());

        // Legacy snapshots saved before `pick_log` existed still deserialize & validate.
        let mut old_json = serde_json::to_value(&legacy).unwrap();
        old_json.as_object_mut().unwrap().remove("pick_log");
        let restored: DraftSession = serde_json::from_value(old_json).unwrap();
        assert!(restored.pick_log.is_empty());
        assert!(restored.validate_persisted_snapshot().is_ok());

        // Wrong seat dimension is rejected.
        let mut wrong_len = legacy.clone();
        wrong_len.pick_log.pop();
        assert!(matches!(
            wrong_len.validate_persisted_snapshot(),
            Err(DraftError::InvalidSnapshot { .. })
        ));

        // Over-capacity per-seat log is rejected.
        let mut over_cap = legacy.clone();
        over_cap.pick_log[0] = vec![
            DraftPickLogEntry {
                pack_number: 0,
                pick_number: 0,
                pack_instance_ids: vec!["card-0".to_string()],
                picked_instance_ids: vec!["card-0".to_string()],
            };
            DRAFT_PICK_LOG_CAPACITY_PER_SEAT + 1
        ];
        assert!(matches!(
            over_cap.validate_persisted_snapshot(),
            Err(DraftError::InvalidSnapshot { .. })
        ));

        // Invalid card id in pick_log is rejected.
        let mut bad_id = legacy.clone();
        bad_id.pick_log[0][0].picked_instance_ids = vec!["".to_string()];
        assert!(matches!(
            bad_id.validate_persisted_snapshot(),
            Err(DraftError::InvalidSnapshot { .. })
        ));

        // Upgrading a legacy snapshot to FIFO preserves pick_log.
        let context = LegacyUpgradeContext {
            session_id: DraftSessionId("upgrade-log".to_string()),
            now_ms: 1_000,
            clock_policy: DraftClockPolicy::default(),
            paused: None,
            pending_clock: None,
            provenance: None,
            progress: None,
        };
        // Over-bound removed_pick_log_cards is rejected.
        let mut too_many_removed = legacy.clone();
        too_many_removed.removed_pick_log_cards =
            vec![legacy.pools[0][0].clone(); MAX_DRAFT_LOG_CARDS + 1];
        assert!(matches!(
            too_many_removed.validate_persisted_snapshot(),
            Err(DraftError::InvalidSnapshot { .. })
        ));

        let upgraded = upgrade_legacy_snapshot(&legacy, context).unwrap();
        assert_eq!(upgraded.pick_log, legacy.pick_log);
    }
}
