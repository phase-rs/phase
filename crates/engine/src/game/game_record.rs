//! The one writer of [`GameRecord`], [`DamageTally`] and [`LossNotes`]: departures and damage as
//! they happen, and the result of each game as it ends.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::effects::deal_damage::DamageContext;
use super::game_object::GameObject;
use super::visibility::{self, IdentityProjection, HIDDEN_CARD_NAME};
use super::{derived_views, elimination, filter, match_flow, merge, players, sba, topology};
use crate::analysis::resource::ResourceAxis;
use crate::types::ability::{ResolvedAbility, TargetRef};
use crate::types::card_type::CoreType;
use crate::types::display_only::DisplayOnly;
use crate::types::events::LossReason;
use crate::types::game_record::{
    BlowCause, DamageCount, DamageTally, DepartedPlayer, FinalBlow, FinishedGame, GameDeparture,
    GameRecord, GameStanding, LethalCommander, LossNote, LossNotes, LossTotal, NotedSource,
    SeenCommanderHit, ShownCard, TopCard, TotalBefore,
};
use crate::types::game_state::{
    DamageRecord, GameState, StackEntryKind, TriggerSourceContext, WaitingFor, ZoneChangeRecord,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::match_config::MatchPhase;
use crate::types::object_data::DisplaySource;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::zones::Zone;

/// CR 104.3 + CR 800.4a: record the players in `leaving`, who leave in one event. `losses`
/// gives the reasons of the players who lost themselves; anyone without one there leaves with a
/// teammate (CR 810.8a / CR 810.8b).
///
/// Called before the departure is applied. A concession in the sideboarding window takes the
/// same route as one in a game, but the game it would be recorded in is over (CR 104.1).
pub(super) fn record_departure(
    state: &mut GameState,
    leaving: &[(PlayerId, BTreeSet<LossReason>)],
    losses: &BTreeMap<PlayerId, BTreeSet<LossReason>>,
) {
    if leaving.is_empty() || !game_is_running(state) {
        return;
    }
    let still_in: BTreeSet<PlayerId> = state
        .players
        .iter()
        .filter(|seat| !seat.is_eliminated && leaving.iter().all(|(player, _)| *player != seat.id))
        .map(|seat| seat.id)
        .collect();
    // CR 104.2c: a seat is still ahead while anyone on its side is in, even if it is out.
    let can_still_win = |player: &PlayerId| {
        topology::winning_side(state, *player)
            .iter()
            .any(|member| still_in.contains(member))
    };
    let place = 1 + life_totals(state)
        .iter()
        .filter(|members| members.iter().any(can_still_win))
        .count();
    let players = leaving
        .iter()
        .map(|(player, reasons)| DepartedPlayer {
            player: *player,
            reasons: reasons.clone(),
            with_teammate: losses.get(player).is_none_or(BTreeSet::is_empty),
            place: (!can_still_win(player)).then_some(place),
            life: recorded_life(state, *player),
            commander: reasons
                .contains(&LossReason::CommanderDamage)
                .then(|| lethal_commander(state, *player))
                .flatten(),
            final_blow: final_blow(state, *player, losses),
        })
        .collect();
    let departure = GameDeparture {
        turn: recorded_turn(state),
        players,
    };
    update(state, |record| record.departures.push(departure));
}

/// The one card that makes `leaver` go out, or the teammate they leave with.
///
/// Each reason to lose must rest on a total that was safe at the last check, and each of these
/// totals must have been brought to its limit by the same source alone.
fn final_blow(
    state: &GameState,
    leaver: PlayerId,
    losses: &BTreeMap<PlayerId, BTreeSet<LossReason>>,
) -> Option<FinalBlow> {
    let notes = &state.loss_notes.get().as_ref()?.notes;
    let mut behind: Vec<&LossNote> = Vec::new();
    for (&loser, reasons) in losses {
        if !elimination::living_loss_departure_seats(state, loser).any(|seat| seat == leaver) {
            continue;
        }
        for reason in reasons {
            let total = match reason {
                LossReason::LifeTotal => life_note_total(state, loser)?,
                LossReason::CommanderDamage => LossTotal::Commander {
                    player: loser,
                    commander: only_commander_at_limit(state, loser)?,
                },
                LossReason::DrewFromEmptyLibrary
                | LossReason::Poison
                | LossReason::Conceded
                | LossReason::EffectStatedLoss
                | LossReason::OpponentWon => return None,
            };
            let note = notes
                .iter()
                .find(|note| note.total == total && note.before == TotalBefore::Safe)?;
            if !behind.contains(&note) {
                behind.push(note);
            }
        }
    }
    fn one_source(note: &LossNote) -> Option<(ObjectIncarnationRef, PlayerId, &str)> {
        match &note.by {
            NotedSource::Alone {
                source,
                controller,
                card,
                ..
            } => Some((*source, *controller, &card.name)),
            NotedSource::SeveralOrUnknown => None,
        }
    }
    let blow = one_source(behind.first()?)?;
    if behind.iter().any(|note| one_source(note) != Some(blow)) {
        return None;
    }
    let is_commander_damage = |note: &LossNote| matches!(note.total, LossTotal::Commander { .. });
    let cause = if behind.iter().any(|note| is_commander_damage(note)) {
        // The same hits are behind the life lost, so only the commander's own totals count.
        behind.retain(|note| is_commander_damage(note));
        BlowCause::CommanderDamage
    } else {
        BlowCause::Damage
    };
    let mut blows = behind.iter().filter_map(|note| match &note.by {
        NotedSource::Alone {
            card,
            amount,
            taken_by,
            ..
        } => Some((card, *amount, *taken_by)),
        NotedSource::SeveralOrUnknown => None,
    });
    let (card, mut amount, mut taken_by) = blows.next()?;
    for (_, more, taker) in blows {
        amount = amount.checked_add(more)?;
        taken_by = taken_by.filter(|_| taken_by == taker);
    }
    Some(FinalBlow {
        card: card.clone(),
        controller: blow.1,
        cause,
        amount,
        taken_by,
    })
}

fn life_note_total(state: &GameState, player: PlayerId) -> Option<LossTotal> {
    if !players::has_life_loss_total(state, player) {
        return None;
    }
    let seat = match topology::shared_life_dedup_key(state, player) {
        topology::SharedLifeKey::IndividualSeat(seat) => seat,
        // Keep the saved PlayerId key stable even if its representative has left.
        topology::SharedLifeKey::SharedSide(_) => {
            first_seat(&topology::winning_side(state, player))?
        }
    };
    Some(LossTotal::Life(seat))
}

fn life_total_before(state: &GameState, player: PlayerId) -> TotalBefore {
    if players::LossPool::life_reached(state, player) {
        TotalBefore::AtLimit
    } else {
        TotalBefore::Safe
    }
}

/// The seat that stands for everyone who shares a total.
#[expect(clippy::disallowed_methods, reason = "a key, not a value a rule reads")]
fn first_seat(members: &[PlayerId]) -> Option<PlayerId> {
    members.iter().copied().min()
}

#[derive(Clone, Copy)]
pub(super) enum DamageAttribution {
    Unnamed,
    Live,
}

type FreshStackResolution = (*const GameState, ObjectId);

thread_local! {
    static FRESH_STACK_RESOLUTION: Cell<Option<FreshStackResolution>> = const { Cell::new(None) };
}

/// Only the stack's first synchronous execution can opt its damage instructions in.
/// An answer never re-enters this scope for the parked stack object.
#[must_use]
pub(super) struct FreshStackDamage(Option<FreshStackResolution>);

impl FreshStackDamage {
    pub(super) fn enter(state: &GameState, source: ObjectId) -> Self {
        Self(FRESH_STACK_RESOLUTION.replace(Some((std::ptr::from_ref(state), source))))
    }
}

impl Drop for FreshStackDamage {
    fn drop(&mut self) {
        FRESH_STACK_RESOLUTION.set(self.0);
    }
}

impl DamageAttribution {
    pub(super) fn for_resolution(state: &GameState, ability: &ResolvedAbility) -> Self {
        if FRESH_STACK_RESOLUTION.get() == Some((std::ptr::from_ref(state), ability.source_id)) {
            Self::Live
        } else {
            Self::Unnamed
        }
    }

    pub(super) fn for_recipients(self, state: &GameState, count: usize) -> FanoutAttribution {
        FanoutAttribution {
            attribution: self,
            frame: (count > 1).then(|| state.resolution_stack.last_post_replacement_frame_id()),
            shown: None,
        }
    }

    /// CR 120.4b + CR 120.4c: read the public faces after replacements, before
    /// any simultaneous result can dirty layers. Never park these readings.
    pub(super) fn read_batch<'a>(
        self,
        state: &GameState,
        hits: impl Iterator<Item = (PlayerId, Option<&'a ProposedEvent>)>,
    ) -> ShownDamageDealers {
        if matches!(self, Self::Unnamed) || state.loss_notes.get().is_none() {
            return ShownDamageDealers::default();
        }
        let readings = hits
            .enumerate()
            .filter_map(|(index, (controller, event))| {
                let event @ ProposedEvent::Damage {
                    target: TargetRef::Player(_),
                    amount,
                    ..
                } = event?
                else {
                    return None;
                };
                if *amount == 0 {
                    return None;
                }
                let dealer = self.dealer(event, controller, *amount)?.read(state)?;
                Some((index, dealer))
            })
            .collect();
        ShownDamageDealers { readings }
    }

    pub(super) fn dealer(
        self,
        event: &ProposedEvent,
        controller: PlayerId,
        damage: u32,
    ) -> Option<DamageDealer<'_>> {
        let (
            Self::Live,
            ProposedEvent::Damage {
                source_id,
                source_incarnation: Some(incarnation),
                source_name: Some(name),
                ..
            },
        ) = (self, event)
        else {
            return None;
        };
        Some(DamageDealer {
            source: ObjectIncarnationRef::of(*source_id, *incarnation),
            controller,
            damage,
            name,
        })
    }
}

/// One source whose replacements and results run recipient by recipient.
/// Keep its public face on the call stack, never in a continuation.
pub(super) struct FanoutAttribution {
    attribution: DamageAttribution,
    frame: Option<u64>,
    shown: Option<ShownDamageDealer>,
}

impl FanoutAttribution {
    pub(super) fn dealer<'a>(
        &'a mut self,
        state: &GameState,
        event: &'a ProposedEvent,
        ctx: &DamageContext,
    ) -> Option<DamageNoteDealer<'a>> {
        if ctx.guarantees_player_poison() {
            return None;
        }
        let ProposedEvent::Damage { target, amount, .. } = event else {
            return None;
        };
        let controller = ctx.controller;
        let dealer = self.attribution.dealer(event, controller, *amount)?;
        let player = matches!(target, TargetRef::Player(_));
        let Some(frame) = self.frame else {
            return player.then_some(DamageNoteDealer::Live(dealer));
        };
        if state.loss_notes.get().is_none()
            || state.resolution_stack.last_post_replacement_frame_id() != frame
        {
            return None;
        }
        // Even a permanent's result can dirty layers before the first player hit.
        // Only the face is shared: each hit has its own post-replacement amount.
        if let Some(shown) = &mut self.shown {
            if !player
                || shown.source != dealer.source
                || shown.controller != controller
                || shown.card.name != dealer.name
            {
                return None;
            }
            live_dealer(state, dealer)?;
            shown.damage = *amount;
        } else {
            self.shown = dealer.read(state);
            if self.shown.is_none() {
                self.attribution = DamageAttribution::Unnamed;
            }
        }
        player.then_some(DamageNoteDealer::Shown(self.shown.as_ref()?))
    }
}

/// Borrowed from a synchronously delivered damage event; never part of a proposal or save.
#[derive(Clone, Copy)]
pub(super) struct DamageDealer<'a> {
    source: ObjectIncarnationRef,
    controller: PlayerId,
    damage: u32,
    name: &'a str,
}

#[derive(Clone)]
pub(super) struct ShownDamageDealer {
    source: ObjectIncarnationRef,
    controller: PlayerId,
    damage: u32,
    card: Arc<ShownCard>,
}

impl DamageDealer<'_> {
    pub(super) fn read(self, state: &GameState) -> Option<ShownDamageDealer> {
        Some(ShownDamageDealer {
            source: self.source,
            controller: self.controller,
            damage: self.damage,
            card: Arc::new(card_shown_by(state, self)?),
        })
    }
}

/// Eligible readings in delivery order, indexed by delivery position.
/// A substitute can invalidate the unread tail.
#[derive(Default)]
pub(super) struct ShownDamageDealers {
    readings: smallvec::SmallVec<[(usize, ShownDamageDealer); 2]>,
}

impl ShownDamageDealers {
    pub(super) fn get(&self, index: usize) -> Option<&ShownDamageDealer> {
        let slot = self
            .readings
            .binary_search_by_key(&index, |(position, _)| *position)
            .ok()?;
        Some(&self.readings[slot].1)
    }

    pub(super) fn truncate(&mut self, index: usize) {
        let keep = self.readings.partition_point(|(pos, _)| *pos < index);
        self.readings.truncate(keep);
    }

    pub(super) fn clear(&mut self) {
        self.readings.clear();
    }
}

pub(super) enum DamageNoteDealer<'a> {
    /// Independent hits read at synchronous life settlement.
    Live(DamageDealer<'a>),
    /// Simultaneous hits share their pre-result read with any commander note.
    Shown(&'a ShownDamageDealer),
}

impl ShownDamageDealer {
    fn into_note(self, cause: BlowCause, player: PlayerId) -> NotedSource {
        NotedSource::Alone {
            source: self.source,
            controller: self.controller,
            card: self.card,
            cause,
            amount: self.damage,
            taken_by: Some(player),
        }
    }
}

/// CR 119.3: note that `player` is about to lose life, by the damage of `dealer` or by
/// something that names no source.
pub(super) fn note_life_loss(
    state: &mut GameState,
    player: PlayerId,
    dealer: Option<DamageNoteDealer<'_>>,
) {
    if state.loss_notes.get().is_none() {
        return;
    }
    let Some(total) = life_note_total(state, player) else {
        return;
    };
    note_loss(state, total, player, dealer, |state| {
        life_total_before(state, player)
    });
}

/// CR 704.3 + CR 704.4: a gain inside a resolution can hide a life total that
/// was already at its limit. Veto attribution without changing an earlier note.
pub(super) fn note_life_before_gain(state: &mut GameState, player: PlayerId) {
    let Some(kept) = state.loss_notes.get() else {
        return;
    };
    let Some(total) = life_note_total(state, player) else {
        return;
    };
    if kept.notes.iter().any(|note| note.total == total)
        || life_total_before(state, player) != TotalBefore::AtLimit
    {
        return;
    }
    let kept = state.loss_notes.get_mut().as_mut().expect("notes exist");
    Arc::make_mut(kept).notes.push(LossNote {
        total,
        before: TotalBefore::AtLimit,
        by: NotedSource::SeveralOrUnknown,
    });
}

/// CR 903.10a: note the combat damage a commander is about to be credited with.
pub(super) fn note_commander_damage(
    state: &mut GameState,
    player: PlayerId,
    commander: ObjectId,
    dealer: Option<&ShownDamageDealer>,
) {
    let total = LossTotal::Commander { player, commander };
    note_loss(
        state,
        total,
        player,
        dealer.map(DamageNoteDealer::Shown),
        |state| {
            let at_limit = sba::commander_damage_at_limit(state)
                .any(|entry| entry.player == player && entry.commander == commander);
            if at_limit {
                TotalBefore::AtLimit
            } else {
                TotalBefore::Safe
            }
        },
    );
}

fn note_loss(
    state: &mut GameState,
    total: LossTotal,
    player: PlayerId,
    dealer: Option<DamageNoteDealer<'_>>,
    read_before: impl FnOnce(&GameState) -> TotalBefore,
) {
    // A game saved without the notes may have lost some: they start at the next check.
    let Some(kept) = state.loss_notes.get() else {
        return;
    };
    let is_several =
        |note: &LossNote| note.total == total && matches!(note.by, NotedSource::SeveralOrUnknown);
    if kept.notes.iter().any(is_several) {
        return;
    }
    let before = read_before(state);
    let cause = match total {
        LossTotal::Commander { .. } => BlowCause::CommanderDamage,
        LossTotal::Life(_) | LossTotal::Poison(_) => BlowCause::Damage,
    };
    let by = dealer
        .and_then(|dealer| match dealer {
            DamageNoteDealer::Live(dealer) => Some(dealer.read(state)?.into_note(cause, player)),
            DamageNoteDealer::Shown(dealer) => Some(dealer.clone().into_note(cause, player)),
        })
        .unwrap_or(NotedSource::SeveralOrUnknown);
    let kept = state.loss_notes.get_mut().as_mut().expect("notes exist");
    let notes = &mut Arc::make_mut(kept).notes;
    match notes.iter_mut().find(|note| note.total == total) {
        Some(note) => note.by = joined(&note.by, by),
        None => notes.push(LossNote { total, before, by }),
    }
}

/// Two changes to one total: still one source only if both name the same one.
fn joined(earlier: &NotedSource, later: NotedSource) -> NotedSource {
    match (earlier, later) {
        (
            NotedSource::Alone {
                source,
                controller,
                card,
                cause,
                amount,
                taken_by,
            },
            NotedSource::Alone {
                source: later_source,
                controller: later_controller,
                card: later_card,
                cause: later_cause,
                amount: later_amount,
                taken_by: later_taken_by,
            },
        ) if (*source, *controller, *cause, &card.name)
            == (
                later_source,
                later_controller,
                later_cause,
                &later_card.name,
            ) =>
        {
            let Some(amount) = amount.checked_add(later_amount) else {
                return NotedSource::SeveralOrUnknown;
            };
            NotedSource::Alone {
                source: later_source,
                controller: later_controller,
                card: later_card,
                cause: later_cause,
                amount,
                taken_by: later_taken_by.filter(|_| *taken_by == later_taken_by),
            }
        }
        (NotedSource::Alone { .. }, NotedSource::Alone { .. })
        | (NotedSource::SeveralOrUnknown, NotedSource::Alone { .. })
        | (
            NotedSource::Alone { .. } | NotedSource::SeveralOrUnknown,
            NotedSource::SeveralOrUnknown,
        ) => NotedSource::SeveralOrUnknown,
    }
}

/// Clear the display notes once the loss check settles and play continues.
pub(super) fn forget_loss_notes(state: &mut GameState) {
    let notes = state.loss_notes.get().as_ref();
    if notes.is_none_or(|kept| **kept != LossNotes::default()) {
        state.loss_notes = DisplayOnly::new(Some(Arc::<LossNotes>::default()));
    }
}

/// CR 400.7: a zone change gives the source a new incarnation. The display record
/// needs a live source; gameplay can still use last known information (CR 608.2h).
fn card_shown_by(state: &GameState, dealer: DamageDealer<'_>) -> Option<ShownCard> {
    if super::layers::needs_read_settlement(state) {
        return None;
    }
    let object = live_dealer(state, dealer)?;
    let name = visible_damage_name(dealer.name)?;
    Some(shown_card(name, &PublicSource::Live(object)))
}

fn live_dealer<'a>(state: &'a GameState, dealer: DamageDealer<'_>) -> Option<&'a GameObject> {
    let source = dealer.source;
    let object = state.objects.get(&source.object_id)?;
    if object.incarnation != source.incarnation || object.controller != dealer.controller {
        return None;
    }
    let on_battlefield = state.battlefield.contains(&object.id);
    let resolving_spell = object.zone == Zone::Stack
        && state.resolving_stack_object == Some(source)
        && state.resolving_stack_entry.as_ref().is_some_and(|entry| {
            entry.id == object.id && matches!(entry.kind, StackEntryKind::Spell { .. })
        });
    if !on_battlefield && !resolving_spell {
        return None;
    }
    // CR 731.2 + CR 731.2a: A merged permanent has multiple components and normally takes
    // its characteristics from the topmost one. The result display does not pick one
    // component to name.
    if !object.merged_components.is_empty() {
        return None;
    }
    (live_face_is_public(state, object.id) && object.name == dealer.name).then_some(object)
}

/// CR 903.10a: the commander whose combat damage `player` loses to, as its last hit on them this
/// turn shows it, even if an earlier hit reached the limit. `None` when several reached the
/// limit, when it didn't hit them this turn, and when not every player could see it.
fn lethal_commander(state: &GameState, player: PlayerId) -> Option<LethalCommander> {
    let commander = only_commander_at_limit(state, player)?;
    let hit = state.damage_dealt_this_turn.iter().rev().find(|hit| {
        hit.is_combat && hit.source_id == commander && hit.target == TargetRef::Player(player)
    })?;
    let seen = SeenCommanderHit { commander, player };
    let seen_at_the_hit = state
        .damage_tally
        .get()
        .as_ref()
        .is_some_and(|tally| tally.seen_commander_hits.contains(&seen));
    // An effect can name a face-down commander, so its name alone doesn't show that it is one.
    // Under that name it is shown once every player can see which card it is.
    if !seen_at_the_hit {
        public_source(state, record_source(hit)?)?;
    }
    // CR 708.2a: it dealt the damage face down, even if it was turned face up since.
    if hit.source_name.is_empty() {
        return None;
    }
    Some(LethalCommander {
        name: hit.source_name.clone(),
        controller: hit.source_controller,
    })
}

fn only_commander_at_limit(state: &GameState, player: PlayerId) -> Option<ObjectId> {
    let mut at_limit = sba::commander_damage_at_limit(state).filter(|entry| entry.player == player);
    match (at_limit.next(), at_limit.next()) {
        (Some(entry), None) => Some(entry.commander),
        _ => None,
    }
}

/// CR 104.1: whether the game on the board has yet to end.
fn game_is_running(state: &GameState) -> bool {
    state.match_phase == MatchPhase::InGame
        && state.game_end.is_none()
        && !matches!(state.waiting_for, WaitingFor::GameOver { .. })
}

/// CR 120.1 + CR 102.2 + CR 102.3: count damage dealt to an opponent of the player who
/// controlled its source, under the name every player could see. A source that not everyone
/// could see is left out, and nothing says so.
pub(super) fn count_damage(state: &mut GameState, record: &DamageRecord) {
    let TargetRef::Player(target) = record.target else {
        return;
    };
    let player = record.source_controller;
    if !game_is_running(state) {
        return;
    }
    note_commander_hit(state, record, target);
    if !topology::is_opponent(state, player, target) {
        return;
    }
    let Some(source) = record_source(record).and_then(|source| public_source(state, source)) else {
        return;
    };
    let Some(name) = tally_source_name(state, &record.source_name, &source) else {
        return;
    };
    let known = state.damage_tally.get().as_ref().and_then(|tally| {
        tally
            .cards
            .iter()
            .position(|row| row.player == player && row.card.name == name)
    });
    let new_row = known.is_none().then(|| TopCard {
        player,
        card: Arc::new(shown_card(name, &source)),
        damage: 0,
    });
    edit_tally(state, |tally| {
        let cards = &mut tally.cards;
        let index = known.unwrap_or(cards.len());
        cards.extend(new_row);
        cards[index].damage = cards[index].damage.saturating_add(record.amount);
    });
}

/// CR 903.10a: keep whether every player could see the commander that dealt this combat damage,
/// before it can be turned face down or leave.
fn note_commander_hit(state: &mut GameState, record: &DamageRecord, player: PlayerId) {
    let is_commander = state
        .objects
        .get(&record.source_id)
        .is_some_and(|source| source.is_commander);
    if !record.is_combat || !is_commander {
        return;
    }
    let hit = SeenCommanderHit {
        commander: record.source_id,
        player,
    };
    let seen = record_source(record)
        .and_then(|source| public_source(state, source))
        .is_some();
    let known = state
        .damage_tally
        .get()
        .as_ref()
        .is_some_and(|tally| tally.seen_commander_hits.contains(&hit));
    if seen == known {
        return;
    }
    edit_tally(state, |tally| {
        if seen {
            tally.seen_commander_hits.push(hit);
        } else {
            tally.seen_commander_hits.retain(|earlier| *earlier != hit);
        }
    });
}

fn edit_tally(state: &mut GameState, edit: impl FnOnce(&mut DamageTally)) {
    let mut tally = std::mem::take(&mut state.damage_tally)
        .into_inner()
        // Only a game saved before this count existed has no tally.
        .unwrap_or_else(|| {
            Arc::new(DamageTally {
                count: DamageCount::Partial,
                ..DamageTally::default()
            })
        });
    edit(Arc::make_mut(&mut tally));
    state.damage_tally = DisplayOnly::new(Some(tally));
}

/// Say that some damage of this game is missing from the count.
pub(super) fn mark_damage_uncounted(state: &mut GameState) {
    edit_tally(state, |tally| tally.count = DamageCount::Partial);
}

/// A damage source that every player could see.
enum PublicSource<'a> {
    Live(&'a GameObject),
    /// CR 608.2h: the source as it last existed before it changed zones.
    Departed(&'a TriggerSourceContext),
}

/// Without an incarnation the id may belong to a later object (CR 400.7).
fn record_source(record: &DamageRecord) -> Option<ObjectIncarnationRef> {
    let incarnation = record.source_incarnation?;
    Some(ObjectIncarnationRef::of(record.source_id, incarnation))
}

/// The damage source `dealer`, if every player could see which card it was. Says nothing about
/// the name.
fn public_source(state: &GameState, dealer: ObjectIncarnationRef) -> Option<PublicSource<'_>> {
    let live = state
        .objects
        .get(&dealer.object_id)
        .filter(|object| object.incarnation == dealer.incarnation);
    if let Some(object) = live {
        return live_face_is_public(state, object.id).then_some(PublicSource::Live(object));
    }
    let (departure, context) = departure_of(state, dealer)?;
    // CR 708.9: departure reveals a face-down permanent. That reveal does not make its identity
    // public at the earlier hit.
    if departure.departed_face_down() || may_have_left_as_a_pile(state, departure, context) {
        return None;
    }
    let was_public = departure.from_zone.is_some_and(Zone::is_public)
        // A card discarded for its own ability is seen where it arrived.
        || departure
            .recorded_zone_change_successor()
            .is_some_and(|arrived| {
                state
                    .objects
                    .get(&arrived.object_id)
                    .is_some_and(|object| object.incarnation == arrived.incarnation)
                    && visibility::unseated_identity(state, arrived.object_id).is_none()
            });
    was_public.then_some(PublicSource::Departed(context))
}

fn live_face_is_public(state: &GameState, object: ObjectId) -> bool {
    // CR 731.2a + CR 731.2e: a pile has the top card's face and face-down status.
    matches!(
        visibility::unseated_identity(state, object),
        None | Some(IdentityProjection::FaceDownComponentRedacted)
    )
}

/// CR 608.2h: this turn's zone change in which `source` stopped being that object (CR 400.7), with
/// what it was then. For a merged permanent (CR 731.3) that can be another card of the pile.
/// The last one: a token made this turn also has a record of its creation, under the same
/// incarnation, which `GameState::incarnation_departure_record` finds first.
pub(super) fn departure_of(
    state: &GameState,
    source: ObjectIncarnationRef,
) -> Option<(&ZoneChangeRecord, &TriggerSourceContext)> {
    state
        .zone_changes_this_turn
        .iter()
        .rev()
        .filter_map(|change| Some((change, change.trigger_source_context()?)))
        .find(|(_, context)| context.identity.reference == source)
}

/// CR 731.3: whether `departure` may be that of a merged permanent. The pile is taken apart
/// before its last known information is recorded, so that can name the wrong card.
fn may_have_left_as_a_pile(
    state: &GameState,
    departure: &ZoneChangeRecord,
    context: &TriggerSourceContext,
) -> bool {
    if departure.from_zone != Some(Zone::Battlefield) {
        return false;
    }
    let source = context.identity.reference;
    let survivor = merge::departure_successor(source.object_id, source.incarnation);
    state
        .objects
        .values()
        .any(|object| object.split_from_merge_survivor == Some(survivor))
        // A card of a pile loses its mark when it moves on, so its pile is unknown.
        || state.zone_changes_this_turn.iter().any(|change| {
            change.from_zone.is_none()
                && change.to_zone != Zone::Battlefield
                && change
                    .trigger_source_context()
                    .is_some_and(|card| card.identity.expected_zone == Zone::Battlefield)
                && state
                    .objects
                    .get(&change.object_id)
                    .is_none_or(|object| object.split_from_merge_survivor.is_none())
        })
}

/// The name `source` had when it dealt the damage. That is `dealt_as`, the damage record's: the
/// object may lack its copied name while a loop shortcut's repetitions are applied.
fn tally_source_name<'a>(
    state: &GameState,
    dealt_as: &'a str,
    source: &PublicSource<'a>,
) -> Option<&'a str> {
    let name = match source {
        // CR 114.3: most emblems have no name; an emblem is shown under the card that made it.
        PublicSource::Live(object) if object.is_emblem => {
            object.emblem_source.as_ref()?.name.as_str()
        }
        PublicSource::Live(_) => dealt_as,
        // Of the cards that left a hidden zone, the engine keeps last known information only
        // for a hand card that is an ability's source, and it drops all of it when the step
        // changes. The zone-change record then has the name.
        PublicSource::Departed(context)
            if dealt_as.is_empty()
                && filter::exit_lki_for_incarnation(
                    state,
                    context.identity.reference.object_id,
                    context.identity.reference.incarnation,
                )
                .is_none() =>
        {
            // A countered Adventure is recorded under its creature's face.
            let shows_another_face = context.identity.expected_zone == Zone::Stack
                && !context
                    .lki
                    .card_types
                    .iter()
                    .any(|kind| matches!(kind, CoreType::Instant | CoreType::Sorcery));
            if shows_another_face {
                return None;
            }
            context.lki.name.as_str()
        }
        PublicSource::Departed(_) => dealt_as,
    };
    visible_damage_name(name)
}

fn visible_damage_name(name: &str) -> Option<&str> {
    // CR 708.2a: this also keeps out a face-down object whose own face was not kept, which
    // `unseated_identity` does not report.
    (!name.is_empty() && name != HIDDEN_CARD_NAME).then_some(name)
}

/// `name` with the picture `source` showed under that name, or with none if it shows another.
fn shown_card(name: &str, source: &PublicSource) -> ShownCard {
    let nameless = ShownCard {
        name: name.to_owned(),
        display_source: DisplaySource::Card,
        printed_ref: None,
        printing: None,
        token_image_ref: None,
        token_art: None,
    };
    match source {
        PublicSource::Live(object) if object.is_emblem || object.name == name => ShownCard {
            display_source: object.display_source,
            printed_ref: derived_views::live_source_printed_ref(object).cloned(),
            // The printing is the physical card's, so under a copied face it would name it. A
            // copied spell carries the original's, but no card represents it (CR 707.10).
            printing: (object.is_emblem
                || object.is_represented_by_a_card()
                    && object.printed_ref == object.base_printed_ref)
                .then(|| derived_views::live_source_printing(object).into_inner())
                .flatten(),
            token_image_ref: object.token_image_ref.clone(),
            token_art: object.token_art.clone(),
            ..nameless
        },
        PublicSource::Departed(context) if context.lki.name == name => {
            let is_token_face = context.printed_ref.is_none()
                && (context.is_token || context.lki.token_image_ref.is_some());
            ShownCard {
                display_source: if is_token_face {
                    DisplaySource::Token
                } else {
                    DisplaySource::Card
                },
                printed_ref: context.printed_ref.clone(),
                token_image_ref: context.lki.token_image_ref.clone(),
                ..nameless
            }
        }
        PublicSource::Live(_) | PublicSource::Departed(_) => nameless,
    }
}

/// The row with the most damage, the first of them on a tie.
fn best<'a>(rows: impl Iterator<Item = &'a TopCard>) -> Option<&'a TopCard> {
    rows.reduce(|best, row| if row.damage > best.damage { row } else { best })
}

/// CR 104.1: freeze the result of the game that just ended, before the match moves on.
/// `winner` is the deciding winner `elimination::end_game` records.
pub(super) fn record_result(state: &mut GameState, winner: Option<PlayerId>) {
    let game_number = state.game_number;
    let recorded = state.game_record.get().as_ref();
    if recorded.is_some_and(|record| {
        record
            .finished
            .iter()
            .any(|game| game.game_number == game_number)
    }) {
        return;
    }
    let departures = recorded.map_or_else(Vec::new, |record| record.departures.clone());
    let winners = winner.map_or_else(Vec::new, |winner| topology::winning_side(state, winner));
    let partial = state
        .players
        .iter()
        .any(|seat| seat.is_eliminated && departure_index(&departures, seat.id).is_none());
    let tally = state.damage_tally.get().as_deref();
    let rows = tally.map_or(&[][..], |tally| &tally.cards);
    let mut seats: Vec<PlayerId> = state.players.iter().map(|seat| seat.id).collect();
    seats.sort_unstable();
    let result = FinishedGame {
        game_number,
        top_cards: seats
            .iter()
            .filter_map(|seat| best(rows.iter().filter(|row| row.player == *seat)))
            .cloned()
            .collect(),
        headline_card: best(rows.iter().filter(|row| winners.contains(&row.player))).cloned(),
        damage_count: tally.map_or(DamageCount::Partial, |tally| tally.count),
        standings: standings(state, &winners, &departures),
        winners,
        turn: recorded_turn(state),
        departures,
        partial,
    };
    update(state, |record| record.finished.push(result));
}

/// The record the next game of the match starts with: the finished games, and nobody out.
pub(super) fn carried_to_next_game(state: &GameState) -> DisplayOnly<Option<Arc<GameRecord>>> {
    let record = state.game_record.get().as_ref();
    DisplayOnly::new(
        record
            .filter(|record| !record.finished.is_empty())
            .map(|record| {
                Arc::new(GameRecord {
                    departures: Vec::new(),
                    finished: record.finished.clone(),
                })
            }),
    )
}

/// The index in [`GameRecord::finished`] of the result of the game on the board, once it has
/// ended. `None` during a game, and when a match forfeit or settlement decided the match
/// instead: the last recorded game is then an earlier one, or one whose result no longer
/// stands. A settlement that agrees with a match its games already completed changes
/// nothing, so that game's result still shows.
pub(super) fn result_on_board(state: &GameState) -> Option<usize> {
    let finished = &state.game_record.get().as_ref()?.finished;
    let last = finished.last()?;
    let stands = match state.match_phase {
        MatchPhase::BetweenGames => true,
        MatchPhase::InGame | MatchPhase::Completed => {
            matches!(state.waiting_for, WaitingFor::GameOver { .. })
                && state.match_forfeit_result.is_none()
                && last.winners == elimination::game_winners(state)
        }
    };
    (stands && last.game_number == match_flow::game_on_board(state)).then(|| finished.len() - 1)
}

fn update(state: &mut GameState, edit: impl FnOnce(&mut GameRecord)) {
    let mut record = std::mem::take(&mut state.game_record)
        .into_inner()
        .unwrap_or_default();
    edit(Arc::make_mut(&mut record));
    state.game_record = DisplayOnly::new(Some(record));
}

fn recorded_turn(state: &GameState) -> Option<u32> {
    (state.turn_number > 0).then_some(state.turn_number)
}

/// CR 119.3 + CR 810.9a: the life total `player` plays with, read while they are in the game.
/// `None` where a loop marked it unbounded in `unbounded_resources`: the stored number is then
/// only where the shortcut stopped.
fn recorded_life(state: &GameState, player: PlayerId) -> Option<i32> {
    let has_no_life_total = state
        .players
        .iter()
        .any(|seat| seat.id == player && seat.has_no_life_total);
    let shared_with = topology::shared_life_members(state, player);
    let unbounded = state
        .unbounded_resources
        .values()
        .flatten()
        .any(|axis| matches!(axis, ResourceAxis::Life(seat) if shared_with.contains(seat)));
    if has_no_life_total || unbounded {
        return None;
    }
    players::displayed_life_total(state, player)
}

/// Every seat, grouped by the life total it plays with, in seat order.
fn life_totals(state: &GameState) -> Vec<Vec<PlayerId>> {
    let mut seats: Vec<PlayerId> = state.players.iter().map(|seat| seat.id).collect();
    seats.sort_unstable();
    let mut totals: Vec<(topology::SharedLifeKey, Vec<PlayerId>)> = Vec::new();
    for seat in seats {
        let key = topology::shared_life_dedup_key(state, seat);
        match totals.iter_mut().find(|(known, _)| *known == key) {
            Some((_, members)) => members.push(seat),
            None => totals.push((key, vec![seat])),
        }
    }
    totals.into_iter().map(|(_, members)| members).collect()
}

/// The life of one life total: what its members still in the game have, else what the last of
/// them left with.
fn final_life(
    state: &GameState,
    members: &[PlayerId],
    departures: &[GameDeparture],
) -> Option<i32> {
    let still_in = state
        .players
        .iter()
        .find(|seat| members.contains(&seat.id) && !seat.is_eliminated);
    match still_in {
        Some(seat) => recorded_life(state, seat.id),
        None => departures
            .iter()
            .rev()
            .flat_map(|departure| &departure.players)
            .find(|departed| members.contains(&departed.player))
            .and_then(|departed| departed.life),
    }
}

fn departure_index(departures: &[GameDeparture], player: PlayerId) -> Option<usize> {
    departures.iter().position(|departure| {
        departure
            .players
            .iter()
            .any(|departed| departed.player == player)
    })
}

/// How far a side got, worst first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Finish {
    /// Out, but the departure was not recorded.
    Unrecorded,
    /// Out with the departure at this index.
    Out(usize),
    /// In the game when it ended, or on a side that drew it.
    StillIn,
    Won,
}

fn standings(
    state: &GameState,
    winners: &[PlayerId],
    departures: &[GameDeparture],
) -> Vec<GameStanding> {
    // CR 104.4a + CR 104.4d: the last departure drew the game when it left nobody who could
    // play on. A Horde seat has no life total and never leaves, so it does not count as
    // playing on.
    let drawing_departure = (winners.is_empty()
        && state
            .players
            .iter()
            .all(|seat| seat.is_eliminated || seat.has_no_life_total))
    .then(|| departures.len().checked_sub(1))
    .flatten();
    let is_in = |player: &PlayerId| {
        state
            .players
            .iter()
            .any(|seat| seat.id == *player && !seat.is_eliminated)
    };
    // CR 104.2c + CR 104.3g + CR 104.4d: a side stands or falls together, so a member who left
    // earlier did as well as the rest of their side, whether it won, drew or lost. It is out
    // with its last member.
    let finish_of = |player: PlayerId| {
        let side = topology::winning_side(state, player);
        let last_out = departures.iter().rposition(|departure| {
            departure
                .players
                .iter()
                .any(|departed| side.contains(&departed.player))
        });
        if side.iter().any(|member| winners.contains(member)) {
            Finish::Won
        } else if side.iter().any(is_in)
            || (drawing_departure.is_some() && last_out == drawing_departure)
        {
            Finish::StillIn
        } else {
            last_out.map_or(Finish::Unrecorded, Finish::Out)
        }
    };
    // Players who share a life total are on one side.
    let finishes: Vec<(Vec<PlayerId>, Finish)> = life_totals(state)
        .into_iter()
        .map(|members| {
            let finish = finish_of(members[0]);
            (members, finish)
        })
        .collect();
    let mut standings: Vec<GameStanding> = finishes
        .iter()
        .map(|(members, finish)| GameStanding {
            players: members.clone(),
            place: 1 + finishes.iter().filter(|(_, other)| other > finish).count(),
            won: *finish == Finish::Won,
            life: final_life(state, members, departures),
        })
        .collect();
    standings.sort_by_key(|standing| standing.place);
    standings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::elimination::end_game;
    use crate::game::ledger::apply_resolved_ledger_edit;
    use crate::game::object_reads::Reader;
    use crate::game::scenario::{GameRunner, GameScenario};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::game::zones::move_to_zone;
    use crate::test_support::shared_card_db;
    use crate::types::ability::{Effect, ManaProduction};
    use crate::types::actions::GameAction;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        CastPaymentMode, CastingVariant, GameEnd, GameEndCause, WaitingFor,
    };
    use crate::types::identifiers::ObjectId;
    use crate::types::mana::{ManaColor, ManaType, ManaUnit};
    use crate::types::phase::Phase;
    use crate::types::resolved_commands::{ResolvedLedgerEdit, ResolvedLedgerEditCommand};

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);
    const P2: PlayerId = PlayerId(2);

    fn recorded(state: &GameState) -> &GameRecord {
        let record = state.game_record.get().as_ref();
        record.expect("something is recorded")
    }

    fn places(state: &GameState) -> Vec<(PlayerId, usize, bool)> {
        let record = recorded(state);
        assert_eq!(record.finished.len(), 1);
        record.finished[0]
            .standings
            .iter()
            .map(|standing| (standing.players[0], standing.place, standing.won))
            .collect()
    }

    #[test]
    fn unbounded_life_is_left_out() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 2, 1);
        state
            .unbounded_resources
            .insert(P0, BTreeSet::from([ResourceAxis::Life(P1)]));
        end_game(
            &mut state,
            GameEnd {
                winner: Some(P0),
                cause: GameEndCause::MandatoryLoop,
            },
            &mut Vec::new(),
        );
        let record = recorded(&state);
        let life: Vec<Option<i32>> = record.finished[0]
            .standings
            .iter()
            .map(|standing| standing.life)
            .collect();
        assert_eq!(life, [Some(20), None]);
    }

    /// A loop can win outright, with nobody eliminated.
    #[test]
    fn opponents_still_in_when_a_player_wins_share_the_next_place() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 1);
        end_game(
            &mut state,
            GameEnd {
                winner: Some(P1),
                cause: GameEndCause::MandatoryLoop,
            },
            &mut Vec::new(),
        );
        assert_eq!(
            places(&state),
            [(P1, 1, true), (P0, 2, false), (P2, 2, false)]
        );
    }

    #[test]
    fn a_game_has_one_result() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 2, 1);
        end_game(
            &mut state,
            GameEnd {
                winner: Some(P0),
                cause: GameEndCause::Rules,
            },
            &mut Vec::new(),
        );
        end_game(
            &mut state,
            GameEnd {
                winner: None,
                cause: GameEndCause::Rules,
            },
            &mut Vec::new(),
        );
        assert_eq!(places(&state), [(P0, 1, true), (P1, 2, false)]);
    }

    fn rows(state: &GameState) -> Vec<(PlayerId, &str, u32)> {
        let tally = state.damage_tally.get().as_ref().expect("a running count");
        let rows = tally.cards.iter();
        rows.map(|row| (row.player, row.card.name.as_str(), row.damage))
            .collect()
    }

    /// P0's `source` deals 1 damage to P1, as the ledger records it.
    fn hit(state: &mut GameState, source: ObjectId, incarnation: Option<u64>, name: &str) {
        let expected_len = state.damage_dealt_this_turn.len();
        let command = ResolvedLedgerEditCommand {
            cause: state.current_or_begin_rules_execution_node(),
            edit: ResolvedLedgerEdit::DamageDealt {
                expected_len: u32::try_from(expected_len).unwrap(),
                record: Box::new(DamageRecord {
                    source_id: source,
                    source_controller: P0,
                    source_incarnation: incarnation,
                    source_name: name.to_string(),
                    target: TargetRef::Player(P1),
                    amount: 1,
                    ..Default::default()
                }),
            },
        };
        apply_resolved_ledger_edit(state, &command).expect("the hit is recorded");
        assert_eq!(state.damage_dealt_this_turn.len(), expected_len + 1);
    }

    fn main_phase() -> GameScenario {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
    }

    #[test]
    fn final_blow_omits_an_unrepresentable_amount() {
        let mut scenario = main_phase();
        let name = "Grizzly Bears";
        let bears = scenario.add_real_card(P0, name, Zone::Battlefield, shared_card_db());
        let runner = scenario.build();
        let object = &runner.state().objects[&bears];
        let hit = |amount| NotedSource::Alone {
            source: ObjectIncarnationRef::of(bears, object.incarnation),
            controller: P0,
            card: Arc::new(shown_card(name, &PublicSource::Live(object))),
            cause: BlowCause::Damage,
            amount,
            taken_by: Some(P1),
        };
        let exact = joined(&hit(u32::MAX - 1), hit(1));
        assert_eq!(exact, hit(u32::MAX));
        assert_eq!(joined(&exact, hit(1)), NotedSource::SeveralOrUnknown);
    }

    #[test]
    fn final_blow_projection_uses_battlefield_membership() {
        let mut scenario = main_phase();
        let name = "Grizzly Bears";
        let bears = scenario.add_real_card(P0, name, Zone::Battlefield, shared_card_db());
        let mut runner = scenario.build();
        let state = runner.state_mut();
        crate::game::layers::flush_layers(state);
        let dealer = DamageDealer {
            source: ObjectIncarnationRef::of(bears, state.objects[&bears].incarnation),
            controller: P0,
            damage: 2,
            name,
        };

        // The zone tag alone neither grants nor vetoes battlefield membership.
        state.objects.get_mut(&bears).unwrap().zone = Zone::Exile;
        assert_eq!(
            card_shown_by(state, dealer).map(|card| card.name),
            Some(name.to_owned())
        );
        state.objects.get_mut(&bears).unwrap().zone = Zone::Battlefield;
        state.battlefield.retain(|id| *id != bears);
        assert_eq!(card_shown_by(state, dealer), None);
    }

    fn fund(runner: &mut GameRunner, mana: &[ManaType]) {
        for &kind in mana {
            let unit = ManaUnit::new(kind, ObjectId(0), false, vec![]);
            runner.state_mut().add_mana_to_pool(P0, unit);
        }
    }

    fn ready_priority(runner: &mut GameRunner, player: PlayerId) {
        for _ in 0..4 {
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { player: holder } if holder == player => return,
                WaitingFor::Priority { .. } => {
                    runner.pass_holding_team().expect("pass priority");
                }
                other => panic!("unexpected prompt: {other:?}"),
            }
        }
        panic!("never reached {player:?}'s priority");
    }

    fn next_turn(runner: &mut GameRunner, player: PlayerId) {
        let turn = runner.state().turn_number;
        for _ in 0..80 {
            let state = runner.state();
            let at_priority = WaitingFor::Priority { player };
            if state.turn_number > turn
                && state.active_player == player
                && state.phase == Phase::PreCombatMain
                && state.waiting_for == at_priority
            {
                return;
            }
            match runner.state().waiting_for.clone() {
                WaitingFor::DeclareAttackers { .. } => {
                    runner.declare_attackers(&[]).expect("no attack");
                }
                WaitingFor::DeclareBlockers { .. } => {
                    runner.declare_blockers(&[]).expect("no block");
                }
                WaitingFor::Priority { .. } => {
                    runner.pass_holding_team().expect("pass priority");
                }
                other => panic!("unexpected prompt: {other:?}"),
            }
        }
        panic!("never reached the next turn of {player:?}");
    }

    fn two_red_mana_ability(runner: &GameRunner, source: ObjectId) -> usize {
        runner.state().objects[&source]
            .abilities
            .iter()
            .position(|ability| {
                matches!(
                    &*ability.effect,
                    Effect::Mana {
                        produced: ManaProduction::Fixed { colors, .. },
                        ..
                    } if colors.len() == 2 && colors.iter().all(|color| *color == ManaColor::Red)
                )
            })
            .expect("an ability adding two red mana")
    }

    fn emblem_ability(runner: &GameRunner, source: ObjectId) -> usize {
        runner.state().objects[&source]
            .abilities
            .iter()
            .position(|ability| matches!(*ability.effect, Effect::CreateEmblem { .. }))
            .expect("an emblem ability")
    }

    /// A loop shortcut may apply a hit before it derives the layers, while a copy still shows its
    /// own card. The state is built by hand because the loop shortcut's batched step has no ready
    /// helper to reach it from a real game.
    #[test]
    fn a_copy_without_derived_layers_counts_under_the_name_it_hit_with() {
        const COPIED: &str = "Prodigal Sorcerer";
        let db = shared_card_db();
        let mut scenario = main_phase();
        let sorcerer = scenario.add_real_card(P1, COPIED, Zone::Battlefield, db);
        let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::Blue; 4]);
        runner.cast(clone).commit();
        runner.pass_both_players();
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("enter as a copy");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(sorcerer)),
            })
            .expect("copy the Sorcerer");
        let state = runner.state_mut();
        crate::game::layers::flush_layers(state);
        let copied = state.objects[&sorcerer].printed_ref.clone();
        assert!(copied.is_some());
        assert_eq!(state.objects[&clone].name, COPIED);
        assert_eq!(state.objects[&clone].printed_ref, copied);
        assert_ne!(state.objects[&clone].base_printed_ref, copied);

        let incarnation = state.objects[&clone].incarnation;
        let mut unhit = state.clone();
        hit(state, clone, Some(incarnation), COPIED);
        for state in [&mut *state, &mut unhit] {
            let object = state.objects.get_mut(&clone).unwrap();
            object.incarnation += 1;
            object.revert_layered_characteristics_to_base();
            let printing = crate::types::card_printing::CardPrinting::owner("tst", "1");
            object.printing = DisplayOnly::new(Some(Arc::new(printing)));
            assert_eq!(object.name, "Clone");
            hit(state, clone, Some(incarnation + 1), COPIED);
        }
        let card = |state: &GameState| {
            let tally = state.damage_tally.get().as_ref().expect("a running count");
            tally.cards[0].card.as_ref().clone()
        };
        assert_eq!(rows(state), [(P0, COPIED, 2)]);
        assert_eq!(card(state).printed_ref, copied);

        assert_eq!(rows(&unhit), [(P0, COPIED, 1)]);
        assert_eq!(card(&unhit).printed_ref, None);
        assert_eq!(card(&unhit).printing, None);
    }

    /// CR 608.2h: the damage of a spell that has left the stack, after a change of step dropped
    /// its last known information. The zone change still names it, unless it shows another face.
    /// The state is built by hand because no real card sequence is known that deals a spell's
    /// damage after a change of step has dropped its last known information.
    #[test]
    fn a_departed_spell_without_last_known_information_is_named_by_its_zone_change() {
        let db = shared_card_db();
        for (name, mana, countered_adventure) in [
            ("Shock", &[ManaType::Red][..], false),
            ("Bonecrusher Giant", &[ManaType::Red; 2][..], true),
        ] {
            let mut scenario = main_phase();
            let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
            let mut runner = scenario.build();
            fund(&mut runner, mana);
            let cast = runner.cast(spell).target_player(P1);
            if countered_adventure {
                cast.adventure_face(false).commit();
            } else {
                cast.commit();
            }
            let state = runner.state_mut();
            let incarnation = state.objects[&spell].incarnation;
            state.stack.pop_back();
            if countered_adventure {
                assert_eq!(state.objects[&spell].name, "Stomp");
                crate::game::stack::restore_alternative_spell_face_before_zone_delivery(
                    state,
                    spell,
                    CastingVariant::Adventure,
                );
            }
            move_to_zone(state, spell, Zone::Graveyard, &mut Vec::new());
            state.lki_by_incarnation.clear();
            let departure = state.zone_changes_this_turn.iter().next_back();
            let context = departure.and_then(|change| change.trigger_source_context());
            let context = context.expect("the zone change is recorded");
            assert_eq!(context.identity.reference.incarnation, incarnation);
            assert_eq!(context.lki.name, name);

            hit(state, spell, Some(incarnation), "");
            if countered_adventure {
                assert!(rows(state).is_empty(), "{:?}", rows(state));
            } else {
                assert_eq!(rows(state), [(P0, "Shock", 1)]);
                let tally = state.damage_tally.get().as_ref().unwrap();
                let printed_ref = &tally.cards[0].card.printed_ref;
                assert!(printed_ref.is_some());
                assert_eq!(*printed_ref, state.objects[&spell].printed_ref);
            }
        }
    }

    /// CR 608.2h + CR 114.3: Chandra's emblem still deals its 5 and credits
    /// Chandra after her card has been exiled with the -7 ability on the stack.
    #[test]
    fn a_real_chandra_emblem_credits_chandra_after_her_card_has_left_the_graveyard() {
        let db = shared_card_db();
        let mut scenario = main_phase();
        for player in [P0, P1] {
            for _ in 0..5 {
                scenario.add_real_card(player, "Mountain", Zone::Library, db);
            }
        }
        let chandra =
            scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db);
        let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
        let cremate = scenario.add_real_card(P1, "Cremate", Zone::Hand, db);
        let mut runner = scenario.build();
        let chandra_ref = runner.state().objects[&chandra].printed_ref.clone();
        assert!(chandra_ref.is_some(), "reach guard: a real card");
        let plus_two_red = two_red_mana_ability(&runner, chandra);
        let ultimate = emblem_ability(&runner, chandra);
        for _ in 0..3 {
            runner.activate(chandra, plus_two_red).resolve();
            next_turn(&mut runner, P1);
            next_turn(&mut runner, P0);
        }
        assert_eq!(
            runner.state().objects[&chandra].loyalty(Reader::Outside),
            Some(7)
        );
        runner
            .act(GameAction::ActivateAbility {
                source_id: chandra,
                ability_index: ultimate,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate the -7");
        let state = runner.state();
        assert_eq!(state.stack.len(), 1, "reach guard: the -7 waits");
        assert_eq!(state.objects[&chandra].zone, Zone::Graveyard);

        let mana = ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
        runner.state_mut().add_mana_to_pool(P1, mana);
        ready_priority(&mut runner, P1);
        runner.cast(cremate).target_object(chandra).resolve();
        let state = runner.state();
        assert_eq!(state.objects[&chandra].zone, Zone::Exile);
        assert!(state.stack.is_empty(), "reach guard: both resolved");
        let emblem = *state.command_zone.last().expect("reach guard: an emblem");
        let source = state.objects[&emblem]
            .emblem_source
            .as_ref()
            .expect("reach guard: the emblem names its maker");
        assert_eq!(source.name, "Chandra, Torch of Defiance");
        assert_eq!(source.printed_ref, chandra_ref);

        let mana = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
        runner.state_mut().add_mana_to_pool(P0, mana);
        ready_priority(&mut runner, P0);
        runner.cast(shock).target_player(P1).resolve();
        assert_eq!(runner.life(P1), 13);
        assert_eq!(
            rows(runner.state()),
            [(P0, "Chandra, Torch of Defiance", 5), (P0, "Shock", 2)]
        );
        let tally = runner
            .state()
            .damage_tally
            .get()
            .as_ref()
            .expect("a running count");
        assert_eq!(tally.cards[0].card.printed_ref, chandra_ref);
    }

    /// CR 400.7: no printed card deals damage without an incarnation; the nearest is a Grizzly Bears
    /// hit. Without one, the id may belong to a later object.
    #[test]
    fn a_damage_record_without_a_source_incarnation_is_left_out() {
        let db = shared_card_db();
        let mut scenario = main_phase();
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        hit(state, bears, None, "Grizzly Bears");
        assert!(rows(state).is_empty(), "{:?}", rows(state));
    }

    /// The emblem of Chandra, Torch of Defiance in a game saved before emblems kept their maker:
    /// there is no card to credit.
    #[test]
    fn an_emblem_without_its_maker_is_left_out() {
        let scenario = main_phase();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let emblem =
            crate::game::effects::create_emblem::grant_emblem(state, P0, vec![], vec![], vec![]);
        assert!(state.objects[&emblem].emblem_source.is_none());
        let incarnation = Some(state.objects[&emblem].incarnation);
        hit(state, emblem, incarnation, "Emblem");
        assert!(rows(state).is_empty(), "{:?}", rows(state));
    }

    /// A fresh tally writes no partial key; a partial one writes `"partial": true`.
    /// A tally without the key reads as complete.
    #[test]
    fn a_fresh_damage_tally_writes_no_partial_and_reads_as_complete() {
        let fresh = serde_json::to_value(DamageTally::default()).expect("wire");
        assert!(fresh.get("partial").is_none(), "{fresh}");
        let partial = DamageTally {
            count: DamageCount::Partial,
            ..DamageTally::default()
        };
        let wire = serde_json::to_value(partial).expect("wire");
        assert_eq!(
            wire.get("partial"),
            Some(&serde_json::Value::Bool(true)),
            "{wire}"
        );
        let read: DamageTally =
            serde_json::from_value(serde_json::json!({ "cards": [] })).expect("read");
        assert_eq!(read.count, DamageCount::Complete);
    }

    /// A result always writes `damage_partial` as a JSON boolean, and a result
    /// without that key reads as partial.
    #[test]
    fn a_finished_game_writes_damage_partial_always_and_reads_it_as_partial() {
        let result = |count: DamageCount| FinishedGame {
            game_number: 1,
            winners: vec![],
            turn: None,
            departures: vec![],
            standings: vec![],
            partial: false,
            top_cards: vec![],
            headline_card: None,
            damage_count: count,
        };
        for (count, partial) in [(DamageCount::Complete, false), (DamageCount::Partial, true)] {
            let wire = serde_json::to_value(result(count)).expect("wire");
            assert_eq!(
                wire.get("damage_partial")
                    .and_then(serde_json::Value::as_bool),
                Some(partial),
                "{wire}"
            );
        }
        let older = serde_json::json!({
            "game_number": 1,
            "winners": [],
            "turn": null,
            "departures": [],
            "standings": []
        });
        let read: FinishedGame = serde_json::from_value(older).expect("read");
        assert_eq!(read.damage_count, DamageCount::Partial);
    }
}
