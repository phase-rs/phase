use std::collections::HashSet;

use super::life::{self, LifeChangeUnrepresentable};
use crate::game::{quantity, replacement};
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility, TargetRef};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, PendingCounterAddition, PendingEffectResolved, UnrepresentablePolicy,
};
use crate::types::player::{Player, PlayerCounterKind, PlayerId};
use crate::types::proposed_event::{CounterCause, CounterPlacement, ProposedEvent};
use crate::types::resolved_commands::ResolvedPlayerEdit;

/// CR 122.1 + CR 107.14: A kind of counter a player can have. Energy counters
/// live in their own player field and have their own placement path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlayerCounterSource {
    Kind(PlayerCounterKind),
    Energy,
}

const PLAYER_COUNTER_KINDS: [PlayerCounterKind; 4] = [
    PlayerCounterKind::Poison,
    PlayerCounterKind::Experience,
    PlayerCounterKind::Rad,
    PlayerCounterKind::Ticket,
];

impl PlayerCounterSource {
    fn all() -> impl Iterator<Item = Self> {
        PLAYER_COUNTER_KINDS
            .into_iter()
            .map(Self::Kind)
            .chain([Self::Energy])
    }

    /// CR 122.1: the kinds of counter `player` has.
    pub(super) fn present_on(player: &Player) -> Vec<Self> {
        Self::all()
            .filter(|source| source.count_on(player) > 0)
            .collect()
    }

    /// CR 810.10d: the kinds of counter `player` has, counting the poison counters
    /// their team shares (CR 810.10).
    pub(super) fn present_on_player_or_team(state: &GameState, player: &Player) -> Vec<Self> {
        Self::all()
            .filter(|source| match source {
                Self::Kind(PlayerCounterKind::Poison) => {
                    crate::game::players::team_poison_total(state, player.id) > 0
                }
                Self::Kind(
                    PlayerCounterKind::Experience
                    | PlayerCounterKind::Rad
                    | PlayerCounterKind::Ticket,
                )
                | Self::Energy => source.count_on(player) > 0,
            })
            .collect()
    }

    pub(super) fn count_on(self, player: &Player) -> u32 {
        match self {
            Self::Kind(kind) => player.player_counter(&kind),
            Self::Energy => player.energy,
        }
    }

    /// The name this kind carries through a counter-kind choice, whose options
    /// are `CounterType`s. The name alone does not say who has the counter; the
    /// choice's referent does.
    pub(super) fn counter_type(self) -> CounterType {
        CounterType::Generic(match self {
            Self::Kind(kind) => kind.to_string(),
            Self::Energy => "energy".to_string(),
        })
    }

    /// Inverse of [`Self::counter_type`]; `None` for a kind no player can have.
    pub(super) fn from_counter_type(counter_type: &CounterType) -> Option<Self> {
        Self::all().find(|source| source.counter_type() == *counter_type)
    }

    /// The addition of `count` of these counters to `player_id` by a resolving
    /// effect of `actor`. CR 122.1 + CR 614.1a: replacement effects can modify it.
    pub(super) fn addition(
        self,
        actor: PlayerId,
        player_id: PlayerId,
        count: u32,
    ) -> PendingCounterAddition {
        let cause = CounterCause::ResolvingEffect;
        match self {
            Self::Kind(counter_kind) => PendingCounterAddition::Player {
                actor,
                player_id,
                counter_kind,
                count,
                cause,
            },
            Self::Energy => PendingCounterAddition::Energy {
                actor,
                player_id,
                count,
                cause,
            },
        }
    }
}

/// The replacement-aware outcome of attempting to add player counters.
///
/// Distinguished from a plain `bool` because callers fall into two families
/// that need `Prevented` handled differently:
/// - Effect resolution (`resolve` below, `deal_damage`'s infect/toxic poison,
///   `proliferate`, the pending-counter-addition drain in `counters.rs`)
///   treats `Applied` and `Prevented` identically — the pending item is fully
///   resolved either way, whether or not any counters actually landed.
/// - Cost payment (`costs.rs`'s `GetPlayerCounters` ability-cost arm) must
///   treat `Prevented` as a FAILED payment: a "players can't get counters"
///   replacement (Solemnity) silently zeroing out a Ward's player-counter
///   cost must not be mistaken for having actually paid it, or Ward's whole
///   deterrent is bypassed for free (CR 702.21a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCounterAdditionOutcome {
    /// The counters were added (possibly replacement-adjusted in count).
    Applied,
    /// A replacement effect prevented the counter addition outright.
    Prevented,
    /// Replacement ordering or an optional replacement needs this player's
    /// choice; `state.waiting_for` has already been set.
    NeedsChoice,
}

/// Adds player counters through the replacement pipeline under the
/// compatibility (`IgnoreImpossible`) policy.
///
/// An engine-unrepresentable final count is not a CR 101.3 impossibility. With
/// an open ingress window the owning public action rejects and restores its
/// entry state, and outside one the logged compatibility skip applies.
pub fn add_player_counter_with_replacement(
    state: &mut GameState,
    actor: PlayerId,
    player_id: PlayerId,
    counter_kind: PlayerCounterKind,
    count: u32,
    cause: CounterCause,
    events: &mut Vec<GameEvent>,
) -> PlayerCounterAdditionOutcome {
    life::ordinary_settlement(
        add_player_counter_core(
            state,
            actor,
            player_id,
            counter_kind,
            count,
            cause,
            UnrepresentablePolicy::IgnoreImpossible,
            events,
        ),
        PlayerCounterAdditionOutcome::Applied,
        "ordinary player counter gain",
    )
}

/// CR 122.1: Action-ingress player-counter gain. Like
/// [`add_player_counter_with_replacement`], except that a final result the
/// engine cannot represent is returned as `Err`, so the caller rejects the
/// action and the action boundary restores its snapshot. The fresh ingress
/// window covers the whole call: a park made here is stamped for rejection on
/// resume (CR 616.1). `actor` is the player who puts the counters.
pub(crate) fn try_add_player_counter_with_replacement(
    state: &mut GameState,
    actor: PlayerId,
    player_id: PlayerId,
    counter_kind: PlayerCounterKind,
    count: u32,
    cause: CounterCause,
    events: &mut Vec<GameEvent>,
) -> Result<PlayerCounterAdditionOutcome, LifeChangeUnrepresentable> {
    life::within_rejecting_ingress_window(state, |state, policy| {
        add_player_counter_core(
            state,
            actor,
            player_id,
            counter_kind,
            count,
            cause,
            policy,
            events,
        )
    })
}

/// The policy-parameterized player-counter add pipeline: replacement, then the
/// shared settle step (`apply_player_counter_addition`).
#[allow(clippy::too_many_arguments)]
fn add_player_counter_core(
    state: &mut GameState,
    actor: PlayerId,
    player_id: PlayerId,
    counter_kind: PlayerCounterKind,
    count: u32,
    cause: CounterCause,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<PlayerCounterAdditionOutcome, LifeChangeUnrepresentable> {
    if count == 0 {
        return Ok(PlayerCounterAdditionOutcome::Applied);
    }

    // CR 122.1 + CR 614.17: Player-counter additions pass through the
    // replacement pipeline so "players can't get counters" effects can prevent
    // the event before any player state is mutated. The caller stamps the CR
    // 614.16 cause: only it knows whether this is a resolving effect, a
    // replacement or prevention, or neither (cost / turn-based action).
    let proposed = ProposedEvent::AddCounter {
        placement: CounterPlacement::Player {
            actor,
            player_id,
            counter_kind,
            cause,
        },
        count,
        applied: HashSet::new(),
    };

    match replacement::replace_event(state, proposed, events) {
        replacement::ReplacementResult::Execute(event) => {
            if let ProposedEvent::AddCounter {
                placement:
                    CounterPlacement::Player {
                        player_id,
                        counter_kind,
                        ..
                    },
                count,
                ..
            } = event
            {
                apply_player_counter_addition(
                    state,
                    player_id,
                    counter_kind,
                    count,
                    policy,
                    events,
                )?;
            }
            Ok(PlayerCounterAdditionOutcome::Applied)
        }
        replacement::ReplacementResult::Prevented => Ok(PlayerCounterAdditionOutcome::Prevented),
        replacement::ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
            Ok(PlayerCounterAdditionOutcome::NeedsChoice)
        }
    }
}

/// The replacement-aware result of previewing a player-counter addition.
///
/// Mirrors `counters::CounterAdditionPreview` (the object-counter sibling),
/// parameterized for players instead of an object incarnation — players have
/// no incarnation-staleness concept, so there is no `None` "target no longer
/// matches" case here.
///
/// This is intentionally an engine-internal decision fact rather than wire
/// state: callers use it while evaluating a currently-bound action, so it
/// must not be serialized or retained across turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCounterAdditionPreview {
    /// The proposed count reaches the player unchanged.
    Applied { count: u32 },
    /// A replacement effect prevents the counter addition.
    Prevented,
    /// Replacement ordering or an optional replacement needs this player's choice.
    ChoiceRequired { player: PlayerId },
    /// Replacement effects change the proposed counter count (e.g. a doubler).
    Transformed { count: u32 },
    /// A replacement rewrites the counter event into a different event class,
    /// or a count replacement's arithmetic overflowed `u32`.
    ///
    /// The preview cannot claim that the requested counter was added, so
    /// consumers must handle this explicitly rather than treating it as an
    /// absent preview. The preview does not decide whether the final count fits
    /// an `i32` delta or the player's current total; the settle step decides
    /// that.
    Unsupported,
}

impl PlayerCounterAdditionPreview {
    /// CR 614.17b + CR 614.17: `true` only for an actual can't-effect — a
    /// MANDATORY `QuantityModification::Prevent` on the governing
    /// `ReplacementEvent::AddCounter`, which `replacement::pipeline_loop`
    /// short-circuits per CR 614.17c ahead of any replacement choice.
    /// A player can't CHOOSE to pay a cost that includes such an event.
    ///
    /// Deliberately `false` for every other variant. `ChoiceRequired` (a single
    /// optional candidate, or a CR 616.1 ordering), `Transformed` and
    /// `Unsupported` are replacements that merely MODIFY an otherwise chosen
    /// payment (CR 118.11: "the cost has still been paid"), so they stay
    /// payable, park, and settle PAID via
    /// `engine_payment_choices::resume_counter_addition_unless_payment`
    /// (CR 118.12). Inside the engine this accessor is the single place
    /// `PlayerCounterAdditionPreview`'s prohibition partition is decided.
    pub fn is_prohibited(self) -> bool {
        matches!(self, PlayerCounterAdditionPreview::Prevented)
    }
}

/// Preview a player-counter addition through the real replacement pipeline,
/// without mutating live game state.
///
/// Runs on an isolated clone of `state`, so a tactical caller cannot add
/// pending choices, events, or counters to the live game. Used by
/// `phase-ai`'s Ward-lethality check (`can_pay_ward_cost`) to project the
/// REPLACEMENT-ADJUSTED poison total a payment would actually give — a
/// doubler or +N effect can make a printed count understate the real result,
/// and trusting the printed count alone can let the AI accept a payment that
/// is actually lethal (CR 104.3d).
///
/// CR 122.1 + CR 614.1: Counter placement is subject to applicable
/// replacement effects before the event happens.
pub fn preview_player_counter_addition(
    state: &GameState,
    actor: PlayerId,
    player_id: PlayerId,
    counter_kind: PlayerCounterKind,
    count: u32,
    cause: CounterCause,
) -> PlayerCounterAdditionPreview {
    if count == 0 {
        return PlayerCounterAdditionPreview::Applied { count };
    }

    let proposed = ProposedEvent::AddCounter {
        placement: CounterPlacement::Player {
            actor,
            player_id,
            counter_kind,
            cause,
        },
        count,
        applied: HashSet::new(),
    };
    let mut preview_state = state.clone();
    let mut events = Vec::new();

    let result = replacement::replace_event(&mut preview_state, proposed, &mut events);
    // Engine numeric capacity: an applier recorded that the replaced count is
    // unrepresentable, so the clone's unchanged event is not the count a real
    // placement would settle. Report it as unsupported rather than `Applied`.
    if preview_state.replacement_quantity_overflow.is_some() {
        return PlayerCounterAdditionPreview::Unsupported;
    }

    match result {
        replacement::ReplacementResult::Execute(ProposedEvent::AddCounter {
            count: resulting_count,
            ..
        }) if resulting_count == count => PlayerCounterAdditionPreview::Applied {
            count: resulting_count,
        },
        replacement::ReplacementResult::Execute(ProposedEvent::AddCounter {
            count: resulting_count,
            ..
        }) => PlayerCounterAdditionPreview::Transformed {
            count: resulting_count,
        },
        // A replacement may redirect the event into a different event class.
        // The counter-placement fact is explicitly unsupported rather than
        // absent, so conservative callers cannot mistake it for "no counters".
        replacement::ReplacementResult::Execute(_) => PlayerCounterAdditionPreview::Unsupported,
        replacement::ReplacementResult::Prevented => PlayerCounterAdditionPreview::Prevented,
        replacement::ReplacementResult::NeedsChoice(player) => {
            PlayerCounterAdditionPreview::ChoiceRequired { player }
        }
    }
}

/// CR 122.1: Settle a post-replacement player-counter gain: the one place the
/// final edit is made and its representability decided, for the add path and
/// the CR 616.1 resume alike. Same order as `life::settle_life_gain`: a
/// recorded replacement-quantity overflow, then an already-failed ingress
/// window, then the amount must fit an `i32` delta, then the checked edit.
/// An unrepresentable result is an engine numeric limit, not a CR 101.3 /
/// CR 609.3 impossibility, and is handled per `policy`
/// (`life::settle_unrepresentable`).
pub fn apply_player_counter_addition(
    state: &mut GameState,
    player_id: PlayerId,
    counter_kind: PlayerCounterKind,
    amount: u32,
    policy: UnrepresentablePolicy,
    events: &mut Vec<GameEvent>,
) -> Result<(), LifeChangeUnrepresentable> {
    if let Some(settled) =
        life::settle_quantity_overflow(state, player_id, policy, "player counter gain")
    {
        return settled.map(|_| ());
    }
    if life::ingress_window_has_failed(state) || amount == 0 {
        return Ok(());
    }
    let edit = i32::try_from(amount)
        .map_err(|_| LifeChangeUnrepresentable { player: player_id })
        .and_then(|delta| {
            life::apply_final_player_resource_edit(
                state,
                player_id,
                ResolvedPlayerEdit::Counter {
                    kind: counter_kind,
                    delta,
                },
            )
            .map(|()| delta)
        });
    let delta = match edit {
        Ok(delta) => delta,
        Err(unrepresentable) => {
            return life::settle_unrepresentable(
                state,
                unrepresentable,
                policy,
                "player counter gain",
            )
            .map(|_| ());
        }
    };

    // CR 122.1: Emit event for counter change.
    events.push(GameEvent::PlayerCounterChanged {
        player: player_id,
        counter_kind,
        delta,
    });
    Ok(())
}

/// CR 122.1: Give player counters of a named type.
/// Poison counters dispatch to the dedicated field (CR 104.3d SBA).
/// All other counter types use the generic player_counters map.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (counter_kind, count, target) = match &ability.effect {
        Effect::GivePlayerCounter {
            counter_kind,
            count,
            target,
        } => (counter_kind, count, target),
        _ => {
            return Err(EffectError::MissingParam(
                "expected GivePlayerCounter".into(),
            ))
        }
    };

    // CR 122.1: Resolve the quantity to a concrete count.
    let raw = quantity::resolve_quantity_with_targets(state, count, ability);
    let amount = raw.max(0) as u32;
    if amount == 0 {
        return Ok(());
    }

    // CR 115.1: Context-ref filters (Controller, TriggeringPlayer,
    // ParentTargetController, …) must NOT consult `ability.targets` — chain
    // target propagation would otherwise leak the parent's Player target into
    // a sub-ability with `target: Controller`. Mirror Draw / Mill / Discard.
    let players = if target.is_context_ref() {
        // CR 608.2b: a declared player whose target was illegal is not affected.
        super::resolve_player_for_context_ref(state, ability, target)
            .into_iter()
            .collect()
    } else {
        let targeted: Vec<_> = ability
            .targets
            .iter()
            .filter_map(|t| match t {
                TargetRef::Player(pid) => Some(*pid),
                _ => None,
            })
            .collect();
        if targeted.is_empty() {
            // No valid targets — do nothing (fizzle already handled by stack.rs)
            return Ok(());
        }
        targeted
    };

    // CR 101.3 + CR 800.4i: A departed event player can still supply last
    // known information to the branch predicate, but cannot receive counters.
    let additions: Vec<_> = players
        .into_iter()
        .filter(|&player_id| crate::game::players::is_alive(state, player_id))
        .map(|player_id| PendingCounterAddition::Player {
            actor: ability.controller,
            player_id,
            counter_kind: *counter_kind,
            count: amount,
            // CR 614.16: resolving-effect placements are eligible.
            cause: CounterCause::ResolvingEffect,
        })
        .collect();
    let completion = PendingEffectResolved::new(EffectKind::GivePlayerCounter, ability.source_id);
    for (index, addition) in additions.iter().cloned().enumerate() {
        let PendingCounterAddition::Player {
            actor,
            player_id,
            counter_kind,
            count,
            cause,
        } = addition
        else {
            continue;
        };
        if add_player_counter_with_replacement(
            state,
            actor,
            player_id,
            counter_kind,
            count,
            cause,
            events,
        ) == PlayerCounterAdditionOutcome::NeedsChoice
        {
            super::counters::stash_pending_counter_additions(
                state,
                additions[index + 1..].to_vec(),
                completion,
            );
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::GivePlayerCounter,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 122.1: Remove every counter of every kind from the resolving
/// target player(s). Covers "target opponent loses all counters" (Suncleanser)
/// and "each opponent loses all counters" (Final Act). Clears the dedicated
/// `poison_counters` field (CR 104.3d routing, mirrored here), the dedicated
/// `energy` field (CR 107.14: energy counters are counters too), and every
/// entry in the generic `player_counters` map. One `PlayerCounterChanged` (or,
/// for energy, `EnergyChanged`) event is emitted per journaled edit so
/// animations and logs see an itemized record of the removal; a kind above
/// `i32::MAX` is drained in several edits of at most `i32::MAX` each (the edit
/// delta is `i32`).
pub fn resolve_lose_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let target = match &ability.effect {
        Effect::LoseAllPlayerCounters { target } => target,
        _ => {
            return Err(EffectError::MissingParam(
                "expected LoseAllPlayerCounters".into(),
            ))
        }
    };

    // CR 115.1 + CR 122.1: The `player_scope` iteration layer rebinds
    // `ability.controller` per matching player before this resolver runs, so
    // context-ref filters (Controller / SelfRef / TriggeringPlayer / …) must
    // resolve via `resolve_player_for_context_ref` — never via
    // `ability.targets`, which would inherit a parent's chosen Player target
    // through chain propagation.
    let players: Vec<PlayerId> = if target.is_context_ref() {
        // CR 608.2b: a declared player whose target was illegal is not affected.
        super::resolve_player_for_context_ref(state, ability, target)
            .into_iter()
            .collect()
    } else {
        ability
            .targets
            .iter()
            .filter_map(|t| match t {
                TargetRef::Player(pid) => Some(*pid),
                _ => None,
            })
            .collect()
    };

    for player_id in players {
        clear_all_player_counters(state, player_id, events);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::LoseAllPlayerCounters,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 122.1: Zero out every counter kind on a single player. Poison counters
/// live in their own field (CR 104.3d state-based action routing), energy
/// counters in theirs (CR 107.14), and every other kind in the
/// `player_counters` map. Poison and the map drain through
/// `drain_player_counter_kind` (one `PlayerCounterChanged` per journaled
/// edit); energy drains through `drain_player_energy` (one `EnergyChanged` per
/// journaled edit), so replay and UI can itemize what was removed.
fn clear_all_player_counters(
    state: &mut GameState,
    player_id: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    drain_player_energy(state, player_id, events);

    let poison = state
        .players
        .iter()
        .find(|player| player.id == player_id)
        .expect("counter target must be a live player")
        .poison_counters;
    drain_player_counter_kind(state, player_id, PlayerCounterKind::Poison, poison, events);

    // Drain the generic map — collect kinds first to release the borrow before
    // mutating/emitting events.
    let drained: Vec<(PlayerCounterKind, u32)> = state
        .players
        .iter()
        .find(|player| player.id == player_id)
        .expect("counter target must be a live player")
        .player_counters
        .iter()
        .map(|(kind, count)| (*kind, *count))
        .filter(|(_, count)| *count > 0)
        .collect();
    for (counter_kind, count) in drained {
        drain_player_counter_kind(state, player_id, counter_kind, count, events);
    }
}

/// CR 122.1 + CR 107.14: Remove every energy counter from a player. The removal
/// goes through the same energy edit a payment of {E} uses, so it counts toward
/// the player's "{E} you've paid or lost this turn" tally (Blaster Hulk, Izzet
/// Generatorium). Each edit removes at most `life::max_representable_energy_spend`,
/// which bounds both the `i32` edit delta and the tally's remaining room, with
/// one `EnergyChanged` event per edit. When the tally has no room left, the
/// rest cannot be recorded: that is the engine's numeric capacity, not a rules
/// outcome, and it settles under the ordinary `IgnoreImpossible` policy.
fn drain_player_energy(state: &mut GameState, player_id: PlayerId, events: &mut Vec<GameEvent>) {
    loop {
        let player = state
            .players
            .iter()
            .find(|player| player.id == player_id)
            .expect("counter target must be a live player");
        if player.energy == 0 {
            return;
        }
        let step = life::max_representable_energy_spend(player);
        let applied = if step == 0 {
            Err(LifeChangeUnrepresentable { player: player_id })
        } else {
            let delta = -crate::game::arithmetic::u32_to_i32_saturating(step);
            life::apply_final_player_resource_edit(
                state,
                player_id,
                ResolvedPlayerEdit::Energy { delta },
            )
            .map(|()| delta)
        };
        match applied {
            Ok(delta) => events.push(GameEvent::EnergyChanged {
                player: player_id,
                delta,
            }),
            Err(unrepresentable) => {
                let _ = life::settle_unrepresentable(
                    state,
                    unrepresentable,
                    UnrepresentablePolicy::IgnoreImpossible,
                    "lose all energy",
                );
                return;
            }
        }
    }
}

/// CR 122.1 + CR 107.1: Remove all `count` counters of one kind from a player.
/// Player counters are `u32` with no rules maximum, but a journaled edit's
/// delta is an `i32`, so a kind holding more than `i32::MAX` counters is
/// removed in several edits of at most `i32::MAX` each, one
/// `PlayerCounterChanged` event per edit. The deltas sum to the true count.
fn drain_player_counter_kind(
    state: &mut GameState,
    player_id: PlayerId,
    counter_kind: PlayerCounterKind,
    count: u32,
    events: &mut Vec<GameEvent>,
) {
    let mut remaining = count;
    while remaining > 0 {
        let removed = crate::game::arithmetic::u32_to_i32_saturating(remaining);
        let delta = -removed;
        state
            .resolve_and_apply_player_edit(
                player_id,
                ResolvedPlayerEdit::Counter {
                    kind: counter_kind,
                    delta,
                },
            )
            .expect("live player counter removal must apply");
        events.push(GameEvent::PlayerCounterChanged {
            player: player_id,
            counter_kind,
            delta,
        });
        remaining -= removed.unsigned_abs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{AbilityKind, QuantityExpr, SpellContext, TargetFilter};
    use crate::types::ability::{
        QuantityModification, ReplacementDefinition, ReplacementPlayerScope,
    };
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::{PlayerCounterKind, PlayerId};
    use crate::types::replacements::ReplacementEvent;
    use crate::types::zones::Zone;

    /// CR 122.1 + CR 107.14: each player counter kind survives the round trip
    /// through its choice name, and an object-only kind names none of them.
    #[test]
    fn player_counter_source_round_trips_its_choice_name() {
        let sources: Vec<_> = PlayerCounterSource::all().collect();
        assert_eq!(sources.len(), PLAYER_COUNTER_KINDS.len() + 1);
        for source in sources {
            assert_eq!(
                PlayerCounterSource::from_counter_type(&source.counter_type()),
                Some(source)
            );
        }
        assert_eq!(
            PlayerCounterSource::from_counter_type(&CounterType::Generic("charge".to_string())),
            None
        );
    }

    fn make_ability(
        counter_kind: PlayerCounterKind,
        count: QuantityExpr,
        target: TargetFilter,
        controller: PlayerId,
    ) -> ResolvedAbility {
        ResolvedAbility {
            coin_branches: None,
            declares_chosen_group: None,
            reads_chosen_group: None,
            linked_exile_role: None,
            declares_return_result: None,
            instruction_card_type: None,
            reads_return_result: None,
            detached_remainder: crate::types::ability::DetachedRemainder::NoProducer,
            effect: Effect::GivePlayerCounter {
                counter_kind,
                count,
                target,
            },
            controller,
            original_controller: None,
            scoped_player: None,
            scoped_player_target_slot: None,
            target_chooser: None,
            source_id: ObjectId(1),
            cast_occurrence: None,
            cycling_occurrence: None,
            source_incarnation: None,
            announced_source_incarnation: None,
            trigger_source: None,
            trigger_definition_ref: None,
            delayed_origin: None,
            force_block_attacker: None,
            target_incarnations: Vec::new(),
            target_pins: Vec::new(),
            legacy_selected_target_incarnations: Vec::new(),
            chosen_target_slots: Default::default(),
            illegal_target_slots: Vec::new(),
            unjudged_target_slots: Vec::new(),
            illegal_local_target_slots: Vec::new(),
            declared_player_target_slots: Vec::new(),
            targets: vec![],
            kind: AbilityKind::Spell,
            sub_ability: None,
            else_ability: None,
            duration: None,
            condition: None,
            context: SpellContext::default(),
            optional_targeting: false,
            optional: false,
            printed_clause: Default::default(),
            accepted_counter_placement: None,
            optional_player: None,
            optional_for: None,
            multi_target: None,
            target_constraints: Vec::new(),
            target_choice_timing: crate::types::ability::TargetChoiceTiming::Stack,
            description: None,
            selected_mode_labels: Vec::new(),
            modal_instruction_ordinal: None,
            player_scope: None,
            starting_with: None,
            chosen_x: None,
            cost_paid_object: None,
            noted_mana_payment: None,
            cost_paid_objects: Vec::new(),
            effect_context_object: None,
            amassed_army_object: None,
            sacrificed_object: None,
            ability_index: None,
            may_trigger_origin: None,
            repeat_for: None,
            repeat_timing: crate::types::ability::RepeatForTiming::Sequential,
            min_x_value: 0,
            announced_x: None,
            cant_be_copied: false,
            illegal_targets_disposition: Default::default(),
            copy_count_status: crate::types::ability::CopyCountStatus::Pending,
            forward_result: false,
            simultaneous_pair_return: false,
            unless_pay: None,
            distribution: None,
            distribution_order: Default::default(),
            distribute: None,
            target_selection_mode: crate::types::ability::TargetSelectionMode::Chosen,
            chosen_players: Vec::new(),
            repeat_until: None,
            replacement_applied: Default::default(),
            sub_link: crate::types::ability::SubAbilityLink::ContinuationStep,
            target_reads: Default::default(),
            entry_onset: crate::types::ability::ContinuousEffectOnset::WhenFollowed,
            sibling_condition: crate::types::ability::SiblingCondition::Dependent,
            instruction_join: Some(crate::types::ability::InstructionJoin::Own),
            modal: None,
            mode_abilities: vec![],
            parent_target_missing_reason: None,
            activation_cost_reduction: None,
            activation_record: None,
            announced_usage_key: None,
            control_change_instruction: None,
        }
    }

    #[test]
    fn poison_counter_uses_dedicated_field() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_ability(
            PlayerCounterKind::Poison,
            QuantityExpr::Fixed { value: 1 },
            TargetFilter::Controller,
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].poison_counters, 1);
        // Should NOT be in the generic map
        assert_eq!(
            state.players[0]
                .player_counters
                .get(&PlayerCounterKind::Poison),
            None
        );
    }

    #[test]
    fn experience_counter_uses_generic_map() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_ability(
            PlayerCounterKind::Experience,
            QuantityExpr::Fixed { value: 2 },
            TargetFilter::Controller,
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].player_counter(&PlayerCounterKind::Experience),
            2
        );
    }

    #[test]
    fn player_counter_addition_is_prevented_by_global_replacement() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        let solemnity_id = ObjectId(99);
        let mut solemnity = GameObject::new(
            solemnity_id,
            CardId(99),
            PlayerId(0),
            "Solemnity".to_string(),
            Zone::Battlefield,
        );
        let mut replacement = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .quantity_modification(QuantityModification::Prevent);
        replacement.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
        solemnity.replacement_definitions = vec![replacement].into();
        state.objects.insert(solemnity_id, solemnity);
        state.battlefield.push_back(solemnity_id);

        let ability = make_ability(
            PlayerCounterKind::Poison,
            QuantityExpr::Fixed { value: 1 },
            TargetFilter::Controller,
            PlayerId(1),
        );

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].poison_counters, 0);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::PlayerCounterChanged { .. })),
            "prevented player-counter additions must not emit counter-change events"
        );
    }

    #[test]
    fn counter_accumulates() {
        let mut state = GameState::default();
        let mut events = Vec::new();

        let ability = make_ability(
            PlayerCounterKind::Rad,
            QuantityExpr::Fixed { value: 3 },
            TargetFilter::Controller,
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).unwrap();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].player_counter(&PlayerCounterKind::Rad), 6);
    }

    #[test]
    fn targeted_player_counter() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let mut ability = make_ability(
            PlayerCounterKind::Poison,
            QuantityExpr::Fixed { value: 1 },
            TargetFilter::Any,
            PlayerId(0),
        );
        ability.targets = vec![TargetRef::Player(PlayerId(1))];

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].poison_counters, 0);
        assert_eq!(state.players[1].poison_counters, 1);
    }

    #[test]
    fn emits_counter_changed_event() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_ability(
            PlayerCounterKind::Ticket,
            QuantityExpr::Fixed { value: 1 },
            TargetFilter::Controller,
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::PlayerCounterChanged {
                counter_kind,
                delta: 1,
                ..
            } if *counter_kind == PlayerCounterKind::Ticket
        )));
    }

    fn make_lose_all(target: TargetFilter, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility {
            coin_branches: None,
            declares_chosen_group: None,
            reads_chosen_group: None,
            linked_exile_role: None,
            declares_return_result: None,
            instruction_card_type: None,
            reads_return_result: None,
            detached_remainder: crate::types::ability::DetachedRemainder::NoProducer,
            effect: Effect::LoseAllPlayerCounters { target },
            controller,
            original_controller: None,
            scoped_player: None,
            scoped_player_target_slot: None,
            target_chooser: None,
            source_id: ObjectId(1),
            cast_occurrence: None,
            cycling_occurrence: None,
            source_incarnation: None,
            announced_source_incarnation: None,
            trigger_source: None,
            trigger_definition_ref: None,
            delayed_origin: None,
            force_block_attacker: None,
            target_incarnations: Vec::new(),
            target_pins: Vec::new(),
            legacy_selected_target_incarnations: Vec::new(),
            chosen_target_slots: Default::default(),
            illegal_target_slots: Vec::new(),
            unjudged_target_slots: Vec::new(),
            illegal_local_target_slots: Vec::new(),
            declared_player_target_slots: Vec::new(),
            targets: vec![],
            kind: AbilityKind::Spell,
            sub_ability: None,
            else_ability: None,
            duration: None,
            condition: None,
            context: SpellContext::default(),
            optional_targeting: false,
            optional: false,
            printed_clause: Default::default(),
            accepted_counter_placement: None,
            optional_player: None,
            optional_for: None,
            multi_target: None,
            target_constraints: Vec::new(),
            target_choice_timing: crate::types::ability::TargetChoiceTiming::Stack,
            description: None,
            selected_mode_labels: Vec::new(),
            modal_instruction_ordinal: None,
            player_scope: None,
            starting_with: None,
            chosen_x: None,
            cost_paid_object: None,
            noted_mana_payment: None,
            cost_paid_objects: Vec::new(),
            effect_context_object: None,
            amassed_army_object: None,
            sacrificed_object: None,
            ability_index: None,
            may_trigger_origin: None,
            repeat_for: None,
            repeat_timing: crate::types::ability::RepeatForTiming::Sequential,
            min_x_value: 0,
            announced_x: None,
            cant_be_copied: false,
            illegal_targets_disposition: Default::default(),
            copy_count_status: crate::types::ability::CopyCountStatus::Pending,
            forward_result: false,
            simultaneous_pair_return: false,
            unless_pay: None,
            distribution: None,
            distribution_order: Default::default(),
            distribute: None,
            target_selection_mode: crate::types::ability::TargetSelectionMode::Chosen,
            chosen_players: Vec::new(),
            repeat_until: None,
            replacement_applied: Default::default(),
            sub_link: crate::types::ability::SubAbilityLink::ContinuationStep,
            target_reads: Default::default(),
            entry_onset: crate::types::ability::ContinuousEffectOnset::WhenFollowed,
            sibling_condition: crate::types::ability::SiblingCondition::Dependent,
            instruction_join: Some(crate::types::ability::InstructionJoin::Own),
            modal: None,
            mode_abilities: vec![],
            parent_target_missing_reason: None,
            activation_cost_reduction: None,
            activation_record: None,
            announced_usage_key: None,
            control_change_instruction: None,
        }
    }

    #[test]
    fn lose_all_clears_poison_and_generic_counters() {
        // CR 122.1: Every counter kind — poison (dedicated field)
        // and generic (experience/rad/ticket) — must be zeroed in one pass.
        let mut state = GameState::default();
        let mut events = Vec::new();
        state.players[0].poison_counters = 3;
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Experience, 4);
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Rad, 2);

        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].poison_counters, 0);
        assert!(state.players[0].player_counters.is_empty());
    }

    #[test]
    fn lose_all_emits_per_kind_events() {
        // CR 122.1: Each cleared kind produces a distinct PlayerCounterChanged
        // event so the animation layer can itemize the removal.
        let mut state = GameState::default();
        let mut events = Vec::new();
        state.players[1].poison_counters = 5;
        state.players[1]
            .player_counters
            .insert(PlayerCounterKind::Ticket, 1);
        // CR 107.14: energy counters are counters too (Suncleanser's targeted route).
        state.players[1].energy = 3;

        let mut ability = make_lose_all(TargetFilter::Any, PlayerId(0));
        ability.targets = vec![TargetRef::Player(PlayerId(1))];
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        let poison_event = events.iter().any(|e| {
            matches!(
                e,
                GameEvent::PlayerCounterChanged {
                    player: PlayerId(1),
                    counter_kind: PlayerCounterKind::Poison,
                    delta: -5,
                }
            )
        });
        let ticket_event = events.iter().any(|e| {
            matches!(
                e,
                GameEvent::PlayerCounterChanged {
                    player: PlayerId(1),
                    counter_kind: PlayerCounterKind::Ticket,
                    delta: -1,
                }
            )
        });
        let energy_event = events.iter().any(|e| {
            matches!(
                e,
                GameEvent::EnergyChanged {
                    player: PlayerId(1),
                    delta: -3,
                }
            )
        });
        assert!(poison_event, "expected poison -5 event");
        assert!(ticket_event, "expected ticket -1 event");
        assert!(energy_event, "expected energy -3 event");
        assert_eq!(state.players[1].energy, 0);
    }

    fn energy_deltas(events: &[GameEvent], player: PlayerId) -> Vec<i32> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::EnergyChanged { player: p, delta } if *p == player => Some(*delta),
                _ => None,
            })
            .collect()
    }

    /// CR 122.1 + CR 107.14: energy counters are counters, so losing all counters
    /// removes them (Final Act ruling: "Counters that players could have include
    /// energy counters ..."). Removing them is losing them, so the amount counts
    /// toward "{E} you've paid or lost this turn".
    #[test]
    fn lose_all_clears_energy_and_counts_it_as_lost() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        state.players[0].energy = 5;
        state.players[0].poison_counters = 2;

        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].energy, 0);
        assert_eq!(state.players[0].poison_counters, 0);
        assert_eq!(state.players[0].energy_paid_or_lost_this_turn, 5);
        assert_eq!(energy_deltas(&events, PlayerId(0)), vec![-5]);
        // The other player is not in scope and keeps nothing it never had.
        assert_eq!(state.players[1].energy_paid_or_lost_this_turn, 0);
    }

    /// CR 122.1 + CR 107.14: more energy than one `i32` edit can carry is removed in
    /// several edits of at most `i32::MAX`, whose deltas sum to the true count, and the
    /// whole amount counts as lost.
    #[test]
    fn lose_all_drains_energy_above_i32_max_in_bounded_edits() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let energy = i32::MAX as u32 + 3;
        state.players[0].energy = energy;

        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].energy, 0);
        assert_eq!(energy_deltas(&events, PlayerId(0)), vec![-i32::MAX, -3]);
        assert_eq!(state.players[0].energy_paid_or_lost_this_turn, energy);
    }

    /// CR 107.14: the per-turn paid-or-lost tally is a `u32`. When it has room for only
    /// part of the energy, that part is removed and the rest is the engine's numeric
    /// capacity limit (not a rules outcome): it is skipped under the ordinary
    /// `IgnoreImpossible` policy, without a panic, and the other counter kinds are still
    /// cleared.
    #[test]
    fn lose_all_energy_stops_at_a_saturated_paid_or_lost_tally() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        state.players[0].energy = 5;
        state.players[0].energy_paid_or_lost_this_turn = u32::MAX - 2;
        state.players[0].poison_counters = 4;

        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(energy_deltas(&events, PlayerId(0)), vec![-2]);
        assert_eq!(state.players[0].energy, 3);
        assert_eq!(state.players[0].energy_paid_or_lost_this_turn, u32::MAX);
        assert_eq!(state.players[0].poison_counters, 0);
    }

    #[test]
    fn lose_all_is_noop_when_no_counters() {
        // CR 122.1: Absent counters produce no PlayerCounterChanged events.
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::PlayerCounterChanged { .. })));
    }

    fn deltas(events: &[GameEvent], kind: PlayerCounterKind) -> Vec<i32> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerCounterChanged {
                    counter_kind,
                    delta,
                    ..
                } if *counter_kind == kind => Some(*delta),
                _ => None,
            })
            .collect()
    }

    /// CR 122.1 + CR 107.1: a kind holding more than `i32::MAX` counters is
    /// removed in edits of at most `i32::MAX` each, whose deltas sum to the
    /// true count; a small kind is still removed in one edit.
    #[test]
    fn lose_all_drains_generic_counts_above_i32_max_in_bounded_edits() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Experience, 3_000_000_000);
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Rad, 3);

        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[0].player_counters.is_empty());
        assert_eq!(
            deltas(&events, PlayerCounterKind::Experience),
            vec![-i32::MAX, -852_516_353]
        );
        assert_eq!(deltas(&events, PlayerCounterKind::Rad), vec![-3]);
    }

    /// The dedicated poison field drains through the same bounded edits.
    #[test]
    fn lose_all_drains_poison_above_i32_max_in_bounded_edits() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        state.players[0].poison_counters = 1 << 31;

        let ability = make_lose_all(TargetFilter::Controller, PlayerId(0));
        resolve_lose_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[0].poison_counters, 0);
        assert_eq!(
            deltas(&events, PlayerCounterKind::Poison),
            vec![-i32::MAX, -1]
        );
    }

    /// A two-player state with a P0 `AddCounter` count replacement that applies
    /// to every player's placement.
    fn state_with_count_replacement(modification: QuantityModification) -> GameState {
        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(99);
        let mut source = GameObject::new(
            source_id,
            CardId(99),
            PlayerId(0),
            "Counter Scaler".to_string(),
            Zone::Battlefield,
        );
        let mut replacement = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .quantity_modification(modification);
        replacement.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
        source.replacement_definitions = vec![replacement].into();
        state.objects.insert(source_id, source);
        state.battlefield.push_back(source_id);
        state
    }

    fn experience(state: &GameState, player: PlayerId) -> u32 {
        state.players[player.0 as usize]
            .player_counters
            .get(&PlayerCounterKind::Experience)
            .copied()
            .unwrap_or(0)
    }

    /// CR 122.1: the no-window compatibility path (direct calls and previews).
    /// A count replacement past `u32` is neither clamped nor wrapped through an
    /// `i32` delta: the change is skipped, nothing is mutated or emitted, and
    /// the overflow record is consumed by the settle step.
    #[test]
    fn unrepresentable_replaced_count_is_skipped_without_a_window() {
        let mut state =
            state_with_count_replacement(QuantityModification::Plus { value: u32::MAX });
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Experience, 1);
        let mut events = Vec::new();

        let outcome = add_player_counter_with_replacement(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            PlayerCounterKind::Experience,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert_eq!(outcome, PlayerCounterAdditionOutcome::Applied);
        assert_eq!(experience(&state, PlayerId(0)), 1);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::PlayerCounterChanged { .. })));
        assert!(
            state.replacement_quantity_overflow.is_none(),
            "the settle step must consume the overflow record"
        );

        // Control: a representable `Plus` applies through the same path.
        let mut state = state_with_count_replacement(QuantityModification::Plus { value: 1 });
        state.players[0]
            .player_counters
            .insert(PlayerCounterKind::Experience, 1);
        let mut events = Vec::new();
        add_player_counter_with_replacement(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            PlayerCounterKind::Experience,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );
        assert_eq!(experience(&state, PlayerId(0)), 3);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerCounterChanged {
                player: PlayerId(0),
                counter_kind: PlayerCounterKind::Experience,
                delta: 2,
            }
        )));
    }

    /// The preview must not report the clone's unchanged event as the count a
    /// real placement would settle when a replacement's arithmetic overflowed.
    #[test]
    fn preview_reports_unsupported_when_the_replaced_count_overflows() {
        let state = state_with_count_replacement(QuantityModification::Plus { value: u32::MAX });
        assert_eq!(
            preview_player_counter_addition(
                &state,
                PlayerId(0),
                PlayerId(0),
                PlayerCounterKind::Poison,
                2,
                CounterCause::ResolvingEffect,
            ),
            PlayerCounterAdditionPreview::Unsupported
        );
        assert!(
            state.replacement_quantity_overflow.is_none(),
            "the preview runs on a clone and must not touch the live record"
        );

        // Control: a representable replacement is a `Transformed` count.
        let state = state_with_count_replacement(QuantityModification::Times { factor: 2 });
        assert_eq!(
            preview_player_counter_addition(
                &state,
                PlayerId(0),
                PlayerId(0),
                PlayerCounterKind::Poison,
                2,
                CounterCause::ResolvingEffect,
            ),
            PlayerCounterAdditionPreview::Transformed { count: 4 }
        );
    }
}
