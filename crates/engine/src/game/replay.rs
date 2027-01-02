//! Deterministic action-based replay reconstruction.
//!
//! A recorded game (`ReplayLog`) carries no per-turn state — only the inputs
//! needed to reconstruct its starting state (`ReplayHeader`) and the ordered
//! sequence of actions that were submitted and accepted. Because `apply` is a
//! pure reducer over a `GameState` seeded from a fixed RNG seed, replaying the
//! same actions against the same starting state reproduces the original game
//! exactly. `ReplayPlayer` wraps that reconstruction with sparse checkpoint
//! caching so scrubbing to an arbitrary point doesn't re-simulate the whole
//! game from turn 1 every time.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use thiserror::Error;

use crate::database::{CardDatabase, ComboTable};
use crate::game::derived_views::stack_entry_target_currency;
use crate::game::elimination::living_loss_departure_seats;
use crate::game::engine_payment_choices::draw_payment_is_parked;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::replacement::departed_choice_sits_in_surviving_work;
use crate::types::ability::{
    AbilityCondition, AbilityDefinition, AbilityKind, AbilityProvenance, AbilityTag,
    CharacteristicSetRef, ChoiceType, Comparator, ContinuousModification, Effect, EffectKind,
    PlayerScope, QuantityExpr, QuantityRef, ResolvedAbility, TargetFilter, TargetRef,
    VoteVisibility,
};
use crate::types::actions::GameAction;
use crate::types::events::{
    CoinFlipReading, EventObjectSnapshot, GameEvent, StackResolutionOutcome,
};
use crate::types::game_state::{
    ActionResult, AuctionRound, CardIdentityRules, CastOfferKind, CopiedCardData, GameState,
    PendingCounterPostAction, PriorityPassingMode, SharedDrawCountRules, SolvedTriggerRules,
    StackEntryKind, StepEndManaScanEntry, StoredFaceCleanupRules, VoteRoundState, WaitingFor,
};
use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef, LEGACY_INCARNATION};
use crate::types::keywords::Keyword;
use crate::types::player::PlayerId;
use crate::types::proposed_event::{ManaLossCause, ProposedEvent};
use crate::types::replacements::ReplacementEvent;
use crate::types::replay::{
    RecordedAction, RecordedActionKind, ReplayHeader, ReplayLog, AUTO_PASS_EXPIRY_FORMAT_VERSION,
    CARD_IDENTITY_FORMAT_VERSION, CHOSEN_NUMBER_COUNT_FORMAT_VERSION,
    COMBAT_DAMAGE_WINDOW_FORMAT_VERSION, COPIED_CARD_DATA_FORMAT_VERSION,
    EQUIP_NUMBERING_FORMAT_VERSION, EXACT_TEAM_DEAL_VERSION, EXILE_CARD_COPY_FORMAT_VERSION,
    EXPLORE_COMPLETION_FORMAT_VERSION, FACE_ONLY_COIN_FORMAT_VERSION, LIFE_AUCTION_FORMAT_VERSION,
    OWNED_PRIORITY_PASS_FORMAT_VERSION, PLAYER_VOTE_FORMAT_VERSION, REPLAY_FORMAT_VERSION,
    RESOLUTION_LOSS_TIMING_FORMAT_VERSION, SIMULTANEOUS_FLIP_FORMAT_VERSION,
    SOLVED_TRIGGER_FORMAT_VERSION, STACK_EXIT_EXILE_FORMAT_VERSION,
    STICKER_SELECTION_FORMAT_VERSION, STORED_FACE_CLEANUP_FORMAT_VERSION,
    SUPPLEMENTARY_DECK_RESTART_FORMAT_VERSION, TARGET_LIFE_CHECK_FORMAT_VERSION,
    UNSPENT_MANA_CHOICE_FORMAT_VERSION,
};
use crate::types::resolution::{PendingCoinFlipKind, ResolutionFrame};
use crate::types::resolved_commands::{ResolvedFrameTransition, ResolvedRulesCommand};
use crate::types::triggers::{TriggerEventKey, TriggerMode};
use crate::types::zones::Zone;

use super::casting::activated_ability_definitions;
use super::deck_loading::{
    load_and_hydrate_decks, resolve_deck_list, resolve_deck_list_with_accepted_registrations,
};
use super::effects::cast_copy_of_card::departed_player_had_card_to_copy;
use super::effects::copy_spell::{copied_no_linked_card, exiled_card_copies};
use super::effects::flip_coin::pays_wins_together;
use super::effects::token::is_intrinsic_equip_grant;
use super::engine::{
    apply, apply_interaction, apply_verified_ai_priority_pass, divides_among_cast_targets,
    pre_owned_pass_reads_differently, priority_window_holder, resolution_waits_on_a_losing_chooser,
    resolve_all_ready_access, resolve_all_ready_prefix, start_game, start_game_winner_plays_first,
    start_game_with_starting_player, EngineError, ResolveAllReadyAccess,
};
use super::game_object::GameObject;
use super::match_flow::game_on_board;
use super::trigger_index::keys_from_trigger_def;
use super::{players, priority, turn_control, turns};

/// Checkpoints are cached every `CHECKPOINT_INTERVAL` actions, bounding cache
/// size to roughly `len / CHECKPOINT_INTERVAL` snapshots while keeping any
/// `seek` to at most this many replayed actions from the nearest one.
/// `GameState::clone()` is O(log n) (the `im`-backed structural-sharing
/// containers documented in CLAUDE.md), so caching at this granularity is
/// cheap relative to re-running `apply` from scratch.
const CHECKPOINT_INTERVAL: u32 = 20;

#[derive(Debug, Error)]
pub enum ReplayError {
    #[error("replay is missing its format version")]
    MissingFormatVersion,
    #[error(
        "unsupported replay format version {version}; this engine supports versions 2 through {}",
        REPLAY_FORMAT_VERSION
    )]
    UnsupportedFormatVersion { version: u32 },
    /// An action that was recorded as having succeeded failed to re-apply
    /// during reconstruction. This means the recording and the engine version
    /// replaying it have diverged (e.g. an engine change altered behavior for
    /// a state this recording depends on) — it is not a normal rules outcome.
    #[error("replay action {index} desynced reconstruction: {message}")]
    Desync { index: u32, message: String },
    /// The header carries deck data (the recorded game was not started with
    /// empty libraries) but no `CardDatabase` was supplied to resolve it.
    /// Silently skipping deck hydration in this case would reconstruct a
    /// *different* starting state (empty libraries) than the one the
    /// original game actually had — a wrong-but-quiet result is worse than
    /// failing loudly here.
    #[error(
        "replay requires a card database to resolve its recorded deck data, but none was loaded"
    )]
    MissingCardDatabase,
    #[error("invalid replay format configuration: {0}")]
    InvalidFormat(String),
    #[error("invalid replay deck registration: {0}")]
    InvalidRegistration(String),
}

/// Reconstruct the state immediately after `start_game` (before any recorded
/// action has been applied) from a `ReplayHeader` alone. Reuses the same
/// canonical init sequence every transport (WASM, server-core) already
/// shares — see `load_and_hydrate_decks` — so reconstruction can't drift from
/// how the original game was actually started.
///
/// Errors with `ReplayError::MissingCardDatabase` when `header.deck_data` is
/// `Some` but `db` is `None` — that combination can only reconstruct a
/// wrong starting state (empty libraries instead of the recorded deck), so
/// it isn't accepted silently. `db: None` is only valid when
/// `header.deck_data` is also `None` (a format that genuinely starts with
/// empty libraries).
///
/// Reconstructs a current-format (`REPLAY_FORMAT_VERSION`) header.
pub fn reconstruct_initial_state(
    header: &ReplayHeader,
    db: Option<&std::sync::Arc<CardDatabase>>,
    combos: &ComboTable,
) -> Result<GameState, ReplayError> {
    reconstruct_initial_state_for_version(header, db, combos, REPLAY_FORMAT_VERSION)
}

/// `reconstruct_initial_state` for a recording made in `format_version`, which
/// selects how a contest-started (`first_player: None`) game begins.
fn reconstruct_initial_state_for_version(
    header: &ReplayHeader,
    db: Option<&std::sync::Arc<CardDatabase>>,
    combos: &ComboTable,
    format_version: u32,
) -> Result<GameState, ReplayError> {
    if header.format_config.format == crate::types::format::GameFormat::Horde {
        header
            .format_config
            .validate_restored_for_player_count(header.player_count)
            .map_err(ReplayError::InvalidFormat)?;
    }
    let mut state = GameState::new(
        header.format_config.clone(),
        header.player_count,
        header.seed,
    );
    if format_version < CARD_IDENTITY_FORMAT_VERSION {
        state.card_identity_rules = CardIdentityRules::Lost;
    }
    if format_version < COPIED_CARD_DATA_FORMAT_VERSION {
        state.copied_card_data = CopiedCardData::HeldByPermanent;
    }
    if format_version < STORED_FACE_CLEANUP_FORMAT_VERSION {
        state.stored_face_cleanup_rules = StoredFaceCleanupRules::StaysInStoredFace;
    }
    if format_version < SOLVED_TRIGGER_FORMAT_VERSION {
        state.solved_trigger_rules = SolvedTriggerRules::AlsoWhileUnsolved;
    }
    if format_version < PLAYER_VOTE_FORMAT_VERSION {
        state.shared_draw_count_rules = SharedDrawCountRules::ReadAsEachPlayerDraws;
    }
    if format_version < EXACT_TEAM_DEAL_VERSION {
        if let crate::types::format::FormatTopology::FixedTeams { .. } =
            state.format_config.topology()
        {
            state.fixed_team_seed_remainder = None;
            let floor = state.format_config.starting_life_for_seat();
            for player in &mut state.players {
                player.life = floor;
            }
        }
        // Replay compatibility: the older engine read a different baseline for
        // Horde survivor pools, Boss stages and nonpooling team shares, so a
        // card asking "your starting life total" could read a different number
        // than it did when this game was recorded. Nothing would report the
        // difference, so refuse the recording when the two readings differ.
        let seats = state.players.len();
        for player in &state.players {
            let legacy = state
                .format_config
                .legacy_starting_life_total_for_player(player.id, seats);
            let current = state.starting_life_total(player.id);
            if current != legacy {
                return Err(ReplayError::Desync {
                    index: 0,
                    message: format!(
                        "recording predates replay format version {EXACT_TEAM_DEAL_VERSION}: seat {} read {legacy} as its starting life total, now {current}",
                        player.id.0
                    ),
                });
            }
        }
    }
    // CR 733.2a: project the combo-detector opt-in onto `loop_detection` via the
    // single authority shared by every transport, so a replay of a detector-on
    // game reconstructs with the same runtime gate the original game had.
    state.set_match_config(header.match_config);

    // Mirror `initialize_game`: local WASM games always run with
    // `debug_mode = true`, and sandbox games (`allow_debug_actions`) pre-seed
    // `debug_permitted` for every seat before the first action. Without this,
    // a replay that contains `GrantDebugPermission` or `RevokeDebugPermission`
    // actions (which are NOT `GameAction::Debug(_)` and therefore DO get
    // recorded) applies them against an empty `debug_permitted` set instead of
    // the pre-seeded one, producing a different permission state — and any
    // subsequent `Debug(_)` actions replayed through `apply` fail outright
    // because `debug_mode` would be `false`.
    state.debug_mode = true;
    if state.format_config.allow_debug_actions {
        for i in 0..header.player_count {
            state.debug_permitted.insert(PlayerId(i));
        }
    }

    if header.accepted_registrations.is_some()
        && (header.deck_data.is_none()
            || header.format_config.format != crate::types::format::GameFormat::Limited
            || header
                .accepted_registrations
                .as_ref()
                .is_some_and(|rows| rows.len() != usize::from(header.player_count)))
    {
        return Err(ReplayError::InvalidRegistration(
            "expected one registration slot per Limited seat".into(),
        ));
    }
    match (&header.deck_data, db) {
        (Some(deck_data), Some(db)) => {
            let payload = if let Some(registrations) = &header.accepted_registrations {
                resolve_deck_list_with_accepted_registrations(
                    db,
                    combos,
                    &mut deck_data.clone(),
                    &header.format_config,
                    registrations,
                )
                .map_err(ReplayError::InvalidRegistration)?
            } else {
                resolve_deck_list(db, combos, deck_data)
            };
            // Compatible action logs reconstruct basic-land art using the current
            // catalog. Trusted full-state restore keeps the saved appearance.
            load_and_hydrate_decks(&mut state, &payload, Some(&**db));
            state.all_card_names = db.card_names();
            // CR 707.2 + CR 202.3: a replayed Momir game draws its random
            // creatures from the whole corpus at resolution time, so the
            // reconstructed state needs the same draw source a live game gets.
            crate::game::install_card_db(&mut state, std::sync::Arc::clone(db));
        }
        (Some(_), None) => return Err(ReplayError::MissingCardDatabase),
        (None, _) => {}
    }

    if format_version < STICKER_SELECTION_FORMAT_VERSION {
        let limited = state.format_config.format.uses_limited_construction();
        for pool in &state.deck_pools {
            if !super::players::is_alive(&state, pool.player) {
                continue;
            }
            let Some(names) = &pool.registered_sticker_sheets else {
                continue;
            };
            let selected = super::stickers::normalize_selected_sheets(names);
            // Older Limited lists discarded duplicate inserts before truncation.
            if (!limited && !selected.is_empty())
                || selected
                    .iter()
                    .enumerate()
                    .any(|(i, name)| selected[..i].contains(name))
            {
                return Err(legacy_sticker_desync(0));
            }
        }
    }

    match (header.first_player, format_version) {
        (Some(0), _) => start_game_with_starting_player(&mut state, PlayerId(0)),
        (Some(1), _) => start_game_with_starting_player(&mut state, PlayerId(1)),
        // CR 103.1: recordings before version 4 have no recorded choice; the
        // contest winner took the first turn.
        (_, 2 | 3) => start_game_winner_plays_first(&mut state),
        _ => start_game(&mut state),
    };
    reject_legacy_unrevealed_sheets(Some(format_version), &state, 0)?;
    Ok(state)
}

fn legacy_sticker_desync(index: u32) -> ReplayError {
    ReplayError::Desync {
        index,
        message: format!("recording predates version {STICKER_SELECTION_FORMAT_VERSION} pregame sticker sheet selection"),
    }
}

fn reject_legacy_unrevealed_sheets(
    version: Option<u32>,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if version.is_some_and(|v| v < STICKER_SELECTION_FORMAT_VERSION)
        && state.format_config.format.uses_limited_construction()
        && matches!(
            state.waiting_for,
            WaitingFor::ChooseStartingPlayer { .. } | WaitingFor::CompanionReveal { .. }
        )
        && state.deck_pools.iter().any(|pool| {
            state
                .players
                .iter()
                .any(|p| p.id == pool.player && !p.is_eliminated && p.sticker_sheets.is_empty())
                && pool
                    .registered_sticker_sheets
                    .as_ref()
                    .is_some_and(|names| {
                        names
                            .iter()
                            .any(|name| super::stickers::canonical_sheet_name(name).is_some())
                    })
        })
    {
        return Err(legacy_sticker_desync(index));
    }
    Ok(())
}

/// Deterministic playback over a `ReplayLog`. Holds sparse cached
/// checkpoints (see `CHECKPOINT_INTERVAL`) so repeated scrubbing doesn't
/// re-simulate the whole game on every call.
#[derive(Debug)]
pub struct ReplayPlayer {
    log: ReplayLog,
    checkpoints: BTreeMap<u32, GameState>,
    /// Holds the most recently reconstructed state when `seek` lands on a
    /// non-checkpoint-aligned index, so `seek` can return a borrow of `self`
    /// without caching every single scrubbed-through position.
    scratch: Option<GameState>,
}

impl ReplayPlayer {
    /// Build a player for `log`, eagerly reconstructing the index-0
    /// (post-`start_game`) checkpoint. `db` is forwarded to
    /// `reconstruct_initial_state`, which errors if `log.header.deck_data`
    /// is `Some` and `db` is `None` — see that function's doc comment.
    pub fn load(
        log: ReplayLog,
        db: Option<&std::sync::Arc<CardDatabase>>,
        combos: &ComboTable,
    ) -> Result<Self, ReplayError> {
        let version = match log.format_version {
            Some(version @ 2..=REPLAY_FORMAT_VERSION) => version,
            Some(version) => return Err(ReplayError::UnsupportedFormatVersion { version }),
            None => return Err(ReplayError::MissingFormatVersion),
        };
        validate_resolve_all_boundaries(&log)?;
        reject_pre_auto_pass_expiry_recording(&log, version)?;
        let initial = reconstruct_initial_state_for_version(&log.header, db, combos, version)?;
        let mut checkpoints = BTreeMap::new();
        checkpoints.insert(0, initial);
        Ok(Self {
            log,
            checkpoints,
            scratch: None,
        })
    }

    /// Use a rules-state checkpoint as the start of a fixture-backed recording.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_test_checkpoint(log: ReplayLog, checkpoint: GameState) -> Self {
        Self {
            log,
            checkpoints: BTreeMap::from([(0, checkpoint)]),
            scratch: None,
        }
    }

    /// Total number of recorded actions. Valid `seek` targets are `0..=len()`.
    pub fn len(&self) -> u32 {
        self.log.actions.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.log.actions.is_empty()
    }

    pub fn header(&self) -> &ReplayHeader {
        &self.log.header
    }

    pub fn action_at_for_viewer(
        &self,
        index: u32,
        viewer: Option<PlayerId>,
    ) -> Option<RecordedAction> {
        self.log
            .actions
            .get(index as usize)
            .map(|action| action.for_viewer(viewer))
    }

    /// Reconstruct and return the state immediately after action `target`
    /// has been applied (`target == 0` is the post-`start_game` state before
    /// any action). Clamped to `len()`.
    pub fn seek(&mut self, target: u32) -> Result<&GameState, ReplayError> {
        let target = target.min(self.len());

        if self.checkpoints.contains_key(&target) {
            return Ok(self.checkpoints.get(&target).expect("just checked"));
        }

        let state = self.replay_from_nearest_checkpoint(target)?;
        if target.is_multiple_of(CHECKPOINT_INTERVAL) || target == self.len() {
            self.checkpoints.insert(target, state);
            return Ok(self.checkpoints.get(&target).expect("just inserted"));
        }

        self.scratch = Some(state);
        Ok(self.scratch.as_ref().expect("just set"))
    }

    fn replay_from_nearest_checkpoint(&self, target: u32) -> Result<GameState, ReplayError> {
        let (&start_idx, base) = self
            .checkpoints
            .range(..=target)
            .next_back()
            .expect("index 0 checkpoint is always present");
        let mut state = base.clone();
        let recorded_without_supplementary_restart = self
            .log
            .format_version
            .is_some_and(|version| version < SUPPLEMENTARY_DECK_RESTART_FORMAT_VERSION);
        for (offset, recorded) in self.log.actions[start_idx as usize..target as usize]
            .iter()
            .enumerate()
        {
            admit_recorded_pass(self.log.format_version, &state, recorded)?;
            reject_pre_equip_numbering_activation(self.log.format_version, &state, recorded)?;
            let game_before = game_on_board(&state);
            let first_strike_done_before = state
                .combat
                .as_ref()
                .is_some_and(|combat| combat.first_strike_done);
            let begin_game_chooser_before = state
                .resolving_begin_game_abilities
                .then(|| state.waiting_for.acting_player())
                .flatten();
            let explore_before = ExploreStepContext::capture(self.log.format_version, &state);
            let flips_before = FlipStepContext::capture(&state);
            let answers_counted_number = answers_a_counted_number(&state, &recorded.action);
            let choice_in_surviving_work_before =
                concedes_inside_surviving_work(&state, &recorded.action);
            let mut targetless_reruns = TargetlessRerun::capture(self.log.format_version, &state);
            let divides_during_resolution = state
                .resolving_stack_entry
                .as_ref()
                .filter(|_| divides_among_cast_targets(&state))
                .map(|entry| entry.id);
            let copies_to_cast_before = concedes_with_card_copies_to_cast(&state, &recorded.action);
            let exact_choice_before = concedes_at_an_exact_card_choice(&state, &recorded.action);
            let vote_before = open_vote(&state);
            let stack_exit_before = StackExitReplayStep::capture(self.log.format_version, &state);
            let mana_before = UnspentManaReplayStep::capture(self.log.format_version, &state);
            let replay_action = |before: &mut GameState| {
                apply_recorded(before, recorded)
                    .ok()
                    .map(|result| result.events)
            };
            let applied = apply_recorded(&mut state, recorded).map_err(|e| {
                let refusal = targetless_reruns
                    .iter_mut()
                    .find_map(|rerun| rerun.refuse_failed_step(recorded.seq, replay_action));
                refusal.unwrap_or_else(|| ReplayError::Desync {
                    index: recorded.seq,
                    message: e.to_string(),
                })
            })?;
            // Earlier recordings dropped these decks at restart, which also
            // changed the starting object IDs and RNG position for that game.
            if recorded_without_supplementary_restart
                && game_on_board(&state) != game_before
                && state.players.iter().any(|player| {
                    !player.attraction_deck.is_empty() || !player.contraption_deck.is_empty()
                })
            {
                return Err(ReplayError::Desync {
                    index: recorded.seq,
                    message: format!(
                        "recording predates version {SUPPLEMENTARY_DECK_RESTART_FORMAT_VERSION}: \
                         Attraction and Contraption decks were not rebuilt between games"
                    ),
                });
            }
            reject_legacy_unrevealed_sheets(self.log.format_version, &state, recorded.seq)?;
            reject_incompatible_draw_order(self.log.format_version, &state, recorded.seq)?;
            if open_vote(&state) != vote_before {
                reject_incompatible_vote_prompt(self.log.format_version, &state, recorded.seq)?;
            }
            reject_pre_exile_card_copy_recording(
                self.log.format_version,
                &applied.events,
                recorded.seq,
            )?;
            reject_pre_settled_division_recording(
                self.log.format_version,
                divides_during_resolution,
                &state,
                &applied.events,
                recorded.seq,
            )?;
            reject_pre_departed_card_copies(
                self.log.format_version,
                copies_to_cast_before,
                &state,
                recorded.seq,
            )?;
            reject_pre_departed_exact_choice(
                self.log.format_version,
                exact_choice_before,
                &state,
                recorded.seq,
            )?;
            for rerun in targetless_reruns {
                rerun.reject_changed_step(&state, recorded.seq, replay_action)?;
            }
            reject_pre_window_combat_recording(
                self.log.format_version,
                first_strike_done_before,
                &state,
                recorded.seq,
            )?;
            reject_pre_expiry_begin_game_concession(
                self.log.format_version,
                begin_game_chooser_before,
                &state,
                recorded,
            )?;
            reject_pre_explore_completion_recording(
                explore_before,
                &state,
                &applied.events,
                recorded,
            )?;
            reject_pre_face_only_coin_recording(
                self.log.format_version,
                &applied.events,
                recorded.seq,
            )?;
            reject_pre_chosen_number_count_recording(
                self.log.format_version,
                answers_counted_number,
                recorded.seq,
            )?;
            reject_pre_simultaneous_flip_recording(
                self.log.format_version,
                flips_before,
                &state,
                &applied.events,
                recorded.seq,
            )?;
            reject_pre_simultaneous_flip_concession(
                self.log.format_version,
                flips_before.run_parked,
                &state,
                recorded,
            )?;
            reject_pre_surviving_work_departure(
                self.log.format_version,
                choice_in_surviving_work_before
                    || loses_inside_a_substitute(&state, &applied.events),
                &state,
                recorded.seq,
            )?;
            reject_pre_resolution_loss_timing_choice(
                self.log.format_version,
                &state,
                recorded.seq,
            )?;
            reject_pre_life_auction_recording(self.log.format_version, &state, recorded.seq)?;
            reject_pre_unspent_mana_choice_recording(
                mana_before,
                &state,
                &applied.events,
                recorded,
            )?;
            reject_pre_stack_exit_exile_recording(
                stack_exit_before,
                &state,
                &applied.events,
                recorded.seq,
            )?;
            let after_action_count = start_idx + offset as u32 + 1;
            for boundary in self
                .log
                .resolve_all_boundaries
                .iter()
                .filter(|boundary| boundary.after_action_count == after_action_count)
            {
                if !matches!(state.waiting_for, WaitingFor::ResolveAllReady { .. }) {
                    return Err(ReplayError::Desync {
                        index: recorded.seq,
                        message: "Resolve All boundary was due without a Ready latch".to_string(),
                    });
                }
                if resolve_all_ready_access(&state, boundary.requester)
                    != ResolveAllReadyAccess::Admitted
                {
                    return Err(ReplayError::Desync {
                        index: recorded.seq,
                        message:
                            "Resolve All boundary requester is not entitled to the Ready latch"
                                .to_string(),
                    });
                }
                let boundary_before = ExploreStepContext::capture(self.log.format_version, &state);
                let flips_before = FlipStepContext::capture(&state);
                let mut targetless_reruns =
                    TargetlessRerun::capture(self.log.format_version, &state);
                let stack_exit_before =
                    StackExitReplayStep::capture(self.log.format_version, &state);
                let mana_before = UnspentManaReplayStep::capture(self.log.format_version, &state);
                let replay_boundary = |before: &mut GameState| {
                    resolve_all_ready_prefix(before, boundary.requester)
                        .ok()
                        .map(|prefix| prefix.events)
                };
                let fast_forward = resolve_all_ready_prefix(&mut state, boundary.requester)
                    .map_err(|error| {
                        let refusal = targetless_reruns.iter_mut().find_map(|rerun| {
                            rerun.refuse_failed_step(recorded.seq, replay_boundary)
                        });
                        refusal.unwrap_or_else(|| ReplayError::Desync {
                            index: recorded.seq,
                            message: format!("Resolve All boundary is not reproducible: {error}"),
                        })
                    })?;
                reject_incompatible_vote_prompt(self.log.format_version, &state, recorded.seq)?;
                reject_incompatible_draw_order(self.log.format_version, &state, recorded.seq)?;
                reject_pre_exile_card_copy_recording(
                    self.log.format_version,
                    &fast_forward.events,
                    recorded.seq,
                )?;
                reject_pre_explore_completion_recording(
                    boundary_before,
                    &state,
                    &fast_forward.events,
                    recorded,
                )?;
                reject_pre_face_only_coin_recording(
                    self.log.format_version,
                    &fast_forward.events,
                    recorded.seq,
                )?;
                reject_pre_simultaneous_flip_recording(
                    self.log.format_version,
                    flips_before,
                    &state,
                    &fast_forward.events,
                    recorded.seq,
                )?;
                for rerun in targetless_reruns {
                    rerun.reject_changed_step(&state, recorded.seq, replay_boundary)?;
                }
                reject_pre_surviving_work_departure(
                    self.log.format_version,
                    loses_inside_a_substitute(&state, &fast_forward.events),
                    &state,
                    recorded.seq,
                )?;
                reject_pre_resolution_loss_timing_choice(
                    self.log.format_version,
                    &state,
                    recorded.seq,
                )?;
                reject_pre_life_auction_recording(self.log.format_version, &state, recorded.seq)?;
                reject_pre_unspent_mana_choice_recording(
                    mana_before,
                    &state,
                    &fast_forward.events,
                    recorded,
                )?;
                reject_pre_stack_exit_exile_recording(
                    stack_exit_before,
                    &state,
                    &fast_forward.events,
                    recorded.seq,
                )?;
            }
        }
        Ok(state)
    }
}

/// Submits one recorded action through the entry point that recorded it.
fn apply_recorded(
    state: &mut GameState,
    recorded: &RecordedAction,
) -> Result<ActionResult, EngineError> {
    let action = recorded.action.clone();
    match recorded.kind {
        RecordedActionKind::Submitted => apply(state, recorded.actor, action),
        RecordedActionKind::OwnedPriorityPass { semantic_owner } => {
            apply_interaction(state, recorded.actor, semantic_owner, action)
        }
        RecordedActionKind::VerifiedAiPriorityPass { semantic_owner } => {
            let contract = crate::ai_support::AiDecisionContract::issue(state, semantic_owner);
            apply_verified_ai_priority_pass(state, recorded.actor, &contract, action)
        }
    }
}

/// The spell or ability whose vote is open. A step can end one vote and open the next, when
/// the players pass automatically in between.
fn open_vote(state: &GameState) -> Option<ObjectId> {
    let source_id = match &state.waiting_for {
        WaitingFor::VoteChoice { source_id, .. } => *source_id,
        WaitingFor::ChooseFromZoneOpponentChooser {
            suspended_vote: Some(round),
            ..
        } => round.source_id,
        _ => return None,
    };
    let resolving = state.resolving_stack_entry.as_ref();
    Some(resolving.map_or(source_id, |entry| entry.id))
}

/// CR 608.2h: earlier formats read each count as that player drew. The counts are
/// now settled first, so stop as soon as such draws are parked: a player who
/// leaves before the prompt can make it unnecessary.
fn reject_incompatible_draw_order(
    version: Option<u32>,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if version.is_some_and(|v| v < PLAYER_VOTE_FORMAT_VERSION)
        && state
            .resolution_stack
            .ability_continuations()
            .any(|pending| has_unordered_team_draws(&pending.chain))
    {
        return Err(ReplayError::Desync {
            index,
            message: format!("recording predates replay format version {PLAYER_VOTE_FORMAT_VERSION}: teammates now choose their draw order"),
        });
    }
    Ok(())
}

fn has_unordered_team_draws(leg: &ResolvedAbility) -> bool {
    (matches!(leg.effect, Effect::Draw { .. }) && !leg.context.pending_team_seats.is_empty())
        || leg
            .child_links()
            .any(|(_, next)| has_unordered_team_draws(next))
}

/// Earlier formats lacked player votes and started secret votes with the
/// controller, going around the table by seat. Stop if APNAP order (CR 101.4, by team
/// under CR 805.6) asks the players in another order, or if any team now chooses the order
/// of its members. Read as the vote opens: its order is settled then, also if the spell's
/// controller changes before the first ballot.
fn reject_incompatible_vote_prompt(
    version: Option<u32>,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if version.is_none_or(|v| v >= PLAYER_VOTE_FORMAT_VERSION) {
        return Ok(());
    }
    let Some(round) = VoteRoundState::from_waiting_for(state.waiting_for.clone()) else {
        return Ok(());
    };
    let reason = if round.player_filter.is_some() {
        "player vote"
    } else if round.visibility == VoteVisibility::Secret && round.has_team_order(state) {
        "teammates now choose their secret voting order"
    } else if round.visibility == VoteVisibility::Secret
        && players::apnap_order(state)
            != crate::game::effects::vote::apnap_order_from(state, round.controller)
    {
        "players now vote secretly in APNAP order instead of from the controller"
    } else {
        return Ok(());
    };
    Err(ReplayError::Desync {
        index,
        message: format!(
            "recording predates replay format version {PLAYER_VOTE_FORMAT_VERSION}: {reason}"
        ),
    })
}

/// CR 800.4a: whether `action` is the concession of a player who is choosing an exact number of
/// cards to move that all leave with them, so nothing is moved. The choice before the game
/// begins has its own rule (`reject_pre_expiry_begin_game_concession`).
fn concedes_at_an_exact_card_choice(state: &GameState, action: &GameAction) -> bool {
    let (
        GameAction::Concede { player_id },
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            up_to: false,
            effect_kind: EffectKind::ChangeZone,
            is_cost_payment: false,
            ..
        },
    ) = (action, &state.waiting_for)
    else {
        return false;
    };
    let leaving: HashSet<PlayerId> = living_loss_departure_seats(state, *player_id).collect();
    leaving.contains(player)
        && !state.resolving_begin_game_abilities
        && cards
            .iter()
            .filter_map(|card| state.objects.get(card))
            .all(|card| leaving.contains(&card.owner))
}

/// CR 800.4a + CR 117.2e: formats before `PLAYER_VOTE_FORMAT_VERSION` gave a player priority
/// after such a concession. The current engine goes on with the instruction, so the concession
/// is refused unless it ends the game.
fn reject_pre_departed_exact_choice(
    version: Option<u32>,
    exact_choice_before: bool,
    after: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if version.is_some_and(|version| version < PLAYER_VOTE_FORMAT_VERSION)
        && exact_choice_before
        && after.game_end.is_none()
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {PLAYER_VOTE_FORMAT_VERSION}: a player \
                 left while choosing cards to move, and the resolution now goes on (CR 800.4a)"
            ),
        });
    }
    Ok(())
}

/// CR 707.12: a recording made before `EXILE_CARD_COPY_FORMAT_VERSION` put the copy of an
/// exiled card (Spellbinder, Isochron Scepter, Arcane Bombardment) onto the stack before it
/// was cast, and left it there if it wasn't. The current engine creates it in exile. The step
/// that makes the copy already ends differently, so it is refused even if the copy is never
/// cast, or the recording ends there. So is a step in which "copy each card exiled with …" found
/// no card (Arcane Bombardment): earlier formats still asked whether to cast "the copies". And so
/// is a step in which the instruction of a player who has left the game finds a card (CR 800.4d):
/// earlier formats offered them the copy. A declined copy, and a game that never reaches such an
/// instruction, replay.
fn reject_pre_exile_card_copy_recording(
    format_version: Option<u32>,
    events: &[GameEvent],
    index: u32,
) -> Result<(), ReplayError> {
    if format_version.is_none_or(|version| version >= EXILE_CARD_COPY_FORMAT_VERSION) {
        return Ok(());
    }
    let changed = if exiled_card_copies(events).next().is_some() {
        "the copy of an exiled card was put onto the stack before it was cast (CR 707.12)"
    } else if copied_no_linked_card(events) {
        "the player was asked to cast copies of exiled cards when no card was exiled (CR 707.12a)"
    } else if departed_player_had_card_to_copy(events) {
        "a player who had left the game was offered the copy of a card (CR 800.4d)"
    } else {
        return Ok(());
    };
    Err(ReplayError::Desync {
        index,
        message: format!(
            "recording predates replay format version {EXILE_CARD_COPY_FORMAT_VERSION}: {changed}"
        ),
    })
}

/// CR 800.4a: whether `action` is the concession of a player who has further copies of cards to
/// cast in the current resolution: chosen ones that wait their turn (an overloaded Mizzix's
/// Mastery, Spelltwine), or more repetitions of "copy that card three times" (Mnemonic Deluge).
/// An instruction that holds no card yet does not count (Wildfire Devils, while its card is being
/// chosen). It usually found none after that. `reject_pre_exile_card_copy_recording` refuses the
/// step in which it finds one.
fn concedes_with_card_copies_to_cast(state: &GameState, action: &GameAction) -> bool {
    let GameAction::Concede { player_id } = action else {
        return false;
    };
    let leaving: HashSet<PlayerId> = living_loss_departure_seats(state, *player_id).collect();
    let casts_copies = |node: &ResolvedAbility| {
        matches!(node.effect, Effect::CastCopyOfCard { .. }) && leaving.contains(&node.controller)
    };
    state.resolution_stack.iter().any(|frame| match frame {
        ResolutionFrame::RepeatFor(frame) => casts_copies(&frame.ability),
        ResolutionFrame::AbilityContinuation(frame) => {
            std::iter::successors(Some(frame.pending.chain.as_ref()), |node| {
                node.sub_ability.as_deref()
            })
            .any(|node| {
                casts_copies(node)
                    && node
                        .targets
                        .iter()
                        .any(|target| matches!(target, TargetRef::Object(_)))
            })
        }
        _ => false,
    })
}

/// CR 800.4a: formats before `EXILE_CARD_COPY_FORMAT_VERSION` went on casting the copies of a
/// player who had left the game. The current engine ends that instruction. The concession is
/// refused unless it ends the game, even one after which no copy could have been cast.
fn reject_pre_departed_card_copies(
    format_version: Option<u32>,
    copies_to_cast_before: bool,
    after: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if format_version.is_some_and(|version| version < EXILE_CARD_COPY_FORMAT_VERSION)
        && copies_to_cast_before
        && after.game_end.is_none()
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {EXILE_CARD_COPY_FORMAT_VERSION}: a \
                 player left the game with copies of cards still to cast, and the engine that \
                 recorded it went on with that instruction (CR 800.4a)"
            ),
        });
    }
    Ok(())
}

/// CR 608.2g + CR 601.2d: when a spell that divides an effect was cast during a resolution
/// (Mizzix's Mastery copying Forked Bolt), formats before `EXILE_CARD_COPY_FORMAT_VERSION` gave
/// priority after the division, with the rest of the resolution still to come. The current engine
/// finishes the resolution first, so the division that completes such a cast ends elsewhere.
/// Where the cast itself goes back to the offer it came from (Invoke Calamity, ripple), both
/// stop at that offer, and the recording replays. A resolution with nothing left to do after
/// the cast (cascade), or whose next step is another prompt (the last ripple hit), is refused
/// too, although the game may have gone on in the same way.
fn reject_pre_settled_division_recording(
    format_version: Option<u32>,
    divides_during_resolution: Option<ObjectId>,
    after: &GameState,
    events: &[GameEvent],
    index: u32,
) -> Result<(), ReplayError> {
    let completes_the_cast = divides_during_resolution.is_some()
        && events
            .iter()
            .any(|event| matches!(event, GameEvent::SpellCast { .. }));
    let returns_to_its_offer = matches!(
        after.waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::FreeCastWindow { .. } | CastOfferKind::Ripple { .. },
            ..
        }
    ) && after.resolving_stack_entry.as_ref().map(|entry| entry.id)
        == divides_during_resolution;
    if format_version.is_some_and(|version| version < EXILE_CARD_COPY_FORMAT_VERSION)
        && completes_the_cast
        && !returns_to_its_offer
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {EXILE_CARD_COPY_FORMAT_VERSION}: \
                 priority was given in the middle of a resolution, after a spell cast during it \
                 divided its effect (CR 608.2g)"
            ),
        });
    }
    Ok(())
}

/// CR 115.1a + CR 608.2c: whether `condition` checks, as the ability resolves, that its target
/// player has exactly some life total ("If target player has exactly 10 life, …", Hidetsugu's
/// Second Rite). No format before `TARGET_LIFE_CHECK_FORMAT_VERSION` read that condition.
fn checks_exact_target_life(condition: Option<&AbilityCondition>) -> bool {
    matches!(
        condition,
        Some(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Target,
                },
            },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { .. },
        })
    )
}

/// Whether a spell ability has the target that a change gave it.
type MatchesSpell = fn(&AbilityDefinition) -> bool;

/// CR 601.2 + CR 601.2c + CR 608.2g: finds the step in which an older recording and the
/// current engine part over such a spell. The older engine cast it without a target. The
/// current engine asks for the target, chooses the only legal one itself, or can't cast the
/// spell: an effect then casts nothing (Sunforger), an offer is left out (Memory Plunder),
/// or auto-pass passes for a player whose only play it was. Much of that does not show in the
/// step itself, so rerun it separately for each target change the recording predates.
/// A face-down card keeps its printed abilities in `back_face` until it turns up or leaves
/// the battlefield (CR 708.8 + CR 708.9), so the rerun must change that copy too.
struct TargetlessRerun {
    before: GameState,
    spells: HashSet<CardId>,
    /// The first format version with this change.
    since: u32,
}

impl TargetlessRerun {
    /// One rerun for each change that the recording predates and that a spell in the game has.
    fn capture(format_version: Option<u32>, state: &GameState) -> Vec<Self> {
        let changes: [(u32, MatchesSpell); 2] = [
            (TARGET_LIFE_CHECK_FORMAT_VERSION, |ability| {
                checks_exact_target_life(ability.condition.as_ref())
            }),
            (LIFE_AUCTION_FORMAT_VERSION, |ability| {
                matches!(*ability.effect, Effect::TargetOnly { .. })
                    && ability_effects(ability)
                        .any(|effect| matches!(effect, Effect::BidLife { .. }))
            }),
        ];
        changes
            .into_iter()
            .filter(|(since, _)| format_version.is_some_and(|version| version < *since))
            .filter_map(|(since, matches_spell)| Self::for_change(state, since, matches_spell))
            .collect()
    }

    fn for_change(state: &GameState, since: u32, matches_spell: MatchesSpell) -> Option<Self> {
        let affected = |ability: &AbilityDefinition| {
            ability.kind == AbilityKind::Spell && matches_spell(ability)
        };
        let mut rerun = None;
        for (id, object) in &state.objects {
            let stored = object.back_face.iter().flat_map(|face| &face.abilities);
            if !object.base_abilities.iter().chain(stored).any(affected) {
                continue;
            }
            let comparison = rerun.get_or_insert_with(|| Self {
                before: state.clone(),
                spells: HashSet::new(),
                since,
            });
            comparison.spells.insert(object.card_id);
            let object = comparison
                .before
                .objects
                .get_mut(id)
                .expect("cloned object");
            let stored = object
                .back_face
                .iter_mut()
                .flat_map(|face| &mut face.abilities);
            for ability in Arc::make_mut(&mut object.base_abilities)
                .iter_mut()
                .chain(Arc::make_mut(&mut object.abilities).iter_mut())
                .chain(stored)
                .filter(|a| affected(a))
            {
                // Only whether the spell is cast is read, not what it does.
                ability.condition = None;
                *ability.effect = Effect::NoOp;
                ability.sub_ability = None;
            }
        }
        rerun
    }

    /// Where a step stops: the prompt with everything it offers, and what waits on the stack
    /// with the targets it shows. A spell whose cost is still being paid has its targets too
    /// (CR 601.2c comes before CR 601.2h), before it counts as cast. Both runs start from the
    /// same state, so an unchanged step creates the same ids.
    fn stop(state: &GameState) -> impl PartialEq + '_ {
        let stack: Vec<_> = state
            .stack
            .iter()
            .map(|entry| (entry.id, stack_entry_target_currency(state, entry)))
            .collect();
        (&state.waiting_for, state.turn_number, state.phase, stack)
    }

    fn cast_affected_spell(&self, events: &[GameEvent]) -> bool {
        events.iter().any(|event| {
            matches!(event, GameEvent::SpellCast { card_id, .. } if self.spells.contains(card_id))
        })
    }

    fn refusal(&self, index: u32) -> ReplayError {
        ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {}: a spell that has a target now \
                 needed no target when it was recorded (CR 601.2c)",
                self.since
            ),
        }
    }

    /// Runs the step again and refuses the recording if that run fails, casts the spell, or
    /// stops elsewhere than `after`, the state the real step reached. A declined cascade and a
    /// cast that another rule prevents are the same in both runs, and replay.
    fn reject_changed_step(
        mut self,
        after: &GameState,
        index: u32,
        step: impl FnOnce(&mut GameState) -> Option<Vec<GameEvent>>,
    ) -> Result<(), ReplayError> {
        let events = step(&mut self.before);
        if events.is_none_or(|events| self.cast_affected_spell(&events))
            || Self::stop(&self.before) != Self::stop(after)
        {
            return Err(self.refusal(index));
        }
        Ok(())
    }

    /// For a step the current engine refuses, as it does the cast of Illicit Auction without a
    /// creature to target. `None` if the second run doesn't cast the spell, or begin to: the
    /// step then failed for another reason.
    fn refuse_failed_step(
        &mut self,
        index: u32,
        step: impl FnOnce(&mut GameState) -> Option<Vec<GameEvent>>,
    ) -> Option<ReplayError> {
        let events = step(&mut self.before)?;
        let begun = self.before.stack.iter().any(|entry| {
            matches!(&entry.kind, StackEntryKind::Spell { card_id, .. }
                if self.spells.contains(card_id))
        });
        (self.cast_affected_spell(&events) || begun).then(|| self.refusal(index))
    }
}

/// CR 510.3 + CR 510.4: a recording made before
/// `COMBAT_DAMAGE_WINDOW_FORMAT_VERSION` dealt a first-strike combat's two
/// damage steps inside one recorded action when the first step left the stack
/// empty. The current engine stops between them, so replaying that action ends
/// one step earlier and every following recorded action stays legal — the
/// replay would reconstruct a different game without any rejected action to
/// flag it. Reaching that window from the action that completed the first step
/// (`first_strike_done` was not yet set when the action began) is exactly the
/// case a pre-window recording cannot reproduce, so it is rejected explicitly.
/// A first-strike step that left a trigger on the stack already opened the
/// window before, and its later actions find `first_strike_done` already set,
/// so those recordings keep replaying.
fn reject_pre_window_combat_recording(
    format_version: Option<u32>,
    first_strike_done_before: bool,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    let recorded_without_window =
        format_version.is_some_and(|version| version < COMBAT_DAMAGE_WINDOW_FORMAT_VERSION);
    if recorded_without_window
        && !first_strike_done_before
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
        && super::combat_damage::between_combat_damage_steps(state)
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version \
                 {COMBAT_DAMAGE_WINDOW_FORMAT_VERSION}: it dealt both combat damage steps in \
                 one action, but the engine now gives priority between them (CR 510.3, CR 510.4)"
            ),
        });
    }
    Ok(())
}

/// Facts captured before a replay step, to find the coin-flip runs the step itself made.
#[derive(Clone, Copy)]
struct FlipStepContext {
    /// Length of the resolved-rules journal. It holds the current turn only.
    journal_len: usize,
    turn_number: u32,
    /// Whether a coin-flip run waits for an answer.
    run_parked: bool,
}

impl FlipStepContext {
    fn capture(state: &GameState) -> Self {
        Self {
            journal_len: state.resolved_rules_journal.entries().len(),
            turn_number: state.turn_number,
            run_parked: state.active_coin_flip_frame().is_some(),
        }
    }
}

/// CR 614.1a + CR 608.2c: a recording made before `SIMULTANEOUS_FLIP_FORMAT_VERSION`
/// flipped the coins of one instruction one at a time. It asked for each keep choice
/// before the next flip, ran each branch before the next flip, and dropped what the run
/// still owed when a branch paused. The current engine can diverge from it only if the
/// step just replayed shows one of these:
///
/// 1. a keep choice over several flips, which the recording answered one by one;
/// 2. a run that waits beneath a paused branch and still owes work. A pause always
///    outlives the step that opened it, so the run is found on the resolution stack; a
///    run that owes nothing more lost nothing before, and replays;
/// 3. a run of several flips that followed a branch. The flips are now published together,
///    ahead of the branches: a permanent a branch creates no longer sees the later flips
///    (a token that is a copy of Tavern Scoundrel), and the rewards are paid together. The
///    step's own journal entries hold the position such a run installs before a branch;
/// 4. a flip-until-you-lose run that paid a reward which is now paid once for all wins
///    ([`pays_wins_together`]). One replacement effect applies to all of it, not to the
///    first win only;
/// 5. a new turn in a step that made several flips, or that answered a parked run. One
///    action can resolve a run and pass on into the next turn, and a turn start empties the
///    journal that conditions 3 and 4 read, so the step's events decide.
///
/// Conditions 3 to 5 also refuse games that would replay unchanged. Within a turn, a single
/// flip, a run of several flips without a branch to follow, and any other
/// flip-until-you-lose run publish and pay as before.
fn reject_pre_simultaneous_flip_recording(
    format_version: Option<u32>,
    before: FlipStepContext,
    state: &GameState,
    events: &[GameEvent],
    index: u32,
) -> Result<(), ReplayError> {
    if format_version.is_none_or(|version| version >= SIMULTANEOUS_FLIP_FORMAT_VERSION) {
        return Ok(());
    }
    let several_flips_offered = matches!(
        &state.waiting_for,
        WaitingFor::CoinFlipKeepChoice { sets, .. } if sets.len() > 1
    );
    let run_owes_work = state.resolution_stack.iter().any(|frame| {
        matches!(
            frame,
            ResolutionFrame::CoinFlip(pending) if pending.kind.owes_work_after_branch()
        )
    });
    let followed_together = state
        .resolved_rules_journal
        .entries_since(before.journal_len)
        .iter()
        .any(|entry| match &entry.command {
            Some(ResolvedRulesCommand::FrameTransition(command)) => match &command.transition {
                ResolvedFrameTransition::Push {
                    frame: ResolutionFrame::CoinFlip(pending),
                } => match pending.kind {
                    PendingCoinFlipKind::Settling { .. } => true,
                    PendingCoinFlipKind::Rewards { .. } => pending
                        .win_effect
                        .as_deref()
                        .is_some_and(pays_wins_together),
                    PendingCoinFlipKind::Exactly { .. } | PendingCoinFlipKind::UntilLoss { .. } => {
                        false
                    }
                },
                _ => false,
            },
            _ => false,
        });
    let flips = events
        .iter()
        .filter(|event| matches!(event, GameEvent::CoinFlipped { .. }))
        .count();
    let flipped_across_turns =
        state.turn_number != before.turn_number && (flips > 1 || (flips == 1 && before.run_parked));
    if several_flips_offered || run_owes_work || followed_together || flipped_across_turns {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {SIMULTANEOUS_FLIP_FORMAT_VERSION}: it \
                 flipped the coins of one instruction one at a time, but the engine now flips \
                 them all before any choice"
            ),
        });
    }
    Ok(())
}

/// CR 800.4a: a recording made before `SIMULTANEOUS_FLIP_FORMAT_VERSION` left a coin-flip
/// run parked, or let another player finish it, when its controller or its flipper
/// conceded at a keep choice. The current engine ends the run. Any concession over a parked
/// run is refused unless it ends the game, even one that leaves the run in place.
fn reject_pre_simultaneous_flip_concession(
    format_version: Option<u32>,
    coin_run_parked_before: bool,
    state: &GameState,
    recorded: &RecordedAction,
) -> Result<(), ReplayError> {
    if coin_run_parked_before
        && format_version.is_some_and(|version| version < SIMULTANEOUS_FLIP_FORMAT_VERSION)
        && matches!(recorded.action, GameAction::Concede { .. })
        && state.game_end.is_none()
    {
        return Err(ReplayError::Desync {
            index: recorded.seq,
            message: format!(
                "recording predates replay format version {SIMULTANEOUS_FLIP_FORMAT_VERSION}: a \
                 player conceded during a run of coin flips, which stayed parked when it was \
                 recorded (CR 800.4a)"
            ),
        });
    }
    Ok(())
}

/// CR 800.4a + CR 121.6b: whether `action` is a concession at a choice inside a substitute
/// in a surviving player's work. A parked draw unless payment finished its other draws in
/// every format.
fn concedes_inside_surviving_work(state: &GameState, action: &GameAction) -> bool {
    let GameAction::Concede { player_id } = action else {
        return false;
    };
    let leaving: HashSet<PlayerId> = living_loss_departure_seats(state, *player_id).collect();
    (state.pending_replacement.is_some()
        || state
            .waiting_for
            .acting_player()
            .is_some_and(|chooser| leaving.contains(&chooser)))
        && !draw_payment_is_parked(state)
        && departed_choice_sits_in_surviving_work(state, &leaving)
}

/// Detects a recorded step where a player left the game during a replacement's substitute,
/// whatever removed them. A replacement applied, the player left, and the resolving object
/// then finished before the next priority pass or is still resolving. This also detects a loss
/// at a later choice in that resolution.
fn loses_inside_a_substitute(state: &GameState, events: &[GameEvent]) -> bool {
    events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, GameEvent::PlayerEliminated { .. }))
        .any(|(at, _)| {
            let resolved = |event: &GameEvent| matches!(event, GameEvent::StackResolved { .. });
            let substitute_underway = events[..at]
                .iter()
                .rev()
                .find(|event| {
                    resolved(event) || matches!(event, GameEvent::ReplacementApplied { .. })
                })
                .is_some_and(|event| !resolved(event));
            substitute_underway
                && match events[at..].iter().find(|event| {
                    resolved(event) || matches!(event, GameEvent::PriorityPassed { .. })
                }) {
                    Some(event) => resolved(event),
                    None => state.resolving_stack_entry.is_some(),
                }
        })
}

/// CR 800.4a + CR 121.6b: a recording made before `SIMULTANEOUS_FLIP_FORMAT_VERSION` dropped
/// a surviving player's other draws, or the rest of their spell or ability, when a player
/// left at a choice inside a substitute for one of those draws. The current engine
/// performs them. Such a departure is refused unless it ends the game, even one
/// after which nothing was owed.
fn reject_pre_surviving_work_departure(
    format_version: Option<u32>,
    left_inside_surviving_work: bool,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if left_inside_surviving_work
        && format_version.is_some_and(|version| version < SIMULTANEOUS_FLIP_FORMAT_VERSION)
        && state.game_end.is_none()
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {SIMULTANEOUS_FLIP_FORMAT_VERSION}: a \
                 player left the game at a choice inside another player's draw, and what that \
                 player was still owed was dropped when it was recorded (CR 800.4a)"
            ),
        });
    }
    Ok(())
}

/// CR 704.3 + CR 704.4: a recording made before `RESOLUTION_LOSS_TIMING_FORMAT_VERSION`
/// removed a player whose loss was due when a resolving spell or ability asked them for a
/// choice. The current engine waits for that choice, which the recording doesn't hold.
fn reject_pre_resolution_loss_timing_choice(
    format_version: Option<u32>,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if format_version.is_some_and(|version| version < RESOLUTION_LOSS_TIMING_FORMAT_VERSION)
        && resolution_waits_on_a_losing_chooser(state)
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version \
                 {RESOLUTION_LOSS_TIMING_FORMAT_VERSION}: a player whose loss was due left the \
                 game when a resolving spell or ability asked them for a choice, and now makes \
                 that choice first (CR 704.3, CR 704.4)"
            ),
        });
    }
    Ok(())
}

/// What a recording made before `UNSPENT_MANA_CHOICE_FORMAT_VERSION` was asked about unspent
/// mana, read from the state before a step.
struct UnspentManaReplayStep {
    offers_protected_mana: bool,
    /// Who is choosing between which replacements as a step or phase ends.
    open_choice: Option<(PlayerId, Vec<StepEndManaScanEntry>)>,
}

impl UnspentManaReplayStep {
    /// `None` for a recording that was asked what the current engine asks.
    fn capture(format_version: Option<u32>, state: &GameState) -> Option<Self> {
        format_version.filter(|version| *version < UNSPENT_MANA_CHOICE_FORMAT_VERSION)?;
        let open_choice =
            state
                .pending_replacement
                .as_ref()
                .and_then(|pending| match &pending.proposed {
                    ProposedEvent::EmptyManaPool {
                        player_id,
                        cause: ManaLossCause::StepOrPhaseEnd,
                        ..
                    } => Some((*player_id, state.pending_step_end_mana_handlers.clone())),
                    _ => None,
                });
        Some(Self {
            offers_protected_mana: turns::offered_protected_mana_as_an_option(state),
            open_choice,
        })
    }
}

/// CR 614.17c + CR 800.4a: a recording made before `UNSPENT_MANA_CHOICE_FORMAT_VERSION` was
/// also offered "you don't lose unspent mana" as a step or phase ended, and kept the
/// replacements of a player who left during that choice. Its answer can now name another
/// option or meet a later choice, or nothing is asked and the game runs on. Such a step is
/// refused even if the recording ends there.
fn reject_pre_unspent_mana_choice_recording(
    before: Option<UnspentManaReplayStep>,
    state: &GameState,
    events: &[GameEvent],
    recorded: &RecordedAction,
) -> Result<(), ReplayError> {
    let Some(before) = before else {
        return Ok(());
    };
    let a_step_ended = state.pending_phase_transition_progress.is_some()
        || events
            .iter()
            .any(|event| matches!(event, GameEvent::PhaseChanged { .. }));
    // The state after it too, for mana or protection that arrived in the same step.
    let offered_protection = a_step_ended
        && (before.offers_protected_mana || turns::offered_protected_mana_as_an_option(state));
    let lost_an_option = before.open_choice.is_some_and(|(chooser, options)| {
        matches!(recorded.action, GameAction::Concede { .. })
            && players::is_alive(state, chooser)
            && state.pending_step_end_mana_handlers != options
    });
    if offered_protection || lost_an_option {
        return Err(ReplayError::Desync {
            index: recorded.seq,
            message: format!(
                "recording predates replay format version {UNSPENT_MANA_CHOICE_FORMAT_VERSION}: \
                 the choice of what happens to unspent mana had other options when it was \
                 recorded (CR 614.17c, CR 800.4a)"
            ),
        });
    }
    Ok(())
}

/// CR 608.2d: earlier recordings never asked for a bid or a substitute opener.
fn reject_pre_life_auction_recording(
    format_version: Option<u32>,
    state: &GameState,
    index: u32,
) -> Result<(), ReplayError> {
    if format_version.is_some_and(|version| version < LIFE_AUCTION_FORMAT_VERSION)
        && AuctionRound::from_prompt(&state.waiting_for).is_some()
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {LIFE_AUCTION_FORMAT_VERSION}: \
                 a life auction was skipped when this spell resolved (CR 608.2d)"
            ),
        });
    }
    Ok(())
}

fn ability_effects(ability: &AbilityDefinition) -> impl Iterator<Item = &Effect> {
    std::iter::successors(Some(ability), |node| node.sub_ability.as_deref())
        .map(|node| node.effect.as_ref())
}

fn spell_effects(object: &GameObject) -> impl Iterator<Item = &Effect> {
    object
        .abilities
        .iter()
        .filter(|ability| ability.kind == AbilityKind::Spell)
        .flat_map(ability_effects)
}

struct StackExitReplayStep {
    hinder_sources: HashSet<ObjectId>,
    spell_cast_counts: HashMap<PlayerId, u32>,
}

impl StackExitReplayStep {
    fn capture(format_version: Option<u32>, state: &GameState) -> Option<Self> {
        (format_version? < STACK_EXIT_EXILE_FORMAT_VERSION).then(|| Self {
            hinder_sources: state
                .objects
                .iter()
                .filter_map(|(&id, object)| (object.name == "Hinder").then_some(id))
                .collect(),
            spell_cast_counts: state.spells_cast_this_game.clone(),
        })
    }
}

/// Reject the first step affected by stack-exit replacement ordering or by a
/// changed exit. The event records the cast's origin before the move clears it.
/// The destination checks also conservatively reject ordinary hand/library
/// moves of graveyard casts, encoded or countered cipher spells and countered
/// self-moving spells from a graveyard, and any spell countered by Hinder.
fn reject_pre_stack_exit_exile_recording(
    before: Option<StackExitReplayStep>,
    state: &GameState,
    events: &[GameEvent],
    index: u32,
) -> Result<(), ReplayError> {
    let Some(StackExitReplayStep {
        mut hinder_sources,
        spell_cast_counts,
    }) = before
    else {
        return Ok(());
    };
    // CR 400.1 + CR 601.2a: use the zone's owner at the cast, even if the
    // spell has already resolved or was itself a cast copy of a card.
    let cast_from_another_players_zone =
        state
            .spells_cast_this_game_by_player
            .iter()
            .any(|(caster, casts)| {
                let already_cast = spell_cast_counts.get(caster).copied().unwrap_or(0);
                casts.iter().skip(already_cast as usize).any(|cast| {
                    matches!(cast.from_zone, Zone::Graveyard | Zone::Library)
                        && cast.from_zone_owner.is_some_and(|owner| owner != *caster)
                })
            });
    let change = if cast_from_another_players_zone {
        Some("a spell was cast from another player's graveyard or library")
    } else if super::replacement::pending_has_stack_exit_replacement(state) {
        Some("a stack-exit replacement choice is now offered")
    } else {
        events.iter().find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Stack),
                to,
                record,
            } if record.cast_from_zone == Some(Zone::Graveyard) => {
                // CR 702.27a: a resolving buyback spell could already return
                // to hand. Read the departure and resolution from this step,
                // which can have cast the spell as well.
                let buyback_return = *to == Zone::Hand
                    // allow-raw-authority: replay reads the keyword snapshot at stack exit.
                    && record.keywords.iter().any(|keyword| matches!(keyword, Keyword::Buyback(_)))
                    && events.iter().any(|event| matches!(
                        event,
                        GameEvent::StackResolved { object_id: resolved, outcome: StackResolutionOutcome::Resolved }
                            if resolved == object_id
                    ));
                let changed_destination = (matches!(to, Zone::Hand | Zone::Library)
                    && !buyback_return)
                    || (*to == Zone::Exile
                        && (record.keywords.contains(&Keyword::Cipher) // allow-raw-authority: replay reads the keyword snapshot at stack exit.
                            || state.objects.get(object_id).is_some_and(|object| {
                                spell_effects(object).any(|effect| {
                                    matches!(
                                        effect,
                                        Effect::ChangeZone {
                                            target: TargetFilter::SelfRef,
                                            destination,
                                            ..
                                        } if *destination != Zone::Exile
                                    )
                                })
                            })));
                changed_destination
                    .then_some("a spell cast from a graveyard may leave for a different zone")
            }
            // CR 707.10 + CR 704.5e: a copy can counter a spell and cease to
            // exist in the same step. Follow its copy event while it is known.
            GameEvent::SpellCopied {
                object_id,
                original_id,
                ..
            } if hinder_sources.contains(original_id) => {
                hinder_sources.insert(*object_id);
                None
            }
            GameEvent::SpellCountered { countered_by, .. }
                if hinder_sources.contains(countered_by) =>
            {
                Some("the countered spell may stay in a different zone after Hinder resolves")
            }
            _ => None,
        })
    };
    if let Some(change) = change {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {STACK_EXIT_EXILE_FORMAT_VERSION}: {change}"
            ),
        });
    }
    Ok(())
}

/// CR 608.2c + CR 608.2d: whether the game waits for a "choose a number" whose number
/// the next instruction counts by ("Flip that many coins").
fn next_instruction_counts_chosen_number(state: &GameState) -> bool {
    matches!(
        state.waiting_for,
        WaitingFor::NamedChoice {
            choice_type: ChoiceType::NumberRange { .. },
            ..
        }
    ) && state
        .active_ability_continuation()
        .and_then(|pending| pending.chain.effect.count_expr())
        .is_some_and(|count| {
            count.any_ref(&mut |qty| matches!(qty, QuantityRef::PlayerChosenNumber { .. }))
        })
}

/// CR 608.2c + CR 608.2d: whether `action` names the number the next instruction counts by.
/// Only this answer starts that instruction. A preference change leaves the choice open. So
/// does a concession, unless it ends the game (CR 104.3a) or the chooser leaves. The number is
/// then never read: the instruction leaves with its controller (CR 800.4a), or it is Choice of
/// Damnations's life loss for the opponent who left.
fn answers_a_counted_number(state: &GameState, action: &GameAction) -> bool {
    matches!(action, GameAction::ChooseOption { .. })
        && next_instruction_counts_chosen_number(state)
}

/// CR 608.2c + CR 608.2d: before `CHOSEN_NUMBER_COUNT_FORMAT_VERSION`, "that many" after a
/// lone "choose a number" was another amount: for Yusri, Fortune's Flame the number of
/// attackers. The answer to such a choice is refused whatever number it names. It is the
/// first step at which such a game can differ: Yusri's draws, damage and permission all
/// come after it. A recorded action answers the choice, and Resolve All stops at it. A game of
/// Choice of Damnations whose caster then declines the life loss would replay unchanged; the
/// answer does not show that yet, so it is refused too.
fn reject_pre_chosen_number_count_recording(
    format_version: Option<u32>,
    answers_counted_number: bool,
    index: u32,
) -> Result<(), ReplayError> {
    if answers_counted_number
        && format_version.is_some_and(|version| version < CHOSEN_NUMBER_COUNT_FORMAT_VERSION)
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {CHOSEN_NUMBER_COUNT_FORMAT_VERSION}: \
                 the instruction after a number choice did not use the chosen number"
            ),
        });
    }
    Ok(())
}

/// CR 103.6 + CR 104.3a + CR 800.4a: a recording made before
/// `AUTO_PASS_EXPIRY_FORMAT_VERSION` stalled the beginning-of-game queue when
/// the player a prompt in it waited on conceded. The current engine resumes the
/// queue, to the next seat's prompt or to the first turn (CR 103.8), so the
/// replay would reconstruct a game the recording never reached. A concession by
/// any other seat, or one that ends the game (CR 104.1), replays as it was
/// recorded. `game_end` is the authority for an ended game: a match that goes on
/// has already replaced `GameOver` with its sideboarding prompt.
fn reject_pre_expiry_begin_game_concession(
    format_version: Option<u32>,
    begin_game_chooser_before: Option<PlayerId>,
    state: &GameState,
    recorded: &RecordedAction,
) -> Result<(), ReplayError> {
    let recorded_without_resume =
        format_version.is_some_and(|version| version < AUTO_PASS_EXPIRY_FORMAT_VERSION);
    if recorded_without_resume
        && matches!(
            recorded.action,
            GameAction::Concede { player_id } if begin_game_chooser_before == Some(player_id)
        )
        && state.game_end.is_none()
    {
        return Err(ReplayError::Desync {
            index: recorded.seq,
            message: format!(
                "recording predates replay format version {AUTO_PASS_EXPIRY_FORMAT_VERSION}: \
                 the player a beginning-of-game prompt waited on conceded, which left the \
                 pregame unfinished when it was recorded (CR 103.6, CR 103.8)"
            ),
        });
    }
    Ok(())
}

/// Which explore trigger observers are on the battlefield. Ordered, so that
/// "present before or after a step" is the larger of the two readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ExploreObservers {
    Absent,
    /// Only observers of any explore (Wildgrowth Walker's "Whenever a creature
    /// you control explores").
    Unqualified,
    /// An observer qualified by the revealed card (Nicanzil, Current
    /// Conductor's "explores a land card" / "explores a nonland card").
    RevealQualified,
}

/// CR 603.2 + CR 702.26: the explore trigger observers among the phased-in
/// permanents — each materialized trigger definition the trigger index keys to
/// `TriggerEventKey::Explored`. This is the membership
/// `TriggerIndex::rebuild_from_battlefield` builds, read without touching the
/// derived index.
fn explore_observers(state: &GameState) -> ExploreObservers {
    state
        .battlefield_phased_in_ids()
        .into_iter()
        .filter_map(|id| state.objects.get(&id))
        .flat_map(|object| object.trigger_definitions.as_slice())
        .filter(|entry| {
            keys_from_trigger_def(&entry.definition)
                .0
                .contains(&TriggerEventKey::Explored)
        })
        .map(|entry| {
            if matches!(
                entry.definition.mode,
                TriggerMode::Explored { revealed: Some(_) }
            ) {
                ExploreObservers::RevealQualified
            } else {
                ExploreObservers::Unqualified
            }
        })
        // The strongest observer class present: a classification, not a game
        // greatest or least, so it folds with `Ord::max`, not `game::extremum`.
        .fold(ExploreObservers::Absent, Ord::max)
}

/// The classes of step at which a pre-`EXPLORE_COMPLETION_FORMAT_VERSION`
/// recording can diverge from the current explore semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExploreCompletionDivergence {
    /// M1: an explore-kind `EffectResolved` outside an `Explored` pair.
    UnpairedCompletion,
    /// M2: an `Explored` whose explorer left or changed after it explored.
    ExplorerChanged,
    /// M3: a nonland reveal that opened the explore prompt.
    NonlandPublicationMoved,
    /// M4: an explore while a revealed-card-qualified observer is present.
    RevealQualifiedObserver,
    /// M5: a replacement answer that settled a batch, paused again and queued
    /// triggers.
    PausedAnswerObserversQueued,
    /// M6: the open explore prompt's chooser left a game that continues.
    ExplorePromptChooserLeft,
    /// M7: an `Explored`, or an open explore prompt, whose explorer left and
    /// whose id now holds a new battlefield object, checked whether or not an
    /// explore observer is present.
    ExplorerReturned,
    /// M8: an open explore replacement choice whose explorer left, checked
    /// whether or not an explore observer is present.
    DepartedExplorerReplacementChoice,
    /// M9: an `Explored`, an open explore prompt, or a parked explore
    /// replacement's explore whose explorer left, while an explore replacement
    /// effect exists, checked whether or not an explore observer is present.
    DepartedExplorerUnderExploreReplacement,
    /// M10: an explore's +1/+1 counter placement waits on a replacement order
    /// choice, checked whether or not an explore observer is present.
    ExploreCounterChoice,
}

impl ExploreCompletionDivergence {
    fn reason(&self) -> &'static str {
        match self {
            Self::UnpairedCompletion => {
                "a replaced explore or an explore-kind unless-payment record triggered explore \
                 observers when it was recorded, and now triggers nothing (CR 603.2g)"
            }
            Self::ExplorerChanged => {
                "an explorer that left or changed was matched live when it was recorded, and now \
                 by its last known information (CR 701.44c, CR 400.7)"
            }
            Self::NonlandPublicationMoved => {
                "a nonland explore was published at its reveal when it was recorded, and now after \
                 the revealed card's disposition (CR 701.44b, CR 603.3b)"
            }
            Self::RevealQualifiedObserver => {
                "an explore observer qualified by the revealed card did not trigger when it was \
                 recorded (CR 701.44a)"
            }
            Self::PausedAnswerObserversQueued => {
                "a replacement answer that settled a batch and paused again did not collect its \
                 observers' triggers when it was recorded (CR 603.2, CR 603.3b)"
            }
            Self::ExplorePromptChooserLeft => {
                "the player an explore prompt waited on left a game that continues, and the \
                 explore now completes (CR 608.2m, CR 800.4a)"
            }
            Self::ExplorerReturned => {
                "an explorer that left and returned explored as the returned object when it was \
                 recorded, and now as its last known information (CR 701.44c, CR 400.7)"
            }
            Self::DepartedExplorerReplacementChoice => {
                "the replacements to an explore by an explorer that left were ordered for the \
                 object then at its id, or the explore was prevented, when it was recorded, and \
                 now apply to its last known information, ordered by its last controller \
                 (CR 701.44c, CR 616.1)"
            }
            Self::DepartedExplorerUnderExploreReplacement => {
                "an explorer that left explored while an explore replacement effect existed; \
                 when it was recorded, that replacement was matched against the object then at \
                 its id and explored from its own controller's library, and now it is matched \
                 against the explorer's last known information, whose controller explores \
                 (CR 701.44c, CR 614.1a)"
            }
            Self::ExploreCounterChoice => {
                "an explore's +1/+1 counter that two or more replacement effects modify was \
                 dropped without asking for their order when it was recorded, and now waits for \
                 that choice before the revealed card is dealt with (CR 616.1, CR 701.44b)"
            }
        }
    }
}

/// Whether an explore replacement effect exists. Ordered, so that "present
/// before or after a step" is the larger of the two readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ExploreReplacements {
    Absent,
    Present,
}

/// The pre-step facts the explore-completion detector reads, captured only for
/// a recording older than `EXPLORE_COMPLETION_FORMAT_VERSION`.
struct ExploreStepContext {
    observers: ExploreObservers,
    /// Whether an explore replacement effect existed before the step.
    explore_replacements: ExploreReplacements,
    /// The chooser of an open explore prompt (`DigChoice` with an explore
    /// completion), if one is open.
    prompt_chooser: Option<PlayerId>,
    /// The deferred trigger count, when a staged batch owner (or the
    /// post-replacement child directly on it) is active.
    staged_deferred_before: Option<usize>,
}

impl ExploreStepContext {
    fn capture(format_version: Option<u32>, state: &GameState) -> Option<Self> {
        format_version.filter(|version| *version < EXPLORE_COMPLETION_FORMAT_VERSION)?;
        let prompt_chooser = match &state.waiting_for {
            WaitingFor::DigChoice {
                player,
                explore_completion: Some(_),
                ..
            } => Some(*player),
            _ => None,
        };
        Some(Self {
            observers: explore_observers(state),
            explore_replacements: explore_replacements(state),
            prompt_chooser,
            staged_deferred_before: state
                .resolution_stack
                .active_batch_delivery_or_post_replacement_child()
                .map(|_| state.deferred_triggers.len()),
        })
    }
}

/// CR 400.7 + CR 701.44c: whether the snapshot's incarnation is still on the
/// battlefield after the step, with the controller and card types the
/// observers' subject filter reads.
fn explorer_unchanged(state: &GameState, snapshot: &EventObjectSnapshot) -> bool {
    state
        .objects
        .get(&snapshot.identity.object_id)
        .is_some_and(|live| {
            live.zone == Zone::Battlefield
                && ObjectIncarnationRef::from_object(live) == snapshot.identity
                && live.controller == snapshot.controller
                && live.card_types.core_types == snapshot.core_types
        })
}

/// CR 400.7 + CR 701.44c: the explorer's incarnation left, and a new object now
/// holds its id on the battlefield.
fn explorer_returned(state: &GameState, explorer: ObjectIncarnationRef) -> bool {
    crate::game::effects::explore::explorer_departed(state, explorer)
        && state
            .objects
            .get(&explorer.object_id)
            .is_some_and(|live| live.zone == Zone::Battlefield)
}

/// CR 614.1a: whether an explore replacement effect ("If a creature you
/// control would explore, instead …": Topography Tracker, Twists and Turns)
/// exists — a definition functioning from its object's zone, read through the
/// `active_replacements` authority, or a floating one.
fn explore_replacements(state: &GameState) -> ExploreReplacements {
    let exists =
        super::functioning_abilities::active_replacements(state).any(|(_, object, definition)| {
            definition.event == ReplacementEvent::Explore
                && super::functioning_abilities::replacement_functions_in_zone(object, definition)
        }) || state
            .pending_damage_replacements
            .iter()
            .any(|definition| definition.event == ReplacementEvent::Explore);
    if exists {
        ExploreReplacements::Present
    } else {
        ExploreReplacements::Absent
    }
}

/// CR 701.44c + CR 614.1a: whether `ability`, or a link of its chain, is an
/// explore a replacement produced (it carries that replacement in its applied
/// set) whose keyed explorer pin names an explorer that left.
/// `replacement::stamp_explore_chain` writes both onto each explore link of a
/// replacement's chain; other producers write the applied set
/// (`ResolvedAbility::set_replacement_applied_recursive`) or a keyed pin on
/// their own, and the predicate reads the pair on the explore link.
fn has_departed_replacement_explore(state: &GameState, ability: &ResolvedAbility) -> bool {
    let departed_replacement_explore = matches!(ability.effect, Effect::Explore)
        && !ability.replacement_applied.is_empty()
        && ability.target_incarnations.iter().any(|pin| {
            pin.incarnation != LEGACY_INCARNATION
                && crate::game::effects::explore::explorer_departed(state, *pin)
        });
    departed_replacement_explore
        || ability
            .child_links()
            .any(|(_, child)| has_departed_replacement_explore(state, child))
}

/// CR 616.1 + CR 701.44a: the step leaves an explore's +1/+1 counter placement
/// waiting on a replacement order choice. The pause-aware placement
/// (`counters::add_object_counters_then`) parks its completion, carrying
/// `PendingCounterPostAction::ContinueExploreAfterCounter`, on the
/// counter-additions frame this reads.
fn explore_counter_choice_open(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. })
        && state.resolution_stack.iter().any(|frame| {
            matches!(
                frame,
                ResolutionFrame::CounterAdditions(queue)
                    if queue.completion.as_ref().is_some_and(|completion| {
                        completion.post_actions.iter().any(|action| {
                            matches!(
                                action,
                                PendingCounterPostAction::ContinueExploreAfterCounter { .. }
                            )
                        })
                    })
            )
        })
}

/// CR 701.44c: the step leaves an explore by an explorer that left: one it
/// published (`Explored`), one whose nonland prompt is open, or one a
/// replacement's chain parked behind another choice (Twists and Turns' scry).
fn departed_explorer_explores(state: &GameState, events: &[GameEvent]) -> bool {
    let departed = |explorer| crate::game::effects::explore::explorer_departed(state, explorer);
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::Explored { explorer: Some(snapshot), .. } if departed(snapshot.identity)
        )
    }) || matches!(
        &state.waiting_for,
        WaitingFor::DigChoice { explore_completion: Some(completion), .. }
            if departed(completion.explorer)
    ) || state
        .resolution_stack
        .ability_continuations()
        .any(|pending| has_departed_replacement_explore(state, &pending.chain))
}

/// The first explore-completion divergence class a recorded step (or Resolve
/// All boundary) carries, checked in a fixed order.
fn explore_completion_divergence(
    before: &ExploreStepContext,
    state: &GameState,
    events: &[GameEvent],
) -> Option<ExploreCompletionDivergence> {
    // M6 — CR 608.2m + CR 800.4a: the open explore prompt's chooser left,
    // whatever the action (their own concession, CR 104.3a, or a teammate's
    // loss folding them in, CR 810.8a), and the game goes on, so the explore
    // now completes where the recording left it to the dead-actor repoint.
    if before
        .prompt_chooser
        .is_some_and(|chooser| !players::is_alive(state, chooser))
        && state.game_end.is_none()
    {
        return Some(ExploreCompletionDivergence::ExplorePromptChooserLeft);
    }
    // M5 — CR 603.2 + CR 603.3b: a replacement answer settled a staged batch,
    // paused again, and collected its observers' triggers; the recording's
    // writer lost them.
    if before
        .staged_deferred_before
        .is_some_and(|queued| state.deferred_triggers.len() > queued)
        && !matches!(
            state.waiting_for,
            WaitingFor::Priority { .. } | WaitingFor::GameOver { .. }
        )
    {
        return Some(ExploreCompletionDivergence::PausedAnswerObserversQueued);
    }
    // M7 — CR 701.44c + CR 400.7: an explorer that left and returned as a new
    // object explores as its last known information; the recording's writer
    // explored with the returned object (its controller's library, its
    // counter), with or without an observer. A nonland reveal publishes only
    // when its prompt is answered, so the step that opens the prompt is the
    // first that diverges: the recording's writer put the counter on the
    // returned object there.
    let explorer_returned_at_open_prompt = matches!(
        &state.waiting_for,
        WaitingFor::DigChoice { explore_completion: Some(completion), .. }
            if explorer_returned(state, completion.explorer)
    );
    if explorer_returned_at_open_prompt
        || events.iter().any(|event| {
            matches!(
                event,
                GameEvent::Explored { explorer: Some(snapshot), .. }
                    if explorer_returned(state, snapshot.identity)
            )
        })
    {
        return Some(ExploreCompletionDivergence::ExplorerReturned);
    }
    // M8 — CR 701.44c + CR 616.1: replacements to an explore by an explorer
    // that left are ordered by its last controller and apply to its last known
    // information. The recording's writer asked whether the object at the id
    // was on the battlefield: with none there it prevented the explore, and
    // with a returned object there it explored that object.
    if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. })
        && state.pending_replacement.as_ref().is_some_and(|pending| {
            matches!(
                pending.proposed,
                ProposedEvent::Explore { explorer, .. }
                    if crate::game::effects::explore::explorer_departed(state, explorer)
            )
        })
    {
        return Some(ExploreCompletionDivergence::DepartedExplorerReplacementChoice);
    }
    // M9 — CR 701.44c + CR 614.1a: an explore replacement now reads a departed
    // explorer's last known information ("a creature you control" against its
    // last controller) and its chain explores from that controller's library.
    // The recording's writer matched the object then at the id (the card in
    // its owner's hand, or nothing for a token) and explored the chain from the
    // replacement controller's library, so whether and how often it explored
    // can differ, with or without an observer.
    if before.explore_replacements.max(explore_replacements(state)) == ExploreReplacements::Present
        && departed_explorer_explores(state, events)
    {
        return Some(ExploreCompletionDivergence::DepartedExplorerUnderExploreReplacement);
    }
    // M10 — CR 616.1 + CR 701.44b: an explore's +1/+1 counter that two or more
    // replacements modify now waits for their order before the revealed card
    // is dealt with (or, with nothing revealed, before the explore is
    // published). The recording's writer dropped that counter at the reveal
    // and opened the disposition prompt (or published) at once, with or
    // without an observer. A departed explorer gets no counter, so M9 and M10
    // never meet.
    if explore_counter_choice_open(state) {
        return Some(ExploreCompletionDivergence::ExploreCounterChoice);
    }
    let observers = before.observers.max(explore_observers(state));
    if observers == ExploreObservers::Absent {
        return None;
    }
    let completions = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Explore,
                    ..
                }
            )
        })
        .count();
    let explored = events
        .iter()
        .filter(|event| matches!(event, GameEvent::Explored { .. }))
        .count();
    // M1 — CR 603.2g: a replaced explore triggers nothing; the recording's
    // writer keyed explore triggers on its unpaired `EffectResolved`.
    if completions > explored {
        return Some(ExploreCompletionDivergence::UnpairedCompletion);
    }
    // M2 — CR 701.44c + CR 400.7: the explore matches the explorer's snapshot;
    // the recording's writer matched the live object at the id. A phased-out
    // explorer is unchanged here: it keeps its zone and incarnation
    // (CR 702.26d), and no observer of either writer matches it (CR 702.26b),
    // so the step reproduces the recorded trigger state.
    if events.iter().any(|event| {
        matches!(
            event,
            GameEvent::Explored { explorer: Some(snapshot), .. }
                if !explorer_unchanged(state, snapshot)
        )
    }) {
        return Some(ExploreCompletionDivergence::ExplorerChanged);
    }
    // M3 — CR 701.44b + CR 603.3b: a nonland explore now publishes after the
    // revealed card's disposition; the recording's writer published at the
    // reveal, the step that opened this prompt.
    if matches!(
        state.waiting_for,
        WaitingFor::DigChoice {
            explore_completion: Some(_),
            ..
        }
    ) {
        return Some(ExploreCompletionDivergence::NonlandPublicationMoved);
    }
    // M4 — CR 701.44a: a revealed-card-qualified observer triggered on nothing
    // when the recording was written. M3 already took the open-prompt case.
    if observers == ExploreObservers::RevealQualified && explored > 0 {
        return Some(ExploreCompletionDivergence::RevealQualifiedObserver);
    }
    None
}

/// CR 701.44b + CR 701.44c + CR 603.2g: replay format 12 records these explore
/// semantics; ReplayPlayer rejects a format 2–11 recording at the first step
/// where they can diverge: while an explore trigger observer is present, a step
/// with a replaced explore or an explore-kind unless-payment record, a departed
/// or changed explorer, a nonland reveal, or any explore with a
/// revealed-card-qualified observer (Nicanzil, Current Conductor); with or
/// without an observer, an explore, or the step that opens its nonland prompt,
/// by a departed explorer whose id now holds a new battlefield object
/// (CR 701.44c + CR 400.7), the step that opens an explore replacement
/// choice for a departed explorer (CR 701.44c + CR 616.1), or, while an explore
/// replacement effect exists, an explore, the step that opens its nonland
/// prompt, or the step that parks a replacement's explore, by a departed
/// explorer (CR 701.44c + CR 614.1a); a replacement answer
/// that settles a batch, pauses again and queues triggers
/// (CR 603.2 + CR 603.3b); a departure that removes an open explore
/// prompt's chooser while the game continues (CR 608.2m + CR 800.4a); or,
/// with or without an observer, the step that opens the replacement order
/// choice of an explore's +1/+1 counter (CR 616.1 + CR 701.44b). A `None`
/// context is a current recording, which replays as it was written.
fn reject_pre_explore_completion_recording(
    before: Option<ExploreStepContext>,
    state: &GameState,
    events: &[GameEvent],
    recorded: &RecordedAction,
) -> Result<(), ReplayError> {
    let Some(before) = before else {
        return Ok(());
    };
    match explore_completion_divergence(&before, state, events) {
        Some(divergence) => Err(ReplayError::Desync {
            index: recorded.seq,
            message: format!(
                "recording predates replay format version {EXPLORE_COMPLETION_FORMAT_VERSION}: {}",
                divergence.reason()
            ),
        }),
        None => Ok(()),
    }
}

/// The `(source, ability index)` a recorded action names in its source's
/// activated-ability list (`casting::activated_ability_definitions`), which
/// numbers mana and non-mana abilities in one index space. The two recorded
/// carriers of such an index are `GameAction::ActivateAbility.ability_index`
/// and `ManaSourceSelection.ability_index` (in `TapLandForMana` and
/// `ActivateManaSource`); a new carrier must be added here.
fn recorded_ability_slot(action: &GameAction) -> Option<(ObjectId, usize)> {
    match action {
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => Some((*source_id, *ability_index)),
        GameAction::TapLandForMana { selection, .. }
        | GameAction::ActivateManaSource { selection } => selection
            .ability_index
            .map(|index| (selection.source.object_id, index)),
        // Every other action names no activated-ability index: `Equip` builds
        // its ability without one, and other `index` fields index
        // engine-authored prompt lists (as `GameAction::payment_mode_mut`
        // selects its few carriers).
        _ => None,
    }
}

/// Identifies equip slots by the Equip tag or a self-attaching effect, which is
/// the shape of equip (CR 702.6a). Other abilities can match too (Stasis Cell);
/// that only moves an equip boundary earlier, so it fails safe.
fn is_equip_slot(definition: &AbilityDefinition) -> bool {
    definition.ability_tag == Some(AbilityTag::Equip) || is_intrinsic_equip_grant(definition)
}

/// CR 111.3 + CR 707.2: whether the copiable abilities `object` is using may
/// include a token's own equip, whose numbering changed in replay format 16.
///
/// An ability does not name its origin, so any self-attaching equip counts in
/// the two sets that can carry a token's: a token's own abilities (a token copy
/// takes the copied body as its own), and those of the layer-1 copy effect the
/// object is under. A face-up merged permanent is always under one (CR 702.140e:
/// it has the abilities of every component, whatever its topmost one looks
/// like), so neither the characteristics nor the printed identity of such a set
/// tells whether a token's equip is in it; a face-down one has none of those
/// abilities (CR 708.2a). A copy effect that cannot be found counts too.
///
/// This is wider than the change, which only fails safe: a copy of a printed
/// Equipment, or of a non-Equipment that can attach itself (Stasis Cell), counts
/// although its numbering is the same. A card using its own abilities never
/// does.
fn may_hold_token_equip(state: &GameState, object: &GameObject) -> bool {
    match object.characteristic_set() {
        CharacteristicSetRef::Own => {
            object.is_token && object.base_abilities.iter().any(is_intrinsic_equip_grant)
        }
        CharacteristicSetRef::Copied(copy) => state
            .transient_continuous_effects
            .iter()
            .find(|effect| effect.id == copy.continuous_effect_id)
            .and_then(|effect| effect.modifications.get(copy.modification_index))
            .is_none_or(|modification| match modification {
                ContinuousModification::CopyValues { values, .. } => {
                    values.abilities.iter().any(is_intrinsic_equip_grant)
                }
                _ => true,
            }),
    }
}

/// CR 205.3g + CR 702.6a: whether `modifications` both make their recipient an
/// Equipment and grant it an equip ability ("… are Equipment in addition to
/// their other types and have … equip {N}"), the grant shape whose reading
/// changed in replay format 16.
fn grants_equipment_and_equip(modifications: &[ContinuousModification]) -> bool {
    let adds_equipment = modifications.iter().any(|modification| {
        matches!(
            modification,
            ContinuousModification::AddSubtype { subtype } if subtype == "Equipment"
        )
    });
    let grants_equip = modifications.iter().any(|modification| {
        matches!(
            modification,
            ContinuousModification::GrantAbility { definition } if is_equip_slot(definition)
        )
    });
    adds_equipment && grants_equip
}

/// Whether a static on the battlefield (granted statics included) or a
/// transient continuous effect carries the "are Equipment … and have … equip"
/// grant shape. The transient scan only fails safe: the cards of this shape
/// grant through statics on the battlefield.
fn equip_grant_shape_in_play(state: &GameState) -> bool {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .any(|object| {
            object
                .static_definitions
                .iter_all()
                .any(|definition| grants_equipment_and_equip(&definition.modifications))
        })
        || state
            .transient_continuous_effects
            .iter()
            .any(|effect| grants_equipment_and_equip(&effect.modifications))
}

/// Whether `definition`, a granted equip slot, may be another permanent's equip
/// that its bearer gained with that permanent's activated abilities, so it may
/// be an equip older formats did not list there (Covert Sunglasses').
///
/// CR 613.1f: a static "has all activated abilities of …" stamps each gained
/// ability with the permanent it came from; a resolved "gains all activated
/// abilities of target …" (Quicksilver Elemental) freezes them into a transient
/// effect without that stamp, so any transient equip grant in play counts. A
/// static that grants equip itself (Puresteel Paladin) is neither.
fn may_be_gained_equip(state: &GameState, definition: &AbilityDefinition) -> bool {
    definition.granting_object.is_some()
        || state.transient_continuous_effects.iter().any(|effect| {
            effect.modifications.iter().any(|modification| {
                matches!(
                    modification,
                    ContinuousModification::GrantAbility { definition } if is_equip_slot(definition)
                )
            })
        })
}

fn equip_numbering_refusal(index: usize, name: &str) -> String {
    format!(
        "recording predates replay format version {EQUIP_NUMBERING_FORMAT_VERSION}: it uses \
         ability {index} of {name}, which older formats may have numbered differently; they \
         could give a token's own equip a second, granted instance, and read some \"are \
         Equipment … and equip\" grants differently (CR 113.2c, CR 702.6a)"
    )
}

/// CR 113.2c + CR 702.6a: a recording older than
/// `EQUIP_NUMBERING_FORMAT_VERSION` names an activated ability by its index in
/// the source's list, and that list changed in format 16 in three places.
///
/// - A token (or a copy of one, CR 707.2) whose own text gives it equip had that
///   equip once as its own ability and again as a granted instance from its own
///   static, after its characteristic abilities (CR 613.1f). Covert Sunglasses
///   also gained its equip, which moves every ability after it: a merged
///   permanent has all its components' abilities (CR 702.140e) and the engine
///   appends them in top-to-bottom component order, so a component under the
///   token comes after the token's equip. The old
///   duplicate and any granted slot come after it too, so every index at or
///   after the first equip is refused, with one exception: the first equip itself
///   when no ability follows it. A recording that names its index had an ability
///   there, and without the equip it would have had none, so it is the same
///   equip. Once its own abilities were removed (CR 613.1f) the old suffix order
///   is undecidable, so every index is refused.
/// - "… are Equipment … and have … equip {N}" grants now install an equip older
///   builds dropped or read twice. While such a grant is in play, an index at or
///   after an object's first granted equip, in the live activated-ability order,
///   may name a different ability, and is refused.
/// - An object that gained another permanent's activated abilities gained that
///   permanent's new equip too (`may_be_gained_equip`), so an index at or after
///   its first granted equip is refused.
///
/// Indices before those boundaries name the same ability in both formats. The
/// check reads the pre-action state, which is the list the index was recorded
/// against (as `admit_recorded_pass` does); applying first would let a shifted
/// index resolve a different ability.
fn reject_pre_equip_numbering_activation(
    format_version: Option<u32>,
    state: &GameState,
    recorded: &RecordedAction,
) -> Result<(), ReplayError> {
    // A current recording (or one with no version, which `load` rejects)
    // numbers abilities as this engine does.
    if format_version.is_none_or(|version| version >= EQUIP_NUMBERING_FORMAT_VERSION) {
        return Ok(());
    }
    let Some((source_id, index)) = recorded_ability_slot(&recorded.action) else {
        return Ok(());
    };
    // A missing source is rejected by `apply`, which the loop reports as a desync.
    let Some(object) = state.objects.get(&source_id) else {
        return Ok(());
    };
    let slots = activated_ability_definitions(state, source_id);
    let equip_slots: Vec<(usize, &AbilityDefinition)> = slots
        .iter()
        .filter(|(_, definition)| is_equip_slot(definition))
        .map(|(slot, definition)| (*slot, definition))
        .collect();
    let granted_equips: Vec<(usize, &AbilityDefinition)> = equip_slots
        .iter()
        .copied()
        .filter(|(slot, _)| {
            object.activated_ability_provenance(*slot) == AbilityProvenance::Granted
        })
        .collect();

    let own_equip_numbering_differs = may_hold_token_equip(state, object) && {
        let has_characteristic_equip = equip_slots.iter().any(|(slot, _)| {
            matches!(
                object.activated_ability_provenance(*slot),
                AbilityProvenance::Characteristic(_)
            )
        });
        if !has_characteristic_equip {
            // CR 613.1f: its own abilities were removed; refuse every index.
            true
        } else {
            equip_slots.first().is_some_and(|(first, _)| {
                // An old list without this equip had nothing at its slot, so a
                // recorded index there names the equip itself.
                let equip_ends_list = slots.last().is_some_and(|(last, _)| last == first);
                index > *first || (index == *first && !equip_ends_list)
            })
        }
    };
    let grant_numbering_differs = granted_equips
        .first()
        .is_some_and(|(first, _)| index >= *first)
        && equip_grant_shape_in_play(state);
    let gained_numbering_differs = granted_equips
        .iter()
        .any(|(slot, definition)| index >= *slot && may_be_gained_equip(state, definition));

    if own_equip_numbering_differs || grant_numbering_differs || gained_numbering_differs {
        return Err(ReplayError::Desync {
            index: recorded.seq,
            message: equip_numbering_refusal(index, &object.name),
        });
    }
    Ok(())
}

/// CR 705.2: Earlier writers treated ordinary heads and tails as a win and a
/// loss, potentially changing which triggers fired. Refuse at settlement,
/// not at announcement or while Krark's Thumb is still offering coins.
fn reject_pre_face_only_coin_recording(
    format_version: Option<u32>,
    events: &[GameEvent],
    index: u32,
) -> Result<(), ReplayError> {
    if format_version.is_some_and(|version| version < FACE_ONLY_COIN_FORMAT_VERSION)
        && events.iter().any(|event| {
            matches!(
                event,
                GameEvent::CoinFlipped {
                    reading: Some(CoinFlipReading::FaceOnly { .. }),
                    ..
                }
            )
        })
    {
        return Err(ReplayError::Desync {
            index,
            message: format!(
                "recording predates replay format version {FACE_ONLY_COIN_FORMAT_VERSION}: \
                 a face-only coin flip was treated as a win or loss"
            ),
        });
    }
    Ok(())
}

/// Verify owned passes against the pre-action window. Only untyped passes
/// need the legacy attribution guard; verified AI passes already name a seat.
fn admit_recorded_pass(
    format_version: Option<u32>,
    state: &GameState,
    recorded: &RecordedAction,
) -> Result<(), ReplayError> {
    let desync = |message: String| ReplayError::Desync {
        index: recorded.seq,
        message,
    };
    match recorded.kind {
        RecordedActionKind::Submitted => {}
        RecordedActionKind::VerifiedAiPriorityPass { .. } => return Ok(()),
        RecordedActionKind::OwnedPriorityPass { semantic_owner } => {
            if format_version.is_none_or(|version| version < OWNED_PRIORITY_PASS_FORMAT_VERSION) {
                return Err(desync(format!(
                    "OwnedPriorityPass requires replay format version {OWNED_PRIORITY_PASS_FORMAT_VERSION}"
                )));
            }
            if recorded.action != GameAction::PassPriority {
                return Err(desync(
                    "OwnedPriorityPass carries only PassPriority".to_string(),
                ));
            }
            if priority_window_holder(state).is_none() {
                return Err(desync(
                    "OwnedPriorityPass requires a priority window".into(),
                ));
            }
            let binding = turn_control::DecisionBinding {
                semantic_owner,
                authorized_actor: recorded.actor,
            };
            if !turn_control::pending_decision_bindings(state).contains(&binding) {
                return Err(desync(format!(
                    "actor {:?} is not authorized to answer for seat {:?} at this priority window",
                    recorded.actor, semantic_owner
                )));
            }
            return priority::pass_priority_legality(state, semantic_owner)
                .map_err(|error| desync(error.to_string()));
        }
    }

    if recorded.action == GameAction::PassPriority
        && format_version.is_some_and(|version| version < OWNED_PRIORITY_PASS_FORMAT_VERSION)
        && pre_owned_pass_reads_differently(state, recorded.actor)
    {
        return Err(desync(format!(
            "recording predates replay format version {OWNED_PRIORITY_PASS_FORMAT_VERSION}: \
             this pass would be attributed differently under team control (CR 805.8 + CR 724.5)"
        )));
    }
    Ok(())
}

/// Before `AUTO_PASS_EXPIRY_FORMAT_VERSION` Auto-pass stayed selected past its
/// owner's next turn start (a product rule, not a Comprehensive Rules rule; CR
/// 117.3d is only the pass the mode makes), so the engine went on passing
/// windows that the current engine hands to the player (and before version 8 it
/// also stopped for new opposing stack objects). Such a recording is rejected.
fn reject_pre_auto_pass_expiry_recording(log: &ReplayLog, version: u32) -> Result<(), ReplayError> {
    if version >= AUTO_PASS_EXPIRY_FORMAT_VERSION {
        return Ok(());
    }
    let selects_auto_pass = log.actions.iter().find(|recorded| {
        matches!(
            recorded.action,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::AutoPass,
                ..
            }
        )
    });
    match selects_auto_pass {
        Some(recorded) => Err(ReplayError::Desync {
            index: recorded.seq,
            message: format!(
                "recording predates replay format version {AUTO_PASS_EXPIRY_FORMAT_VERSION}: \
                 Auto-pass did not end at its owner's next turn when it was recorded"
            ),
        }),
        None => Ok(()),
    }
}

fn validate_resolve_all_boundaries(log: &ReplayLog) -> Result<(), ReplayError> {
    let boundary_error = |after_action_count: u32, message: &str| ReplayError::Desync {
        index: after_action_count.saturating_sub(1),
        message: message.to_string(),
    };

    if log.format_version == Some(2) && !log.resolve_all_boundaries.is_empty() {
        return Err(boundary_error(
            log.resolve_all_boundaries[0].after_action_count,
            "version 2 replay cannot contain Resolve All boundaries",
        ));
    }

    let action_count = log.actions.len() as u32;
    let mut previous = 0;
    for boundary in &log.resolve_all_boundaries {
        if boundary.after_action_count == 0 || boundary.after_action_count > action_count {
            return Err(boundary_error(
                boundary.after_action_count,
                "Resolve All boundary anchor is outside the action sequence",
            ));
        }
        if boundary.after_action_count <= previous {
            return Err(boundary_error(
                boundary.after_action_count,
                "Resolve All boundaries must be unique and strictly ordered",
            ));
        }
        previous = boundary.after_action_count;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::game::object_reads::Reader;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use super::*;
    use crate::types::resolution::PendingCoinFlip;

    use crate::game::combat::AttackTarget;
    use crate::game::deck_loading::{DeckList, PlayerDeckList};
    use crate::game::scenario::{GameRunner, GameScenario};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::game::stickers::sticker_registration;
    use crate::test_support::shared_card_db;
    use crate::types::ability::{
        Effect, QuantityExpr, ResolvedAbility, TargetFilter, TriggerBaseSetInstanceRef,
        TriggerDefinitionOccurrenceRef,
    };
    use crate::types::actions::{
        GameAction, MulliganChoice, ResolveAllConsentDecision, ResolveAllScope,
    };
    use crate::types::counter::CounterType;
    use crate::types::events::GameEvent;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        AutoPassMode, CastPaymentMode, CompanionDeclaration, ExileLink, ExileLinkKind,
        ProductionOverride, StackEntry, StackEntryKind, StackResolutionPolicy, TurnBoundary,
        WaitingFor,
    };
    use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
    use crate::types::mana::{
        ManaSourceOutput, ManaSourcePenalty, ManaSourceSelection, ManaType, ManaUnit,
        TapsForManaSelection,
    };
    use crate::types::match_config::{DeckCardCount, MatchConfig, MatchType};
    use crate::types::phase::{Phase, TurnDirection};
    use crate::types::replay::RecordedResolveAll;
    use crate::types::zones::Zone;

    fn two_player_header(seed: u64) -> ReplayHeader {
        ReplayHeader {
            accepted_registrations: None,
            format_config: FormatConfig::standard(),
            match_config: MatchConfig::default(),
            player_count: 2,
            first_player: Some(0),
            seed,
            deck_data: None,
        }
    }

    /// If the live state is sitting on a priority decision, return the
    /// `(actor, action)` pair that passes it — the simplest fully-generic
    /// action available regardless of deck contents, which is exactly why
    /// this test can run with `deck_data: None` (no CardDatabase needed).
    fn next_priority_pass(state: &GameState) -> Option<(PlayerId, GameAction)> {
        match state.waiting_for {
            WaitingFor::Priority { player } => Some((player, GameAction::PassPriority)),
            _ => None,
        }
    }

    fn no_op_entry(id: u64, controller: PlayerId) -> StackEntry {
        let object_id = ObjectId(id);
        StackEntry {
            id: object_id,
            source_id: object_id,
            controller,
            kind: StackEntryKind::ActivatedAbility {
                source_id: object_id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    Vec::new(),
                    object_id,
                    controller,
                )),
            },
        }
    }

    fn pass_fixture(
        header: &ReplayHeader,
        controller: Option<PlayerId>,
        holder: PlayerId,
    ) -> GameState {
        let mut state = GameState::new(
            header.format_config.clone(),
            header.player_count,
            header.seed,
        );
        state.active_player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.turn_decision_controller = controller;
        crate::game::public_state::sync_waiting_for(
            &mut state,
            &WaitingFor::Priority { player: holder },
        );
        state
    }

    /// P0's printed Lightning Bolt ("Lightning Bolt deals 3 damage to any
    /// target.") on the stack, cast through the production pipeline from a
    /// printed Mountain, with P0 holding priority. The responder holds a printed
    /// Lightning Bolt and an untapped printed Mountain: the response its window
    /// offers after P0 passes.
    struct RecheckFixture {
        state: GameState,
        response: ObjectId,
    }

    /// CR 601.2a + CR 601.2i + CR 117.3c: a spell being cast moves to the stack,
    /// becomes cast, and its caster receives priority. The `passed` seats and turn
    /// `controller` are installed after the cast.
    fn recheck_fixture(
        header: &ReplayHeader,
        controller: Option<PlayerId>,
        passed: &[PlayerId],
        bolt_target: PlayerId,
        responder: PlayerId,
    ) -> RecheckFixture {
        let db = shared_card_db();
        let mut scenario = GameScenario::new_with_format(
            header.format_config.clone(),
            header.player_count,
            header.seed,
        );
        scenario.at_phase(Phase::PreCombatMain);
        let bolt = scenario.add_real_card(PlayerId(0), "Lightning Bolt", Zone::Hand, db);
        scenario.add_real_card(PlayerId(0), "Mountain", Zone::Battlefield, db);
        let response = scenario.add_real_card(responder, "Lightning Bolt", Zone::Hand, db);
        scenario.add_real_card(responder, "Mountain", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let _ = runner.cast(bolt).target_player(bolt_target).commit();
        let mut state = runner.state().clone();
        assert_eq!(state.stack.len(), 1, "P0's Bolt is the only stack object");
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        );
        state.priority_passes.extend(passed.iter().copied());
        state.turn_decision_controller = controller;
        crate::game::public_state::sync_waiting_for(
            &mut state,
            &WaitingFor::Priority {
                player: PlayerId(0),
            },
        );
        RecheckFixture { state, response }
    }

    /// The window `seat` holds offers the responder's printed Bolt, to whoever
    /// submits for `seat` (CR 724.5: a controller answers for the controlled
    /// seat).
    fn assert_bolt_answers_window(state: &GameState, seat: PlayerId, response: ObjectId) {
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: seat });
        let submitter = turn_control::authorized_submitter_for_player(state, seat);
        let (actions, _, _) = crate::ai_support::legal_actions_for_viewer(state, submitter);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                GameAction::CastSpell { object_id, .. } if *object_id == response
            )),
            "the responder's Lightning Bolt must be a legal response at {seat:?}'s window"
        );
    }

    /// The verified pass left its private Recheck session behind, naming
    /// `owners` as the seats that passed.
    fn assert_recheck_session_names<const N: usize>(state: &GameState, owners: [PlayerId; N]) {
        let session = state
            .stack_resolution_session
            .as_ref()
            .expect("the verified pass retains its session");
        assert_eq!(
            (session.cursor, session.policy),
            (0, StackResolutionPolicy::RecheckNoMeaningfulPriorityAction)
        );
        assert_eq!(session.verified_pass_owners, BTreeSet::from(owners));
    }

    fn team_header() -> ReplayHeader {
        ReplayHeader {
            format_config: FormatConfig::two_headed_giant(),
            player_count: 4,
            ..two_player_header(42)
        }
    }

    #[test]
    fn verified_ai_stack_pass_replays_with_live_private_session_state() {
        let header = two_player_header(42);
        let fixture = recheck_fixture(&header, None, &[], PlayerId(1), PlayerId(1));
        let initial = fixture.state;
        let contract = crate::ai_support::AiDecisionContract::issue(&initial, PlayerId(0));
        let mut live = initial.clone();
        apply_verified_ai_priority_pass(
            &mut live,
            PlayerId(0),
            &contract,
            GameAction::PassPriority,
        )
        .expect("the live verified pass applies");

        let mut log = ReplayLog::new(header);
        log.push_verified_ai_priority_pass(PlayerId(0), PlayerId(0));
        let mut player = player_from(&initial, log);
        let replayed = player.seek(1).expect("the marker must replay");

        assert_eq!(replayed, &live, "replay must use the same engine seam");
        assert_eq!(replayed.state_revision, live.state_revision);
        assert_recheck_session_names(replayed, [PlayerId(0)]);
        assert_bolt_answers_window(replayed, PlayerId(1), fixture.response);
    }

    fn controlled_team_pass_fixture(
        controller: Option<PlayerId>,
        holder: PlayerId,
    ) -> (GameState, ReplayHeader) {
        let header = team_header();
        (pass_fixture(&header, controller, holder), header)
    }

    fn assert_owned_pass_replays_for_named_seat(actor: PlayerId) {
        let holder = PlayerId(0);
        let (initial, header) = controlled_team_pass_fixture(Some(actor), holder);
        let owner = PlayerId(1);

        let mut owned = ReplayLog::new(header.clone());
        owned.push_owned_priority_pass(actor, owner);
        let mut player = player_from(&initial, owned);
        let replayed = player.seek(1).expect("the named pass replays");
        assert_eq!(replayed.priority_passes, BTreeSet::from([owner]));
        assert_eq!(
            replayed.waiting_for,
            WaitingFor::Priority { player: holder }
        );

        let mut bare = ReplayLog::new(header);
        bare.push_action(actor, GameAction::PassPriority);
        let mut player = player_from(&initial, bare);
        let replayed = player.seek(1).expect("the bare pass replays");
        assert_eq!(replayed.priority_passes, BTreeSet::from([holder]));
    }

    #[test]
    fn owned_pass_replays_the_named_seat() {
        assert_owned_pass_replays_for_named_seat(PlayerId(1));
    }

    #[test]
    fn owned_pass_replays_a_controllers_explicit_other_seat() {
        assert_owned_pass_replays_for_named_seat(PlayerId(0));
    }

    #[test]
    fn a_pre_owned_pass_recording_under_team_control_is_rejected() {
        let (initial, header) = controlled_team_pass_fixture(Some(PlayerId(1)), PlayerId(0));
        let mut log = ReplayLog::new(header);
        log.push_action(PlayerId(1), GameAction::PassPriority);
        log.format_version = Some(8);
        let error = player_from(&initial, log.clone())
            .seek(1)
            .expect_err("a v8 pass at a controlled team window has no recorded owner");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message } if message.contains("version 9")
        ));

        let mut uncontrolled = initial.clone();
        uncontrolled.turn_decision_controller = None;
        crate::game::public_state::sync_waiting_for(&mut uncontrolled, &initial.waiting_for);
        let mut player = player_from(&uncontrolled, log.clone());
        let replayed = player
            .seek(1)
            .expect("an uncontrolled v8 pass still replays");
        assert_eq!(replayed.priority_passes, BTreeSet::from([PlayerId(1)]));

        log.format_version = Some(9);
        let mut player = player_from(&initial, log);
        let replayed = player
            .seek(1)
            .expect("a v9 bare pass still replays under control");
        assert_eq!(replayed.priority_passes, BTreeSet::from([PlayerId(0)]));
    }

    #[test]
    fn a_pre_owned_verified_pass_under_team_control_replays_the_named_seat() {
        let owner = PlayerId(0);
        let remaining = PlayerId(1);
        for controller in [PlayerId(2), remaining] {
            let header = team_header();
            let fixture = recheck_fixture(&header, Some(controller), &[], PlayerId(2), remaining);
            let mut log = ReplayLog::new(header);
            log.push_verified_ai_priority_pass(controller, owner);

            for format_version in [log.format_version, Some(8)] {
                log.format_version = format_version;
                let mut player = player_from(&fixture.state, log.clone());
                let replayed = player.seek(1).expect("the verified pass still replays");
                assert_eq!(replayed.priority_passes, BTreeSet::from([owner]));
                assert_bolt_answers_window(replayed, remaining, fixture.response);
                assert_recheck_session_names(replayed, [owner]);
            }
        }
    }

    #[test]
    fn pre_owned_verified_passes_in_one_session_replay_each_named_seat() {
        let first = PlayerId(0);
        let second = PlayerId(1);
        let opponent = PlayerId(2);
        let header = team_header();
        let fixture = recheck_fixture(&header, Some(opponent), &[], opponent, second);
        let mut log = ReplayLog::new(header);
        log.push_verified_ai_priority_pass(opponent, first);
        log.push_verified_ai_priority_pass(opponent, second);

        for format_version in [log.format_version, Some(8)] {
            log.format_version = format_version;
            let mut player = player_from(&fixture.state, log.clone());
            let replayed = player.seek(1).expect("the first verified pass replays");
            assert_bolt_answers_window(replayed, second, fixture.response);
            assert_recheck_session_names(replayed, [first]);

            let replayed = player
                .seek(2)
                .expect("the second verified pass continues the session");
            assert_eq!(replayed.priority_passes, BTreeSet::from([first, second]));
            assert_eq!(
                replayed.waiting_for,
                WaitingFor::Priority { player: opponent }
            );
            assert_recheck_session_names(replayed, [first, second]);
        }
    }

    #[test]
    fn a_pre_owned_verified_pass_replays_after_the_other_head_has_passed() {
        let owner = PlayerId(0);
        let teammate = PlayerId(1);
        let opponent = PlayerId(2);
        let header = team_header();
        let fixture = recheck_fixture(&header, Some(opponent), &[teammate], opponent, opponent);
        let mut log = ReplayLog::new(header);
        log.push_verified_ai_priority_pass(opponent, owner);

        for format_version in [log.format_version, Some(8)] {
            log.format_version = format_version;
            let mut player = player_from(&fixture.state, log.clone());
            let replayed = player
                .seek(1)
                .expect("the verified pass still replays after the teammate has passed");
            assert_eq!(replayed.priority_passes, BTreeSet::from([owner, teammate]));
            assert_bolt_answers_window(replayed, opponent, fixture.response);
            assert_recheck_session_names(replayed, [owner]);
        }
    }

    #[test]
    fn a_pre_owned_verified_pass_for_a_singleton_archenemy_replays() {
        let owner = PlayerId(0);
        let opponent = PlayerId(1);
        let header = ReplayHeader {
            format_config: FormatConfig::archenemy(),
            player_count: 4,
            ..two_player_header(42)
        };
        let fixture = recheck_fixture(&header, Some(opponent), &[], opponent, opponent);

        let mut log = ReplayLog::new(header);
        log.push_verified_ai_priority_pass(opponent, owner);

        for format_version in [log.format_version, Some(8)] {
            log.format_version = format_version;
            let mut player = player_from(&fixture.state, log.clone());
            let replayed = player
                .seek(1)
                .expect("the pass still names the same single seat");
            assert_eq!(replayed.priority_passes, BTreeSet::from([owner]));
            assert_bolt_answers_window(replayed, opponent, fixture.response);
            assert_recheck_session_names(replayed, [owner]);
        }
    }

    /// CR 601.2h: confirming payment pays the cast's total cost; it does not
    /// pass priority. A printed Lightning Bolt ("Lightning Bolt deals 3 damage
    /// to any target.") paid manually from a printed Mountain.
    fn manual_bolt_payment() -> (GameState, ObjectId) {
        let db = shared_card_db();
        let mut scenario = GameScenario::new_with_format(FormatConfig::standard(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let bolt = scenario.add_real_card(PlayerId(0), "Lightning Bolt", Zone::Hand, db);
        let mountain = scenario.add_real_card(PlayerId(0), "Mountain", Zone::Battlefield, db);
        let mut state = scenario.build().state().clone();
        let card_id = state.objects[&bolt].card_id;
        apply(
            &mut state,
            PlayerId(0),
            GameAction::CastSpell {
                object_id: bolt,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            },
        )
        .expect("a manual cast is accepted");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == PlayerId(0)
        ));
        apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(1))),
            },
        )
        .expect("the target is legal");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ManaPayment { player, .. } if player == PlayerId(0)
        ));
        // Land taps are offered per object; the flat list leaves them out.
        let (_, _, grouped) = crate::ai_support::legal_actions_for_viewer(&state, PlayerId(0));
        let tap = grouped[&mountain]
            .iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("the Mountain offers its mana")
            .clone();
        apply(&mut state, PlayerId(0), tap).expect("the Mountain pays");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ManaPayment { player, .. } if player == PlayerId(0)
        ));
        (state, bolt)
    }

    #[test]
    fn an_owned_pass_marker_on_a_payment_confirmation_is_a_desync_but_submitted_replays() {
        let payer = PlayerId(0);
        let (initial, bolt) = manual_bolt_payment();
        // Reach guard: the binding and the legality check both admit the payer,
        // so only the priority-window check can refuse the marker here.
        let binding = turn_control::DecisionBinding {
            semantic_owner: payer,
            authorized_actor: payer,
        };
        assert!(turn_control::pending_decision_bindings(&initial).contains(&binding));
        assert!(priority::pass_priority_legality(&initial, payer).is_ok());
        assert!(priority_window_holder(&initial).is_none());

        let header = two_player_header(42);
        let mut owned = ReplayLog::new(header.clone());
        owned.push_owned_priority_pass(payer, payer);
        let error = player_from(&initial, owned)
            .seek(1)
            .expect_err("an owned pass marker is not a payment confirmation");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message }
                if message.contains("requires a priority window")
        ));

        let mut submitted = ReplayLog::new(header);
        submitted.push_action(payer, GameAction::PassPriority);
        for format_version in [submitted.format_version, Some(8)] {
            submitted.format_version = format_version;
            let mut player = player_from(&initial, submitted.clone());
            let replayed = player
                .seek(1)
                .expect("the same row recorded as Submitted replays");
            assert!(replayed.pending_cast.is_none());
            let on_stack = replayed
                .stack
                .back()
                .expect("the confirmation finished casting Bolt");
            assert_eq!(on_stack.source_id, bolt);
            // The announced entry carries no payment; only a finished cast does.
            assert!(matches!(
                on_stack.kind,
                StackEntryKind::Spell {
                    ability: Some(_),
                    actual_mana_spent: 1,
                    ..
                }
            ));
        }
    }

    #[test]
    fn a_pre_owned_pass_by_an_opposing_controller_with_an_unpassed_teammate_is_rejected() {
        let holder = PlayerId(0);
        let teammate = PlayerId(1);
        let opponent = PlayerId(2);
        // First both heads are pending, then only the non-holder is pending.
        for passed in [None, Some(holder)] {
            let (mut initial, header) = controlled_team_pass_fixture(Some(opponent), holder);
            initial.priority_passes.extend(passed);
            let mut log = ReplayLog::new(header);
            log.push_action(opponent, GameAction::PassPriority);

            let mut player = player_from(&initial, log.clone());
            let replayed = player
                .seek(1)
                .expect("a current-format bare pass still replays");
            assert_eq!(replayed.priority_passes, BTreeSet::from([holder, teammate]));

            log.format_version = Some(8);
            let error = player_from(&initial, log)
                .seek(1)
                .expect_err("a v8 pass may have named a single head");
            assert!(matches!(
                error,
                ReplayError::Desync { index: 0, ref message } if message.contains("version 9")
            ));
        }
    }

    #[test]
    fn a_pre_owned_pass_by_the_uncontrolled_side_replays() {
        let opponent = PlayerId(2);
        let (mut initial, header) = controlled_team_pass_fixture(Some(opponent), PlayerId(0));
        // A legacy opaque pass for the last unpassed holder and a bare team
        // pass record the same seats and run the pipeline for the holder.
        initial.priority_passes.insert(PlayerId(1));
        let mut log = ReplayLog::new(header);
        log.format_version = Some(8);
        log.push_action(opponent, GameAction::PassPriority);
        log.push_action(opponent, GameAction::PassPriority);
        let mut player = player_from(&initial, log);
        let replayed = player
            .seek(1)
            .expect("the opposing controller can pass for the last unpassed holder");
        assert_eq!(
            replayed.priority_passes,
            BTreeSet::from([PlayerId(0), PlayerId(1)])
        );
        assert_eq!(
            replayed.waiting_for,
            WaitingFor::Priority { player: opponent }
        );
        assert_eq!(replayed.turn_decision_controller, Some(opponent));

        let replayed = player
            .seek(2)
            .expect("the same player can pass for its own seat");
        assert_eq!(
            replayed.priority_passes,
            BTreeSet::from([PlayerId(0), PlayerId(1), opponent])
        );
        assert_eq!(
            replayed.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(3)
            }
        );
    }

    #[test]
    fn a_pre_owned_pass_by_a_representative_controller_replays_only_for_the_last_unpassed_seat() {
        let representative = PlayerId(0);
        let teammate = PlayerId(1);
        let (mut initial, header) =
            controlled_team_pass_fixture(Some(representative), representative);
        let mut log = ReplayLog::new(header);
        log.push_action(representative, GameAction::PassPriority);
        let mut current = player_from(&initial, log.clone());
        assert_eq!(
            current
                .seek(1)
                .expect("a current-format bare pass still replays")
                .priority_passes,
            BTreeSet::from([representative])
        );

        // The v8 recorder wrote a pass naming the teammate the same way.
        log.format_version = Some(8);
        let error = player_from(&initial, log.clone())
            .seek(1)
            .expect_err("a v8 pass may have named the teammate's seat");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message } if message.contains("version 9")
        ));

        initial.priority_passes.insert(teammate);
        let mut older = player_from(&initial, log);
        assert_eq!(
            older
                .seek(1)
                .expect("only the representative's own seat is left to pass")
                .priority_passes,
            BTreeSet::from([representative, teammate])
        );
    }

    #[test]
    fn a_pre_owned_pass_under_individual_turn_control_replays() {
        let holder = PlayerId(0);
        let controller = PlayerId(1);
        let header = two_player_header(42);
        let initial = pass_fixture(&header, Some(controller), holder);
        let mut log = ReplayLog::new(header);
        log.format_version = Some(8);
        log.push_action(controller, GameAction::PassPriority);
        let mut player = player_from(&initial, log);
        let replayed = player
            .seek(1)
            .expect("the controller still passes for the holder");
        assert_eq!(replayed.priority_passes, BTreeSet::from([holder]));
        assert_eq!(
            replayed.waiting_for,
            WaitingFor::Priority { player: controller }
        );
    }

    #[test]
    fn a_pre_owned_representative_repeat_pass_is_rejected() {
        let representative = PlayerId(0);
        let teammate = PlayerId(1);
        let (mut initial, header) = controlled_team_pass_fixture(Some(representative), teammate);
        initial.priority_passes.insert(representative);
        let mut log = ReplayLog::new(header);
        log.push_action(representative, GameAction::PassPriority);
        let mut current = player_from(&initial, log.clone());
        assert_eq!(
            current.seek(1).unwrap().priority_passes,
            BTreeSet::from([representative, teammate])
        );

        log.format_version = Some(8);
        let error = player_from(&initial, log)
            .seek(1)
            .expect_err("the repeat would now answer for the teammate");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message } if message.contains("version 9")
        ));
    }

    #[test]
    fn an_owned_pass_marker_for_an_unrelated_owner_is_a_desync() {
        let holder = PlayerId(0);
        for (controller, unrelated_owner) in [(None, PlayerId(2)), (Some(PlayerId(1)), PlayerId(3))]
        {
            let actor = controller.unwrap_or(holder);
            let (initial, header) = controlled_team_pass_fixture(controller, holder);
            let mut unvalidated = initial.clone();
            apply_interaction(
                &mut unvalidated,
                actor,
                unrelated_owner,
                GameAction::PassPriority,
            )
            .expect("the action boundary alone does not validate the owner");
            assert_eq!(
                unvalidated.priority_passes,
                BTreeSet::from([holder, PlayerId(1)])
            );

            let mut log = ReplayLog::new(header);
            log.push_owned_priority_pass(actor, unrelated_owner);
            let error = player_from(&initial, log)
                .seek(1)
                .expect_err("an unrelated seat has no pending binding to this actor");
            assert!(matches!(
                error,
                ReplayError::Desync { index: 0, ref message }
                    if message.contains("not authorized to answer for seat")
            ));
        }
    }

    #[test]
    fn an_owned_pass_marker_with_another_payload_is_a_desync() {
        let actor = PlayerId(1);
        let (initial, header) = controlled_team_pass_fixture(Some(actor), PlayerId(0));
        let mut log = ReplayLog::new(header);
        log.push_owned_priority_pass(actor, actor);
        log.actions[0].action = GameAction::CancelAutoPass;
        let error = player_from(&initial, log)
            .seek(1)
            .expect_err("an owned pass marker cannot carry another action");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message } if message.contains("PassPriority")
        ));
    }

    #[test]
    fn an_owned_pass_marker_in_a_version_8_recording_is_a_desync() {
        let actor = PlayerId(1);
        let (initial, header) = controlled_team_pass_fixture(Some(actor), PlayerId(0));
        let mut log = ReplayLog::new(header);
        log.format_version = Some(8);
        log.push_owned_priority_pass(actor, actor);
        let error = player_from(&initial, log)
            .seek(1)
            .expect_err("a v8 log could not record an owned pass");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message } if message.contains("version 9")
        ));
    }

    #[test]
    fn an_owned_pass_marker_for_a_seat_that_must_diverge_is_a_desync() {
        let owner = PlayerId(1);
        let (mut initial, header) = controlled_team_pass_fixture(None, PlayerId(0));
        let mut log = ReplayLog::new(header);
        log.push_owned_priority_pass(owner, owner);
        let mut player = player_from(&initial, log.clone());
        assert_eq!(
            player.seek(1).unwrap().priority_passes,
            BTreeSet::from([owner])
        );

        initial.precast_shortcut_runtime.must_diverge = Some(owner);
        let error = player_from(&initial, log)
            .seek(1)
            .expect_err("the named seat must make a different choice before passing");
        assert!(matches!(
            error,
            ReplayError::Desync { index: 0, ref message } if message.contains("shortened shortcut")
        ));
    }

    #[test]
    fn load_rejects_missing_format_version_before_reconstruction() {
        let mut log = ReplayLog::new(two_player_header(1));
        log.format_version = None;
        let error = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect_err("legacy replay must be rejected");
        assert!(matches!(error, ReplayError::MissingFormatVersion));
    }

    #[test]
    fn load_rejects_unknown_format_version_before_reconstruction() {
        let mut log = ReplayLog::new(two_player_header(1));
        log.format_version = Some(REPLAY_FORMAT_VERSION + 1);
        let error = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect_err("future replay must be rejected");
        assert!(matches!(
            error,
            ReplayError::UnsupportedFormatVersion { version }
                if version == REPLAY_FORMAT_VERSION + 1
        ));
    }

    #[test]
    fn a_pre_auto_pass_expiry_recording_that_selects_auto_pass_is_rejected() {
        let log = |version: u32, mode: crate::types::game_state::PriorityPassingMode| {
            let mut log = ReplayLog::new(two_player_header(1));
            log.format_version = Some(version);
            log.actions.push(crate::types::replay::RecordedAction {
                seq: 0,
                actor: PlayerId(0),
                action: crate::types::actions::GameAction::SetPriorityPassingMode {
                    mode,
                    boundary: (mode == crate::types::game_state::PriorityPassingMode::AutoPass)
                        .then_some(0),
                },
                kind: Default::default(),
                pile_disclosures: Vec::new(),
            });
            ReplayPlayer::load(log, None, &ComboTable::default())
        };
        use crate::types::game_state::PriorityPassingMode::{AutoPass, FullControl};
        for version in [7, 8, 9, 10] {
            let error =
                log(version, AutoPass).expect_err("the old Auto-pass rule cannot be replayed");
            assert!(matches!(
                error,
                ReplayError::Desync { index: 0, message } if message.contains("Auto-pass")
            ));
        }
        log(9, FullControl).expect("other modes keep replaying");
        log(REPLAY_FORMAT_VERSION, AutoPass).expect("a current recording loads");
    }

    /// A card database holding only the printed Forest.
    fn forest_replay_db() -> Arc<CardDatabase> {
        let names = ["Forest"].map(str::to_owned).into_iter().collect();
        Arc::new(CardDatabase::from_json_str(&shared_card_db().export_subset_json(&names)).unwrap())
    }

    fn record(live: &mut GameState, log: &mut ReplayLog, actor: PlayerId, action: GameAction) {
        apply(live, actor, action.clone()).expect("the live action applies");
        log.push_action(actor, action);
    }

    /// The steps after a number choice, recorded from `asked`: `steps` names each actor and
    /// action. Returns the last live state and the recording.
    fn record_steps(asked: &GameState, steps: &[(PlayerId, GameAction)]) -> (GameState, ReplayLog) {
        let mut live = asked.clone();
        let mut log = ReplayLog::new(two_player_header(asked.rng_seed));
        for (actor, action) in steps {
            record(&mut live, &mut log, *actor, action.clone());
        }
        (live, log)
    }

    fn replay_at(
        asked: &GameState,
        log: &ReplayLog,
        format_version: u32,
    ) -> Result<GameState, ReplayError> {
        let mut log = log.clone();
        log.format_version = Some(format_version);
        let end = log.actions.len() as u32;
        player_from(asked, log).seek(end).cloned()
    }

    /// Three players, stopped at the number choice of P0's `card`.
    fn asked_for_a_number(card: &str) -> GameState {
        let db = shared_card_db();
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new_n_player(3, 1);
        scenario.at_phase(Phase::PreCombatMain);
        for player in [p0, p1, PlayerId(2)] {
            for _ in 0..8 {
                scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
            }
            scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db);
        }
        for land in ["Plains", "Swamp", "Mountain"] {
            for _ in 0..7 {
                scenario.add_real_card(p0, land, Zone::Battlefield, db);
            }
        }
        let bears = scenario.add_real_card(p1, "Grizzly Bears", Zone::Battlefield, db);
        let yusri = card == "Yusri, Fortune's Flame";
        let zone = if yusri { Zone::Battlefield } else { Zone::Hand };
        let source = scenario.add_real_card(p0, card, zone, db);
        let mut runner = scenario.build();
        match card {
            "Yusri, Fortune's Flame" => {
                runner.advance_to_combat();
                runner
                    .declare_attackers(&[(source, AttackTarget::Player(p1))])
                    .expect("the attack is legal");
            }
            "My Deck is About a Seven" => {
                drop(runner.cast(source).target_object(bears).commit());
            }
            "By Invitation Only" => drop(runner.cast(source).commit()),
            _ => drop(runner.cast(source).target_player(p1).commit()),
        }
        for _ in 0..3 {
            assert!(!next_instruction_counts_chosen_number(runner.state()));
            runner.act(GameAction::PassPriority).expect("a legal pass");
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::NamedChoice {
                    choice_type: ChoiceType::NumberRange { .. },
                    ..
                }
            ),
            "{card}: {:?}",
            runner.state().waiting_for
        );
        runner.state().clone()
    }

    const COUNTED_NUMBER_CARDS: [&str; 4] = [
        "Yusri, Fortune's Flame",
        "By Invitation Only",
        "My Deck is About a Seven",
        "Choice of Damnations",
    ];

    /// CR 608.2c + CR 608.2d: the answer to a number choice is refused in an older recording
    /// if the next instruction counts by it. Void ("Choose a number. Destroy all artifacts and
    /// creatures with mana value equal to that number.") counts nothing by its number.
    #[test]
    fn a_number_choice_is_refused_only_where_the_number_is_counted() {
        for (card, counted) in COUNTED_NUMBER_CARDS
            .map(|card| (card, true))
            .into_iter()
            .chain([("Void", false)])
        {
            let asked = asked_for_a_number(card);
            assert_eq!(
                next_instruction_counts_chosen_number(&asked),
                counted,
                "{card}"
            );
            let chooser = asked.waiting_for.acting_player().expect("a chooser");
            let number = if card == "Yusri, Fortune's Flame" {
                "2"
            } else {
                "6"
            };
            let answer = GameAction::ChooseOption {
                choice: number.to_string(),
            };
            let (live, log) = record_steps(&asked, &[(chooser, answer)]);
            let older = replay_at(&asked, &log, 17);
            if counted {
                assert!(
                    matches!(&older, Err(ReplayError::Desync { index: 0, message })
                        if message.contains("version 18")),
                    "{card}: {older:?}"
                );
            } else {
                assert_eq!(older.expect("Void replays"), live);
            }
            assert_eq!(
                replay_at(&asked, &log, 18).expect("replays"),
                live,
                "{card}"
            );
        }
    }

    /// CR 104.3a + CR 800.4a: three players, one of whom concedes at a counted number choice.
    /// The concession replays in an older recording. If the choice is still open, its answer is
    /// refused. If the chooser left, the counted instruction does nothing: it left with the
    /// ability of a controller who chose, and for Choice of Damnations it is the life loss of
    /// the opponent who left. There the ability goes on, so the game is also played on with
    /// another amount (7), and comes out the same: whatever the older engine read, it did not
    /// matter.
    #[test]
    fn a_concession_at_a_counted_number_replays_in_an_older_recording() {
        for card in COUNTED_NUMBER_CARDS {
            let asked = asked_for_a_number(card);
            let chooser = asked.waiting_for.acting_player().expect("a chooser");
            for conceder in [0, 1, 2].map(PlayerId) {
                let label = format!("{card}, {conceder:?} concedes");
                let mut steps = vec![(
                    conceder,
                    GameAction::Concede {
                        player_id: conceder,
                    },
                )];
                let (live, log) = record_steps(&asked, &steps);
                assert!(live.game_end.is_none(), "{label}: reach guard");
                for version in [17, 18] {
                    let replayed = replay_at(&asked, &log, version);
                    assert_eq!(replayed.as_ref().ok(), Some(&live), "{label}, {version}");
                }

                if conceder != chooser {
                    assert_eq!(live.waiting_for, asked.waiting_for, "{label}");
                    steps.push((
                        chooser,
                        GameAction::ChooseOption {
                            choice: if card == "Yusri, Fortune's Flame" {
                                "2".to_string()
                            } else {
                                "6".to_string()
                            },
                        },
                    ));
                    let (live, log) = record_steps(&asked, &steps);
                    let older = replay_at(&asked, &log, 17);
                    assert!(
                        matches!(&older, Err(ReplayError::Desync { index: 1, .. })),
                        "{label}: {older:?}"
                    );
                    assert_eq!(replay_at(&asked, &log, 18).expect("replays"), live);
                    continue;
                }

                let mut other_amount = live.clone();
                let owed = other_amount
                    .resolution_stack
                    .active_ability_continuation_mut()
                    .and_then(|frame| frame.pending.chain.effect.count_expr_mut());
                assert_eq!(owed.is_some(), card == "Choice of Damnations", "{label}");
                if let Some(count) = owed {
                    *count = QuantityExpr::Fixed { value: 7 };
                }
                let mut live = live;
                for state in [&mut live, &mut other_amount] {
                    while state.resolving_stack_entry.is_some() {
                        let WaitingFor::Priority { player } = state.waiting_for else {
                            panic!("{label}: {:?}", state.waiting_for);
                        };
                        apply(state, player, GameAction::PassPriority).expect("a legal pass");
                    }
                }
                assert_eq!(live, other_amount, "{label}");
                assert!(live.players.iter().all(|player| player.life == 20));
            }
        }
    }

    /// CR 608.2c: an older recording is refused at a step where a run of several flips
    /// followed a branch, or where a flip-until-you-lose run paid its wins with tokens. Any
    /// other flip-until-you-lose run, a run of an earlier step, and the current format replay.
    #[test]
    fn a_followed_run_of_several_flips_is_rejected_in_an_older_recording() {
        let after_run = |kind: PendingCoinFlipKind, reward: Option<Effect>| {
            let mut state = GameState::new_two_player(1);
            state
                .resolve_and_apply_frame_transition(ResolvedFrameTransition::Push {
                    frame: ResolutionFrame::CoinFlip(PendingCoinFlip {
                        source_id: ObjectId(5),
                        controller: PlayerId(0),
                        flipper: PlayerId(0),
                        win_effect: reward.map(|effect| {
                            Box::new(ResolvedAbility::new(
                                effect,
                                Vec::new(),
                                ObjectId(5),
                                PlayerId(0),
                            ))
                        }),
                        lose_effect: None,
                        kind,
                        chain_root_targets: Vec::new(),
                        branch_context: Default::default(),
                        trigger_context: None,
                    }),
                })
                .expect("a run installs its position before a branch");
            state
                .take_active_coin_flip_frame()
                .expect("the branch completed");
            state
        };
        let one = || QuantityExpr::Fixed { value: 1 };
        let paid = || PendingCoinFlipKind::Rewards { owed_wins: 0 };
        let counted = after_run(
            PendingCoinFlipKind::Settling {
                kept: Vec::new(),
                remaining: 0,
                indicated: None,
                call: None,
            },
            None,
        );
        let counters = after_run(
            paid(),
            Some(Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: one(),
                target: TargetFilter::SelfRef,
            }),
        );
        let cards = after_run(
            paid(),
            Some(Effect::Draw {
                count: one(),
                target: TargetFilter::Controller,
            }),
        );
        let check = |version, state: &GameState, journal_len| {
            let before = FlipStepContext {
                journal_len,
                ..FlipStepContext::capture(state)
            };
            reject_pre_simultaneous_flip_recording(Some(version), before, state, &[], 7)
        };

        let before = SIMULTANEOUS_FLIP_FORMAT_VERSION - 1;
        for refused in [&counted, &counters] {
            assert!(matches!(
                check(before, refused, 0),
                Err(ReplayError::Desync { index: 7, message })
                    if message.contains(&format!("version {SIMULTANEOUS_FLIP_FORMAT_VERSION}"))
            ));
            let step_start = refused.resolved_rules_journal.entries().len();
            assert!(check(before, refused, step_start).is_ok());
            assert!(check(REPLAY_FORMAT_VERSION, refused, 0).is_ok());
        }
        assert!(check(before, &cards, 0).is_ok());
    }

    /// CR 608.2c: a turn start empties the journal, so an older recording is refused at a step
    /// that made several flips, or finished a parked run, and also began a turn. One flip on
    /// its own (Mana Crypt in the next upkeep) still replays.
    #[test]
    fn several_flips_in_a_step_that_begins_a_turn_are_rejected_in_an_older_recording() {
        let before_step = GameState::new_two_player(1);
        let mut next_turn = before_step.clone();
        next_turn.turn_number += 1;
        let flip = GameEvent::CoinFlipped {
            player_id: PlayerId(0),
            won: true,
            reading: None,
        };
        let check = |version, state: &GameState, flips, run_parked| {
            let before = FlipStepContext {
                run_parked,
                ..FlipStepContext::capture(&before_step)
            };
            let events = vec![flip.clone(); flips];
            reject_pre_simultaneous_flip_recording(Some(version), before, state, &events, 7)
        };
        let before = SIMULTANEOUS_FLIP_FORMAT_VERSION - 1;
        for (flips, run_parked) in [(2, false), (1, true)] {
            assert!(matches!(
                check(before, &next_turn, flips, run_parked),
                Err(ReplayError::Desync { index: 7, .. })
            ));
            assert!(check(before, &before_step, flips, run_parked).is_ok());
            assert!(check(REPLAY_FORMAT_VERSION, &next_turn, flips, run_parked).is_ok());
        }
        assert!(check(before, &next_turn, 1, false).is_ok());
        assert!(check(before, &next_turn, 0, true).is_ok());
    }

    /// CR 800.4a: an older recording in which a player concedes while a run is parked is
    /// refused, unless that ends the game.
    #[test]
    fn a_concession_during_a_parked_run_is_rejected_in_an_older_recording() {
        let state = GameState::new_two_player(1);
        let concede = RecordedAction {
            seq: 7,
            actor: PlayerId(1),
            action: GameAction::Concede {
                player_id: PlayerId(1),
            },
            kind: RecordedActionKind::Submitted,
            pile_disclosures: Vec::new(),
        };
        let pass = RecordedAction {
            action: GameAction::PassPriority,
            ..concede.clone()
        };
        let before = Some(SIMULTANEOUS_FLIP_FORMAT_VERSION - 1);
        let check = reject_pre_simultaneous_flip_concession;
        assert!(matches!(
            check(before, true, &state, &concede),
            Err(ReplayError::Desync { index: 7, .. })
        ));
        assert!(check(before, false, &state, &concede).is_ok());
        assert!(check(before, true, &state, &pass).is_ok());
        assert!(check(Some(REPLAY_FORMAT_VERSION), true, &state, &concede).is_ok());
        let mut ended = state;
        apply(&mut ended, PlayerId(1), concede.action.clone()).expect("P1 may concede");
        assert!(ended.game_end.is_some(), "reach guard");
        assert!(check(before, true, &ended, &concede).is_ok());
    }

    /// A format 11 recording of a real game with an Auto-pass window: two players
    /// with sixty-Forest decks, started from a replayable header, both keep their
    /// hands, and P0 picks Full control and then Auto-pass. Every action is applied
    /// to the live game and recorded with its actor, then the log is written out,
    /// read back and loaded; every checkpoint below is read from that one loaded
    /// player. It must show the Auto-pass window as it was lived, through P1's
    /// turn, and hand P0 its mode and the first window when its next turn begins.
    #[test]
    fn a_format_10_recording_replays_the_auto_pass_window_and_its_expiry() {
        use crate::types::game_state::PriorityPassingMode::{AutoPass, FullControl};

        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let db = forest_replay_db();
        let combos = ComboTable::default();
        let forests = || PlayerDeckList {
            main_deck: vec!["Forest".to_owned(); 60],
            ..Default::default()
        };
        let header = ReplayHeader {
            deck_data: Some(DeckList {
                player: forests(),
                opponent: forests(),
                ..Default::default()
            }),
            ..two_player_header(42)
        };

        // The game a client starts from this header: the decks are loaded and
        // the game begins with P0 playing first, at the mulligan decisions.
        let mut live = reconstruct_initial_state_for_version(
            &header,
            Some(&db),
            &combos,
            REPLAY_FORMAT_VERSION,
        )
        .expect("the header starts a game");
        let mut log = ReplayLog::new(header);
        assert_eq!(
            log.format_version,
            Some(REPLAY_FORMAT_VERSION),
            "reach guard: the recording is written at the current format"
        );
        assert!(
            matches!(live.waiting_for, WaitingFor::MulliganDecision { .. }),
            "reach guard: the game opens at the mulligans, got {:?}",
            live.waiting_for
        );
        while let WaitingFor::MulliganDecision { pending, .. } = &live.waiting_for {
            let seat = pending.first().expect("a pending decision").player;
            record(
                &mut live,
                &mut log,
                seat,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            );
        }
        assert_eq!(
            (live.turn_number, priority_window_holder(&live)),
            (1, Some(p0)),
            "reach guard: P0 holds the first window of turn one"
        );

        for mode in [FullControl, AutoPass] {
            let pick = GameAction::pick_priority_passing_mode(&live, p0, mode);
            record(&mut live, &mut log, p0, pick);
        }
        let selected_at = log.actions.len() as u32;
        let selected = live.clone();
        assert_eq!(
            selected.priority_passing_mode(p0),
            AutoPass,
            "reach guard: the live pick is Auto-pass"
        );

        // P0's own held window is passed by its client; after that the standing
        // pass takes every window P0 would hold, through P1's whole turn. P1's
        // eighth card is discarded at its cleanup step, as a player would.
        record(&mut live, &mut log, p0, GameAction::PassPriority);
        let mut opposing_turn = None;
        for _ in 0..200 {
            if live.turn_number >= 3 {
                break;
            }
            let (actor, action) = match live.waiting_for.clone() {
                WaitingFor::Priority { player } => (player, GameAction::PassPriority),
                WaitingFor::DiscardToHandSize {
                    player,
                    count,
                    cards,
                } => (
                    player,
                    GameAction::SelectCards {
                        cards: cards.into_iter().take(count).collect(),
                    },
                ),
                other => panic!("unexpected decision in the recorded turns: {other:?}"),
            };
            assert_ne!(
                actor, p0,
                "the live Auto-pass takes P0's windows until its next turn begins"
            );
            record(&mut live, &mut log, actor, action);
            if opposing_turn.is_none() && live.turn_number == 2 {
                opposing_turn = Some((log.actions.len() as u32, live.clone()));
            }
        }
        let (opposing_at, opposing) =
            opposing_turn.expect("reach guard: P1's turn began within the action budget");
        let expired_at = log.actions.len() as u32;
        assert_eq!(
            (live.turn_number, live.active_player),
            (3, p0),
            "reach guard: the recording ends as P0's next turn begins"
        );
        assert_eq!(
            live.priority_passing_mode(p0),
            FullControl,
            "reach guard: the live game restored P0's mode"
        );

        // The recording as a writer ships it, read back and loaded: every state
        // below comes from this one player.
        let decoded: ReplayLog =
            serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
        let mut player = ReplayPlayer::load(decoded, Some(&db), &combos)
            .expect("a format 11 recording that selects Auto-pass loads");

        // The live Auto-pass window, as selected.
        let replayed = player.seek(selected_at).expect("the recorded picks replay");
        assert_eq!(
            replayed.priority_passing_mode(p0),
            AutoPass,
            "the replayed pick must be Auto-pass"
        );
        assert_eq!(
            replayed.priority_passing_returns.get(&p0),
            Some(&FullControl),
            "the replayed pick must remember the mode it replaced"
        );
        assert_eq!(
            replayed, &selected,
            "the replay must equal the live state at the pick"
        );

        // Inside P1's turn the window is still live and P0 holds no window.
        let replayed = player
            .seek(opposing_at)
            .expect("the recording replays through P0's own turn into P1's");
        assert_eq!(
            replayed.priority_passing_mode(p0),
            AutoPass,
            "Auto-pass must still be live in the opposing turn"
        );
        assert_eq!(
            replayed.priority_passing_returns.get(&p0),
            Some(&FullControl),
            "the return memory must survive the opposing turn"
        );
        assert_eq!(
            priority_window_holder(replayed),
            Some(p1),
            "P1 holds the window in its own turn"
        );
        assert_eq!(
            replayed, &opposing,
            "the replay must equal the live state in P1's turn"
        );

        // One action short of the expiry the window is still live ...
        let replayed = player
            .seek(expired_at - 1)
            .expect("the recording replays up to the last action");
        assert_eq!(
            replayed.priority_passing_mode(p0),
            AutoPass,
            "Auto-pass must last until the action that begins P0's next turn"
        );

        // ... and that action ends it, handing P0 its base mode and the window.
        let replayed = player
            .seek(expired_at)
            .expect("the recording replays across the expiry");
        assert_eq!(
            replayed.priority_passing_mode(p0),
            FullControl,
            "the replay must restore P0's base mode when its next turn begins"
        );
        assert!(
            replayed.priority_passing_returns.is_empty(),
            "the replayed expiry must clear the return memory"
        );
        assert_eq!(
            priority_window_holder(replayed),
            Some(p0),
            "P0 holds the first window of its next turn"
        );
        assert_eq!(
            replayed, &live,
            "the replay must equal the live state after the expiry"
        );

        // Scrubbing back across the expiry brings the live window back.
        let replayed = player
            .seek(opposing_at)
            .expect("scrubbing back replays from an earlier checkpoint");
        assert_eq!(
            replayed.priority_passing_mode(p0),
            AutoPass,
            "scrubbing back before the expiry must show the Auto-pass window again"
        );
    }

    /// A real game recorded up to P1's Gemstone Caverns exile choice. With
    /// `leyline`, P2's opening hand holds a Leyline of Sanctity ("If this card is
    /// in your opening hand, you may begin the game with it on the battlefield."),
    /// so a second beginning-of-game prompt is queued behind P1's.
    fn record_until_caverns_exile_prompt(
        db: &Arc<CardDatabase>,
        combos: &ComboTable,
        seats: u8,
        leyline: bool,
        match_type: MatchType,
    ) -> (GameState, ReplayLog) {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let forests = || PlayerDeckList {
            main_deck: vec!["Forest".to_owned(); 60],
            ..Default::default()
        };
        let mut opponent = forests();
        opponent.main_deck[..4].fill("Gemstone Caverns".to_owned());
        let mut third = forests();
        if leyline {
            third.main_deck[..4].fill("Leyline of Sanctity".to_owned());
        }
        let mut header = ReplayHeader {
            format_config: FormatConfig::free_for_all(),
            match_config: MatchConfig {
                match_type,
                ..Default::default()
            },
            player_count: seats,
            deck_data: Some(DeckList {
                player: forests(),
                opponent,
                ai_decks: if seats > 2 { vec![third] } else { Vec::new() },
                ..Default::default()
            }),
            ..two_player_header(0)
        };
        let holds = |live: &GameState, seat: usize, name: &str| {
            live.players[seat]
                .hand
                .iter()
                .filter(|id| live.objects[*id].name == name)
                .count()
        };
        let (seed, mut live) = (0..256)
            .find_map(|seed| {
                header.seed = seed;
                let live = reconstruct_initial_state(&header, Some(db), combos)
                    .expect("the header starts a game");
                (holds(&live, 1, "Gemstone Caverns") == 1
                    && (!leyline || holds(&live, 2, "Leyline of Sanctity") == 1))
                    .then_some((seed, live))
            })
            .expect("reach guard: the opening hands hold exactly one of each card");
        header.seed = seed;
        let mut log = ReplayLog::new(header);

        let full_control =
            GameAction::pick_priority_passing_mode(&live, p0, PriorityPassingMode::FullControl);
        record(&mut live, &mut log, p0, full_control);
        while let WaitingFor::MulliganDecision { pending, .. } = &live.waiting_for {
            let seat = pending.first().expect("a pending decision").player;
            record(
                &mut live,
                &mut log,
                seat,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            );
        }
        assert!(matches!(
            live.waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == p1
        ));
        record(
            &mut live,
            &mut log,
            p1,
            GameAction::DecideOptionalEffect { accept: true },
        );
        assert!(live.resolving_begin_game_abilities);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::EffectZoneChoice { player, .. } if player == p1
        ));
        (live, log)
    }

    fn caverns_replay_db() -> Arc<CardDatabase> {
        let names = ["Forest", "Gemstone Caverns", "Leyline of Sanctity"]
            .map(str::to_owned)
            .into_iter()
            .collect();
        Arc::new(CardDatabase::from_json_str(&shared_card_db().export_subset_json(&names)).unwrap())
    }

    #[test]
    fn only_format_11_replays_the_caverns_chooser_conceding() {
        let db = caverns_replay_db();
        let combos = ComboTable::default();
        let (mut live, mut log) =
            record_until_caverns_exile_prompt(&db, &combos, 3, false, MatchType::Bo1);
        let p1 = PlayerId(1);
        let before_concession = log.actions.len() as u32;
        record(
            &mut live,
            &mut log,
            p1,
            GameAction::Concede { player_id: p1 },
        );
        let concession_seq = log.actions.last().unwrap().seq;
        let after_concession = log.actions.len() as u32;

        for version in [10, AUTO_PASS_EXPIRY_FORMAT_VERSION] {
            log.format_version = Some(version);
            let decoded: ReplayLog =
                serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
            let mut player = ReplayPlayer::load(decoded, Some(&db), &combos)
                .expect("loading the replay need not cross the concession");
            let before = player
                .seek(before_concession)
                .expect("seek to the exile prompt");
            assert!(matches!(
                before.waiting_for,
                WaitingFor::EffectZoneChoice { player, .. } if player == p1
            ));

            let after = player.seek(after_concession);
            if version == 10 {
                assert!(matches!(
                    after,
                    Err(ReplayError::Desync { index, message })
                        if index == concession_seq && message.contains("replay format version 11")
                ));
            } else {
                let replayed = after.expect("format 11 replays the concession");
                assert_eq!(replayed, &live);
                assert_eq!(
                    (
                        replayed.turn_number,
                        replayed.phase,
                        priority_window_holder(replayed)
                    ),
                    (1, Phase::Upkeep, Some(PlayerId(0)))
                );
            }
        }
    }

    #[test]
    fn format_10_replays_a_bystander_conceding_during_the_caverns_prompt() {
        let db = caverns_replay_db();
        let combos = ComboTable::default();
        let (mut live, mut log) =
            record_until_caverns_exile_prompt(&db, &combos, 3, false, MatchType::Bo1);
        let p2 = PlayerId(2);
        record(
            &mut live,
            &mut log,
            p2,
            GameAction::Concede { player_id: p2 },
        );
        assert!(live.resolving_begin_game_abilities);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::EffectZoneChoice { player, .. } if player == PlayerId(1)
        ));

        log.format_version = Some(10);
        let decoded: ReplayLog =
            serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
        let mut player = ReplayPlayer::load(decoded, Some(&db), &combos).unwrap();
        assert_eq!(
            player.seek(player.len()).expect("the exile prompt remains"),
            &live
        );
    }

    /// The queue is still active after the concession, on the next seat's prompt,
    /// yet the old engine never reached that prompt.
    #[test]
    fn a_format_10_concession_that_moves_on_to_a_second_prompt_is_rejected() {
        let db = caverns_replay_db();
        let combos = ComboTable::default();
        let (mut live, mut log) =
            record_until_caverns_exile_prompt(&db, &combos, 3, true, MatchType::Bo1);
        let p1 = PlayerId(1);
        record(
            &mut live,
            &mut log,
            p1,
            GameAction::Concede { player_id: p1 },
        );
        let concession_seq = log.actions.last().unwrap().seq;
        assert!(live.resolving_begin_game_abilities);
        assert!(
            matches!(
                live.waiting_for,
                WaitingFor::OptionalEffectChoice { player, .. } if player == PlayerId(2)
            ),
            "reach guard: P2's Leyline prompt is next, got {:?}",
            live.waiting_for
        );

        log.format_version = Some(10);
        let decoded: ReplayLog =
            serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
        let mut player = ReplayPlayer::load(decoded, Some(&db), &combos).unwrap();
        assert!(matches!(
            player.seek(player.len()),
            Err(ReplayError::Desync { index, .. }) if index == concession_seq
        ));
    }

    /// In a duel the same concession ends the game, as it did when recorded. A
    /// best-of-three match then waits on sideboarding rather than on `GameOver`.
    #[test]
    fn a_format_10_concession_that_ends_the_game_still_replays() {
        let db = caverns_replay_db();
        let combos = ComboTable::default();
        for match_type in [MatchType::Bo1, MatchType::Bo3] {
            let (mut live, mut log) =
                record_until_caverns_exile_prompt(&db, &combos, 2, false, match_type);
            let p1 = PlayerId(1);
            record(
                &mut live,
                &mut log,
                p1,
                GameAction::Concede { player_id: p1 },
            );
            assert!(live.game_end.is_some(), "reach guard: the game ended");
            assert_eq!(
                matches!(live.waiting_for, WaitingFor::GameOver { .. }),
                match_type == MatchType::Bo1,
                "reach guard: only the single game waits on GameOver, got {:?}",
                live.waiting_for
            );

            log.format_version = Some(10);
            let decoded: ReplayLog =
                serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
            let mut player = ReplayPlayer::load(decoded, Some(&db), &combos).unwrap();
            let replayed = player
                .seek(player.len())
                .expect("the finished game replays");
            assert_eq!(replayed, &live);
            assert!(!live.game_record.is_none());
            assert_eq!(replayed.game_record.get(), live.game_record.get());
        }
    }

    #[test]
    fn version_two_rejects_resolve_all_boundaries() {
        let mut legacy = ReplayLog::new(two_player_header(2));
        legacy.format_version = Some(2);
        ReplayPlayer::load(legacy.clone(), None, &ComboTable::default())
            .expect("v2 replay without Resolve All boundaries remains readable");

        legacy.resolve_all_boundaries.push(RecordedResolveAll {
            after_action_count: 1,
            requester: PlayerId(0),
        });
        let error = ReplayPlayer::load(legacy, None, &ComboTable::default())
            .expect_err("v2 cannot represent an atomic Resolve All boundary");
        assert!(matches!(
            error,
            ReplayError::Desync { message, .. }
                if message == "version 2 replay cannot contain Resolve All boundaries"
        ));
    }

    /// A header for a game started by the engine's own d20 contest.
    fn contest_header(format_config: FormatConfig, player_count: u8, seed: u64) -> ReplayHeader {
        ReplayHeader {
            accepted_registrations: None,
            format_config,
            match_config: MatchConfig::default(),
            player_count,
            first_player: None,
            seed,
            deck_data: None,
        }
    }

    /// The first seed whose contest winner satisfies `wanted`, with that winner.
    fn seed_whose_winner(
        format_config: &FormatConfig,
        player_count: u8,
        wanted: impl Fn(PlayerId) -> bool,
    ) -> (u64, PlayerId) {
        (0..256u64)
            .find_map(|seed| {
                let mut probe = GameState::new(format_config.clone(), player_count, seed);
                start_game(&mut probe)
                    .events
                    .iter()
                    .find_map(|event| match event {
                        GameEvent::StartingPlayerContest { winner, .. } => Some(*winner),
                        _ => None,
                    })
                    .filter(|&winner| wanted(winner))
                    .map(|winner| (seed, winner))
            })
            .expect("a seed with the wanted contest winner within 256 seeds")
    }

    fn load_at_version(header: &ReplayHeader, format_version: u32) -> ReplayPlayer {
        let mut log = ReplayLog::new(header.clone());
        log.format_version = Some(format_version);
        ReplayPlayer::load(log, None, &ComboTable::default()).expect("a supported version loads")
    }

    fn sticker_replay_db() -> Arc<CardDatabase> {
        let names = [
            "Plains",
            "Island",
            "Lurrus of the Dream-Den",
            "Clown Extruder",
            "Hard Hat Area",
            "Snow-Covered Plains",
            "Snow-Covered Island",
            "Snow-Covered Swamp",
            "Snow-Covered Mountain",
            "Snow-Covered Forest",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect();
        Arc::new(CardDatabase::from_json_str(&shared_card_db().export_subset_json(&names)).unwrap())
    }

    fn sticker_header(format: FormatConfig) -> ReplayHeader {
        let count = if format.format.uses_limited_construction() {
            40
        } else {
            60
        };
        let deck = |land: &str| PlayerDeckList {
            main_deck: vec![land.to_owned(); count],
            ..Default::default()
        };
        ReplayHeader {
            accepted_registrations: None,
            deck_data: Some(DeckList {
                player: deck("Plains"),
                opponent: deck("Island"),
                ..Default::default()
            }),
            format_config: format,
            ..two_player_header(31)
        }
    }

    fn record_choice(
        state: &mut GameState,
        log: &mut ReplayLog,
        actor: PlayerId,
        action: GameAction,
    ) {
        apply(state, actor, action.clone()).unwrap();
        log.push_action(actor, action);
    }

    fn assert_sticker_desync(error: ReplayError, expected: u32) {
        assert!(
            matches!(error, ReplayError::Desync { index, message } if index==expected && message.contains("sticker sheet selection"))
        );
    }

    #[test]
    fn sticker_replay_round_trip_seeks_across_the_companion_handoff() {
        let db = sticker_replay_db();
        let combos = ComboTable::default();
        let mut header = sticker_header(FormatConfig::standard());
        header.first_player = None;
        let player = &mut header.deck_data.as_mut().unwrap().player;
        player.sticker_sheets = sticker_registration(0, 12);
        player.sideboard.push("Lurrus of the Dream-Den".into());
        let mut live = GameState::new(header.format_config.clone(), 2, header.seed);
        let payload = resolve_deck_list(&db, &combos, header.deck_data.as_ref().unwrap());
        load_and_hydrate_decks(&mut live, &payload, Some(&db));
        start_game(&mut live);
        let snapshot = |s: &GameState| {
            (
                s.current_starting_player,
                s.waiting_for.clone(),
                s.players[0].sticker_sheets.clone(),
                s.deck_pools[0].registered_sticker_sheets.clone(),
                s.rng.get_word_pos(),
            )
        };
        let initial = snapshot(&live);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::ChooseStartingPlayer { .. }
        ));
        let chooser = live.waiting_for.acting_player().unwrap();
        let mut log = ReplayLog::new(header);
        record_choice(
            &mut live,
            &mut log,
            chooser,
            GameAction::ChooseStartingPlayer {
                player: PlayerId(1 - chooser.0),
            },
        );
        let offered = snapshot(&live);
        let WaitingFor::CompanionReveal {
            player,
            ref eligible_companions,
        } = live.waiting_for
        else {
            panic!("expected real companion offer")
        };
        let choice = CompanionDeclaration::Reveal(eligible_companions[0].clone());
        record_choice(
            &mut live,
            &mut log,
            player,
            GameAction::DeclareCompanion { choice },
        );
        let selected = snapshot(&live);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        assert_eq!(live.players[0].sticker_sheets.len(), 3);
        let decoded = serde_json::from_slice(&serde_json::to_vec(&log).unwrap()).unwrap();
        let mut replay = ReplayPlayer::load(decoded, Some(&db), &combos).unwrap();
        for (index, expected) in [
            (0, &initial),
            (1, &offered),
            (2, &selected),
            (0, &initial),
            (2, &selected),
        ] {
            assert_eq!(&snapshot(replay.seek(index).unwrap()), expected);
        }
    }

    #[test]
    fn legacy_sticker_replays_reject_only_changed_effective_registrations() {
        let db = sticker_replay_db();
        let combos = ComboTable::default();
        let load = |header: &ReplayHeader, version| {
            let mut log = ReplayLog::new(header.clone());
            log.format_version = Some(version);
            ReplayPlayer::load(log, Some(&db), &combos)
        };
        let sheet = "Playable Delusionary Hydra".to_string();
        for version in 2..STICKER_SELECTION_FORMAT_VERSION {
            for extra_seat in [false, true] {
                let mut header = sticker_header(FormatConfig::standard());
                let decks = header.deck_data.as_mut().unwrap();
                let deck = if extra_seat {
                    header.player_count = 3;
                    decks.ai_decks.push(decks.opponent.clone());
                    &mut decks.ai_decks[0]
                } else {
                    &mut decks.player
                };
                deck.sticker_sheets = sticker_registration(0, 12);
                let mut current = load(&header, REPLAY_FORMAT_VERSION).unwrap();
                assert_eq!(
                    current.seek(0).unwrap().players[if extra_seat { 2 } else { 0 }]
                        .sticker_sheets
                        .len(),
                    3
                );
                assert_sticker_desync(load(&header, version).unwrap_err(), 0);
            }
            let mut limited = sticker_header(FormatConfig::limited());
            limited.deck_data.as_mut().unwrap().player.sticker_sheets =
                vec![sheet.clone(), sheet.to_lowercase()];
            assert_eq!(
                load(&limited, REPLAY_FORMAT_VERSION)
                    .unwrap()
                    .seek(0)
                    .unwrap()
                    .players[0]
                    .sticker_sheets
                    .len(),
                2
            );
            assert_sticker_desync(load(&limited, version).unwrap_err(), 0);
            limited
                .deck_data
                .as_mut()
                .unwrap()
                .player
                .sticker_sheets
                .pop();
            let mut legacy = load(&limited, version).unwrap();
            let state = legacy.seek(0).unwrap();
            assert_eq!(
                state.players[0].sticker_sheets.as_slice(),
                std::slice::from_ref(&sheet)
            );
            assert!(matches!(
                state.waiting_for,
                WaitingFor::MulliganDecision { .. }
            ));
            limited.first_player = None;
            if version >= 4 {
                assert!(matches!(
                    load(&limited, REPLAY_FORMAT_VERSION)
                        .unwrap()
                        .seek(0)
                        .unwrap()
                        .waiting_for,
                    WaitingFor::ChooseStartingPlayer { .. }
                ));
                assert_sticker_desync(load(&limited, version).unwrap_err(), 0);
            } else {
                assert_eq!(
                    load(&limited, version).unwrap().seek(0).unwrap().players[0]
                        .sticker_sheets
                        .len(),
                    1
                );
            }
            limited.first_player = Some(0);
            limited
                .deck_data
                .as_mut()
                .unwrap()
                .opponent
                .sideboard
                .push("Lurrus of the Dream-Den".into());
            assert!(matches!(
                load(&limited, REPLAY_FORMAT_VERSION)
                    .unwrap()
                    .seek(0)
                    .unwrap()
                    .waiting_for,
                WaitingFor::CompanionReveal { .. }
            ));
            assert_sticker_desync(load(&limited, version).unwrap_err(), 0);

            for format in [FormatConfig::dandan(), FormatConfig::momir()] {
                let mut header = sticker_header(format);
                header.deck_data.as_mut().unwrap().player.sticker_sheets = vec![sheet.clone()];
                let mut replay = load(&header, version).unwrap();
                let state = replay.seek(0).unwrap();
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::MulliganDecision { .. }
                ));
                assert!(state.players.iter().all(|p| p.sticker_sheets.is_empty()));
            }
            let mut header = sticker_header(FormatConfig::standard());
            let decks = header.deck_data.as_mut().unwrap();
            decks.player.sticker_sheets = vec!["unknown insert".into()];
            decks.ai_decks.push(PlayerDeckList {
                sticker_sheets: vec![sheet.clone()],
                ..Default::default()
            });
            let mut replay = load(&header, version).unwrap();
            assert!(matches!(
                replay.seek(0).unwrap().waiting_for,
                WaitingFor::MulliganDecision { .. }
            ));
        }
    }

    #[test]
    fn old_limited_replay_desyncs_at_game_two_companion_offer() {
        let db = sticker_replay_db();
        let combos = ComboTable::default();
        let mut header = sticker_header(FormatConfig::limited());
        header.match_config.match_type = MatchType::Bo3;
        let player = &mut header.deck_data.as_mut().unwrap().player;
        player
            .sticker_sheets
            .push("Playable Delusionary Hydra".into());
        player.main_deck.push("Lurrus of the Dream-Den".into());
        let mut live = reconstruct_initial_state(&header, Some(&db), &combos).unwrap();
        assert_eq!(live.players[0].sticker_sheets.len(), 1);
        let mut log = ReplayLog::new(header);
        record_choice(
            &mut live,
            &mut log,
            PlayerId(1),
            GameAction::Concede {
                player_id: PlayerId(1),
            },
        );
        for _ in 0..2 {
            let seat = live.waiting_for.acting_player().unwrap();
            let action = GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: if seat == PlayerId(0) {
                        "Plains"
                    } else {
                        "Island"
                    }
                    .into(),
                    count: 40,
                }],
                sideboard: if seat == PlayerId(0) {
                    vec![DeckCardCount {
                        name: "Lurrus of the Dream-Den".into(),
                        count: 1,
                    }]
                } else {
                    vec![]
                },
            };
            record_choice(&mut live, &mut log, seat, action);
        }
        let chooser = live.waiting_for.acting_player().unwrap();
        record_choice(
            &mut live,
            &mut log,
            chooser,
            GameAction::ChoosePlayDraw { play_first: true },
        );
        assert!(matches!(
            live.waiting_for,
            WaitingFor::CompanionReveal {
                player: PlayerId(0),
                ..
            }
        ));
        let seq = log.actions.last().unwrap().seq;
        let mut current = ReplayPlayer::load(log.clone(), Some(&db), &combos).unwrap();
        assert_eq!(current.seek(seq + 1).unwrap().waiting_for, live.waiting_for);
        log.format_version = Some(5);
        let mut old = ReplayPlayer::load(log, Some(&db), &combos).unwrap();
        assert!(matches!(
            old.seek(seq).unwrap().waiting_for,
            WaitingFor::BetweenGamesChoosePlayDraw { .. }
        ));
        assert_sticker_desync(old.seek(seq + 1).unwrap_err(), seq);
    }

    #[test]
    fn legacy_replay_seeks_until_the_restart_of_a_registered_side_deck() {
        let db = sticker_replay_db();
        let combos = ComboTable::default();
        let seats = |state: &GameState| {
            state
                .players
                .iter()
                .map(|player| (player.attraction_deck.len(), player.contraption_deck.len()))
                .collect::<Vec<_>>()
        };
        let snapshot = |state: &GameState| {
            (
                game_on_board(state),
                state.waiting_for.clone(),
                seats(state),
                state.rng.get_word_pos(),
            )
        };

        for (attractions, contraptions, expected) in [
            (vec!["Clown Extruder"; 3], vec![], vec![(3, 0), (0, 0)]),
            (vec![], vec!["Hard Hat Area"; 3], vec![(0, 0), (0, 3)]),
            (vec!["Unresolved Attraction"], vec![], vec![(0, 0), (0, 0)]),
        ] {
            let mut header = sticker_header(FormatConfig::limited());
            header.first_player = Some(0);
            header.match_config.match_type = MatchType::Bo3;
            let decks = header.deck_data.as_mut().unwrap();
            decks.player.attraction_deck = attractions.into_iter().map(str::to_owned).collect();
            decks.opponent.contraption_deck = contraptions.into_iter().map(str::to_owned).collect();
            let mut live = reconstruct_initial_state(&header, Some(&db), &combos).unwrap();
            assert_eq!(seats(&live), expected);
            let initial = snapshot(&live);
            let mut log = ReplayLog::new(header);
            record_choice(
                &mut live,
                &mut log,
                PlayerId(1),
                GameAction::Concede {
                    player_id: PlayerId(1),
                },
            );
            for (seat, land) in [(PlayerId(0), "Plains"), (PlayerId(1), "Island")] {
                assert_eq!(live.waiting_for.acting_player(), Some(seat));
                record_choice(
                    &mut live,
                    &mut log,
                    seat,
                    GameAction::SubmitSideboard {
                        main: vec![DeckCardCount {
                            name: land.into(),
                            count: 40,
                        }],
                        sideboard: vec![],
                    },
                );
            }
            assert!(matches!(
                live.waiting_for,
                WaitingFor::BetweenGamesChoosePlayDraw { .. }
            ));
            let before_restart = snapshot(&live);
            let chooser = live.waiting_for.acting_player().unwrap();
            record_choice(
                &mut live,
                &mut log,
                chooser,
                GameAction::ChoosePlayDraw { play_first: true },
            );
            assert_eq!(game_on_board(&live), 2);
            assert_eq!(seats(&live), expected);
            let restart = log.actions.last().unwrap().seq;

            for version in 2..=REPLAY_FORMAT_VERSION {
                log.format_version = Some(version);
                let mut replay = ReplayPlayer::load(log.clone(), Some(&db), &combos).unwrap();
                assert_eq!(snapshot(replay.seek(0).unwrap()), initial);
                assert_eq!(snapshot(replay.seek(restart).unwrap()), before_restart);
                let rebuilt = replay.seek(restart + 1);
                if version < SUPPLEMENTARY_DECK_RESTART_FORMAT_VERSION
                    && expected
                        .iter()
                        .any(|&(attractions, contraptions)| attractions + contraptions > 0)
                {
                    assert!(matches!(
                        rebuilt.unwrap_err(),
                        ReplayError::Desync { index, message }
                            if index == restart && message.contains("Attraction and Contraption decks")
                    ));
                } else {
                    assert_eq!(snapshot(rebuilt.unwrap()), snapshot(&live));
                }
            }
        }
    }

    /// CR 103.1: a version-4 recording starts at the prompt and replays the
    /// recorded choice.
    #[test]
    fn recorded_choice_replays_from_the_prompt() -> Result<(), ReplayError> {
        let header = contest_header(FormatConfig::standard(), 2, 42);
        let mut live = reconstruct_initial_state(&header, None, &ComboTable::default())?;
        let WaitingFor::ChooseStartingPlayer { player: winner, .. } = live.waiting_for else {
            panic!("a current-format contest header reconstructs to the CR 103.1 choice");
        };
        assert!(crate::game::derived_views::derive_views(&live, None)
            .turn
            .is_none());
        let starter = PlayerId(1 - winner.0);
        let answer = GameAction::ChooseStartingPlayer { player: starter };
        apply(&mut live, winner, answer.clone()).expect("the chooser names the other seat");
        let mut log = ReplayLog::new(header);
        log.push_action(winner, answer);

        let mut player = ReplayPlayer::load(log, None, &ComboTable::default())?;
        assert_eq!(player.len(), 1, "the choice is the one recorded action");
        assert!(matches!(
            player.seek(0)?.waiting_for,
            WaitingFor::ChooseStartingPlayer { player: chooser, .. } if chooser == winner
        ));
        let replayed = player.seek(1)?;
        assert_eq!(replayed.current_starting_player, starter);
        assert_eq!(
            replayed.current_starting_player,
            live.current_starting_player
        );
        assert_eq!(replayed.turn_number, live.turn_number);
        assert_eq!(
            crate::game::derived_views::derive_views(replayed, None)
                .turn
                .unwrap()
                .owner,
            Some(crate::game::derived_views::TurnOwner::Individual(starter)),
        );
        Ok(())
    }

    /// CR 103.1: versions 2 and 3 predate the recorded choice, so their
    /// contest winner takes the first turn; the version, not the header,
    /// selects the route.
    #[test]
    fn pre_choice_recordings_start_with_the_roll_winner() {
        let format_config = FormatConfig::standard();
        let (seed, winner) = seed_whose_winner(&format_config, 2, |winner| winner == PlayerId(1));
        let header = contest_header(format_config, 2, seed);

        for version in [3, 2] {
            let mut player = load_at_version(&header, version);
            let start = player.seek(0).expect("the start reconstructs");
            assert_eq!(start.turn_number, 1, "version {version}");
            assert_eq!(start.current_starting_player, winner, "version {version}");
            assert!(
                !matches!(start.waiting_for, WaitingFor::ChooseStartingPlayer { .. }),
                "version {version} has no recorded choice to wait for"
            );
        }

        let mut current = load_at_version(&header, REPLAY_FORMAT_VERSION);
        assert!(matches!(
            current.seek(0).expect("the start reconstructs").waiting_for,
            WaitingFor::ChooseStartingPlayer { player, .. } if player == winner
        ));
    }

    /// CR 103.1a: a version-3 Two-Headed Giant recording was started by its raw
    /// roll winner, even a team's second seat, so it replays that start.
    #[test]
    fn pre_choice_two_headed_giant_recording_starts_the_raw_winner() {
        let format_config = FormatConfig::two_headed_giant();
        let (seed, winner) = seed_whose_winner(&format_config, 4, |winner| {
            winner == PlayerId(1) || winner == PlayerId(3)
        });
        let header = contest_header(format_config, 4, seed);

        let mut legacy = load_at_version(&header, 3);
        let start = legacy.seek(0).expect("the start reconstructs");
        assert_eq!(start.current_starting_player, winner);
        assert_eq!(start.seat_order[0], winner);

        let representative = if winner == PlayerId(1) {
            PlayerId(0)
        } else {
            PlayerId(2)
        };
        let mut current = load_at_version(&header, REPLAY_FORMAT_VERSION);
        assert!(matches!(
            current.seek(0).expect("the start reconstructs").waiting_for,
            WaitingFor::ChooseStartingPlayer { player, .. } if player == representative
        ));
    }

    #[test]
    fn version_three_rejects_invalid_resolve_all_boundary_anchors() {
        let mut base = ReplayLog::new(two_player_header(3));
        base.push_action(PlayerId(0), GameAction::PassPriority);
        base.push_action(PlayerId(1), GameAction::PassPriority);

        let mut zero = base.clone();
        zero.resolve_all_boundaries.push(RecordedResolveAll {
            after_action_count: 0,
            requester: PlayerId(0),
        });
        let mut past_end = base.clone();
        past_end.resolve_all_boundaries.push(RecordedResolveAll {
            after_action_count: 3,
            requester: PlayerId(0),
        });
        let mut unordered = base.clone();
        unordered.resolve_all_boundaries = vec![
            RecordedResolveAll {
                after_action_count: 2,
                requester: PlayerId(0),
            },
            RecordedResolveAll {
                after_action_count: 1,
                requester: PlayerId(1),
            },
        ];
        let mut duplicate = base;
        duplicate.resolve_all_boundaries = vec![
            RecordedResolveAll {
                after_action_count: 1,
                requester: PlayerId(0),
            },
            RecordedResolveAll {
                after_action_count: 1,
                requester: PlayerId(1),
            },
        ];

        for malformed in [zero, past_end, unordered, duplicate] {
            let error = ReplayPlayer::load(malformed, None, &ComboTable::default())
                .expect_err("v3 boundary anchors must be in-range, unique, and ordered");
            assert!(matches!(error, ReplayError::Desync { .. }));
        }
    }

    #[test]
    fn due_resolve_all_boundary_requires_a_ready_latch() {
        let mut log = ReplayLog::new(two_player_header(4));
        log.push_action(PlayerId(0), GameAction::PassPriority);
        log.push_resolve_all_boundary(PlayerId(0));

        let mut replay =
            ReplayPlayer::load(log, None, &ComboTable::default()).expect("boundary shape is valid");
        let error = replay
            .seek(1)
            .expect_err("a due Resolve All boundary must not be silently ignored");
        assert!(matches!(
            error,
            ReplayError::Desync { message, .. }
                if message == "Resolve All boundary was due without a Ready latch"
        ));
    }

    #[test]
    fn due_resolve_all_boundary_rejects_a_legacy_boundary_after_engine_owned_resolution() {
        let header = two_player_header(5);
        let mut initial = GameState::new_two_player(header.seed);
        initial.stack.push_back(no_op_entry(1, PlayerId(0)));
        let mut log = ReplayLog::new(header);

        let begin = GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        };
        let mut consent = initial.clone();
        apply(&mut consent, PlayerId(0), begin.clone())
            .expect("P0 can begin Resolve All from priority");
        log.push_action(PlayerId(0), begin);
        let WaitingFor::ResolveAllConsent { epoch, .. } = consent.waiting_for else {
            panic!(
                "P1 should be asked for consent, got {:?}",
                consent.waiting_for
            );
        };
        let grant = GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        };
        log.push_action(PlayerId(1), grant);
        log.push_resolve_all_boundary(PlayerId(2));

        let mut replay =
            ReplayPlayer::load(log, None, &ComboTable::default()).expect("boundary shape is valid");
        replay.checkpoints.insert(0, initial);
        let error = replay
            .seek(2)
            .expect_err("new Resolve All actions resolve through the engine without a Ready latch");
        assert!(matches!(
            error,
            ReplayError::Desync { message, .. }
                if message == "Resolve All boundary was due without a Ready latch"
        ));
    }

    #[test]
    fn current_version_roundtrips_semantic_mana_source_selections() {
        let source = ObjectIncarnationRef::of(ObjectId(7), 3);
        let aura = ObjectIncarnationRef::of(ObjectId(9), 2);
        let action = GameAction::TapLandForMana {
            selection: ManaSourceSelection {
                source,
                ability_index: None,
                mana_type: ManaType::Green,
                output: crate::types::mana::ManaSourceOutput::Concrete(ManaType::Green),
                atomic_combination: None,
                restrictions: Vec::new(),
                penalty: ManaSourcePenalty::None,
                taps_for_mana: vec![TapsForManaSelection {
                    source: aura,
                    occurrence: TriggerDefinitionOccurrenceRef::Printed {
                        base_set: TriggerBaseSetInstanceRef::INITIAL,
                        printed_index: 0,
                    },
                    production_override: ProductionOverride::SingleColor(ManaType::Red),
                }],
            },
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let mut log = ReplayLog::new(two_player_header(5));
        log.push_action(PlayerId(0), action.clone());

        let json = serde_json::to_string(&log).expect("serialize replay v2");
        let restored: ReplayLog = serde_json::from_str(&json).expect("deserialize replay v2");

        assert_eq!(restored.format_version, Some(REPLAY_FORMAT_VERSION));
        assert_eq!(restored.actions.len(), 1);
        assert_eq!(restored.actions[0].action, action);
    }

    #[test]
    fn legacy_colored_tap_land_action_preserves_its_selected_output() {
        let action: GameAction = serde_json::from_value(serde_json::json!({
            "type": "TapLandForMana",
            "data": {
                "selection": {
                    "source": { "object_id": 7, "incarnation": 3 },
                    "ability_index": null,
                    "mana_type": "Green",
                    "atomic_combination": null,
                    "restrictions": [],
                    "penalty": "None",
                    "taps_for_mana": []
                }
            }
        }))
        .expect("pre-output replay actions should deserialize");

        let GameAction::TapLandForMana { selection, .. } = action else {
            panic!("legacy action must retain its TapLandForMana shape");
        };
        assert_eq!(
            selection.output,
            ManaSourceOutput::Concrete(ManaType::Green),
            "a legacy colored row selected its mana_type, not colorless mana"
        );
    }

    #[test]
    fn replay_player_reconstructs_every_recorded_index() {
        let header = two_player_header(99);
        let mut live = reconstruct_initial_state(&header, None, &ComboTable::default())
            .expect("deck_data is None, so reconstruction cannot fail");

        let mut log = ReplayLog::new(header);
        let mut live_snapshots = vec![live.clone()];

        // Pass priority a handful of times — enough to walk through several
        // phases of turn 1 without reaching turn 2's draw step (which would
        // lose the game to CR 704.5b against an empty library).
        for _ in 0..8 {
            let Some((actor, action)) = next_priority_pass(&live) else {
                break;
            };
            apply(&mut live, actor, action.clone())
                .expect("passing priority while waiting on it is always legal");
            log.push_action(actor, action);
            live_snapshots.push(live.clone());
        }

        assert!(
            log.actions.len() >= 4,
            "expected several priority passes to have been recorded"
        );
        assert_eq!(log.actions.len(), live_snapshots.len() - 1);

        let mut player = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect("deck_data is None, so load cannot fail");
        assert_eq!(player.len(), live_snapshots.len() as u32 - 1);

        for (index, expected) in live_snapshots.iter().enumerate() {
            let got = player
                .seek(index as u32)
                .unwrap_or_else(|e| panic!("seek({index}) desynced: {e}"));
            assert_eq!(
                got.turn_number, expected.turn_number,
                "turn_number at {index}"
            );
            assert_eq!(got.phase, expected.phase, "phase at {index}");
            assert_eq!(
                got.active_player, expected.active_player,
                "active_player at {index}"
            );
            assert_eq!(
                got.waiting_for, expected.waiting_for,
                "waiting_for at {index}"
            );
        }
    }

    #[test]
    fn replay_player_reconstructs_a_legacy_atomic_resolve_all_boundary() {
        let header = two_player_header(101);
        let mut initial = GameState::new_two_player(header.seed);
        initial.stack.push_back(no_op_entry(1, PlayerId(0)));
        for player in [PlayerId(0), PlayerId(1)] {
            initial.auto_pass.insert(
                player,
                AutoPassMode::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                },
            );
        }

        let begin = GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        };
        apply(&mut initial, PlayerId(0), begin).expect("P0 begins Resolve All consent");
        let WaitingFor::ResolveAllConsent { epoch, .. } = initial.waiting_for else {
            panic!(
                "P1 should be asked for consent, got {:?}",
                initial.waiting_for
            );
        };
        let run = initial
            .resolve_all_consent_run
            .as_mut()
            .expect("the consent prompt retains its private run");
        run.auto_pass_baseline = None;
        initial.auto_pass.remove(&PlayerId(0));

        let mut live = initial.clone();
        let mut log = ReplayLog::new(header);
        let grant = GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        };
        apply(&mut live, PlayerId(1), grant.clone()).expect("P1 grants Resolve All consent");
        log.push_action(PlayerId(1), grant);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));

        resolve_all_ready_prefix(&mut live, PlayerId(0))
            .expect("the fixture's Resolve All prefix is representable");
        log.push_resolve_all_boundary(PlayerId(0));

        let mut replay = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect("the atomic boundary is replayable");
        replay.checkpoints.insert(0, initial);
        let replay_len = replay.len();
        let reconstructed = replay
            .seek(replay_len)
            .expect("ReplayPlayer applies the Resolve All boundary")
            .clone();

        assert_eq!(reconstructed, live);
    }

    /// CR 601.2: Memory Plunder resolves inside a recorded Resolve All boundary. True Believer
    /// ("You have shroud.") on both sides leaves Second Rite no legal target, so the cast the
    /// older engine offered is no longer offered.
    #[test]
    fn an_offer_that_is_no_longer_made_is_refused_inside_a_resolve_all_boundary() {
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for player in [PlayerId(0), PlayerId(1)] {
            scenario.add_real_card(player, "True Believer", Zone::Battlefield, db);
        }
        for _ in 0..4 {
            scenario.add_real_card(PlayerId(0), "Swamp", Zone::Battlefield, db);
        }
        let name = "Hidetsugu's Second Rite";
        let rite = scenario.add_real_card(PlayerId(1), name, Zone::Graveyard, db);
        let plunder = scenario.add_real_card(PlayerId(0), "Memory Plunder", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(plunder).target_object(rite).commit();
        let (initial, mut log) = resolve_all_with_a_boundary(&runner);
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("the current format replays");
        assert!(after.stack.is_empty(), "Memory Plunder resolved");
        assert_eq!(after.objects[&rite].zone, Zone::Graveyard);

        log.format_version = Some(TARGET_LIFE_CHECK_FORMAT_VERSION - 1);
        assert_refused_at_version(
            &mut player_from(&initial, log),
            TARGET_LIFE_CHECK_FORMAT_VERSION,
        );
    }

    fn auction_db() -> CardDatabase {
        CardDatabase::from_mtgjson(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/life_auctions_atomic.json"),
        )
        .expect("the printed auction cards")
    }

    #[test]
    fn an_opening_bid_is_refused_inside_a_resolve_all_boundary() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..3 {
            scenario.add_real_card(PlayerId(0), "Swamp", Zone::Battlefield, shared_card_db());
        }
        let reward =
            scenario.add_real_card(PlayerId(0), "Pain's Reward", Zone::Hand, &auction_db());
        let mut runner = scenario.build();
        runner.cast(reward).commit();
        let (initial, mut log) = resolve_all_with_a_boundary(&runner);
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("the current format replays");
        assert!(matches!(
            after.waiting_for,
            WaitingFor::AuctionBid {
                player: PlayerId(0),
                high: None,
                ..
            }
        ));

        log.format_version = Some(LIFE_AUCTION_FORMAT_VERSION - 1);
        assert_refused_at_version(&mut player_from(&initial, log), LIFE_AUCTION_FORMAT_VERSION);
    }

    #[test]
    fn a_missing_auction_offer_is_refused_inside_a_resolve_all_boundary() {
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..4 {
            scenario.add_real_card(PlayerId(0), "Swamp", Zone::Battlefield, db);
        }
        let auction = scenario.add_real_card(
            PlayerId(1),
            "Illicit Auction",
            Zone::Graveyard,
            &auction_db(),
        );
        let plunder = scenario.add_real_card(PlayerId(0), "Memory Plunder", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(plunder).target_object(auction).commit();
        let (initial, mut log) = resolve_all_with_a_boundary(&runner);
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("the current format replays");
        assert!(after.stack.is_empty());
        assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(after.objects[&auction].zone, Zone::Graveyard);

        log.format_version = Some(LIFE_AUCTION_FORMAT_VERSION - 1);
        assert_refused_at_version(&mut player_from(&initial, log), LIFE_AUCTION_FORMAT_VERSION);
    }

    /// CR 725.1d: Time Stop ends the phase inside a recorded Resolve All boundary, with green
    /// mana that Omnath, Locus of Mana protects and Horizon Stone was once offered for.
    #[test]
    fn a_mana_choice_that_no_longer_opens_is_refused_inside_a_resolve_all_boundary() {
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let permanents = ["Omnath, Locus of Mana", "Horizon Stone"];
        for name in permanents.into_iter().chain(["Island"; 6]) {
            scenario.add_real_card(PlayerId(0), name, Zone::Battlefield, db);
        }
        let stop = scenario.add_real_card(PlayerId(0), "Time Stop", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(stop).commit();
        let (mut initial, mut log) = resolve_all_with_a_boundary(&runner);
        let green = ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]);
        initial.players[0].mana_pool.add(green);
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("the current format replays");
        assert_eq!(after.objects[&stop].zone, Zone::Exile, "Time Stop resolved");
        assert_ne!(after.phase, Phase::PreCombatMain, "the phase ended");

        log.format_version = Some(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
        assert_refused_at_version(
            &mut player_from(&initial, log),
            UNSPENT_MANA_CHOICE_FORMAT_VERSION,
        );
    }

    /// CR 614.17c: P1's pass resolves Dark Ritual and, with both players on auto-pass, ends the
    /// phase. Upwelling protects the mana that Horizon Stone was once offered for.
    #[test]
    fn a_mana_choice_about_mana_added_in_the_same_step_is_refused() {
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for name in ["Upwelling", "Horizon Stone", "Swamp"] {
            scenario.add_real_card(PlayerId(0), name, Zone::Battlefield, db);
        }
        let ritual = scenario.add_real_card(PlayerId(0), "Dark Ritual", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(ritual).commit();
        runner.act(GameAction::PassPriority).expect("P0 passes");
        let mut initial = runner.state().clone();
        assert_eq!(initial.players[0].mana_pool.total(), 0);
        for player in [PlayerId(0), PlayerId(1)] {
            initial.auto_pass.insert(
                player,
                AutoPassMode::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                },
            );
        }
        let mut log = ReplayLog::new(two_player_header(5));
        log.push_action(PlayerId(1), GameAction::PassPriority);
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("the current format replays");
        assert_eq!(after.players[0].mana_pool.total(), 3, "the mana is kept");
        assert_ne!(after.phase, Phase::PreCombatMain, "the phase ended");

        log.format_version = Some(UNSPENT_MANA_CHOICE_FORMAT_VERSION - 1);
        assert_refused_at_version(
            &mut player_from(&initial, log),
            UNSPENT_MANA_CHOICE_FORMAT_VERSION,
        );
    }

    /// The copy of the state that a second run starts from has the stored-face rule of the
    /// recording.
    #[test]
    fn the_second_run_starts_with_the_stored_face_rule_of_the_recording() {
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        let name = "Hidetsugu's Second Rite";
        scenario.add_real_card(PlayerId(0), name, Zone::Hand, db);
        let mut state = scenario.build().state().clone();
        for rule in [
            StoredFaceCleanupRules::StaysInStoredFace,
            StoredFaceCleanupRules::EndsWithObject,
        ] {
            state.stored_face_cleanup_rules = rule;
            let reruns =
                TargetlessRerun::capture(Some(TARGET_LIFE_CHECK_FORMAT_VERSION - 1), &state);
            let [rerun] = reruns.as_slice() else {
                panic!("expected only the Second Rite rerun")
            };
            assert_eq!(rerun.before.stored_face_cleanup_rules, rule);
        }
    }

    /// CR 707.12: Elite Arcanist ("{X}, {T}: Copy the exiled card. You may cast the copy without
    /// paying its mana cost. X is the mana value of the exiled card.") copies the card without
    /// asking, so a Resolve All boundary makes the copy.
    #[test]
    fn a_copy_of_an_exiled_card_is_refused_inside_a_resolve_all_boundary() {
        let db = shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(PlayerId(0), "Mountain", Zone::Battlefield, db);
        let arcanist = scenario.add_real_card(PlayerId(0), "Elite Arcanist", Zone::Battlefield, db);
        let shock = scenario.add_real_card(PlayerId(0), "Shock", Zone::Exile, db);
        let mut runner = scenario.build();
        runner.state_mut().exile_links.push(ExileLink {
            source_id: arcanist,
            exiled_id: shock,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        runner
            .act(GameAction::ActivateAbility {
                source_id: arcanist,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Elite Arcanist");
        runner
            .act(GameAction::ChooseX { value: 1 })
            .expect("Shock's mana value");

        let (initial, mut log) = resolve_all_with_a_boundary(&runner);
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("the current format replays");
        assert!(
            matches!(after.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "{:?}",
            after.waiting_for
        );
        assert!(after.stack.is_empty(), "the copy waits in exile");

        log.format_version = Some(EXILE_CARD_COPY_FORMAT_VERSION - 1);
        assert_refused_at_version(
            &mut player_from(&initial, log),
            EXILE_CARD_COPY_FORMAT_VERSION,
        );
    }

    #[test]
    fn player_vote_is_a_replay_boundary_on_pass_and_resolve_all() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let id = scenario.add_creature_to_hand_from_oracle(PlayerId(0), "Círdan the Shipwright", 3, 4, "Vigilance\nSecret council — Whenever Círdan enters or attacks, each player secretly votes for a player, then those votes are revealed. Each player draws a card for each vote they received. Each player who received no votes may put a permanent card from their hand onto the battlefield.").id();
        let mut runner = scenario.build();
        runner.cast(id).commit();
        runner.pass_both_players();
        for (initial, mut log) in vote_prompt_recordings(&runner) {
            let mut current = player_from(&initial, log.clone());
            assert!(matches!(
                current.seek(1).unwrap().waiting_for,
                WaitingFor::VoteChoice {
                    player_filter: Some(_),
                    ..
                }
            ));
            log.format_version = Some(PLAYER_VOTE_FORMAT_VERSION - 1);
            assert_refused_at_version(&mut player_from(&initial, log), PLAYER_VOTE_FORMAT_VERSION);
        }
    }

    const LEYLINE: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou may cast spells as though they had flash.";
    const TRUTH: &str = "Secret council — Each player secretly votes for truth or consequences, then those votes are revealed. You draw cards equal to the number of truth votes. Then choose an opponent at random. Truth or Consequences deals 3 damage to that player for each consequences vote.";

    #[test]
    fn legacy_secret_vote_replays_only_when_the_first_voter_is_unchanged() {
        for caster in [PlayerId(0), PlayerId(1)] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_enchantment_from_oracle(caster, "Leyline of Anticipation", LEYLINE);
            let spell = scenario
                .add_spell_to_hand_from_oracle(caster, "Truth or Consequences", false, TRUTH)
                .id();
            let mut runner = scenario.build();
            if caster == PlayerId(1) {
                runner.act(GameAction::PassPriority).unwrap();
            }
            runner.cast(spell).commit();
            for (initial, mut log) in vote_prompt_recordings(&runner) {
                let mut current = player_from(&initial, log.clone());
                let prompt = current.seek(1).unwrap();
                assert!(matches!(
                    &prompt.waiting_for,
                    WaitingFor::VoteChoice {
                        player: PlayerId(0),
                        controller,
                        visibility: VoteVisibility::Secret,
                        player_filter: None,
                        ballots,
                        ..
                    } if *controller == caster && ballots.is_empty()
                ));
                log.format_version = Some(PLAYER_VOTE_FORMAT_VERSION - 1);
                let mut old = player_from(&initial, log);
                if caster == PlayerId(0) {
                    assert_eq!(old.seek(1).unwrap(), prompt);
                } else {
                    assert_refused_at_version(&mut old, PLAYER_VOTE_FORMAT_VERSION);
                }
            }
        }
    }

    /// Show and Tell: P1 accepts, then leaves with two lands to choose from. In a duel that
    /// ends the game, as it did when recorded.
    #[test]
    fn a_concession_at_an_exact_card_choice_is_refused_in_an_older_recording() {
        let (chooser, bystander) = (PlayerId(1), PlayerId(2));
        for (players, leaves, refused) in [
            (3, chooser, true),
            (3, bystander, false),
            (2, chooser, false),
        ] {
            let mut scenario = GameScenario::new_n_player(players, 5);
            scenario.at_phase(Phase::PreCombatMain);
            for seat in (0..players).map(PlayerId) {
                scenario.add_land_to_hand(seat, "Forest");
                scenario.add_land_to_hand(seat, "Plains");
            }
            let spell = scenario.add_spell_to_hand_from_oracle(PlayerId(0), "Show and Tell", false, "Each player may put an artifact, creature, enchantment, or land card from their hand onto the battlefield.").id();
            let mut runner = scenario.build();
            runner.cast(spell).commit();
            while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                runner.act(GameAction::PassPriority).unwrap();
            }
            for accept in [false, true] {
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .unwrap();
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { player, up_to: false, .. } if player == chooser
            ));
            let concession = GameAction::Concede { player_id: leaves };
            let (live, log) = record_steps(runner.state(), &[(leaves, concession)]);
            assert_eq!(live.game_end.is_some(), players == 2);
            let replayed = replay_at(runner.state(), &log, PLAYER_VOTE_FORMAT_VERSION);
            assert_eq!(replayed.unwrap(), live);
            let older = replay_at(runner.state(), &log, PLAYER_VOTE_FORMAT_VERSION - 1);
            if refused {
                assert!(matches!(
                    live.waiting_for,
                    WaitingFor::OptionalEffectChoice { player, .. } if player == bystander
                ));
                assert!(matches!(older, Err(ReplayError::Desync { index: 0, .. })));
            } else {
                assert_eq!(older.unwrap(), live);
            }
        }
    }

    fn last_team_pass(runner: &mut GameRunner) -> (GameState, ReplayLog) {
        runner.pass_holding_team().unwrap();
        // Leave only the representative's pass for the replay boundary.
        let representative = runner.state().priority_player;
        for teammate in players::teammates(runner.state(), representative) {
            apply(runner.state_mut(), teammate, GameAction::PassPriority).unwrap();
        }
        record_steps(
            runner.state(),
            &[(representative, GameAction::PassPriority)],
        )
    }

    #[test]
    fn replay_settles_shared_draw_counts_from_version_25() {
        use crate::game::scenario::{P0, P1};
        use crate::types::game_state::{PersistedGameState, PersistedRestoreFinalization};
        const TALES: &str = "Each player with fewer cards in hand than the player with the most cards in hand draws cards equal to the difference.\nForetell {1}{U} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";
        const THIEF: &str = "Flash\nIf an opponent would draw a card except the first one they draw in each of their draw steps, instead that player skips that draw and you draw a card.";
        for (version, expected) in [(24, 7), (25, 5)] {
            let mut replay = load_at_version(&team_header(), version);
            let mut s = GameScenario {
                state: replay.checkpoints.remove(&0).unwrap(),
            };
            s.at_phase(Phase::PreCombatMain);
            let p2 = PlayerId(2);
            for (p, n) in [(P0, 1), (P1, 3), (p2, 2), (PlayerId(3), 3)] {
                for _ in 0..n {
                    s.add_land_to_hand(p, "Forest");
                }
                for _ in 0..10 {
                    s.add_land_to_library_top(p, "Island");
                }
            }
            s.add_creature_from_oracle(p2, "Notion Thief", 3, 1, THIEF);
            let spell = s
                .add_spell_to_hand_from_oracle(P0, "Tales of the Ancestors", false, TALES)
                .id();
            let mut r = s.build();
            r.cast(spell).commit();
            let (_, pass) = last_team_pass(&mut r);
            replay.checkpoints.insert(0, r.state().clone());
            replay.log.actions = pass.actions;
            let end = replay.seek(1).unwrap();
            assert!(end.stack.is_empty() && matches!(end.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(end.players[2].hand.len(), expected);
            let resumed = PersistedGameState::capture(end.clone())
                .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                .unwrap()
                .finalize_after_rehydration(|_| Ok(()))
                .unwrap();
            assert_eq!(
                resumed.shared_draw_count_rules,
                SharedDrawCountRules::SettledFirst
            );
        }
    }

    #[test]
    fn mog_draw_order_replay_stops_after_the_last_discard() {
        use crate::game::scenario::{P0, P1};
        const MOG: &str = "Lifelink\nDance — At the beginning of your end step, each player may discard a card. Each player who discarded a card this way draws a card. If a creature card was discarded this way, you create a 1/2 white Moogle creature token with lifelink. Then if a noncreature card was discarded this way, put a +1/+1 counter on each Moogle you control.";
        let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        s.at_phase(Phase::PostCombatMain);
        s.add_creature_from_oracle(P0, "Mog, Moogle Warrior", 1, 2, MOG);
        let cards = [P0, P1].map(|p| {
            s.add_land_to_library_top(p, "Island");
            s.add_land_to_hand(p, "Forest").id()
        });
        let mut r = s.build();
        r.advance_to_end_step();
        let (_, pass) = last_team_pass(&mut r);
        for (initial, mut log) in [(r.state().clone(), pass), resolve_all_with_a_boundary(&r)] {
            log.push_action(
                P0,
                GameAction::ChooseOption {
                    choice: P0.0.to_string(),
                },
            );
            for (p, card) in [P0, P1].into_iter().zip(cards) {
                log.push_action(p, GameAction::SelectCards { cards: vec![card] });
            }
            for version in [24, 25] {
                log.format_version = Some(version);
                log.header = team_header();
                let mut replay =
                    ReplayPlayer::load(log.clone(), None, &ComboTable::default()).unwrap();
                let mut checkpoint = initial.clone();
                checkpoint.shared_draw_count_rules = replay.checkpoints[&0].shared_draw_count_rules;
                replay.checkpoints.insert(0, checkpoint);
                assert!(matches!(
                    replay.seek(3).unwrap().waiting_for,
                    WaitingFor::DiscardChoice { player: P1, .. }
                ));
                let end = replay.seek(4);
                if version == 24 {
                    assert!(matches!(end, Err(ReplayError::Desync { index: 3, .. })));
                } else {
                    assert!(matches!(
                        end.unwrap().waiting_for,
                        WaitingFor::NamedChoice {
                            player: P0,
                            purpose: Some(
                                crate::types::game_state::NamedChoicePurpose::PerPlayerChoiceOrder
                            ),
                            ..
                        }
                    ));
                }
            }
        }
    }

    #[test]
    fn scoped_draw_order_replay_stops_only_at_a_new_decision() {
        use crate::types::mana::{parse_mtgjson_mana_cost, ManaColor};
        const MERCY: &str = "Each player chooses a creature type. Destroy all creatures that aren't of a type chosen this way. They can't be regenerated.";
        for (n, name, text) in [
            (4, "Prosperity", "Each player draws X cards."),
            (2, "Prosperity", "Each player draws X cards."),
            (4, "Harsh Mercy", MERCY),
        ] {
            let p = PlayerId(0);
            let format = if n == 4 {
                FormatConfig::two_headed_giant()
            } else {
                FormatConfig::standard()
            };
            let mut s = GameScenario::new_with_format(format, n, 5);
            s.at_phase(Phase::PreCombatMain);
            for seat in (0..n).map(PlayerId) {
                s.add_land_to_library_top(seat, "Island");
            }
            let mut spell = s.add_spell_to_hand_from_oracle(p, name, false, text);
            let id = spell.id();
            let mut r = if name == "Prosperity" {
                spell.with_mana_cost(parse_mtgjson_mana_cost("{X}{U}"));
                for _ in 0..2 {
                    s.add_basic_land(p, ManaColor::Blue);
                }
                let mut r = s.build();
                r.cast(id).x(1).commit();
                r
            } else {
                let mut r = s.build();
                r.cast(id).commit();
                r
            };
            let (live, pass) = last_team_pass(&mut r);
            if n == 4 {
                assert!(matches!(
                    live.waiting_for,
                    WaitingFor::NamedChoice {
                        purpose: Some(
                            crate::types::game_state::NamedChoicePurpose::PerPlayerChoiceOrder
                        ),
                        ..
                    }
                ));
            } else {
                assert!(live.players.iter().all(|p| p.hand.len() == 1));
            }
            let boundary = resolve_all_with_a_boundary(&r);
            if n == 4 && name == "Prosperity" {
                let mut ready = boundary.0.clone();
                let grant = &boundary.1.actions[0];
                apply(&mut ready, grant.actor, grant.action.clone()).unwrap();
                let result =
                    resolve_all_ready_prefix(&mut ready, r.state().priority_player).unwrap();
                assert_eq!(result.items_resolved, 0);
                assert_eq!(result.waiting_for, live.waiting_for);
                assert!(ready.players.iter().all(|p| p.hand.is_empty()));
            }
            for (initial, log) in [(r.state().clone(), pass), boundary] {
                let current = replay_at(&initial, &log, PLAYER_VOTE_FORMAT_VERSION).unwrap();
                assert_eq!(current.waiting_for, live.waiting_for);
                let old = replay_at(&initial, &log, PLAYER_VOTE_FORMAT_VERSION - 1);
                if n == 4 && name == "Prosperity" {
                    assert!(
                        matches!(old, Err(ReplayError::Desync { index: 0, message }) if message.contains("draw order"))
                    );
                } else {
                    assert_eq!(old.unwrap().waiting_for, live.waiting_for);
                }
            }
        }
    }

    // CR 121.6 + CR 608.2h: the archenemy's replacement comes before the heroes' prompt.
    #[test]
    fn legacy_draw_order_replay_stops_while_the_team_draws_are_parked() {
        const IMP: &str = "Flying\nWhenever this creature deals combat damage to a creature, destroy that creature.\nDredge 5 (If you would draw a card, you may mill five cards instead. If you do, return this card from your graveyard to your hand.)";
        let p = PlayerId(0);
        let mut s = GameScenario::new_with_format(FormatConfig::archenemy(), 3, 5);
        s.at_phase(Phase::PreCombatMain);
        for seat in (0..3).map(PlayerId) {
            for _ in 0..6 {
                s.add_land_to_library_top(seat, "Island");
            }
        }
        s.add_creature_to_graveyard(p, "Stinkweed Imp", 1, 2)
            .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP);
        let skeins = s
            .add_spell_to_hand_from_oracle(p, "Vision Skeins", true, "Each player draws two cards.")
            .id();
        let mut r = s.build();
        r.cast(skeins).commit();
        let (live, log) = last_team_pass(&mut r);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == p
        ));
        let replay = |version| replay_at(r.state(), &log, version);
        assert_eq!(
            replay(PLAYER_VOTE_FORMAT_VERSION).unwrap().waiting_for,
            live.waiting_for
        );
        assert!(matches!(
            replay(PLAYER_VOTE_FORMAT_VERSION - 1),
            Err(ReplayError::Desync { index: 0, message }) if message.contains("draw order")
        ));
    }

    #[test]
    fn legacy_secret_vote_refuses_team_order_at_opening_on_pass_and_resolve_all() {
        for (format, direction) in [
            (FormatConfig::two_headed_giant(), TurnDirection::Normal),
            (FormatConfig::two_headed_giant(), TurnDirection::Reversed),
            (FormatConfig::archenemy(), TurnDirection::Normal),
        ] {
            let mut scenario = GameScenario::new_with_format(format, 4, 5);
            scenario.at_phase(Phase::PreCombatMain);
            let spell = scenario
                .add_spell_to_hand_from_oracle(PlayerId(0), "Truth or Consequences", false, TRUTH)
                .id();
            let mut runner = scenario.build();
            runner.state_mut().turn_direction = direction;
            runner.cast(spell).commit();
            let (live, log) = last_team_pass(&mut runner);
            let before = runner.state().clone();
            assert!(open_vote(&live).is_some());
            let boundary = resolve_all_with_a_boundary(&runner);
            for (initial, mut log) in [(before, log), boundary] {
                log.format_version = Some(PLAYER_VOTE_FORMAT_VERSION);
                let mut current = player_from(&initial, log.clone());
                assert_eq!(current.seek(1).unwrap().waiting_for, live.waiting_for);
                log.format_version = Some(PLAYER_VOTE_FORMAT_VERSION - 1);
                assert_refused_at_version(
                    &mut player_from(&initial, log),
                    PLAYER_VOTE_FORMAT_VERSION,
                );
            }
        }
    }

    /// P0 takes P2's Truth or Consequences with Commandeer and leaves before voting. The vote
    /// goes on from P1 and P2 draws, as when recorded, though P2's own vote would start with P2.
    #[test]
    fn legacy_secret_vote_replays_when_its_stolen_spell_goes_back() {
        const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";
        let (thief, caster) = (PlayerId(0), PlayerId(2));
        let mut scenario = GameScenario::new_n_player(4, 5);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_enchantment_from_oracle(caster, "Leyline of Anticipation", LEYLINE);
        for _ in 0..4 {
            scenario.add_land_to_library_top(caster, "Island");
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(caster, "Truth or Consequences", false, TRUTH)
            .id();
        let commandeer = scenario
            .add_spell_to_hand_from_oracle(thief, "Commandeer", true, COMMANDEER)
            .id();
        let mut runner = scenario.build();
        let pass_to = |runner: &mut GameRunner, player| {
            while runner.state().waiting_for != (WaitingFor::Priority { player }) {
                runner.act(GameAction::PassPriority).unwrap();
            }
        };
        pass_to(&mut runner, caster);
        runner.cast(spell).commit();
        pass_to(&mut runner, thief);
        runner.cast(commandeer).target_object(spell).commit();
        while !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }) {
            let action = match runner.state().waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                _ => GameAction::DecideOptionalEffect { accept: false },
            };
            runner.act(action).unwrap();
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::VoteChoice { player, controller, .. } if player == thief && controller == thief
        ));
        let mut steps = vec![(thief, GameAction::Concede { player_id: thief })];
        for voter in (1..4).map(PlayerId) {
            let choice = "truth".to_string();
            steps.push((voter, GameAction::ChooseOption { choice }));
        }
        let (live, log) = record_steps(runner.state(), &steps);
        assert!(matches!(live.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(live.players[2].hand.len(), 3);
        for version in [PLAYER_VOTE_FORMAT_VERSION - 1, PLAYER_VOTE_FORMAT_VERSION] {
            assert_eq!(replay_at(runner.state(), &log, version).unwrap(), live);
        }
    }

    /// P0 copies P1's Truth or Consequences with Twincast. Both pass automatically, so the last
    /// ballot of the copy's vote opens the vote of P1's own spell, which used to start with P1.
    #[test]
    fn legacy_secret_vote_is_refused_when_it_opens_as_another_ends() {
        const TWINCAST: &str =
            "Copy target instant or sorcery spell. You may choose new targets for the copy.";
        let (copier, caster) = (PlayerId(0), PlayerId(1));
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_enchantment_from_oracle(caster, "Leyline of Anticipation", LEYLINE);
        for _ in 0..4 {
            scenario.add_land_to_library_top(copier, "Island");
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(caster, "Truth or Consequences", false, TRUTH)
            .id();
        let twincast = scenario
            .add_spell_to_hand_from_oracle(copier, "Twincast", true, TWINCAST)
            .id();
        let mut runner = scenario.build();
        runner.act(GameAction::PassPriority).unwrap();
        runner.cast(spell).commit();
        runner.act(GameAction::PassPriority).unwrap();
        runner.cast(twincast).target_object(spell).commit();
        while !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }) {
            let action = match runner.state().waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                _ => GameAction::KeepAllCopyTargets,
            };
            runner.act(action).unwrap();
        }
        let truth = || GameAction::ChooseOption {
            choice: "truth".to_string(),
        };
        runner.act(truth()).unwrap();
        for player in [copier, caster] {
            let mode = PriorityPassingMode::AutoPass;
            crate::game::engine::select_priority_passing_mode(runner.state_mut(), player, mode)
                .unwrap();
        }
        let (live, log) = record_steps(runner.state(), &[(caster, truth())]);
        assert_eq!(live.players[0].hand.len(), 2, "the copy resolved");
        assert!(matches!(
            &live.waiting_for,
            WaitingFor::VoteChoice { player, controller, ballots, .. }
                if *player == copier && *controller == caster && ballots.is_empty()
        ));
        let current = replay_at(runner.state(), &log, PLAYER_VOTE_FORMAT_VERSION);
        assert_eq!(current.unwrap(), live);
        let older = replay_at(runner.state(), &log, PLAYER_VOTE_FORMAT_VERSION - 1);
        assert!(matches!(older, Err(ReplayError::Desync { index: 0, .. })));
    }

    fn vote_prompt_recordings(runner: &GameRunner) -> [(GameState, ReplayLog); 2] {
        let initial = runner.state();
        let mut pass = ReplayLog::new(two_player_header(5));
        let (actor, action) = next_priority_pass(initial).unwrap();
        pass.push_action(actor, action);
        pass.format_version = Some(PLAYER_VOTE_FORMAT_VERSION - 1);
        let before = player_from(initial, pass)
            .seek(1)
            .expect("unaffected pass")
            .clone();
        let mut last = ReplayLog::new(two_player_header(5));
        let (actor, action) = next_priority_pass(&before).unwrap();
        last.push_action(actor, action);
        [resolve_all_with_a_boundary(runner), (before, last)]
    }

    fn assert_refused_at_version(player: &mut ReplayPlayer, version: u32) {
        let error = player.seek(1).expect_err("refused");
        assert!(
            matches!(&error, ReplayError::Desync { index: 0, message }
                if message.contains(&format!("version {version}"))),
            "{error:?}"
        );
    }

    /// The player with priority proposes to resolve the stack of `runner`, and the recording
    /// holds the other player's consent with the Resolve All boundary after it. Only a run
    /// without an auto-pass baseline takes one: the consent of a newer run resolves the stack
    /// itself, as an ordinary action.
    fn resolve_all_with_a_boundary(runner: &GameRunner) -> (GameState, ReplayLog) {
        let mut initial = runner.state().clone();
        assert_eq!(initial.stack.len(), 1);
        let requester = initial.priority_player;
        let responder = crate::game::topology::priority_pass_participants(&initial)
            .into_iter()
            .find(|p| {
                *p != crate::game::topology::priority_pass_representative(&initial, requester)
            })
            .expect("the other side");
        initial.auto_pass.insert(
            responder,
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
        let begin = GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        };
        apply(&mut initial, requester, begin).expect("begin Resolve All");
        let WaitingFor::ResolveAllConsent { epoch, .. } = initial.waiting_for else {
            panic!("expected consent prompt: {:?}", initial.waiting_for);
        };
        let run = initial.resolve_all_consent_run.as_mut();
        run.expect("the consent run").auto_pass_baseline = None;

        let mut log = ReplayLog::new(two_player_header(5));
        log.push_action(
            responder,
            GameAction::RespondResolveAllConsent {
                epoch,
                decision: ResolveAllConsentDecision::Grant,
            },
        );
        log.push_resolve_all_boundary(requester);
        (initial, log)
    }

    fn stacked_face_only_coin() -> GameState {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ral = scenario.add_planeswalker_from_oracle(
            PlayerId(0), "Ral Zarek", "Ral", 7,
            "+1: Tap target permanent, then untap another target permanent.\n−2: Ral Zarek deals 3 damage to any target.\n−7: Flip five coins. Take an extra turn after this one for each coin that comes up heads.",
        ).id();
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: ral,
                ability_index: 2,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("announce the face-only ultimate");
        assert_eq!(runner.state().stack.back().unwrap().source_id, ral);
        runner.state().clone()
    }

    fn assert_coin_replay_boundary(initial: &GameState, live: &GameState, mut log: ReplayLog) {
        let settlement_index = log.actions.last().unwrap().seq;
        log.format_version = Some(REPLAY_FORMAT_VERSION);
        let mut current = player_from(initial, log.clone());
        assert_eq!(current.seek(current.len()).unwrap(), live);

        // Format 12 read the faces as wins and losses. Later formats read them as faces, but
        // until `SIMULTANEOUS_FLIP_FORMAT_VERSION` they flipped Ral's five coins one at a time.
        for (version, reason) in [
            (FACE_ONLY_COIN_FORMAT_VERSION - 1, "face-only coin flip"),
            (FACE_ONLY_COIN_FORMAT_VERSION, "one at a time"),
            (SIMULTANEOUS_FLIP_FORMAT_VERSION - 1, "one at a time"),
        ] {
            log.format_version = Some(version);
            let mut old = player_from(initial, log.clone());
            assert!(!old.seek(settlement_index).unwrap().stack.is_empty());
            let error = old
                .seek(old.len())
                .expect_err("refuse the first changed settlement");
            assert!(
                matches!(
                    error,
                    ReplayError::Desync { index, ref message }
                        if index == settlement_index && message.contains(reason)
                ),
                "{version}: {error:?}"
            );
        }
    }

    /// CR 800.4a: three players. P0, who controls Krark's Thumb, flips for P1's Planar Chaos,
    /// and P1 concedes while P0 chooses a coin. An older engine left the run parked, so its
    /// recording is refused at the concession.
    #[test]
    fn older_replay_refuses_a_concession_at_a_parked_keep_choice() {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let db = shared_card_db();
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..2 {
            scenario.add_real_card(p0, "Forest", Zone::Battlefield, db);
        }
        scenario.add_real_card(p0, "Krark's Thumb", Zone::Battlefield, db);
        scenario.add_real_card(p1, "Planar Chaos", Zone::Battlefield, db);
        let bears = scenario.add_real_card(p0, "Grizzly Bears", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(bears).commit());
        for _ in 0..3 {
            runner.act(GameAction::PassPriority).expect("a legal pass");
        }
        let initial = runner.state().clone();
        assert!(
            matches!(initial.waiting_for, WaitingFor::CoinFlipKeepChoice { player, .. } if player == p0)
                && initial
                    .active_coin_flip_frame()
                    .is_some_and(|run| run.controller == p1),
            "reach guard: {:?}",
            initial.waiting_for
        );

        let mut log = ReplayLog::new(ReplayHeader {
            player_count: 3,
            ..two_player_header(initial.rng_seed)
        });
        log.push_action(p1, GameAction::Concede { player_id: p1 });
        let mut current = player_from(&initial, log.clone());
        let after = current.seek(1).expect("a current recording replays");
        assert!(after.game_end.is_none() && after.resolution_stack.is_empty());

        log.format_version = Some(SIMULTANEOUS_FLIP_FORMAT_VERSION - 1);
        let error = player_from(&initial, log)
            .seek(1)
            .expect_err("an older recording is refused at the concession");
        assert!(
            matches!(&error, ReplayError::Desync { index: 0, message }
                if message.contains(&format!("version {SIMULTANEOUS_FLIP_FORMAT_VERSION}"))),
            "{error:?}"
        );
    }

    /// CR 800.4a + CR 121.6b: Notion Thief makes the first card of P0's Divination P1's,
    /// and P1 concedes when their Abundance asks. P0 still draws the second card. An older
    /// engine dropped it, so its recording is refused there. P2, who is asked nothing, may
    /// concede in either.
    #[test]
    fn older_replay_refuses_a_concession_inside_another_players_draw() {
        let (p0, p1, p2) = (PlayerId(0), PlayerId(1), PlayerId(2));
        let db = shared_card_db();
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for player in [p0, p1, p2] {
            for _ in 0..3 {
                scenario.add_real_card(player, "Forest", Zone::Library, db);
            }
        }
        scenario.add_real_card(p1, "Notion Thief", Zone::Battlefield, db);
        scenario.add_real_card(p1, "Abundance", Zone::Battlefield, db);
        for _ in 0..3 {
            scenario.add_real_card(p0, "Island", Zone::Battlefield, db);
        }
        let divination = scenario.add_real_card(p0, "Divination", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(divination).commit());
        for _ in 0..3 {
            runner.act(GameAction::PassPriority).expect("a legal pass");
        }
        let asked = runner.state().clone();
        assert!(
            matches!(asked.waiting_for, WaitingFor::ReplacementChoice { player, .. } if player == p1),
            "reach guard: {:?}",
            asked.waiting_for
        );
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("P1 may use Abundance");
        let choosing = runner.state().clone();
        assert!(
            matches!(choosing.waiting_for, WaitingFor::NamedChoice { player, .. } if player == p1),
            "reach guard: {:?}",
            choosing.waiting_for
        );

        for initial in [&asked, &choosing] {
            let recording = |player_id, version| {
                let mut log = ReplayLog::new(ReplayHeader {
                    player_count: 3,
                    ..two_player_header(initial.rng_seed)
                });
                log.format_version = Some(version);
                log.push_action(player_id, GameAction::Concede { player_id });
                player_from(initial, log)
            };
            let mut current = recording(p1, REPLAY_FORMAT_VERSION);
            let after = current.seek(1).expect("a current recording replays");
            assert_eq!(after.players[0].hand.len(), 1, "P0 draws the second card");

            let before = SIMULTANEOUS_FLIP_FORMAT_VERSION - 1;
            let error = recording(p1, before)
                .seek(1)
                .expect_err("an older recording is refused at the concession");
            assert!(
                matches!(&error, ReplayError::Desync { index: 0, message }
                    if message.contains(&format!("version {SIMULTANEOUS_FLIP_FORMAT_VERSION}"))),
                "{error:?}"
            );
        }
        let mut log = ReplayLog::new(ReplayHeader {
            player_count: 3,
            ..two_player_header(choosing.rng_seed)
        });
        log.format_version = Some(SIMULTANEOUS_FLIP_FORMAT_VERSION - 1);
        log.push_action(p2, GameAction::Concede { player_id: p2 });
        player_from(&choosing, log)
            .seek(1)
            .expect("a bystander's concession replays");
    }

    /// P0's Traumatic Critique deals lethal damage to P1, Notion Thief gives P0's draws to P1,
    /// and Abundance asks P1 about each. P1 is still in the game until the spell has resolved
    /// (CR 704.4) and answers. Replay formats before 20 removed P1 at the first choice, so an
    /// older recording is refused at that step.
    #[test]
    fn older_replay_refuses_a_losing_players_choice_during_a_resolution() {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let db = shared_card_db();
        let game = |thief: bool| {
            let mut scenario = GameScenario::new_n_player(3, 42);
            scenario.at_phase(Phase::PreCombatMain);
            for player in 0..3 {
                for _ in 0..3 {
                    scenario.add_real_card(PlayerId(player), "Forest", Zone::Library, db);
                }
            }
            scenario.with_life(p1, 3);
            if thief {
                scenario.add_real_card(p1, "Notion Thief", Zone::Battlefield, db);
            }
            scenario.add_real_card(p1, "Abundance", Zone::Battlefield, db);
            for land in ["Island", "Mountain", "Forest", "Forest", "Forest"] {
                scenario.add_real_card(p0, land, Zone::Battlefield, db);
            }
            let critique = scenario.add_real_card(p0, "Traumatic Critique", Zone::Hand, db);
            let mut runner = scenario.build();
            drop(runner.cast(critique).x(3).target_player(p1).commit());
            for _ in 0..2 {
                runner.act(GameAction::PassPriority).expect("a legal pass");
            }
            runner.state().clone()
        };
        let replay = |initial: &GameState, version, discard: Option<GameAction>| {
            let last = initial
                .waiting_for
                .acting_player()
                .expect("a priority holder");
            let mut log = ReplayLog::new(ReplayHeader {
                player_count: 3,
                ..two_player_header(initial.rng_seed)
            });
            log.format_version = Some(version);
            log.push_action(last, GameAction::PassPriority);
            if let Some(discard) = discard {
                log.push_action(p0, discard);
            }
            let mut player = player_from(initial, log);
            player.seek(player.len()).cloned()
        };
        let before = RESOLUTION_LOSS_TIMING_FORMAT_VERSION - 1;

        let stolen = game(true);
        // P1 at 0 life is still in the game and is asked about the draw.
        let asks_p1 = |state: &GameState| {
            assert_eq!(state.waiting_for.acting_player(), Some(p1));
            assert_eq!(state.players[1].life, 0);
            assert!(!state.players[1].is_eliminated);
            assert!(state.resolving_stack_entry.is_some());
        };
        let mut live =
            replay(&stolen, REPLAY_FORMAT_VERSION, None).expect("a current recording replays");
        asks_p1(&live);
        // Once P1 has declined Abundance for both draws, the spell is done and P1 loses.
        for _ in 0..2 {
            asks_p1(&live);
            apply(&mut live, p1, GameAction::ChooseReplacement { index: 1 })
                .expect("P1 declines Abundance");
        }
        assert!(live.players[1].is_eliminated && live.game_end.is_none());
        assert!(live.resolving_stack_entry.is_none());
        assert_eq!(live.players[0].library.len(), 3, "P0's draws went to P1");
        let error = replay(&stolen, before, None).expect_err("an older recording is refused");
        assert!(
            matches!(&error, ReplayError::Desync { index: 0, message }
                if message.contains(&format!("version {RESOLUTION_LOSS_TIMING_FORMAT_VERSION}"))),
            "{error:?}"
        );

        // The same resolution inside a Resolve All batch.
        let mut asking = game(true);
        let mut last_grant = None;
        for player in 0..3 {
            asking.auto_pass.insert(
                PlayerId(player),
                AutoPassMode::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                },
            );
        }
        asking.priority_passes.clear();
        asking.priority_pass_count = 0;
        asking.priority_player = p0;
        asking.waiting_for = WaitingFor::Priority { player: p0 };
        apply(
            &mut asking,
            p0,
            GameAction::BeginResolveAll {
                max_resolutions: 0,
                scope: ResolveAllScope::Shared,
            },
        )
        .expect("begin Resolve All consent");
        // Construct the legacy Ready-latch path used by recorded atomic batches.
        asking
            .resolve_all_consent_run
            .as_mut()
            .expect("a consent run")
            .auto_pass_baseline = None;
        asking.auto_pass.remove(&p0);
        let mut live = asking.clone();
        while let WaitingFor::ResolveAllConsent { epoch, .. } = live.waiting_for {
            let player = live.waiting_for.acting_player().expect("a consenting seat");
            let grant = GameAction::RespondResolveAllConsent {
                epoch,
                decision: ResolveAllConsentDecision::Grant,
            };
            asking = live.clone();
            apply(&mut live, player, grant.clone()).expect("grant Resolve All consent");
            last_grant = Some((player, grant));
        }
        assert!(
            matches!(live.waiting_for, WaitingFor::ResolveAllReady { .. }),
            "reach guard: {:?}",
            live.waiting_for
        );
        let (player, grant) = last_grant.expect("reach guard: consent was asked");
        let batch = |version| {
            let mut log = ReplayLog::new(ReplayHeader {
                player_count: 3,
                ..two_player_header(asking.rng_seed)
            });
            log.format_version = Some(version);
            log.push_action(player, grant.clone());
            log.push_resolve_all_boundary(p0);
            player_from(&asking, log).seek(1).cloned()
        };
        let after = batch(REPLAY_FORMAT_VERSION).expect("a current batch replays");
        asks_p1(&after);
        let error = batch(before).expect_err("an older batch is refused");
        assert!(
            matches!(&error, ReplayError::Desync { index: 0, message }
                if message.contains(&format!("version {RESOLUTION_LOSS_TIMING_FORMAT_VERSION}"))),
            "{error:?}"
        );

        // A later object that resolves after a pass says nothing about the loss: doubled
        // combat damage, a loss, then a combat trigger.
        let replaced = GameEvent::ReplacementApplied {
            source_id: ObjectId(1),
            event_type: "DamageDone".to_owned(),
        };
        let lost = GameEvent::PlayerEliminated { player_id: p1 };
        let passed = GameEvent::PriorityPassed { player_id: p0 };
        let resolved = GameEvent::StackResolved {
            object_id: ObjectId(2),
            outcome: crate::types::events::StackResolutionOutcome::Resolved,
        };
        let board = GameState::new_two_player(1);
        for (events, inside) in [
            (vec![&replaced, &lost, &resolved], true),
            (vec![&replaced, &lost, &passed, &resolved], false),
            (vec![&replaced, &resolved, &lost, &passed, &resolved], false),
        ] {
            let events: Vec<_> = events.into_iter().cloned().collect();
            assert_eq!(
                loses_inside_a_substitute(&board, &events),
                inside,
                "{events:?}"
            );
        }

        // Without Notion Thief nothing is replaced: P1 loses once P0 has drawn two cards and
        // discarded one, in any format.
        let ordinary = game(false);
        let asked = replay(&ordinary, before, None).expect("the resolution replays");
        let WaitingFor::DiscardChoice { player, cards, .. } = &asked.waiting_for else {
            panic!("reach guard: {:?}", asked.waiting_for);
        };
        assert_eq!((*player, cards.len()), (p0, 2));
        let discard = GameAction::SelectCards {
            cards: cards[..1].to_vec(),
        };
        let after = replay(&ordinary, before, Some(discard)).expect("an ordinary loss replays");
        assert!(after.players[1].is_eliminated);
        assert_eq!(after.players[p0.0 as usize].hand.len(), 1);
    }

    fn settled_face_only_coins(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::CoinFlipped {
                        reading: Some(CoinFlipReading::FaceOnly { .. }),
                        ..
                    }
                )
            })
            .count()
    }

    #[test]
    fn older_replay_refuses_ordinary_face_only_coin_settlement_but_replays_its_prefix() {
        let initial = stacked_face_only_coin();
        let mut live = initial.clone();
        let mut log = ReplayLog::new(two_player_header(initial.rng_seed));
        for expected in [0, 5] {
            let (actor, action) = next_priority_pass(&live).unwrap();
            let result = apply(&mut live, actor, action.clone()).expect("pass applies");
            assert_eq!(settled_face_only_coins(&result.events), expected);
            log.push_action(actor, action);
        }
        assert!(live.stack.is_empty() && matches!(live.waiting_for, WaitingFor::Priority { .. }));
        assert_coin_replay_boundary(&initial, &live, log);
    }

    #[test]
    fn older_replay_refuses_face_only_coin_settlement_inside_resolve_all() {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut initial = stacked_face_only_coin();
        for player in [p0, p1] {
            initial.auto_pass.insert(
                player,
                AutoPassMode::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                },
            );
        }
        apply(
            &mut initial,
            p0,
            GameAction::BeginResolveAll {
                max_resolutions: 0,
                scope: ResolveAllScope::Shared,
            },
        )
        .expect("begin Resolve All consent");
        let WaitingFor::ResolveAllConsent { epoch, .. } = initial.waiting_for else {
            panic!("expect opponent consent before Resolve All");
        };
        // Construct the legacy Ready-latch path used by recorded atomic batches.
        initial
            .resolve_all_consent_run
            .as_mut()
            .unwrap()
            .auto_pass_baseline = None;
        initial.auto_pass.remove(&p0);

        let mut live = initial.clone();
        let mut log = ReplayLog::new(two_player_header(initial.rng_seed));
        let grant = GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        };
        let result = apply(&mut live, p1, grant.clone()).expect("grant Resolve All consent");
        assert_eq!(settled_face_only_coins(&result.events), 0);
        assert!(matches!(
            live.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
        log.push_action(p1, grant);
        let batch = resolve_all_ready_prefix(&mut live, p0).expect("Resolve All batch applies");
        assert_eq!(settled_face_only_coins(&batch.events), 5);
        assert!(live.stack.is_empty());
        log.push_resolve_all_boundary(p0);
        assert_coin_replay_boundary(&initial, &live, log);
    }

    #[test]
    fn replay_player_seeks_out_of_order_and_caches_correctly() {
        let header = two_player_header(42);
        let mut live = reconstruct_initial_state(&header, None, &ComboTable::default())
            .expect("deck_data is None, so reconstruction cannot fail");
        let mut log = ReplayLog::new(header);

        for _ in 0..6 {
            let Some((actor, action)) = next_priority_pass(&live) else {
                break;
            };
            apply(&mut live, actor, action.clone()).unwrap();
            log.push_action(actor, action);
        }
        let total = log.actions.len() as u32;
        assert!(total >= 3);

        let mut player = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect("deck_data is None, so load cannot fail");

        // Seek forward, then back, then forward again — exercises both the
        // checkpoint-cache hit path and the nearest-checkpoint replay path.
        let last = player.seek(total).unwrap().clone();
        let first = player.seek(0).unwrap().clone();
        let last_again = player.seek(total).unwrap().clone();

        assert_eq!(first.turn_number, 1);
        assert_eq!(last.waiting_for, last_again.waiting_for);
        assert_eq!(last.phase, last_again.phase);
    }

    #[test]
    fn reconstruct_initial_state_fails_loudly_without_card_database() {
        let mut header = two_player_header(13);
        header.deck_data = Some(crate::game::deck_loading::DeckList::default());

        let err = reconstruct_initial_state(&header, None, &ComboTable::default())
            .expect_err("deck_data present with no CardDatabase must error, not silently reconstruct empty libraries");
        assert!(matches!(err, ReplayError::MissingCardDatabase));

        // ReplayPlayer::load propagates the same failure.
        let log = ReplayLog::new(header);
        let load_err = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect_err("load must surface the same MissingCardDatabase failure");
        assert!(matches!(load_err, ReplayError::MissingCardDatabase));
    }

    #[test]
    fn sandbox_game_reconstruct_pre_seeds_debug_permitted_matching_initialize_game() {
        // `initialize_game` seeds `debug_permitted` for every seat when
        // `allow_debug_actions` is true. Without the parallel seeding in
        // `reconstruct_initial_state`, a replay that contains
        // `GrantDebugPermission` or `RevokeDebugPermission` actions (which
        // are recorded, unlike `Debug(_)` ones) applies them against an
        // empty set, producing a different permission state and desyncing
        // the reconstruction from the original game.
        let sandbox_config = FormatConfig::standard().with_sandbox();
        let header = ReplayHeader {
            accepted_registrations: None,
            format_config: sandbox_config,
            match_config: MatchConfig::default(),
            player_count: 2,
            first_player: Some(0),
            seed: 7,
            deck_data: None,
        };

        let state = reconstruct_initial_state(&header, None, &ComboTable::default())
            .expect("deck_data is None, so reconstruction cannot fail");

        // Both seats must be in debug_permitted, mirroring initialize_game.
        assert!(
            state.debug_mode,
            "sandbox reconstruct must have debug_mode = true, matching initialize_game"
        );
        assert!(
            state.debug_permitted.contains(&PlayerId(0)),
            "seat 0 must be in debug_permitted after sandbox reconstruction"
        );
        assert!(
            state.debug_permitted.contains(&PlayerId(1)),
            "seat 1 must be in debug_permitted after sandbox reconstruction"
        );

        // A non-sandbox game must leave debug_permitted empty.
        let non_sandbox_header = two_player_header(7);
        let non_sandbox =
            reconstruct_initial_state(&non_sandbox_header, None, &ComboTable::default())
                .expect("non-sandbox deck_data is None");
        assert!(
            non_sandbox.debug_permitted.is_empty(),
            "non-sandbox reconstruct must leave debug_permitted empty"
        );

        // Replaying a RevokeDebugPermission action against the correctly
        // pre-seeded state must produce the same permission set as the live
        // game — if the set were empty (the pre-fix bug), remove would be a
        // no-op and the reconstructed state would diverge.
        let mut live = reconstruct_initial_state(&header, None, &ComboTable::default()).unwrap();
        let mut log = ReplayLog::new(header.clone());

        apply(
            &mut live,
            PlayerId(0),
            GameAction::RevokeDebugPermission {
                player_id: PlayerId(1),
            },
        )
        .expect("host revoking P1 permission must be accepted in a sandbox game");
        log.push_action(
            PlayerId(0),
            GameAction::RevokeDebugPermission {
                player_id: PlayerId(1),
            },
        );
        assert!(
            live.debug_permitted.contains(&PlayerId(0)),
            "host must still be in debug_permitted after revoking P1"
        );
        assert!(
            !live.debug_permitted.contains(&PlayerId(1)),
            "P1 must be removed from debug_permitted after revoke"
        );

        // Reconstruct to the same point via replay.
        let mut player = ReplayPlayer::load(log, None, &ComboTable::default()).unwrap();
        let replayed = player.seek(1).unwrap();
        assert_eq!(
            replayed.debug_permitted, live.debug_permitted,
            "replayed debug_permitted must match live game after RevokeDebugPermission"
        );
    }

    #[test]
    fn replay_player_seek_clamps_to_length_and_handles_empty_log() {
        let header = two_player_header(7);
        let log = ReplayLog::new(header);
        let mut player = ReplayPlayer::load(log, None, &ComboTable::default())
            .expect("deck_data is None, so load cannot fail");

        assert_eq!(player.len(), 0);
        assert!(player.is_empty());

        // Seeking past the end of an empty log clamps to 0, not an error.
        let state = player
            .seek(50)
            .expect("empty log still has the initial state");
        assert_eq!(state.turn_number, 1);
    }

    /// A recording of an unblocked printed attacker (a 1/1 Fencing Ace with double
    /// strike, or a vanilla 2/2 Grizzly Bears), driven action by action until
    /// `stop` holds, returning `(initial state, recorded log, live state)`; `no_mercy`
    /// gives the defender No Mercy. Every
    /// action is applied to the live state and recorded with its actor, so the
    /// log is what a writer produces and the live state is what it must replay to.
    fn combat_recording(
        double_strike: bool,
        no_mercy: bool,
        format_version: u32,
        stop: impl Fn(&GameState) -> bool,
    ) -> (GameState, ReplayLog, GameState) {
        use crate::game::combat::AttackTarget;
        use crate::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        if no_mercy {
            scenario
                .add_creature_from_oracle(
                    P1,
                    "No Mercy",
                    0,
                    0,
                    "Whenever a creature deals damage to you, destroy it.",
                )
                .as_enchantment();
        }
        let attacker = {
            if double_strike {
                let mut builder = scenario.add_creature(P0, "Fencing Ace", 1, 1);
                builder.double_strike();
                builder.id()
            } else {
                scenario.add_creature(P0, "Grizzly Bears", 2, 2).id()
            }
        };
        let initial = scenario.build().state().clone();

        let mut log = ReplayLog::new(two_player_header(1));
        log.format_version = Some(format_version);
        let mut live = initial.clone();
        for _ in 0..32 {
            if stop(&live) {
                return (initial, log, live);
            }
            let (actor, action) = match live.waiting_for.clone() {
                WaitingFor::Priority { player } => (player, GameAction::PassPriority),
                WaitingFor::DeclareAttackers { player, .. } => (
                    player,
                    GameAction::DeclareAttackers {
                        attacks: vec![(attacker, AttackTarget::Player(P1))],
                        bands: vec![],
                    },
                ),
                WaitingFor::DeclareBlockers { player, .. } => (
                    player,
                    GameAction::DeclareBlockers {
                        assignments: vec![],
                    },
                ),
                other => panic!("unexpected decision while recording the combat: {other:?}"),
            };
            apply(&mut live, actor, action.clone()).expect("the live action applies");
            log.push_action(actor, action);
        }
        panic!("the combat did not reach the wanted state within the action budget");
    }

    fn player_from(initial: &GameState, log: ReplayLog) -> ReplayPlayer {
        let mut checkpoints = BTreeMap::new();
        checkpoints.insert(0, initial.clone());
        ReplayPlayer {
            log,
            checkpoints,
            scratch: None,
        }
    }

    fn first_step_window(state: &GameState) -> bool {
        matches!(state.waiting_for, WaitingFor::Priority { .. })
            && crate::game::combat_damage::between_combat_damage_steps(state)
    }

    fn defender_life(state: &GameState) -> i32 {
        state.players[1].life
    }

    /// CR 510.3 + CR 510.4: a version-4 recording of a double striker's combat
    /// dealt both hits in the action that completed the first step. The current
    /// engine stops in the window after the first hit, so replaying that action
    /// would silently end one hit earlier (19 life instead of 18): it is
    /// rejected explicitly instead, at the action that reaches the window.
    #[test]
    fn pre_window_recording_of_a_double_strike_combat_is_rejected() {
        let (initial, log, live) = combat_recording(true, false, 4, first_step_window);
        assert_eq!(defender_life(&live), 19, "the first hit has landed");
        let last = log.actions.len() as u32;

        let mut player = player_from(&initial, log);
        player
            .seek(last - 1)
            .expect("everything before the window still replays");
        let error = player
            .seek(last)
            .expect_err("the action that reaches the window cannot be reproduced");
        assert!(matches!(
            error,
            ReplayError::Desync { index, ref message }
                if index == last - 1 && message.contains("CR 510.3")
        ));
    }

    /// The same recording at the current version replays exactly: the writer
    /// recorded the window, so the replay stops in it as the live game did.
    #[test]
    fn current_recording_of_a_double_strike_combat_replays_to_the_window() {
        let (initial, log, live) =
            combat_recording(true, false, REPLAY_FORMAT_VERSION, first_step_window);
        let last = log.actions.len() as u32;

        let mut player = player_from(&initial, log);
        let replayed = player.seek(last).expect("a current recording replays");
        assert_eq!(defender_life(replayed), 19);
        assert_eq!(replayed, &live);
    }

    /// Control: a pre-window recording without first or double strike has one
    /// combat damage step and no window, so it keeps replaying.
    #[test]
    fn pre_window_recording_without_first_strike_keeps_replaying() {
        let (initial, log, live) = combat_recording(false, false, 4, |state| {
            matches!(state.waiting_for, WaitingFor::Priority { .. })
                && state
                    .combat
                    .as_ref()
                    .is_some_and(|combat| combat.regular_damage_done)
        });
        assert_eq!(defender_life(&live), 18, "the single hit has landed");
        let last = log.actions.len() as u32;

        let mut player = player_from(&initial, log);
        let replayed = player.seek(last).expect("a one-step combat replays");
        assert_eq!(defender_life(replayed), 18);
    }

    /// Passes priority on the live state and records it, until the regular
    /// combat damage step has been dealt.
    fn record_passes_through_the_regular_step(live: &mut GameState, log: &mut ReplayLog) {
        for _ in 0..8 {
            if live
                .combat
                .as_ref()
                .is_some_and(|combat| combat.regular_damage_done)
            {
                return;
            }
            let WaitingFor::Priority { player } = live.waiting_for else {
                panic!("expected a priority window, got {:?}", live.waiting_for);
            };
            apply(live, player, GameAction::PassPriority).expect("the pass applies");
            log.push_action(player, GameAction::PassPriority);
        }
        panic!("the regular combat damage step was not reached within the pass budget");
    }

    /// #692 control: a pre-window recording whose first-strike step left a
    /// trigger on the stack (No Mercy) already had that window, so it keeps
    /// replaying — through the pass that resolves the trigger and leaves an empty
    /// stack in the window, which is only safe because the first step was
    /// complete before that action began.
    #[test]
    fn pre_window_recording_with_a_first_strike_trigger_keeps_replaying() {
        let (initial, mut log, mut live) = combat_recording(true, true, 4, first_step_window);
        let window = log.actions.len() as u32;
        record_passes_through_the_regular_step(&mut live, &mut log);
        let last = log.actions.len() as u32;
        assert!(last > window, "the recording continues past the window");

        let mut player = player_from(&initial, log);
        let replayed = player
            .seek(last)
            .expect("a recording that already had the window keeps replaying");
        assert_eq!(replayed, &live);
    }

    /// A replay that resumes from a checkpoint cached inside the window reads
    /// `first_strike_done` from that checkpoint, so the first action after it is
    /// not mistaken for the one that completed the first step.
    #[test]
    fn replay_resumed_from_a_checkpoint_inside_the_window_is_not_rejected() {
        let (initial, mut log, mut live) = combat_recording(true, true, 4, first_step_window);
        let window = log.actions.len() as u32;
        record_passes_through_the_regular_step(&mut live, &mut log);
        let last = log.actions.len() as u32;

        let mut player = player_from(&initial, log);
        let in_window = player.seek(window).expect("the window replays").clone();
        player.checkpoints.insert(window, in_window);
        let replayed = player
            .seek(last)
            .expect("resuming from the window checkpoint replays");
        assert_eq!(replayed, &live);
    }
    #[test]
    fn saved_pump_checkpoint_replays_recorded_passes_for_the_same_bear_occurrence() {
        use crate::game::{
            scenario::{GameScenario, P0, P1},
            scenario_db::GameScenarioDbExt,
        };
        use crate::types::{game_state::PersistedGameState, mana::ManaColor};
        // Giant Growth: "Target creature gets +3/+3 until end of turn."
        let db = CardDatabase::from_integration_fixture().unwrap();
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, &db);
        s.add_basic_land(P0, ManaColor::Green);
        let mut runner = s.build();
        runner.cast(growth).target_object(bear).commit();
        let bytes =
            serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
        let checkpoint = serde_json::from_slice::<PersistedGameState>(&bytes)
            .unwrap()
            .into_game_state()
            .unwrap();
        let epoch = checkpoint.objects[&bear].incarnation;
        let mut log = ReplayLog::new(two_player_header(42));
        let mut live = checkpoint.clone();
        let mut events = Vec::new();
        for actor in [P0, P1] {
            log.push_action(actor, GameAction::PassPriority);
            events.extend(
                apply(&mut live, actor, GameAction::PassPriority)
                    .unwrap()
                    .events,
            );
        }
        let glows = |events: &[GameEvent]| {
            events
                .iter()
                .map(|e| serde_json::to_value(e).unwrap())
                .filter(|e| e["data"]["kind"] == "BoundaryPresentation")
                .collect::<Vec<_>>()
        };
        assert_eq!(
            glows(&events),
            vec![serde_json::json!({"type":"PowerToughnessChanged","data":{
                "object_id":bear,"incarnation":epoch,"kind":"BoundaryPresentation",
                "power":5,"toughness":5,"power_delta":3,"toughness_delta":3
            }})]
        );
        let mut replay = ReplayPlayer::load(log, None, &ComboTable::default()).unwrap();
        replay.checkpoints.insert(0, checkpoint);
        let action = replay.action_at_for_viewer(1, Some(PlayerId(0))).unwrap();
        let mut before = replay.seek(1).unwrap().clone();
        let batch = apply(&mut before, action.actor, action.action).unwrap();
        assert_eq!(glows(&batch.events), glows(&events));
        let after = replay.seek(2).unwrap();
        assert_eq!(
            (
                after.objects[&bear].incarnation,
                after.objects[&bear].power(Reader::Outside),
                after.objects[&bear].toughness(Reader::Outside)
            ),
            (epoch, Some(5), Some(5))
        );
        assert!(after.stack.is_empty());
        assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
    }

    // Replay format 12: explore completion (`EXPLORE_COMPLETION_FORMAT_VERSION`).
    // Every card below is built from its verbatim Oracle text.

    /// A printed creature: name, power, toughness and verbatim Oracle text.
    type OracleCreature = (&'static str, i32, i32, &'static str);

    const WILDGROWTH_WALKER: OracleCreature = (
        "Wildgrowth Walker",
        1,
        3,
        "Whenever a creature you control explores, put a +1/+1 counter on this creature and you \
         gain 3 life.",
    );
    const TOPOGRAPHY_TRACKER: OracleCreature = (
        "Topography Tracker",
        2,
        2,
        "When this creature enters, create a Map token. (It's an artifact with \"{1}, {T}, \
         Sacrifice this token: Target creature you control explores. Activate only as a \
         sorcery.\")\nIf a creature you control would explore, instead it explores, then it \
         explores again.",
    );
    const ENDURING_SCALELORD: OracleCreature = (
        "Enduring Scalelord",
        4,
        4,
        "Flying\nWhenever one or more +1/+1 counters are put on another creature you control, \
         you may put a +1/+1 counter on this creature.",
    );
    const NICANZIL_CURRENT_CONDUCTOR: OracleCreature = (
        "Nicanzil, Current Conductor",
        2,
        3,
        "Whenever a creature you control explores a land card, you may put a land card from your \
         hand onto the battlefield tapped.\nWhenever a creature you control explores a nonland \
         card, put a +1/+1 counter on Nicanzil.",
    );
    const MERFOLK_BRANCHWALKER: OracleCreature = (
        "Merfolk Branchwalker",
        2,
        1,
        "When this creature enters, it explores. (Reveal the top card of your library. Put that \
         card into your hand if it's a land. Otherwise, put a +1/+1 counter on this creature, \
         then put the card back or put it into your graveyard.)",
    );
    const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card \
         or token would be put into a graveyard from anywhere, exile it instead.";
    const LEYLINE_OF_THE_VOID: &str = "If this card is in your opening hand, you may begin the \
         game with it on the battlefield.\nIf a card would be put into an opponent's graveyard \
         from anywhere, exile it instead.";
    const CACKLING_COUNTERPART: &str = "Create a token that's a copy of target creature you \
         control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its \
         flashback cost. Then exile it.)";
    const UNSUMMON: &str = "Return target creature to its owner's hand.";
    const BRIBERY: &str = "Search target opponent's library for a creature card and put that \
         card onto the battlefield under your control. Then that player shuffles.";
    const CLOUDSHIFT: &str =
        "Exile target creature you control, then return that card to the battlefield under your \
         control.";
    /// The front face of Twists and Turns // Mycoid Maze.
    const TWISTS_AND_TURNS: &str = "If a creature you control would explore, instead you scry \
         1, then that creature explores.\nWhen this enchantment enters, target creature you \
         control explores.\nWhen a land you control enters, if you control seven or more lands, \
         transform this enchantment.";

    /// A card staged in P0's library. Grizzly Bears (no rules text), Lightning
    /// Bolt and Giant Growth are nonland revealed cards; only their card type
    /// matters to an explore.
    #[derive(Clone, Copy)]
    enum LibraryCard {
        Forest,
        GrizzlyBears,
        LightningBolt,
        GiantGrowth,
    }

    /// How each explore prompt is answered: keep the revealed card on top, or
    /// put it into the graveyard.
    #[derive(Clone, Copy)]
    enum DigAnswer {
        PutBack,
        Graveyard,
    }

    /// Whether P1 controls graveyard-redirecting permanents: none, or Rest in
    /// Peace and Leyline of the Void.
    #[derive(Clone, Copy)]
    enum GraveyardRedirects {
        Absent,
        RestInPeaceAndLeyline,
    }

    /// How many explores the redirected Scalelord fixture performs: one, or two
    /// with Topography Tracker doubling it.
    #[derive(Clone, Copy)]
    enum Explores {
        Once,
        TwiceUnderTracker,
    }

    /// One recorded step: the live state it began from, the authoritative
    /// events its `apply` returned, and the live state it left.
    struct ExploreStep {
        seq: u32,
        before: GameState,
        events: Vec<GameEvent>,
        after: GameState,
    }

    /// A recording made the way a writer makes one: every action is applied to
    /// the live game and pushed with its actor.
    struct ExploreRecording {
        initial: GameState,
        log: ReplayLog,
        live: GameState,
        steps: Vec<ExploreStep>,
    }

    impl ExploreRecording {
        fn new(initial: GameState) -> Self {
            Self {
                live: initial.clone(),
                log: ReplayLog::new(two_player_header(1)),
                initial,
                steps: Vec::new(),
            }
        }

        fn record(&mut self, actor: PlayerId, action: GameAction) {
            let before = self.live.clone();
            let result =
                apply(&mut self.live, actor, action.clone()).expect("the live action applies");
            let seq = self.log.actions.len() as u32;
            self.log.push_action(actor, action);
            self.steps.push(ExploreStep {
                seq,
                before,
                events: result.events,
                after: self.live.clone(),
            });
        }

        /// Answers each decision the plain way (pass, identity trigger order,
        /// `dig`, the first replacement, keep scried cards on top, decline an
        /// optional instruction) until
        /// `stop` holds or the stack is empty under priority.
        fn drive(&mut self, dig: DigAnswer, stop: impl Fn(&GameState) -> bool) {
            for _ in 0..64 {
                if stop(&self.live) {
                    return;
                }
                let (actor, action) = match self.live.waiting_for.clone() {
                    WaitingFor::Priority { .. }
                        if self.live.stack.is_empty()
                            && self.live.resolving_stack_entry.is_none() =>
                    {
                        return;
                    }
                    WaitingFor::Priority { player } => (player, GameAction::PassPriority),
                    WaitingFor::OrderTriggers {
                        player, triggers, ..
                    } => (
                        player,
                        GameAction::OrderTriggers {
                            order: (0..triggers.len()).collect(),
                        },
                    ),
                    WaitingFor::DigChoice { player, cards, .. } => (
                        player,
                        GameAction::SelectCards {
                            cards: match dig {
                                DigAnswer::PutBack => cards,
                                DigAnswer::Graveyard => vec![],
                            },
                        },
                    ),
                    WaitingFor::ReplacementChoice { player, .. } => {
                        (player, GameAction::ChooseReplacement { index: 0 })
                    }
                    WaitingFor::ScryChoice { player, cards } => {
                        (player, GameAction::SelectCards { cards })
                    }
                    WaitingFor::OptionalEffectChoice { player, .. } => {
                        (player, GameAction::DecideOptionalEffect { accept: false })
                    }
                    other => panic!("unexpected decision while recording: {other:?}"),
                };
                self.record(actor, action);
            }
            panic!("the recording did not settle within the action budget");
        }

        fn settle(&mut self, dig: DigAnswer) {
            self.drive(dig, |_| false);
        }

        /// Reach-guard: the first recorded step whose live result carries `what`.
        fn first_step(&self, what: &str, carries: impl Fn(&ExploreStep) -> bool) -> &ExploreStep {
            self.steps
                .iter()
                .find(|step| carries(step))
                .unwrap_or_else(|| panic!("reach: no recorded step carries {what}"))
        }

        fn player(&self, format_version: u32) -> ReplayPlayer {
            let mut log = self.log.clone();
            log.format_version = Some(format_version);
            player_from(&self.initial, log)
        }

        fn len(&self) -> u32 {
            self.log.actions.len() as u32
        }

        fn assert_replays(&self, format_version: u32) {
            let mut player = self.player(format_version);
            let replayed = player
                .seek(self.len())
                .unwrap_or_else(|error| panic!("format {format_version} replays: {error:?}"));
            assert_eq!(replayed, &self.live);
        }

        /// A format 11 stamp is rejected at `seq`, naming version 12; every step
        /// before it still replays.
        fn assert_rejected_at(&self, seq: u32) {
            let mut player = self.player(11);
            player
                .seek(seq)
                .expect("every step before the marker step replays");
            let error = player
                .seek(self.len())
                .expect_err("the marker step is rejected");
            assert!(
                matches!(
                    error,
                    ReplayError::Desync { index, ref message }
                        if index == seq && message.contains("replay format version 12")
                ),
                "{error:?}"
            );
        }
    }

    /// `(explore-kind EffectResolved count, Explored count)` in a step's events.
    fn explore_counts(events: &[GameEvent]) -> (usize, usize) {
        let completions = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Explore,
                        ..
                    }
                )
            })
            .count();
        let explored = events
            .iter()
            .filter(|event| matches!(event, GameEvent::Explored { .. }))
            .count();
        (completions, explored)
    }

    fn explore_prompt_open(state: &GameState) -> bool {
        matches!(
            state.waiting_for,
            WaitingFor::DigChoice {
                explore_completion: Some(_),
                ..
            }
        )
    }

    fn plus_one_counters(state: &GameState, id: ObjectId) -> u32 {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&crate::types::counter::CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    }

    /// P0's `creatures` on the battlefield, Merfolk Branchwalker in P0's hand
    /// (its mana cost zeroed: payment is not under test), and `library` on top
    /// of P0's library, first card on top. `redirects` says whether P1 controls
    /// Rest in Peace and Leyline of the Void. Returns the board and the
    /// creatures' ids.
    fn branchwalker_board(
        mut scenario: GameScenario,
        creatures: &[OracleCreature],
        library: &[LibraryCard],
        redirects: GraveyardRedirects,
    ) -> (GameState, ObjectId, Vec<ObjectId>) {
        use crate::game::scenario::{P0, P1};
        use crate::types::mana::ManaCost;

        scenario.at_phase(Phase::PreCombatMain);
        let ids = creatures
            .iter()
            .map(|&(name, power, toughness, oracle)| {
                scenario
                    .add_creature_from_oracle(P0, name, power, toughness, oracle)
                    .id()
            })
            .collect();
        match redirects {
            GraveyardRedirects::Absent => {}
            GraveyardRedirects::RestInPeaceAndLeyline => {
                scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
                scenario.add_enchantment_from_oracle(
                    P1,
                    "Leyline of the Void",
                    LEYLINE_OF_THE_VOID,
                );
            }
        }
        for card in library.iter().rev() {
            match card {
                LibraryCard::Forest => scenario.add_land_to_library_top(P0, "Forest").id(),
                LibraryCard::GrizzlyBears => scenario
                    .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
                    .id(),
                LibraryCard::LightningBolt => scenario
                    .add_spell_to_library_top(P0, "Lightning Bolt", true)
                    .id(),
                LibraryCard::GiantGrowth => scenario
                    .add_spell_to_library_top(P0, "Giant Growth", true)
                    .id(),
            };
        }
        let (name, power, toughness, oracle) = MERFOLK_BRANCHWALKER;
        let branchwalker = scenario
            .add_creature_to_hand_from_oracle(P0, name, power, toughness, oracle)
            .with_mana_cost(ManaCost::zero())
            .id();
        (scenario.build().state().clone(), branchwalker, ids)
    }

    /// Starts a recording on `initial` with P0 casting Merfolk Branchwalker.
    fn cast_branchwalker(initial: GameState, branchwalker: ObjectId) -> ExploreRecording {
        let mut recording = ExploreRecording::new(initial);
        let card_id = recording.live.objects[&branchwalker].card_id;
        recording.record(
            PlayerId(0),
            GameAction::CastSpell {
                object_id: branchwalker,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        );
        recording
    }

    /// A two-player recording of Merfolk Branchwalker's explore, settled.
    fn branchwalker_recording(
        creatures: &[OracleCreature],
        library: &[LibraryCard],
        redirects: GraveyardRedirects,
        dig: DigAnswer,
    ) -> (ExploreRecording, Vec<ObjectId>) {
        let (initial, branchwalker, ids) =
            branchwalker_board(GameScenario::new(), creatures, library, redirects);
        let mut recording = cast_branchwalker(initial, branchwalker);
        recording.settle(dig);
        (recording, ids)
    }

    /// V1: Wildgrowth Walker and Topography Tracker, Grizzly Bears on top, each
    /// explore putting it back.
    fn walker_tracker_nonland_recording() -> (ExploreRecording, Vec<ObjectId>) {
        branchwalker_recording(
            &[WILDGROWTH_WALKER, TOPOGRAPHY_TRACKER],
            &[LibraryCard::GrizzlyBears],
            GraveyardRedirects::Absent,
            DigAnswer::PutBack,
        )
    }

    /// V2: V1 without an explore observer.
    fn tracker_nonland_recording() -> ExploreRecording {
        branchwalker_recording(
            &[TOPOGRAPHY_TRACKER],
            &[LibraryCard::GrizzlyBears],
            GraveyardRedirects::Absent,
            DigAnswer::PutBack,
        )
        .0
    }

    /// V3: Wildgrowth Walker, a Forest on top, no replacement.
    fn walker_land_recording() -> (ExploreRecording, Vec<ObjectId>) {
        branchwalker_recording(
            &[WILDGROWTH_WALKER],
            &[LibraryCard::Forest],
            GraveyardRedirects::Absent,
            DigAnswer::PutBack,
        )
    }

    /// Reality Ripple {1}{U} Instant — verbatim Oracle text.
    const REALITY_RIPPLE: &str = "Target artifact, creature, or land phases out. (While it's \
         phased out, it's treated as though it doesn't exist. It phases in before its controller \
         untaps during their next untap step.)";

    /// Whether P1 phases the exploring Branchwalker out with Reality Ripple
    /// while its "it explores" trigger waits on the stack.
    #[derive(Clone, Copy)]
    enum ExplorerPhasing {
        RealityRippleInResponse,
        Untouched,
    }

    /// V3 with `phasing`: Wildgrowth Walker and Merfolk Branchwalker revealing
    /// a Forest; for `RealityRippleInResponse`, P1 (Reality Ripple at zero
    /// cost) casts it on Branchwalker in response to its ETB trigger. Returns
    /// the recording, Branchwalker and Walker.
    fn walker_land_recording_with_phasing(
        phasing: ExplorerPhasing,
    ) -> (ExploreRecording, ObjectId, ObjectId) {
        use crate::game::scenario::P1;
        use crate::types::mana::ManaCost;

        let mut scenario = GameScenario::new();
        let ripple = match phasing {
            ExplorerPhasing::RealityRippleInResponse => Some(
                scenario
                    .add_spell_to_hand_from_oracle(P1, "Reality Ripple", true, REALITY_RIPPLE)
                    .with_mana_cost(ManaCost::zero())
                    .id(),
            ),
            ExplorerPhasing::Untouched => None,
        };
        let (initial, branchwalker, ids) = branchwalker_board(
            scenario,
            &[WILDGROWTH_WALKER],
            &[LibraryCard::Forest],
            GraveyardRedirects::Absent,
        );
        let mut recording = cast_branchwalker(initial, branchwalker);
        if let Some(ripple) = ripple {
            recording.drive(DigAnswer::PutBack, |state| {
                matches!(
                    state.waiting_for,
                    WaitingFor::Priority {
                        player: PlayerId(1)
                    }
                ) && state.stack.iter().any(|entry| {
                    entry.source_id == branchwalker
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                })
            });
            let card_id = recording.live.objects[&ripple].card_id;
            recording.record(
                PlayerId(1),
                GameAction::CastSpell {
                    object_id: ripple,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                },
            );
            if let WaitingFor::TargetSelection { player, .. } = recording.live.waiting_for {
                recording.record(
                    player,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(branchwalker)),
                    },
                );
            }
        }
        recording.settle(DigAnswer::PutBack);
        (recording, branchwalker, ids[0])
    }

    /// The `Explored` snapshot a step's events carry.
    fn explored_snapshot(step: &ExploreStep) -> &EventObjectSnapshot {
        step.events
            .iter()
            .find_map(|event| match event {
                GameEvent::Explored {
                    explorer: Some(snapshot),
                    revealed: Some(crate::types::triggers::ExploredCard::Land),
                } => Some(snapshot.as_ref()),
                _ => None,
            })
            .expect("the step publishes a land explore with its explorer's snapshot")
    }

    /// Whether `source` has a triggered ability on the stack or waiting to be
    /// put there.
    fn trigger_pending_from(state: &GameState, source: ObjectId) -> bool {
        state.stack.iter().any(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }) || state
            .deferred_triggers
            .iter()
            .any(|deferred| deferred.pending.source_id == source)
    }

    /// F1 (CR 701.44b + CR 603.10 + CR 702.26b + CR 702.26d): Reality Ripple
    /// phases the exploring Branchwalker out while its trigger waits. The
    /// explore still happens (the Forest goes to hand), but immediately after
    /// it the explorer is treated as though it does not exist, so Wildgrowth
    /// Walker's "Whenever a creature you control explores" does not trigger —
    /// the reading the format 11 writer recorded (its matcher rejected the
    /// phased-out object). The recording reproduces that trigger state.
    #[test]
    fn a_format_11_phased_out_explorer_with_walker_replays() {
        let (recording, branchwalker, walker) =
            walker_land_recording_with_phasing(ExplorerPhasing::RealityRippleInResponse);
        let marker = recording.first_step("Branchwalker's explore", |step| {
            explore_counts(&step.events) == (1, 1)
        });
        let explorer = &marker.after.objects[&branchwalker];
        assert_eq!(explorer.zone, Zone::Battlefield, "reach: not departed");
        assert!(explorer.is_phased_out(), "reach: Reality Ripple resolved");
        let snapshot = explored_snapshot(marker);
        assert_eq!(snapshot.identity.object_id, branchwalker);
        assert_eq!(
            explore_observers(&marker.before),
            ExploreObservers::Unqualified,
            "the guard's observer gate is open"
        );
        assert!(explorer_unchanged(&marker.after, snapshot), "M2 is silent");
        assert!(
            !trigger_pending_from(&marker.after, walker),
            "no Wildgrowth Walker trigger off a phased-out explorer"
        );
        let forest = marker.after.players[0]
            .hand
            .iter()
            .find(|id| marker.after.objects[id].name == "Forest");
        assert!(forest.is_some(), "the revealed Forest went to P0's hand");
        assert_eq!(plus_one_counters(&recording.live, walker), 0);
        assert_eq!(
            recording.live.players[0].life,
            recording.initial.players[0].life
        );

        recording.assert_replays(11);
    }

    /// F1 paired positive: the same board without Reality Ripple still
    /// replays, and Walker triggers once.
    #[test]
    fn a_format_11_same_board_without_reality_ripple_replays() {
        let (recording, branchwalker, walker) =
            walker_land_recording_with_phasing(ExplorerPhasing::Untouched);
        let marker = recording.first_step("Branchwalker's explore", |step| {
            explore_counts(&step.events) == (1, 1)
        });
        let snapshot = explored_snapshot(marker);
        assert_eq!(snapshot.identity.object_id, branchwalker);
        assert!(explorer_unchanged(&marker.after, snapshot));
        assert!(trigger_pending_from(&marker.after, walker));
        assert_eq!(plus_one_counters(&recording.live, walker), 1);
        assert_eq!(
            recording.live.players[0].life - recording.initial.players[0].life,
            3
        );

        recording.assert_replays(11);
    }

    /// Hardened Scales {G} Enchantment — verbatim Oracle text.
    const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature \
         you control, that many plus one +1/+1 counters are put on it instead.";
    /// Branching Evolution {2}{G} Enchantment — verbatim Oracle text.
    const BRANCHING_EVOLUTION: &str = "If one or more +1/+1 counters would be put on a creature \
         you control, twice that many +1/+1 counters are put on that creature instead.";

    /// Which +1/+1 counter replacements P0 controls.
    #[derive(Clone, Copy)]
    enum CounterReplacements {
        HardenedScales,
        HardenedScalesAndBranchingEvolution,
    }

    /// No observer, Grizzly Bears on top (put back), and `replacements` under
    /// P0. Returns the recording and Branchwalker.
    fn scales_nonland_recording(replacements: CounterReplacements) -> (ExploreRecording, ObjectId) {
        use crate::game::scenario::P0;

        let mut scenario = GameScenario::new();
        scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
        match replacements {
            CounterReplacements::HardenedScales => {}
            CounterReplacements::HardenedScalesAndBranchingEvolution => {
                scenario.add_enchantment_from_oracle(
                    P0,
                    "Branching Evolution",
                    BRANCHING_EVOLUTION,
                );
            }
        }
        let (initial, branchwalker, _) = branchwalker_board(
            scenario,
            &[],
            &[LibraryCard::GrizzlyBears],
            GraveyardRedirects::Absent,
        );
        let mut recording = cast_branchwalker(initial, branchwalker);
        recording.settle(DigAnswer::PutBack);
        (recording, branchwalker)
    }

    /// F3 (CR 616.1 + CR 701.44b): with Hardened Scales and Branching
    /// Evolution, the explore's +1/+1 counter now waits for their order before
    /// the revealed card is dealt with; the format 11 writer dropped that
    /// counter and opened the disposition prompt at the reveal. M10 rejects the
    /// step that opens the order choice, with or without an observer.
    #[test]
    fn a_format_11_explore_counter_order_choice_is_rejected() {
        let (recording, branchwalker) =
            scales_nonland_recording(CounterReplacements::HardenedScalesAndBranchingEvolution);
        let marker = recording.first_step("the explore counter's order choice", |step| {
            explore_counter_choice_open(&step.after)
        });
        assert!(
            marker
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::CardsRevealed { .. })),
            "reach: the step reveals the Bears"
        );
        assert_eq!(explore_counts(&marker.events), (0, 0));
        assert_eq!(explore_observers(&marker.before), ExploreObservers::Absent);
        assert_eq!(plus_one_counters(&recording.live, branchwalker), 4);

        recording.assert_rejected_at(marker.seq);
        let mut player = recording.player(11);
        let error = player.seek(recording.len()).expect_err("rejected");
        assert!(
            matches!(
                &error,
                ReplayError::Desync { message, .. } if message.contains("replacement effects modify")
                    && message.contains("order")
            ),
            "{error:?}"
        );
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// F3 paired negative: with Hardened Scales alone no order is asked, so the
    /// format 11 recording replays.
    #[test]
    fn a_format_11_explore_with_one_counter_replacement_replays() {
        let (recording, branchwalker) =
            scales_nonland_recording(CounterReplacements::HardenedScales);
        assert_eq!(plus_one_counters(&recording.live, branchwalker), 2);
        assert!(recording
            .steps
            .iter()
            .all(|step| !explore_counter_choice_open(&step.after)));
        recording.assert_replays(11);
    }

    /// V4: Wildgrowth Walker and Topography Tracker, a Forest on a Forest.
    fn walker_tracker_land_recording() -> ExploreRecording {
        branchwalker_recording(
            &[WILDGROWTH_WALKER, TOPOGRAPHY_TRACKER],
            &[LibraryCard::Forest, LibraryCard::Forest],
            GraveyardRedirects::Absent,
            DigAnswer::PutBack,
        )
        .0
    }

    /// V4b: V4's replaced explore resolved by a Resolve All boundary. The game
    /// is passed until Branchwalker's ETB trigger is the stack top under P0's
    /// priority; P0 begins a Resolve All (the legacy Ready-latch fixture of
    /// `replay_player_reconstructs_a_legacy_atomic_resolve_all_boundary`) and
    /// that state is checkpoint 0. P1's grant is recorded, then the boundary.
    /// Returns the recording and the boundary's events.
    fn walker_tracker_land_boundary_recording() -> (ExploreRecording, Vec<GameEvent>) {
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let (initial, branchwalker, _) = branchwalker_board(
            GameScenario::new(),
            &[WILDGROWTH_WALKER, TOPOGRAPHY_TRACKER],
            &[LibraryCard::Forest, LibraryCard::Forest],
            GraveyardRedirects::Absent,
        );
        let mut setup = cast_branchwalker(initial, branchwalker);
        setup.drive(DigAnswer::PutBack, |state| {
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(0))
                && state.stack.back().is_some_and(|entry| {
                    entry.source_id == branchwalker
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                })
        });
        let mut initial = setup.live;
        assert!(
            initial.stack.back().is_some_and(|entry| {
                entry.source_id == branchwalker
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
            }),
            "reach: Branchwalker's ETB trigger is the stack top"
        );
        for player in [p0, p1] {
            initial.auto_pass.insert(
                player,
                AutoPassMode::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                },
            );
        }
        let begin = GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        };
        apply(&mut initial, p0, begin).expect("P0 begins Resolve All consent");
        let WaitingFor::ResolveAllConsent { epoch, .. } = initial.waiting_for else {
            panic!(
                "P1 should be asked for consent, got {:?}",
                initial.waiting_for
            );
        };
        let run = initial
            .resolve_all_consent_run
            .as_mut()
            .expect("the consent prompt retains its private run");
        run.auto_pass_baseline = None;
        initial.auto_pass.remove(&p0);

        let mut recording = ExploreRecording::new(initial);
        recording.record(
            p1,
            GameAction::RespondResolveAllConsent {
                epoch,
                decision: ResolveAllConsentDecision::Grant,
            },
        );
        assert!(matches!(
            recording.live.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
        let boundary = resolve_all_ready_prefix(&mut recording.live, p0)
            .expect("the Resolve All prefix is representable");
        recording.log.push_resolve_all_boundary(p0);
        (recording, boundary.events)
    }

    /// V5: Wildgrowth Walker and Merfolk Branchwalker on the battlefield, a
    /// Forest on top. Cackling Counterpart copies Branchwalker; with the token's
    /// ETB explore trigger on the stack, Unsummon returns the token, which
    /// ceases to exist, and the trigger then explores through its last known
    /// information. Both spells' mana costs are zeroed. Returns the recording
    /// and the token's id.
    fn departed_explorer_recording() -> (ExploreRecording, ObjectId) {
        use crate::game::scenario::P0;
        use crate::types::mana::ManaCost;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let (name, power, toughness, oracle) = WILDGROWTH_WALKER;
        scenario.add_creature_from_oracle(P0, name, power, toughness, oracle);
        let (name, power, toughness, oracle) = MERFOLK_BRANCHWALKER;
        let branchwalker = scenario
            .add_creature_from_oracle(P0, name, power, toughness, oracle)
            .id();
        scenario.add_land_to_library_top(P0, "Forest");
        let counterpart = scenario
            .add_spell_to_hand_from_oracle(P0, "Cackling Counterpart", true, CACKLING_COUNTERPART)
            .with_mana_cost(ManaCost::zero())
            .id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut recording = ExploreRecording::new(scenario.build().state().clone());

        let cast_targeting = |recording: &mut ExploreRecording, spell: ObjectId, target| {
            let card_id = recording.live.objects[&spell].card_id;
            recording.record(
                PlayerId(0),
                GameAction::CastSpell {
                    object_id: spell,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                },
            );
            if let WaitingFor::TargetSelection { player, .. } = recording.live.waiting_for {
                recording.record(
                    player,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    },
                );
            }
        };
        let token_trigger = |state: &GameState| {
            state.stack.iter().find_map(|entry| {
                (matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                    && state
                        .objects
                        .get(&entry.source_id)
                        .is_some_and(|object| object.is_token))
                .then_some(entry.source_id)
            })
        };

        cast_targeting(&mut recording, counterpart, branchwalker);
        recording.drive(DigAnswer::PutBack, |state| {
            matches!(state.waiting_for, WaitingFor::Priority { .. })
                && token_trigger(state).is_some()
        });
        let token = token_trigger(&recording.live).expect("reach: the token's trigger waits");
        cast_targeting(&mut recording, unsummon, token);
        recording.settle(DigAnswer::PutBack);
        (recording, token)
    }

    /// V6: Wildgrowth Walker, Grizzly Bears on top (put back), no replacement.
    fn walker_nonland_recording() -> ExploreRecording {
        branchwalker_recording(
            &[WILDGROWTH_WALKER],
            &[LibraryCard::GrizzlyBears],
            GraveyardRedirects::Absent,
            DigAnswer::PutBack,
        )
        .0
    }

    /// V7: V3 with Nicanzil, Current Conductor (its optional land placement
    /// declined).
    fn walker_nicanzil_land_recording() -> ExploreRecording {
        branchwalker_recording(
            &[WILDGROWTH_WALKER, NICANZIL_CURRENT_CONDUCTOR],
            &[LibraryCard::Forest],
            GraveyardRedirects::Absent,
            DigAnswer::PutBack,
        )
        .0
    }

    /// V8: Topography Tracker and Enduring Scalelord under P0, Rest in Peace and
    /// Leyline of the Void under P1, Lightning Bolt on Giant Growth, each
    /// revealed card put into the graveyard (exiled instead). `Explores::Once`
    /// is the one-explore negative with Lightning Bolt alone.
    fn redirected_scalelord_recording(explores: Explores) -> ExploreRecording {
        match explores {
            Explores::TwiceUnderTracker => {
                branchwalker_recording(
                    &[TOPOGRAPHY_TRACKER, ENDURING_SCALELORD],
                    &[LibraryCard::LightningBolt, LibraryCard::GiantGrowth],
                    GraveyardRedirects::RestInPeaceAndLeyline,
                    DigAnswer::Graveyard,
                )
                .0
            }
            Explores::Once => {
                branchwalker_recording(
                    &[ENDURING_SCALELORD],
                    &[LibraryCard::LightningBolt],
                    GraveyardRedirects::RestInPeaceAndLeyline,
                    DigAnswer::Graveyard,
                )
                .0
            }
        }
    }

    /// V9: Topography Tracker under P0, two Grizzly Bears on top, recorded to
    /// P0's first explore prompt; then `conceder` concedes.
    fn explore_prompt_concession_recording(
        scenario: GameScenario,
        conceder: PlayerId,
    ) -> ExploreRecording {
        let (initial, branchwalker, _) = branchwalker_board(
            scenario,
            &[TOPOGRAPHY_TRACKER],
            &[LibraryCard::GrizzlyBears, LibraryCard::GrizzlyBears],
            GraveyardRedirects::Absent,
        );
        let mut recording = cast_branchwalker(initial, branchwalker);
        recording.drive(DigAnswer::PutBack, explore_prompt_open);
        assert!(
            matches!(
                recording.live.waiting_for,
                WaitingFor::DigChoice { player, explore_completion: Some(_), .. }
                    if player == PlayerId(0)
            ),
            "reach: P0's explore prompt is open, got {:?}",
            recording.live.waiting_for
        );
        recording.record(
            conceder,
            GameAction::Concede {
                player_id: conceder,
            },
        );
        recording
    }

    /// V1 (CR 603.2g + CR 701.44b). Wildgrowth Walker ("Whenever a creature you
    /// control explores, put a +1/+1 counter on this creature and you gain 3
    /// life."), Topography Tracker ("If a creature you control would explore,
    /// instead it explores, then it explores again.") and Merfolk Branchwalker
    /// ("When this creature enters, it explores."), Grizzly Bears on top for
    /// both explores. The older writer counted three Walker triggers (the
    /// replaced explore's `EffectResolved` plus two); format 12 counts two. The
    /// step that resolves Branchwalker's trigger is the first that diverges.
    #[test]
    fn a_format_11_explore_doubling_recording_is_rejected_at_the_reveal() {
        let (recording, ids) = walker_tracker_nonland_recording();
        let walker = ids[0];
        let marker = recording.first_step("an unpaired explore completion", |step| {
            let (completions, explored) = explore_counts(&step.events);
            completions > explored
        });
        // Reach-guards: M1 and M3 hold on the marker step, and Walker is in the
        // read-only observer scan (its positive control).
        assert!(
            explore_prompt_open(&marker.after),
            "M3: the reveal opened the prompt"
        );
        assert_eq!(
            explore_observers(&marker.before),
            ExploreObservers::Unqualified
        );
        assert_eq!(
            explore_observers(&marker.after),
            ExploreObservers::Unqualified
        );
        // Format 12's count: two explores, two Walker triggers.
        assert_eq!(plus_one_counters(&recording.live, walker), 2);
        assert_eq!(
            recording.live.players[0].life - recording.initial.players[0].life,
            6
        );

        recording.assert_rejected_at(marker.seq);

        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
        let mut current = recording.player(EXPLORE_COMPLETION_FORMAT_VERSION);
        assert_eq!(
            current.seek(marker.seq + 1).expect("format 12 replays"),
            &marker.after
        );
    }

    /// V2: Topography Tracker and Merfolk Branchwalker with Grizzly Bears on
    /// top, and no explore observer. The marker step carries M1 and M3, so only
    /// the observer gate keeps the format 11 recording replaying.
    #[test]
    fn a_format_11_explore_without_an_observer_replays() {
        let recording = tracker_nonland_recording();
        let marker = recording.first_step("an unpaired explore completion", |step| {
            let (completions, explored) = explore_counts(&step.events);
            completions > explored
        });
        assert!(explore_prompt_open(&marker.after));
        for step in &recording.steps {
            assert_eq!(explore_observers(&step.before), ExploreObservers::Absent);
            assert_eq!(explore_observers(&step.after), ExploreObservers::Absent);
        }

        recording.assert_replays(11);
    }

    /// V3: Wildgrowth Walker ("Whenever a creature you control explores, put a
    /// +1/+1 counter on this creature and you gain 3 life.") and Merfolk
    /// Branchwalker revealing a Forest. A live explorer's land explore with an
    /// unqualified observer publishes at the same step and matches the same
    /// inputs under both writers, so the format 11 recording replays: the
    /// predicate is narrower than "any explore with an observer".
    #[test]
    fn a_format_11_live_land_explore_with_walker_replays() {
        let (recording, ids) = walker_land_recording();
        let walker = ids[0];
        let resolution = recording.first_step("an explore pair", |step| {
            explore_counts(&step.events) == (1, 1)
        });
        let Some(GameEvent::Explored {
            explorer: Some(snapshot),
            ..
        }) = resolution
            .events
            .iter()
            .find(|event| matches!(event, GameEvent::Explored { .. }))
        else {
            panic!("the pair carries the explorer's snapshot");
        };
        assert!(explorer_unchanged(&resolution.after, snapshot));
        assert!(!explore_prompt_open(&resolution.after));
        assert_eq!(
            explore_observers(&resolution.before),
            ExploreObservers::Unqualified
        );
        assert_eq!(plus_one_counters(&recording.live, walker), 1);
        assert_eq!(
            recording.live.players[0].life - recording.initial.players[0].life,
            3
        );

        recording.assert_replays(11);
    }

    /// V4 (CR 603.2g): V1 with a Forest on a Forest, so both explores reveal a
    /// land and no prompt opens. Only M1 holds on the step that resolves
    /// Branchwalker's trigger.
    #[test]
    fn a_format_11_replaced_land_explore_is_rejected() {
        let recording = walker_tracker_land_recording();
        let marker = recording.first_step("an unpaired explore completion", |step| {
            let (completions, explored) = explore_counts(&step.events);
            completions > explored
        });
        assert!(!explore_prompt_open(&marker.after));
        assert!(marker.events.iter().all(|event| match event {
            GameEvent::Explored {
                explorer: Some(snapshot),
                ..
            } => explorer_unchanged(&marker.after, snapshot),
            _ => true,
        }));
        assert_eq!(
            explore_observers(&marker.before),
            ExploreObservers::Unqualified
        );

        recording.assert_rejected_at(marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V4b (CR 603.2g): V4's replaced explore resolved inside a Resolve All
    /// boundary instead of a recorded action. The marker is only in the
    /// boundary's events, so the rejection is at the grant's index.
    #[test]
    fn a_format_11_replaced_explore_in_a_resolve_all_boundary_is_rejected() {
        let (recording, boundary_events) = walker_tracker_land_boundary_recording();
        let grant = &recording.steps[0];
        assert_eq!(explore_counts(&grant.events), (0, 0));
        assert!(matches!(
            grant.after.waiting_for,
            WaitingFor::ResolveAllReady { .. }
        ));
        assert_eq!(
            explore_observers(&grant.after),
            ExploreObservers::Unqualified
        );
        let (completions, explored) = explore_counts(&boundary_events);
        assert_eq!(completions, explored + 1, "{boundary_events:?}");

        recording.assert_rejected_at(grant.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V5 (CR 701.44c + CR 400.7): Cackling Counterpart ("Create a token that's
    /// a copy of target creature you control.") copies Merfolk Branchwalker;
    /// Unsummon ("Return target creature to its owner's hand.") returns the
    /// token in response to its explore trigger. The explore publishes the
    /// token's last known information while Wildgrowth Walker observes.
    #[test]
    fn a_format_11_departed_explorer_is_rejected() {
        let (recording, token) = departed_explorer_recording();
        let marker = recording.first_step("the token's explore", |step| {
            step.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::Explored { explorer: Some(snapshot), .. }
                        if snapshot.identity.object_id == token
                )
            })
        });
        // E1's first assertion: the explore carries the departed token's LKI.
        assert!(!marker.after.objects.contains_key(&token));
        assert_eq!(explore_counts(&marker.events), (1, 1));
        assert!(!explore_prompt_open(&marker.after));
        assert_eq!(
            explore_observers(&marker.before),
            ExploreObservers::Unqualified
        );

        recording.assert_rejected_at(marker.seq);
    }

    /// V5b (CR 701.44c + CR 400.7): Merfolk Branchwalker ("When this creature
    /// enters, it explores.") with Grizzly Bears on top of P0's library and no
    /// explore observer (no Wildgrowth Walker, Nicanzil or Topography Tracker).
    /// With its ETB trigger on the stack, Cloudshift ("Exile target creature you
    /// control, then return that card to the battlefield under your control.")
    /// blinks it: the returned object at the same id explores first and gets
    /// its counter, then the original trigger explores as the departed
    /// incarnation's last known information (no counter). The older writer
    /// explored that trigger with the returned object, putting a second counter
    /// on it at the reveal, so the format 11 recording diverges at the step
    /// that opens the original trigger's prompt, though nothing observes the
    /// explore.
    #[test]
    fn a_format_11_returned_explorer_without_an_observer_is_rejected() {
        use crate::game::scenario::P0;
        use crate::types::mana::ManaCost;

        let mut scenario = GameScenario::new();
        let cloudshift = scenario
            .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
            .with_mana_cost(ManaCost::zero())
            .id();
        let (initial, branchwalker, _) = branchwalker_board(
            scenario,
            &[],
            &[LibraryCard::GrizzlyBears],
            GraveyardRedirects::Absent,
        );
        let mut recording = cast_branchwalker(initial, branchwalker);
        let original_trigger_waits = |state: &GameState| {
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(0))
                && state.stack.back().is_some_and(|entry| {
                    entry.source_id == branchwalker
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                })
        };
        recording.drive(DigAnswer::PutBack, original_trigger_waits);
        assert!(
            original_trigger_waits(&recording.live),
            "reach: Branchwalker's ETB trigger is the stack top"
        );
        let original = ObjectIncarnationRef::from_object(&recording.live.objects[&branchwalker]);

        let card_id = recording.live.objects[&cloudshift].card_id;
        recording.record(
            PlayerId(0),
            GameAction::CastSpell {
                object_id: cloudshift,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        );
        if let WaitingFor::TargetSelection { player, .. } = recording.live.waiting_for {
            recording.record(
                player,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(branchwalker)),
                },
            );
        }
        recording.settle(DigAnswer::PutBack);

        let returned = &recording.live.objects[&branchwalker];
        assert_eq!(returned.zone, Zone::Battlefield);
        assert_eq!(returned.controller, PlayerId(0));
        assert_ne!(
            ObjectIncarnationRef::from_object(returned),
            original,
            "reach: a new incarnation holds the id"
        );
        let marker = recording.first_step("the original trigger's explore prompt", |step| {
            matches!(
                &step.after.waiting_for,
                WaitingFor::DigChoice { explore_completion: Some(completion), .. }
                    if completion.explorer == original
            )
        });
        // Reach-guards: the marker reveals for the departed incarnation while
        // the returned object holds the id, publishes nothing yet, and leaves
        // the returned object with its own explore's counter only.
        assert!(explorer_returned(&marker.after, original));
        assert_eq!(explore_counts(&marker.events), (0, 0));
        assert_eq!(plus_one_counters(&marker.after, branchwalker), 1);
        let answer = recording.first_step("a returned explorer's explore", |step| {
            step.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::Explored { explorer: Some(snapshot), .. }
                        if explorer_returned(&step.after, snapshot.identity)
                )
            })
        });
        assert_eq!(answer.seq, marker.seq + 1, "the prompt's answer publishes");
        let Some(GameEvent::Explored {
            explorer: Some(snapshot),
            ..
        }) = answer
            .events
            .iter()
            .find(|event| matches!(event, GameEvent::Explored { .. }))
        else {
            panic!("the answer carries the explorer's snapshot");
        };
        assert_eq!(snapshot.identity, original);
        assert!(
            recording.steps.iter().any(|step| step.seq < marker.seq
                && step.events.iter().any(|event| matches!(
                    event,
                    GameEvent::Explored { explorer: Some(snapshot), .. }
                        if snapshot.identity.object_id == branchwalker
                            && snapshot.identity.is_current(&step.after)
                ))),
            "reach: the returned object's own explore replays earlier"
        );
        for step in &recording.steps {
            assert_eq!(explore_observers(&step.before), ExploreObservers::Absent);
            assert_eq!(explore_observers(&step.after), ExploreObservers::Absent);
        }
        assert_eq!(plus_one_counters(&recording.live, branchwalker), 1);

        recording.assert_rejected_at(marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// Whether Merfolk Branchwalker is returned to its owner's hand while its
    /// ETB explore trigger waits.
    #[derive(Clone, Copy)]
    enum ExplorerDeparts {
        Unsummoned,
        Stays,
    }

    /// V5c: Topography Tracker and Twists and Turns on P0's battlefield, a
    /// Forest on top, and no explore observer. P0 casts Merfolk Branchwalker;
    /// with `departs` Unsummon ("Return target creature to its owner's hand.")
    /// returns it while its ETB trigger waits. Recorded until the explore's
    /// replacement choice opens. Returns the recording, Branchwalker's id, and
    /// the incarnation its trigger explores with.
    fn twists_tracker_choice_recording(
        departs: ExplorerDeparts,
    ) -> (ExploreRecording, ObjectId, ObjectIncarnationRef) {
        use crate::game::scenario::P0;
        use crate::types::mana::ManaCost;

        let mut scenario = GameScenario::new();
        scenario.add_enchantment_from_oracle(P0, "Twists and Turns", TWISTS_AND_TURNS);
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .with_mana_cost(ManaCost::zero())
            .id();
        let (initial, branchwalker, _) = branchwalker_board(
            scenario,
            &[TOPOGRAPHY_TRACKER],
            &[LibraryCard::Forest],
            GraveyardRedirects::Absent,
        );
        let mut recording = cast_branchwalker(initial, branchwalker);
        let trigger_waits = |state: &GameState| {
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == PlayerId(0))
                && state.stack.back().is_some_and(|entry| {
                    entry.source_id == branchwalker
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                })
        };
        recording.drive(DigAnswer::PutBack, trigger_waits);
        assert!(
            trigger_waits(&recording.live),
            "reach: Branchwalker's ETB trigger is the stack top"
        );
        let explorer = ObjectIncarnationRef::from_object(&recording.live.objects[&branchwalker]);
        match departs {
            ExplorerDeparts::Stays => {}
            ExplorerDeparts::Unsummoned => {
                let card_id = recording.live.objects[&unsummon].card_id;
                recording.record(
                    PlayerId(0),
                    GameAction::CastSpell {
                        object_id: unsummon,
                        card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Auto,
                    },
                );
                if let WaitingFor::TargetSelection { player, .. } = recording.live.waiting_for {
                    recording.record(
                        player,
                        GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(branchwalker)),
                        },
                    );
                }
            }
        }
        recording.drive(DigAnswer::PutBack, |state| {
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. })
        });
        (recording, branchwalker, explorer)
    }

    /// The explorer of the explore whose replacement choice is open, if any.
    fn explore_choice_explorer(state: &GameState) -> Option<ObjectIncarnationRef> {
        if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            return None;
        }
        match state.pending_replacement.as_ref()?.proposed {
            ProposedEvent::Explore { explorer, .. } => Some(explorer),
            _ => None,
        }
    }

    /// V5c (CR 701.44c + CR 616.1): Topography Tracker ("If a creature you
    /// control would explore, instead it explores, then it explores again.")
    /// and Twists and Turns ("If a creature you control would explore, instead
    /// you scry 1, then that creature explores.") both apply to Merfolk
    /// Branchwalker's explore, and nothing observes it. Unsummon returns
    /// Branchwalker to P0's hand while its ETB trigger waits. The departed
    /// explorer still explores, so P0 now orders the two replacements; the
    /// older writer found no permanent at the id and prevented the explore. The
    /// format 11 recording diverges at the step that opens the choice. With
    /// Branchwalker left on the battlefield, the same choice for a current
    /// explorer replays.
    #[test]
    fn a_format_11_departed_explorer_replacement_choice_is_rejected() {
        let (recording, branchwalker, original) =
            twists_tracker_choice_recording(ExplorerDeparts::Unsummoned);
        let marker = recording.first_step("the explore's replacement choice", |step| {
            explore_choice_explorer(&step.after).is_some()
        });
        assert_eq!(marker.seq + 1, recording.len(), "recorded to the choice");
        // Reach-guards: the choice is P0's between both replacements, for the
        // incarnation Unsummon returned to P0's hand, with no new object at
        // the id.
        assert_eq!(explore_choice_explorer(&marker.after), Some(original));
        assert_eq!(marker.after.objects[&branchwalker].zone, Zone::Hand);
        assert!(crate::game::effects::explore::explorer_departed(
            &marker.after,
            original
        ));
        assert!(!explorer_returned(&marker.after, original));
        let WaitingFor::ReplacementChoice {
            player,
            ref candidates,
            ..
        } = marker.after.waiting_for
        else {
            unreachable!("explore_choice_explorer matched a ReplacementChoice");
        };
        assert_eq!(player, PlayerId(0));
        assert_eq!(candidates.len(), 2, "{candidates:?}");
        assert_eq!(explore_counts(&marker.events), (0, 0));
        for step in &recording.steps {
            assert_eq!(explore_observers(&step.before), ExploreObservers::Absent);
            assert_eq!(explore_observers(&step.after), ExploreObservers::Absent);
        }

        recording.assert_rejected_at(marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);

        let (stays, branchwalker, explorer) =
            twists_tracker_choice_recording(ExplorerDeparts::Stays);
        assert_eq!(explore_choice_explorer(&stays.live), Some(explorer));
        assert_eq!(stays.live.objects[&branchwalker].zone, Zone::Battlefield);
        assert!(explorer.is_current(&stays.live));
        stays.assert_replays(11);
    }

    /// The explore replacement effect on the stolen-explorer board, and the
    /// player who controls it.
    #[derive(Clone, Copy)]
    enum StolenBoardReplacement {
        Absent,
        TopographyTracker(PlayerId),
        TwistsAndTurns(PlayerId),
    }

    /// V5d: Bribery ("Search target opponent's library for a creature card and
    /// put that card onto the battlefield under your control. Then that player
    /// shuffles.") and Unsummon in P0's hand (costs zeroed), Merfolk
    /// Branchwalker on top of P1's library, two Forests on top of P0's library,
    /// `replacement`, and no explore observer. P0 casts Bribery on P1 and puts
    /// Branchwalker onto the battlefield under P0's control; with `departs`
    /// Unsummon returns it to P1's hand while its ETB trigger waits. Settled.
    /// Returns the recording, Branchwalker's id, and the incarnation Bribery
    /// put onto the battlefield.
    fn stolen_explorer_recording(
        replacement: StolenBoardReplacement,
        departs: ExplorerDeparts,
    ) -> (ExploreRecording, ObjectId, ObjectIncarnationRef) {
        use crate::game::scenario::{P0, P1};
        use crate::types::mana::ManaCost;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        match replacement {
            StolenBoardReplacement::Absent => {}
            StolenBoardReplacement::TopographyTracker(controller) => {
                let (name, power, toughness, oracle) = TOPOGRAPHY_TRACKER;
                scenario.add_creature_from_oracle(controller, name, power, toughness, oracle);
            }
            StolenBoardReplacement::TwistsAndTurns(controller) => {
                scenario.add_enchantment_from_oracle(
                    controller,
                    "Twists and Turns",
                    TWISTS_AND_TURNS,
                );
            }
        }
        let bribery = scenario
            .add_spell_to_hand_from_oracle(P0, "Bribery", false, BRIBERY)
            .with_mana_cost(ManaCost::zero())
            .id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .with_mana_cost(ManaCost::zero())
            .id();
        let (name, power, toughness, oracle) = MERFOLK_BRANCHWALKER;
        let branchwalker = scenario
            .add_creature_to_library_top(P1, name, power, toughness)
            .from_oracle_text(oracle)
            .id();
        scenario.add_land_to_library_top(P0, "Forest");
        scenario.add_land_to_library_top(P0, "Forest");
        let mut recording = ExploreRecording::new(scenario.build().state().clone());

        let cast = |recording: &mut ExploreRecording, spell: ObjectId, target: TargetRef| {
            let card_id = recording.live.objects[&spell].card_id;
            recording.record(
                PlayerId(0),
                GameAction::CastSpell {
                    object_id: spell,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                },
            );
            if let WaitingFor::TargetSelection { player, .. } = recording.live.waiting_for {
                recording.record(
                    player,
                    GameAction::ChooseTarget {
                        target: Some(target),
                    },
                );
            }
        };

        cast(&mut recording, bribery, TargetRef::Player(P1));
        recording.drive(DigAnswer::PutBack, |state| {
            matches!(state.waiting_for, WaitingFor::SearchChoice { .. })
        });
        let WaitingFor::SearchChoice {
            player, ref cards, ..
        } = recording.live.waiting_for
        else {
            panic!(
                "reach: Bribery searches, got {:?}",
                recording.live.waiting_for
            );
        };
        assert_eq!(player, P0, "Bribery's caster searches");
        assert!(cards.contains(&branchwalker), "{cards:?}");
        recording.record(
            player,
            GameAction::SelectCards {
                cards: vec![branchwalker],
            },
        );
        let trigger_waits = |state: &GameState| {
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                && state.stack.back().is_some_and(|entry| {
                    entry.source_id == branchwalker
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                })
        };
        recording.drive(DigAnswer::PutBack, trigger_waits);
        assert!(
            trigger_waits(&recording.live),
            "reach: Branchwalker's ETB trigger is the stack top"
        );
        let taken = &recording.live.objects[&branchwalker];
        assert_eq!(taken.zone, Zone::Battlefield);
        assert_eq!(taken.controller, P0, "Bribery puts it under P0's control");
        assert_eq!(taken.owner, P1);
        let original = ObjectIncarnationRef::from_object(taken);
        match departs {
            ExplorerDeparts::Stays => {}
            ExplorerDeparts::Unsummoned => {
                cast(&mut recording, unsummon, TargetRef::Object(branchwalker));
            }
        }
        recording.settle(DigAnswer::PutBack);
        (recording, branchwalker, original)
    }

    /// How many explores `explorer` published across `steps`.
    fn explores_by(steps: &[ExploreStep], explorer: ObjectIncarnationRef) -> usize {
        steps
            .iter()
            .flat_map(|step| &step.events)
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::Explored { explorer: Some(snapshot), .. }
                        if snapshot.identity == explorer
                )
            })
            .count()
    }

    /// The Forests in `player`'s hand.
    fn forests_in_hand(state: &GameState, player: PlayerId) -> usize {
        state
            .objects
            .values()
            .filter(|object| {
                object.zone == Zone::Hand && object.owner == player && object.name == "Forest"
            })
            .count()
    }

    /// The first step whose events publish an explore by `explorer`.
    fn first_explore_by(
        recording: &ExploreRecording,
        explorer: ObjectIncarnationRef,
    ) -> &ExploreStep {
        recording.first_step("the original trigger's explore", |step| {
            explores_by(std::slice::from_ref(step), explorer) > 0
        })
    }

    /// Reach-guards shared by the stolen-explorer rows: Unsummon returned
    /// Branchwalker to P1's hand (its controller there is P1), no new object
    /// holds its id, and nothing observes an explore at any step.
    fn assert_stolen_explorer_departed(
        recording: &ExploreRecording,
        branchwalker: ObjectId,
        original: ObjectIncarnationRef,
    ) {
        let card = &recording.live.objects[&branchwalker];
        assert_eq!(card.zone, Zone::Hand);
        assert_eq!(card.controller, PlayerId(1));
        assert!(crate::game::effects::explore::explorer_departed(
            &recording.live,
            original
        ));
        assert!(!explorer_returned(&recording.live, original));
        for step in &recording.steps {
            assert_eq!(explore_observers(&step.before), ExploreObservers::Absent);
            assert_eq!(explore_observers(&step.after), ExploreObservers::Absent);
        }
    }

    /// The M9 rejection names its class's reason as well as version 12.
    fn assert_rejected_under_explore_replacement(recording: &ExploreRecording, seq: u32) {
        recording.assert_rejected_at(seq);
        let error = recording
            .player(11)
            .seek(recording.len())
            .expect_err("the marker step is rejected");
        assert!(
            matches!(
                error,
                ReplayError::Desync { ref message, .. } if message.contains(
                    ExploreCompletionDivergence::DepartedExplorerUnderExploreReplacement.reason()
                )
            ),
            "{error:?}"
        );
    }

    /// V5d (CR 701.44c + CR 614.1a): P0 controls Topography Tracker ("If a
    /// creature you control would explore, instead it explores, then it
    /// explores again."), steals P1's Merfolk Branchwalker ("When this creature
    /// enters, it explores.") with Bribery, and Unsummon ("Return target
    /// creature to its owner's hand.") returns it to P1's hand while its ETB
    /// trigger waits. The explorer's last controller is P0, so the Tracker
    /// applies and it explores twice, two Forests to P0's hand. The older
    /// writer matched the card in P1's hand, which P0 does not control, and
    /// explored once. Nothing observes the explore and Branchwalker did not
    /// return, so only M9 rejects the format 11 recording, at the step that
    /// resolves the trigger.
    #[test]
    fn a_format_11_stolen_departed_explorer_under_its_last_controllers_tracker_is_rejected() {
        let (recording, branchwalker, original) = stolen_explorer_recording(
            StolenBoardReplacement::TopographyTracker(PlayerId(0)),
            ExplorerDeparts::Unsummoned,
        );
        assert_stolen_explorer_departed(&recording, branchwalker, original);
        let marker = first_explore_by(&recording, original);
        assert_eq!(explores_by(std::slice::from_ref(marker), original), 2);
        assert_eq!(explores_by(&recording.steps, original), 2);
        assert_eq!(forests_in_hand(&recording.live, PlayerId(0)), 2);
        assert_eq!(
            explore_replacements(&marker.before),
            ExploreReplacements::Present
        );

        assert_rejected_under_explore_replacement(&recording, marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V5d mirror (CR 701.44c + CR 614.1a): P1 controls the Topography Tracker.
    /// The explorer's last controller is P0, so P1's Tracker does not apply
    /// and it explores once, a Forest to P0's hand. The older writer matched
    /// the card in P1's hand, which P1 controls, and explored twice.
    #[test]
    fn a_format_11_stolen_departed_explorer_beside_its_owners_tracker_is_rejected() {
        let (recording, branchwalker, original) = stolen_explorer_recording(
            StolenBoardReplacement::TopographyTracker(PlayerId(1)),
            ExplorerDeparts::Unsummoned,
        );
        assert_stolen_explorer_departed(&recording, branchwalker, original);
        let marker = first_explore_by(&recording, original);
        assert_eq!(explores_by(&recording.steps, original), 1);
        assert_eq!(forests_in_hand(&recording.live, PlayerId(0)), 1);
        assert_eq!(
            explore_replacements(&marker.before),
            ExploreReplacements::Present
        );

        assert_rejected_under_explore_replacement(&recording, marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V5d scry (CR 701.44c + CR 614.1a): P0 controls Twists and Turns ("If a
    /// creature you control would explore, instead you scry 1, then that
    /// creature explores."). It applies to the departed explorer, so the step
    /// that resolves the trigger opens P0's scry and parks the explore behind
    /// it, publishing no explore yet. The older writer did not apply Twists
    /// and Turns and explored at that step, so that step is rejected.
    #[test]
    fn a_format_11_stolen_departed_explorer_parked_behind_a_scry_is_rejected() {
        let (recording, branchwalker, original) = stolen_explorer_recording(
            StolenBoardReplacement::TwistsAndTurns(PlayerId(0)),
            ExplorerDeparts::Unsummoned,
        );
        assert_stolen_explorer_departed(&recording, branchwalker, original);
        let marker = recording.first_step("the replacement's scry", |step| {
            matches!(step.after.waiting_for, WaitingFor::ScryChoice { .. })
        });
        // The replaced explore's own record, and no published explore yet.
        assert_eq!(explore_counts(&marker.events), (1, 0));
        assert!(marker
            .after
            .resolution_stack
            .ability_continuations()
            .any(|pending| has_departed_replacement_explore(&marker.after, &pending.chain)));
        let answer = first_explore_by(&recording, original);
        assert_eq!(answer.seq, marker.seq + 1, "the scry's answer explores");
        assert_eq!(explores_by(&recording.steps, original), 1);
        assert_eq!(forests_in_hand(&recording.live, PlayerId(0)), 1);

        assert_rejected_under_explore_replacement(&recording, marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V5d negatives: the same game with no explore replacement (the departed
    /// explorer explores once, matched by nothing), and with P0's Tracker but
    /// Branchwalker left on the battlefield (a current explorer, explored
    /// twice) replay under format 11.
    #[test]
    fn a_format_11_stolen_explorer_without_a_replacement_or_departure_replays() {
        let (recording, branchwalker, original) =
            stolen_explorer_recording(StolenBoardReplacement::Absent, ExplorerDeparts::Unsummoned);
        assert_stolen_explorer_departed(&recording, branchwalker, original);
        let marker = first_explore_by(&recording, original);
        assert!(departed_explorer_explores(&marker.after, &marker.events));
        assert!(recording
            .steps
            .iter()
            .all(
                |step| explore_replacements(&step.before) == ExploreReplacements::Absent
                    && explore_replacements(&step.after) == ExploreReplacements::Absent
            ));
        assert_eq!(explores_by(&recording.steps, original), 1);
        assert_eq!(forests_in_hand(&recording.live, PlayerId(0)), 1);
        recording.assert_replays(11);

        let (stays, branchwalker, original) = stolen_explorer_recording(
            StolenBoardReplacement::TopographyTracker(PlayerId(0)),
            ExplorerDeparts::Stays,
        );
        assert_eq!(stays.live.objects[&branchwalker].zone, Zone::Battlefield);
        assert!(original.is_current(&stays.live));
        let marker = first_explore_by(&stays, original);
        assert_eq!(
            explore_replacements(&marker.before),
            ExploreReplacements::Present
        );
        assert!(!departed_explorer_explores(&marker.after, &marker.events));
        assert_eq!(explores_by(&stays.steps, original), 2);
        stays.assert_replays(11);
    }

    /// V6 (CR 701.44b + CR 603.3b): Wildgrowth Walker with Grizzly Bears on top
    /// and no replacement. The reveal step publishes nothing now; the older
    /// writer published there.
    #[test]
    fn a_format_11_nonland_reveal_with_walker_is_rejected() {
        let recording = walker_nonland_recording();
        let marker = recording.first_step("the explore prompt", |step| {
            explore_prompt_open(&step.after)
        });
        assert_eq!(explore_counts(&marker.events), (0, 0));

        recording.assert_rejected_at(marker.seq);
    }

    /// V7: V3 with Nicanzil, Current Conductor ("Whenever a creature you
    /// control explores a land card, you may put a land card from your hand
    /// onto the battlefield tapped. Whenever a creature you control explores a
    /// nonland card, put a +1/+1 counter on Nicanzil."). The live land explore
    /// is otherwise V3's replaying shape; only M4 holds.
    #[test]
    fn a_format_11_explore_with_nicanzil_is_rejected() {
        let recording = walker_nicanzil_land_recording();
        let marker = recording.first_step("an explore pair", |step| {
            explore_counts(&step.events) == (1, 1)
        });
        assert!(!explore_prompt_open(&marker.after));
        assert!(marker.events.iter().all(|event| match event {
            GameEvent::Explored {
                explorer: Some(snapshot),
                ..
            } => explorer_unchanged(&marker.after, snapshot),
            _ => true,
        }));
        assert_eq!(
            explore_observers(&marker.before),
            ExploreObservers::RevealQualified
        );

        recording.assert_rejected_at(marker.seq);
    }

    /// V8 (CR 603.2 + CR 603.3b): Topography Tracker and Enduring Scalelord
    /// ("Whenever one or more +1/+1 counters are put on another creature you
    /// control, you may put a +1/+1 counter on this creature.") under P0, Rest
    /// in Peace and Leyline of the Void under P1. The first replacement answer
    /// settles explore #1's exile and opens explore #2's prompt, collecting
    /// Scalelord's trigger for explore #2's counter, which the older writer
    /// lost. No explore observer is present.
    #[test]
    fn a_format_11_paused_answer_that_queues_observers_is_rejected() {
        let recording = redirected_scalelord_recording(Explores::TwiceUnderTracker);
        let marker = recording.first_step("a replacement answer", |step| {
            matches!(
                step.before.waiting_for,
                WaitingFor::ReplacementChoice { .. }
            )
        });
        assert!(marker
            .before
            .resolution_stack
            .active_batch_delivery_or_post_replacement_child()
            .is_some());
        assert_eq!(marker.before.deferred_triggers.len(), 1);
        assert!(explore_prompt_open(&marker.after));
        assert_eq!(marker.after.deferred_triggers.len(), 2);
        for step in &recording.steps {
            assert_eq!(explore_observers(&step.before), ExploreObservers::Absent);
            assert_eq!(explore_observers(&step.after), ExploreObservers::Absent);
        }
        // The replaced explore's unpaired record is gated off.
        let unpaired = recording.first_step("the replaced explore's record", |step| {
            let (completions, explored) = explore_counts(&step.events);
            completions > explored
        });
        assert!(unpaired.seq < marker.seq);

        recording.assert_rejected_at(marker.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V8 negative: Enduring Scalelord and Merfolk Branchwalker under P0, Rest
    /// in Peace and Leyline of the Void under P1, Lightning Bolt on top, no
    /// Topography Tracker. The replacement answer settles the only explore and
    /// returns to priority, so the format 11 recording replays.
    #[test]
    fn a_format_11_staged_answer_that_settles_to_priority_replays() {
        let recording = redirected_scalelord_recording(Explores::Once);
        let answer = recording.first_step("a replacement answer", |step| {
            matches!(
                step.before.waiting_for,
                WaitingFor::ReplacementChoice { .. }
            )
        });
        assert!(answer
            .before
            .resolution_stack
            .active_batch_delivery_or_post_replacement_child()
            .is_some());
        assert_eq!(answer.before.deferred_triggers.len(), 1);
        assert!(matches!(
            answer.after.waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(answer.after.deferred_triggers.len(), 0);

        recording.assert_replays(11);
    }

    /// V9a (CR 104.3a + CR 608.2m + CR 800.4a): three players; P0 concedes at
    /// its own explore prompt under Topography Tracker, and the game goes on.
    #[test]
    fn a_format_11_explore_chooser_concession_is_rejected() {
        let recording =
            explore_prompt_concession_recording(GameScenario::new_n_player(3, 7), PlayerId(0));
        let concession = recording.steps.last().expect("the concession is recorded");
        // E3's first assertions: the chooser left and the game continues.
        assert!(!players::is_alive(&concession.after, PlayerId(0)));
        assert!(concession.after.game_end.is_none());
        assert!(!explore_prompt_open(&concession.after));

        recording.assert_rejected_at(concession.seq);
        recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
    }

    /// V9b: V9a's board, where the bystander P2 concedes instead. The chooser
    /// stays and the prompt stays open, so the format 11 recording replays.
    #[test]
    fn a_format_11_bystander_concession_at_an_explore_prompt_replays() {
        let recording =
            explore_prompt_concession_recording(GameScenario::new_n_player(3, 7), PlayerId(2));
        let concession = recording.steps.last().expect("the concession is recorded");
        assert!(players::is_alive(&concession.after, PlayerId(0)));
        assert!(explore_prompt_open(&concession.after));

        recording.assert_replays(11);
    }

    /// V9c (CR 104.1): two players; the chooser's concession ends the game, so
    /// the format 11 recording replays.
    #[test]
    fn a_format_11_explore_chooser_concession_that_ends_the_game_replays() {
        let recording = explore_prompt_concession_recording(GameScenario::new(), PlayerId(0));
        let concession = recording.steps.last().expect("the concession is recorded");
        assert!(!players::is_alive(&concession.after, PlayerId(0)));
        assert!(concession.after.game_end.is_some());

        recording.assert_replays(11);
    }

    /// V9d (CR 810.8a + CR 810.1 + CR 104.2a): Two-Headed Giant. P0's teammate
    /// P1 concedes at P0's explore prompt, which folds P0 out with its team and
    /// ends the game. The departure-keyed chooser test holds on this step; only
    /// the ended game keeps the format 11 recording replaying.
    #[test]
    fn a_format_11_two_headed_giant_teammate_concession_at_an_explore_prompt_replays() {
        let recording = explore_prompt_concession_recording(
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 7),
            PlayerId(1),
        );
        let concession = recording.steps.last().expect("the concession is recorded");
        assert_eq!(
            players::teammates(&concession.before, PlayerId(0)),
            vec![PlayerId(1)]
        );
        assert!(crate::game::topology::has_shared_life(
            &concession.before,
            PlayerId(0)
        ));
        let context = ExploreStepContext::capture(Some(11), &concession.before)
            .expect("an older recording captures the context");
        assert_eq!(context.prompt_chooser, Some(PlayerId(0)));
        assert!(!players::is_alive(&concession.after, PlayerId(0)));
        assert!(concession.after.game_end.is_some());
        assert!(matches!(
            concession.after.waiting_for,
            WaitingFor::GameOver { .. }
        ));

        recording.assert_replays(11);
    }

    /// V10: every explore recording above, stamped 12, replays to its live game.
    #[test]
    fn format_12_replays_every_explore_recording() {
        let recordings = [
            walker_tracker_nonland_recording().0,
            tracker_nonland_recording(),
            walker_land_recording().0,
            walker_tracker_land_recording(),
            walker_tracker_land_boundary_recording().0,
            departed_explorer_recording().0,
            walker_nonland_recording(),
            walker_nicanzil_land_recording(),
            redirected_scalelord_recording(Explores::TwiceUnderTracker),
            redirected_scalelord_recording(Explores::Once),
            explore_prompt_concession_recording(GameScenario::new_n_player(3, 7), PlayerId(0)),
            explore_prompt_concession_recording(GameScenario::new_n_player(3, 7), PlayerId(2)),
            explore_prompt_concession_recording(GameScenario::new(), PlayerId(0)),
            explore_prompt_concession_recording(
                GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 7),
                PlayerId(1),
            ),
        ];
        for recording in &recordings {
            recording.assert_replays(EXPLORE_COMPLETION_FORMAT_VERSION);
        }
    }
}
