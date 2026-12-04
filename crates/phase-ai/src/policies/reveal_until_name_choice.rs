//! Named reveal-until effects: "choose a card name, then reveal cards from the
//! top of your library until you reveal a card with the chosen name"
//! (Demonic Consultation, Divining Witch, Spoils of the Vault).
//!
//! Report: the AI cast Demonic Consultation as soon as it could, sometimes on
//! turn two, named a card that was not in its library, exiled the whole
//! library and lost at its next draw (CR 104.3c + CR 121.4). Two decisions
//! were blind:
//!
//! 1. **The name.** The engine's card-name candidates lead with the resolving
//!    spell's own name, and no policy scored `ChooseOption` at a card-name
//!    prompt, so the AI named "Demonic Consultation" — a guaranteed miss when
//!    the resolving card is the caster's only copy.
//! 2. **The cast.** Played as a tutor, Consultation exiles six cards before it
//!    starts looking and, against a singleton library, a large share of the
//!    rest — and a named card among those six is a miss that exiles
//!    everything. An effect that exiles cards before revealing is a combo
//!    piece: it pays off only with an empty-library win already in place.
//!
//! This policy answers both:
//!
//! - **Commit gate** (every cast-family action and `ActivateAbility`): reject
//!   committing to an effect that names a card, exiles a fixed number of cards
//!   from the top of its controller's library, and then reveals that library
//!   until the name, unless the policy recognizes one of the empty-library
//!   payoffs below. Rejecting makes the AI hold the card; it stays available
//!   for the turn a payoff is live. An effect that exiles nothing first (Spoils
//!   of the Vault) is a working tutor once the name is chosen well, so it is
//!   left to the name scorer below rather than vetoed.
//! - **Name choice** (`NamedChoice { CardName }` for such a spell): rank the
//!   names the engine offers. With a recognized payoff, prefer names that miss
//!   (so the whole library is exiled); otherwise prefer names whose remaining
//!   copies are most likely to be found below the cards exiled first, and push
//!   names that cannot be in the library to the bottom.
//!
//! "Empty-library win set up" (`empty_library_win_ready`) is read from typed
//! card data, not card names:
//!
//! - a spell the AI controls on the stack whose own triggered ability the
//!   engine says triggers as it enters under the AI's control, and wins the
//!   game under a condition on its controller's library count (Thassa's
//!   Oracle). It does not count under a resolved Dress Down, Torpor Orb or an
//!   opponent's Elesh Norn, Mother of Machines; it does under the AI's own
//!   Elesh Norn. Fblthp, Impossibly Lost's combat-damage trigger does not fire
//!   on entry, so Fblthp does not count;
//! - any triggered ability the AI controls on the stack that wins under such
//!   a condition (Thassa's Oracle's trigger — CR 608.2c: it compares devotion
//!   with the library as it resolves; also Fblthp's once it has triggered); or
//! - a permanent the AI controls with a draw replacement that wins the game
//!   while the AI's library is empty (Laboratory Maniac, Jace, Wielder of
//!   Mysteries — CR 614.1a).
//!
//! No payoff counts while the AI can't win the game (CR 104.2b + CR 101.2), or while an
//! opposing spell or ability on the stack resolves before it (CR 405.5). Only
//! entries already on the stack are read: a trigger that would counter the
//! payoff later (Strict Proctor) is not foreseen.
//!
//! The reveal stops at the first card with the chosen name; if none is found,
//! every card left in the library is revealed and exiled (Demonic
//! Consultation's 2008-10-01 ruling).

use std::collections::HashMap;
use std::ops::ControlFlow;

use engine::game::functioning_abilities::active_replacements;
use engine::game::game_object::GameObject;
use engine::game::static_abilities::player_has_cant_win;
use engine::game::triggers::own_triggers_on_entry;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, ChoiceType, CountScope, Effect, QuantityExpr, QuantityRef,
    ReplacementCondition, ReplacementDefinition, ResolvedAbility, TargetFilter, ZoneRef,
};
use engine::types::ability_visit::visit_ability_def;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use crate::cast_facts::is_cast_family_action;
use crate::deck_knowledge::remaining_deck_view;
use crate::features::DeckFeatures;

use super::context::{collect_ability_effects, collect_resolved_abilities, PolicyContext};
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};

pub struct RevealUntilNameChoicePolicy;

impl TacticalPolicy for RevealUntilNameChoicePolicy {
    fn id(&self) -> PolicyId {
        PolicyId::RevealUntilNameChoice
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        // `decision_kind::classify` routes every `NamedChoice` prompt into the
        // `ActivateAbility` bucket; the cast gate needs `CastSpell`.
        &[DecisionKind::CastSpell, DecisionKind::ActivateAbility]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // A Reject backstop for casts and a prompt-shape gated name scorer; the
        // gating lives in `verdict`, which returns neutral for every other
        // candidate. Mirrors `XCastGatePolicy`.
        // activation-constant: unconditional backstop; gating in `verdict`.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        match &ctx.candidate.action {
            action if is_cast_family_action(action) => commit_verdict(ctx),
            GameAction::ActivateAbility { .. } => commit_verdict(ctx),
            GameAction::ChooseOption { choice } => name_verdict(ctx, choice),
            _ => na(),
        }
    }
}

fn na() -> PolicyVerdict {
    PolicyVerdict::neutral(PolicyReason::new("reveal_until_name_choice_na"))
}

/// The commit gate: hold a named reveal-until effect that exiles cards before
/// revealing until the policy recognizes an empty-library payoff.
fn commit_verdict(ctx: &PolicyContext<'_>) -> PolicyVerdict {
    let effects = ctx.effects();
    if !names_then_reveals_own_library(effects.iter().copied()) {
        return na();
    }
    let exiled_first = fixed_cards_exiled_first(effects.iter().copied());
    if exiled_first == 0 {
        return na();
    }
    if empty_library_win_ready(ctx.state, ctx.ai_player) {
        return PolicyVerdict::neutral(PolicyReason::new("reveal_until_name_cast_combo_ready"));
    }
    PolicyVerdict::reject(
        PolicyReason::new("reveal_until_name_cast_without_payoff")
            .with_fact("library", ctx.state.library_of(ctx.ai_player).len() as i64)
            .with_fact("exiled_first", i64::from(exiled_first)),
    )
}

/// The name choice at the spell's own card-name prompt.
fn name_verdict(ctx: &PolicyContext<'_>, choice: &str) -> PolicyVerdict {
    let WaitingFor::NamedChoice {
        player,
        choice_type: ChoiceType::CardName { .. },
        ..
    } = &ctx.decision.waiting_for
    else {
        return na();
    };
    if *player != ctx.ai_player {
        return na();
    }
    let Some(continuation) = ctx.state.active_ability_continuation() else {
        return na();
    };
    let remaining_effects = collect_ability_effects(&continuation.chain);
    if !reveals_own_library_for_chosen_name(remaining_effects.iter().copied()) {
        return na();
    }

    let library_size = ctx.state.library_of(ctx.ai_player).len() as u32;
    let exiled_first = fixed_cards_exiled_first(remaining_effects.iter().copied());
    let copies = remaining_copies(ctx.state, ctx.ai_player, choice).min(library_size);
    let hit = probability_found(copies, library_size, exiled_first);
    let wins_on_miss = empty_library_win_ready(ctx.state, ctx.ai_player);

    // With the payoff set up, a miss is the goal; otherwise a hit is.
    let wanted = if wins_on_miss { 1.0 - hit } else { hit };
    let weight = ctx.config.policy_penalties.reveal_until_name_choice_weight;
    let delta = weight * (2.0 * wanted - 1.0);
    PolicyVerdict::score(
        delta,
        PolicyReason::new(if wins_on_miss {
            "reveal_until_name_choice_empty_library"
        } else {
            "reveal_until_name_choice_find"
        })
        .with_fact("copies", i64::from(copies))
        .with_fact("library", i64::from(library_size))
        .with_fact("hit_permille", (hit * 1000.0).round() as i64),
    )
}

/// The spell names a card (CR 608.2d) and then reveals its controller's
/// library until a card with that name.
fn names_then_reveals_own_library<'a>(effects: impl Iterator<Item = &'a Effect> + Clone) -> bool {
    effects.clone().any(|effect| {
        matches!(
            effect,
            Effect::Choose {
                choice_type: ChoiceType::CardName { .. },
                ..
            }
        )
    }) && reveals_own_library_for_chosen_name(effects)
}

fn reveals_own_library_for_chosen_name<'a>(mut effects: impl Iterator<Item = &'a Effect>) -> bool {
    effects.any(|effect| {
        matches!(
            effect,
            Effect::RevealUntil {
                player: TargetFilter::Controller,
                filter: TargetFilter::HasChosenName,
                ..
            }
        )
    })
}

/// Cards the spell exiles from the top of its controller's library before the
/// reveal starts (Demonic Consultation's "exile the top six cards"). Only
/// fixed counts are read; a dynamic count contributes nothing, which errs
/// toward believing a hit is likelier than it is.
fn fixed_cards_exiled_first<'a>(effects: impl Iterator<Item = &'a Effect>) -> u32 {
    effects
        .take_while(|effect| !matches!(effect, Effect::RevealUntil { .. }))
        .filter_map(|effect| match effect {
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value },
                ..
            } => u32::try_from(*value).ok(),
            _ => None,
        })
        .sum()
}

/// Copies of `name` the AI's decklist still has in its library, by the deck
/// knowledge the tutor policy also reads (cards seen in hand, on the
/// battlefield, in graveyard or exile and on the stack are accounted out).
///
/// An identity lookup, not classification: the engine issues card-name
/// candidates verbatim from these same decklist entries.
pub(crate) fn remaining_copies(state: &GameState, player: PlayerId, name: &str) -> u32 {
    let view = remaining_deck_view(state, player);
    let copies_by_name =
        view.entries
            .iter()
            .fold(HashMap::<&str, u32>::new(), |mut copies, entry| {
                *copies.entry(entry.card.name.as_str()).or_default() += entry.count;
                copies
            });
    copies_by_name.get(name).copied().unwrap_or(0)
}

/// Probability that at least one of `copies` cards, placed uniformly in a
/// `library_size`-card library, sits below the top `exiled_first` cards — i.e.
/// that the reveal finds it. `1 - C(exiled_first, k) / C(library_size, k)`.
fn probability_found(copies: u32, library_size: u32, exiled_first: u32) -> f64 {
    if copies == 0 || library_size <= exiled_first {
        return 0.0;
    }
    if copies > exiled_first {
        return 1.0;
    }
    let all_in_exiled: f64 = (0..copies)
        .map(|i| f64::from(exiled_first - i) / f64::from(library_size - i))
        .product();
    1.0 - all_in_exiled
}

/// True when the state matches a supported empty-library payoff (see module docs).
pub(crate) fn empty_library_win_ready(state: &GameState, player: PlayerId) -> bool {
    // CR 104.2b + CR 101.2: an effect that says a player can't win (Platinum
    // Angel, for its controller's opponents) beats the payoff's win.
    if player_has_cant_win(state, player) {
        return false;
    }
    // The opposing-entry walk runs before the engine read, so the projection
    // runs only for an unopposed spell.
    let on_stack = state.stack.iter().enumerate().any(|(index, entry)| {
        entry.controller == player
            && !opposing_entry_resolves_first(state, index + 1, player)
            && match &entry.kind {
                StackEntryKind::Spell { .. } => {
                    enters_with_library_count_win(state, entry.source_id)
                }
                StackEntryKind::TriggeredAbility { ability, .. } => {
                    resolved_wins_on_library_count(ability)
                }
                StackEntryKind::ActivatedAbility { .. }
                | StackEntryKind::KeywordAction { .. }
                | StackEntryKind::CombatDamage { .. } => false,
            }
    });
    // CR 702.26b + CR 614.1a: only a functioning draw replacement wins; the
    // engine's own replacement authority drops phased-out permanents. The win
    // waits on a draw, so every opposing entry on the stack resolves first.
    on_stack
        || (!opposing_entry_resolves_first(state, 0, player)
            && active_replacements(state).any(|(_, object, replacement)| {
                object.zone == Zone::Battlefield
                    && object.controller == player
                    && is_empty_library_draw_win(replacement)
            }))
}

/// CR 405.5 + CR 117.4: an opposing spell or ability among the stack entries
/// from index `first_above` up (back is top) resolves before the payoff does.
/// Whatever it does — counter the payoff (Counterspell, CR 701.6a), return or
/// exile it (Unsubstantiate, Swords to Plowshares), or end the turn and exile
/// the stack (Time Stop, CR 724.1b) — it acts after the reveal has emptied the
/// library. Any such entry counts, without reading what it does: if the payoff
/// survives it, the AI can still cast after it resolves, while a wrong empty
/// library loses the game. For Laboratory Maniac the win waits on a draw, so
/// the whole stack is read (`first_above` 0).
fn opposing_entry_resolves_first(state: &GameState, first_above: usize, player: PlayerId) -> bool {
    state
        .stack
        .iter()
        .skip(first_above)
        .any(|entry| entry.controller != player)
}

/// CR 603.6a + CR 611.3c + CR 608.3a: the spell `spell` enters under its
/// spell's controller with one of its own triggered abilities triggering, and
/// that ability wins the game under a condition on its controller's library
/// count (Thassa's Oracle). The engine decides whether it triggers
/// (`own_triggers_on_entry`): not under a resolved Dress Down (its abilities
/// are removed as it enters), Torpor Orb or an opponent's Elesh Norn, Mother of
/// Machines; yes under the AI's own Elesh Norn. The engine never reports a
/// trigger with an intervening-if (CR 603.4), so a payoff whose enters trigger
/// has one is never counted. That errs toward holding Consultation, and
/// Thassa's Oracle has none.
fn enters_with_library_count_win(state: &GameState, spell: ObjectId) -> bool {
    state
        .objects
        .get(&spell)
        .is_some_and(has_library_count_win_trigger)
        && own_triggers_on_entry(state, spell)
            .iter()
            .filter_map(|def| def.execute.as_deref())
            .any(chain_wins_on_library_count)
}

/// A cheap structural pre-filter only: the object carries some triggered
/// ability whose resolution can win the game under a condition on its
/// controller's library count. It never decides that a win fires; the engine
/// read in [`enters_with_library_count_win`] does.
fn has_library_count_win_trigger(object: &GameObject) -> bool {
    object
        .trigger_definitions
        .iter_unchecked()
        .filter_map(|entry| entry.definition.execute.as_deref())
        .any(chain_wins_on_library_count)
}

/// The resolved ability, or a node of its chain, wins the game under a
/// condition on its controller's library count.
fn resolved_wins_on_library_count(ability: &ResolvedAbility) -> bool {
    collect_resolved_abilities(ability).into_iter().any(|node| {
        matches!(node.effect, Effect::WinTheGame { .. })
            && node.condition.as_ref().is_some_and(reads_own_library_count)
    })
}

fn chain_wins_on_library_count(def: &AbilityDefinition) -> bool {
    let wins_here = matches!(*def.effect, Effect::WinTheGame { .. })
        && def.condition.as_ref().is_some_and(reads_own_library_count);
    wins_here
        || def
            .sub_ability
            .as_deref()
            .is_some_and(chain_wins_on_library_count)
        || def
            .else_ability
            .as_deref()
            .is_some_and(chain_wins_on_library_count)
}

fn reads_own_library_count(condition: &AbilityCondition) -> bool {
    matches!(
        condition,
        AbilityCondition::QuantityCheck { lhs, rhs, .. }
            if is_own_library_count(lhs) || is_own_library_count(rhs)
    )
}

/// CR 614.1a: "If you would draw a card while your library has no cards in
/// it, you win the game instead" (Laboratory Maniac, Jace, Wielder of
/// Mysteries).
fn is_empty_library_draw_win(replacement: &ReplacementDefinition) -> bool {
    matches!(replacement.event, ReplacementEvent::Draw)
        && replacement.condition.as_ref().is_some_and(|condition| {
            matches!(
                condition,
                ReplacementCondition::OnlyIfQuantity { lhs, rhs, .. }
                    if is_own_library_count(lhs) || is_own_library_count(rhs)
            )
        })
        && replacement.execute.as_deref().is_some_and(|execute| {
            visit_ability_def(execute, &mut |effect: &Effect| {
                if matches!(effect, Effect::WinTheGame { .. }) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .is_break()
        })
}

fn is_own_library_count(quantity: &QuantityExpr) -> bool {
    matches!(
        quantity,
        QuantityExpr::Ref {
            qty: QuantityRef::ZoneCardCount {
                zone: ZoneRef::Library,
                scope: CountScope::Controller,
                ..
            }
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probability_found_reads_the_cards_exiled_first() {
        // No copy, or every card exiled first: never found.
        assert_eq!(probability_found(0, 40, 6), 0.0);
        assert_eq!(probability_found(3, 6, 6), 0.0);
        // More copies than cards exiled first: one must survive.
        assert_eq!(probability_found(7, 40, 6), 1.0);
        // Singleton in a 12-card library behind six exiled: half the time.
        assert!((probability_found(1, 12, 6) - 0.5).abs() < 1e-9);
        // A second copy can only help.
        assert!(probability_found(2, 12, 6) > probability_found(1, 12, 6));
        // Nothing exiled first (Spoils of the Vault): any copy is found.
        assert_eq!(probability_found(1, 30, 0), 1.0);
    }
}
