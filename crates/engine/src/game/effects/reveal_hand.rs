use crate::types::game_state::RandomDraw;
use rand::seq::SliceRandom;

use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::types::ability::{
    reveal_hand_parks_card_choice, Effect, EffectError, EffectKind, ObjectSelectionCardinality,
    ParentTargetMissingReason, ResolvedAbility, TargetFilter, TargetRef, ZoneChoiceCandidateSource,
};
use crate::types::zones::Zone;
use std::collections::HashSet;

use crate::game::engine::EngineError;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, RevealChoicePurpose, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::resolved_commands::{
    ResolvedInformationAudience, ResolvedInformationEdit, ResolvedInformationLifetime,
};

/// CR 608.2c + CR 701.20b: a public whole hand is its own disclosure,
/// including when empty.
fn publish_whole_hand(state: &mut GameState, ability: &ResolvedAbility, hand: Vec<ObjectId>) {
    let Some(target) = crate::types::ability::whole_hand_reveal_target(&ability.effect) else {
        return;
    };
    // CR 608.2f: a seat of "each player reveals their hand" leaves any combined
    // publication to its clause. `scoped_player` alone does not mark a seat: a
    // damage trigger also binds its damaged player.
    if ability.scoped_player.is_some()
        && matches!(
            target,
            TargetFilter::Controller | TargetFilter::ScopedPlayer
        )
    {
        return;
    }

    // CR 400.7: the disclosed cards are still the live objects. An older
    // departure under the same storage id can describe a different object.
    let set = super::publish_reveal_result(state, hand);
    super::stamp_member_observations(state, set);
}

/// CR 701.20a / CR 701.20e: RevealHand — reveal or privately look at a target
/// player's hand, then optionally let the caster choose a card.
///
/// Public reveals (`reveal: true`) mark cards in `GameState.revealed_cards` so
/// `filter_state_for_viewer` shows them to all players. Private looks (`reveal:
/// false`) record `private_look_ids` / `private_look_player` so only the ability
/// controller can see the hand. When a post-reveal card choice is required,
/// `WaitingFor::RevealChoice` is opened for the caster. When the hand's owner
/// picks which cards to reveal ("reveals three cards from their hand", "any
/// number of cards"), that prompt opens for the owner first and nothing is
/// revealed until it is answered.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (card_filter, count, random, choice_optional, is_reveal, target, cardinality, choice_count) =
        match &ability.effect {
            Effect::RevealHand {
                card_filter,
                count,
                selection,
                choice_optional,
                reveal,
                target,
                cardinality,
                choice_count,
            } => (
                card_filter.clone(),
                count.clone(),
                selection.is_random(),
                *choice_optional,
                *reveal,
                target.clone(),
                *cardinality,
                choice_count.clone(),
            ),
            _ => (
                TargetFilter::Any,
                None,
                false,
                false,
                true,
                TargetFilter::Any,
                ObjectSelectionCardinality::SINGLE,
                None,
            ),
        };

    // CR 707.10c + CR 608.2b: a numbered reference reads the copy's decided
    // target before any inherited companion player. An unavailable or object-
    // valued slot supplies no player information; it must not fall back.
    // CR 109.5: "your hand" is the ability's controller's. A damage or phase
    // trigger binds `scoped_player` without rebinding `controller`, and a chain can
    // carry another player's target, so neither may answer for "you". A player-scope
    // seat rebinds `controller`, so "each player reveals their hand" reads its seat.
    let declared_player = if matches!(target, TargetFilter::Controller) {
        crate::game::targeting::resolve_effect_player_ref(state, ability, &target)
    } else if matches!(target, TargetFilter::ParentTargetSlot { .. })
        || target.names_one_player()
        || super::declared_player_slot_is_empty(state, ability, &target)
    {
        match super::resolve_player_for_context_ref(state, ability, &target) {
            Some(player) => Some(player),
            None => {
                if reveal_hand_parks_card_choice(&card_filter, choice_optional) {
                    state.last_parent_target_missing_reason =
                        Some(ParentTargetMissingReason::RevealHandChoice);
                }
                return Ok(());
            }
        }
    } else {
        None
    };
    let target_player = declared_player
        .or_else(|| {
            ability.targets.iter().find_map(|t| match t {
                TargetRef::Player(pid) => Some(*pid),
                _ => None,
            })
        })
        // CR 608.2c + CR 109.4 + CR 108.3: a possessive-shift subject ("target
        // spell's/creature's controller|owner reveals their hand" — Denied!,
        // Friendly Fire) names the targeted object's controller/owner as the
        // player whose hand is revealed (CR 701.20a). The parent's object
        // target is inherited, so there is no `TargetRef::Player` above; resolve
        // the anaphor through the shared effect-player authority (the same
        // `parent_target_controller` / `parent_target_owner` reads
        // `resolve_player_for_context_ref` makes for Draw/Discard/Mill). Its
        // `Option` result keeps an unresolvable referent fail-closed
        // (`MissingParam`) instead of defaulting to the caster's hand.
        .or_else(|| match &target {
            TargetFilter::ParentTargetController | TargetFilter::ParentTargetOwner => {
                crate::game::targeting::resolve_effect_player_ref(state, ability, &target)
            }
            _ => None,
        })
        // CR 608.2d + CR 608.2c: "an opponent" is a choice the controller
        // announces while resolving the effect. For the as-enters look-at-hand
        // class (Anointed Peacekeeper, Sorcerous Spyglass), the parser's as-enters
        // composition (`parse_as_enters_choose` →
        // `front_opponent_choice_for_nontargeted_look`) now FRONTS an explicit
        // `Choose(Opponent)` step and rebinds this look's player filter to
        // `ControllerRef::ChosenPlayer { index: 0 }` (CR 608.2c "that player").
        // So by the time control reaches here, `collect_player_targets` resolves
        // that filter to exactly the single chosen opponent — a 1-element vec — and
        // `.first()` is EXACT, not a multiplayer simplification (CR 608.2d
        // satisfied by the fronted choice, not by picking the first opponent here).
        // Any residual non-fronted `Typed` opponent filter that still
        // reaches this arm (a hand-look shape outside the as-enters seam) falls
        // back to the first opponent, exact in two-player. `TargetFilter::Any`
        // (RevealAll/RevealPartial) hits `collect_player_targets`' empty arm → still
        // `MissingParam`, so those reveals are unchanged.
        .or_else(|| {
            crate::game::ability_utils::collect_player_targets(state, ability, &target)
                .first()
                .copied()
        })
        .ok_or(EffectError::MissingParam("target player".to_string()))?;

    // CR 608.2c + CR 109.5: union-pool choice — an UNSCOPED look/choose-only
    // step (`reveal: false`, no fan-out iteration, so `scoped_player` is
    // unset) whose target names several players pools every named hand
    // (My Wish Is Your Command: "You may choose a noncreature, nonland card
    // revealed this way" after each opponent revealed). Scoped iterations
    // keep the single iterating player's hand, and public reveals keep the
    // first-opponent fallback above, so only the new union-choice shape —
    // unreachable by any previously supported parse, and identical to
    // first-only in two-player — takes this branch.
    let union_players: Vec<PlayerId> = if !is_reveal && ability.scoped_player.is_none() {
        crate::game::ability_utils::collect_player_targets(state, ability, &target)
    } else {
        Vec::new()
    };
    let full_hand: Vec<_> = if union_players.len() > 1 {
        union_players
            .iter()
            .filter_map(|pid| state.players.iter().find(|p| p.id == *pid))
            .flat_map(|p| p.hand.iter().copied())
            .collect()
    } else {
        state
            .players
            .iter()
            .find(|p| p.id == target_player)
            .map(|p| p.hand.iter().copied().collect())
            .unwrap_or_default()
    };

    // CR 107.1c + CR 701.20a: "reveal any number of [filter] cards in your
    // hand" — the revealing player chooses which matching cards (zero or more)
    // to reveal, so the selection IS the reveal: nothing is revealed before the
    // choice, and the chosen cards become the tracked set ("for each card
    // revealed this way"). Revealing is the hand owner's action, so the hand
    // owner chooses.
    if cardinality == ObjectSelectionCardinality::AnyNumber {
        // CR 400.2: hand size is public, eligibility is not — so the prompt
        // exists for every non-empty hand, even when no card matches (the
        // empty selection is then the only legal answer). Only an empty hand
        // skips it.
        let hand_is_empty = full_hand.is_empty();
        let ctx = FilterContext::from_ability(ability);
        let eligible = matching_candidates(state, full_hand, &card_filter, &ctx);
        if hand_is_empty {
            // CR 107.1c: zero is the only possible choice; publish the empty
            // revealed set so a "for each card revealed this way" reader sees
            // this resolution's population rather than a stale one.
            if super::record_player_scope_reveal(state, target_player, Vec::new(), events).is_none()
            {
                super::publish_scoped_reveal(state, target_player, Vec::new());
            }
        } else {
            state.set_waiting_for(WaitingFor::RevealChoice {
                player: target_player,
                cards: eligible,
                filter: card_filter,
                optional: false,
                decline_runs_continuation: false,
                cardinality,
                purpose: RevealChoicePurpose::SelectCardsToReveal,
                pending_mana_ability: None,
            });
        }
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Reveal,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 608.2c + CR 608.2d: a printed "for each <quantity>" choice count
    // ("choose a nonland card from it for each card discarded this way" — Last
    // Rites) is read now, as the instruction is followed, and is the exact
    // number of cards chosen.
    let effective_cardinality = match &choice_count {
        Some(qty) => ObjectSelectionCardinality::Exactly {
            count: u32::try_from(resolve_quantity_with_targets(state, qty, ability)).unwrap_or(0),
        },
        None => cardinality,
    };

    let mut hand = full_hand;
    if random {
        hand.shuffle(state.rng.draw(RandomDraw::Outcome));
    }
    if let Some(count_expr) = &count {
        // CR 608.2h: the count is read once, as the instruction is followed.
        let n = resolve_quantity_with_targets(state, count_expr, ability).max(0) as usize;
        // CR 701.20a + CR 608.2d: "reveals three cards from their hand" — which
        // cards is the hand owner's choice, so nothing is revealed until they
        // answer. The answer reveals and publishes the selection.
        if is_reveal && !random && 0 < n && n < hand.len() {
            state.set_waiting_for(WaitingFor::RevealChoice {
                player: target_player,
                cards: hand,
                filter: card_filter,
                optional: false,
                decline_runs_continuation: false,
                cardinality: ObjectSelectionCardinality::Exactly {
                    count: u32::try_from(n).unwrap_or(u32::MAX),
                },
                purpose: RevealChoicePurpose::SelectCardsToReveal,
                pending_mana_ability: None,
            });
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Reveal,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }
        // What is left needs no owner choice: a random selection, no cards, or
        // the whole hand (CR 609.3).
        hand.truncate(n);
    }

    let needs_reveal_choice = reveal_hand_parks_card_choice(&card_filter, choice_optional);
    // CR 400.2 + CR 608.2d: Cross-zone choices ("a nonland card from it or a
    // card from their graveyard", Agonizing Remorse) include the target player's
    // graveyard in the candidate pool alongside their revealed hand.
    let graveyard_candidates = graveyard_candidates_for_filter(state, target_player, &card_filter);
    let has_graveyard_candidates = !graveyard_candidates.is_empty();
    // CR 701.20a + CR 608.2c: "reveals each <filter> card in their hand. You
    // choose one of those cards." reveals only the matching cards, and "those
    // cards" is exactly that revealed set. The choice is made by the chain's
    // `ChooseFromZone` (a single `ChooseFromZoneChoice` prompt over the revealed
    // cards, not a `RevealChoice` acknowledgement first), so narrow the revealed
    // hand to the filter before it is shown or published as the chain's set.
    let chosen_by_chain_choose_from_zone = needs_reveal_choice
        && !choice_optional
        && is_reveal
        && ability.sub_ability.as_ref().is_some_and(|sub| {
            matches!(
                &sub.effect,
                Effect::ChooseFromZone {
                    // `Legacy` is the reading of abilities saved before the
                    // parser named the pool.
                    candidate_source: ZoneChoiceCandidateSource::Legacy
                        | ZoneChoiceCandidateSource::Tracked,
                    ..
                }
            )
        });
    if chosen_by_chain_choose_from_zone && !matches!(card_filter, TargetFilter::Any) {
        let ctx = filter_context_for_reveal(ability, target_player);
        hand.retain(|&id| matches_target_filter(state, id, &card_filter, &ctx));
    }
    // CR 109.5 + CR 608.2c + CR 608.2d: the post-reveal choice belongs to the
    // player the choosing instruction addresses. The parser only produces a
    // card-parking reveal inside a player scope when that instruction is
    // addressed to the ability's controller ("you" / imperative): the chain
    // builder's consumer-actor gate declines any other continuation (a declined
    // "from it" consumer becomes an explicit unimplemented gap), and a
    // per-player clause's own reveal choice becomes the same gap. So the chooser
    // is the printed controller: a player-scope fan-out rebinds `controller` to
    // the iterating player and preserves the printed one in
    // `original_controller`.
    let chooser = ability.original_controller.unwrap_or(ability.controller);

    if hand.is_empty() {
        if chosen_by_chain_choose_from_zone {
            // CR 608.2c: "one of them" names the cards this instruction revealed,
            // here none, never an earlier instruction's cards.
            super::publish_reveal_result(state, Vec::new());
        } else {
            publish_whole_hand(state, ability, hand.clone());
        }
        // CR 400.2 + CR 608.2d: with graveyard candidates (a cross-zone
        // "from it or a card from their graveyard" choice, Agonizing Remorse)
        // the empty hand contributes nothing but the choice still offers the
        // graveyard set — fall through to the eligible-set prompt below
        // instead of returning here.
        if !has_graveyard_candidates {
            if needs_reveal_choice {
                // CR 608.2c + issue #4950: an empty hand is the degenerate
                // empty-eligible case — a choice was required and there is nothing
                // to choose, so a chained `ParentTarget` consumer must resolve to a
                // no-op instead of reusing a stale chain target (the resumed
                // per-player leg).
                state.last_parent_target_missing_reason =
                    Some(ParentTargetMissingReason::RevealHandChoice);
            }
            if choice_optional && ability.sub_ability.is_some() {
                state.set_waiting_for(WaitingFor::RevealChoice {
                    player: chooser,
                    cards: vec![],
                    filter: card_filter,
                    optional: true,
                    decline_runs_continuation: false,
                    cardinality: effective_cardinality,
                    purpose: RevealChoicePurpose::PickFromRevealed,
                    pending_mana_ability: None,
                });
            }
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Reveal,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }
    }

    // CR 701.20b: Revealing a card doesn't cause it to leave the zone it's in.
    if !hand.is_empty() {
        if is_reveal {
            state
                .resolve_and_apply_information(
                    &hand,
                    ResolvedInformationAudience::Controller(ability.controller),
                    ResolvedInformationLifetime::UntilActionBoundary,
                    ResolvedInformationEdit::Reveal,
                )
                .expect("resolved hand-reveal occurrences must be live and distinct");
            state
                .resolve_and_apply_information(
                    &hand,
                    ResolvedInformationAudience::Public,
                    ResolvedInformationLifetime::UntilZoneChange,
                    ResolvedInformationEdit::Reveal,
                )
                .expect("published hand-reveal occurrences must be live and distinct");

            // Emit event with card names
            let card_names: Vec<String> = hand
                .iter()
                .filter_map(|id| state.objects.get(id).map(|o| o.name.clone()))
                .collect();
            events.push(GameEvent::CardsRevealed {
                player: target_player,
                occurrences: state.disclosed_occurrences(&hand),
                card_ids: hand.clone(),
                card_names,
            });
        } else {
            // CR 701.20e + CR 109.5: "Look at" privately shows the hand to the printed controller (the chooser) — inside a player-scope fan-out `controller` is the iterating player.
            state.remember_card_identities(
                crate::game::turn_control::decision_audience_for_player(state, chooser),
                &hand,
            );
            state.private_look_ids = hand.clone();
            state.private_look_player = Some(chooser);
        }
    }

    if !needs_reveal_choice {
        publish_whole_hand(state, ability, hand);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Reveal,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // Filter to only eligible cards for the choice (e.g. "nonland card",
    // or "nonland card from it or a card from their graveyard").
    // CR 107.3a + CR 601.2b: ability-context evaluation for dynamic thresholds.
    let mut candidates = hand;
    candidates.extend(graveyard_candidates);
    let ctx = filter_context_for_reveal(ability, target_player);
    let eligible = matching_candidates(state, candidates, &card_filter, &ctx);

    if chosen_by_chain_choose_from_zone {
        // The chain's `ChooseFromZone` reads the published set; the revealed
        // cards stay public until the effect completes (CR 701.20a).
        super::publish_reveal_result(state, eligible.clone());
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Reveal,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 609.3: an exact count above the eligible cards takes all of them, so
    // the published prompt is always answerable.
    let cardinality = achievable_cardinality(effective_cardinality, eligible.len());
    // CR 608.2c: a choice of zero cards ("for each card discarded this way"
    // after discarding none) chooses nothing, exactly like an empty eligible
    // set — the hand stays revealed, but no card is chosen for the follow-up.
    if eligible.is_empty() || cardinality == (ObjectSelectionCardinality::Exactly { count: 0 }) {
        if !is_reveal {
            state.private_look_ids.clear();
            state.private_look_player = None;
        }
        // CR 608.2c + issue #4950 (Thoughtseize): a choice WAS required
        // (`needs_reveal_choice`) but the eligible set came up empty — there
        // is nothing to choose. Signal this so an immediately-chained
        // `ParentTarget`-bound sub-ability (e.g. Thoughtseize's
        // `DiscardCard{target: ParentTarget}`) can resolve to a hard no-op
        // instead of falling back to a whole-hand action. Consumed by
        // `apply_parent_chain_context` at the very next parent->child
        // hand-off — see `GameState::last_parent_target_missing_reason`.
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::RevealHandChoice);
        if choice_optional && ability.sub_ability.is_some() {
            state.set_waiting_for(WaitingFor::RevealChoice {
                player: chooser,
                cards: vec![],
                filter: card_filter,
                optional: true,
                decline_runs_continuation: false,
                cardinality: effective_cardinality,
                purpose: RevealChoicePurpose::PickFromRevealed,
                pending_mana_ability: None,
            });
        }
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Reveal,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    state.set_waiting_for(WaitingFor::RevealChoice {
        player: chooser,
        cards: eligible,
        filter: card_filter,
        optional: choice_optional,
        decline_runs_continuation: false,
        cardinality,
        purpose: RevealChoicePurpose::PickFromRevealed,
        pending_mana_ability: None,
    });

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Reveal,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2d + CR 701.20a: validate a submitted `WaitingFor::RevealChoice`
/// selection against the prompt it answers — the published cardinality and the
/// published eligible `cards`. Every producer builds `cards` by evaluating the
/// card filter from the resolving ability's viewpoint, so that list is the
/// single authority for eligibility. The player can't choose an option that's
/// illegal or impossible, and each card can be selected at most once, so a
/// repeated id is rejected before anything is revealed.
pub(crate) fn validate_reveal_selection(
    cards: &[ObjectId],
    cardinality: ObjectSelectionCardinality,
    chosen: &[ObjectId],
) -> Result<(), EngineError> {
    if !cardinality.admits(chosen.len()) {
        return Err(EngineError::InvalidAction(format!(
            "Selection of {} card(s) does not satisfy {cardinality:?}",
            chosen.len()
        )));
    }
    let mut seen = HashSet::with_capacity(chosen.len());
    for &chosen_id in chosen {
        if !seen.insert(chosen_id) {
            return Err(EngineError::InvalidAction(
                "The same card was selected more than once".to_string(),
            ));
        }
        if !cards.contains(&chosen_id) {
            return Err(EngineError::InvalidAction(
                "Selected card is not an eligible card of this reveal".to_string(),
            ));
        }
    }
    Ok(())
}

/// CR 701.20a + CR 701.20b: reveal the cards a player selected from their hand
/// — shown to all players without leaving the hand — and announce them.
/// An empty selection reveals nothing and announces nothing.
pub(crate) fn reveal_selected_hand_cards(
    state: &mut GameState,
    player: PlayerId,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) {
    if chosen.is_empty() {
        return;
    }
    state
        .resolve_and_apply_information(
            chosen,
            ResolvedInformationAudience::Public,
            ResolvedInformationLifetime::UntilZoneChange,
            ResolvedInformationEdit::Reveal,
        )
        .expect("published hand-reveal occurrences must be live and distinct");
    let card_names: Vec<String> = chosen
        .iter()
        .filter_map(|id| state.objects.get(id).map(|o| o.name.clone()))
        .collect();
    events.push(GameEvent::CardsRevealed {
        player,
        occurrences: state.disclosed_occurrences(chosen),
        card_ids: chosen.to_vec(),
        card_names,
    });
}

/// CR 107.3a + CR 601.2b: build the filter context for a hand reveal choice,
/// binding `ScopedPlayer` to the player whose hand was revealed so cross-zone
/// filters ("from their graveyard") resolve ownership to that player.
fn filter_context_for_reveal<'a>(
    ability: &'a ResolvedAbility,
    target_player: PlayerId,
) -> FilterContext<'a> {
    let mut ctx = FilterContext::from_ability(ability);
    if ctx.scoped_iteration_player.is_none() {
        ctx.scoped_iteration_player = Some(target_player);
    }
    ctx
}

fn graveyard_candidates_for_filter(
    state: &GameState,
    target_player: PlayerId,
    card_filter: &TargetFilter,
) -> Vec<ObjectId> {
    if !card_filter.extract_zones().contains(&Zone::Graveyard) {
        return Vec::new();
    }
    state.graveyard_of(target_player).iter().copied().collect()
}

/// CR 107.3a + CR 601.2b: the candidates a reveal's card choice may select,
/// evaluated in the supplied filter context (dynamic thresholds / scoped player).
fn matching_candidates(
    state: &GameState,
    candidates: Vec<ObjectId>,
    card_filter: &TargetFilter,
    ctx: &FilterContext<'_>,
) -> Vec<ObjectId> {
    if matches!(card_filter, TargetFilter::Any) {
        return candidates;
    }
    candidates
        .into_iter()
        .filter(|&id| matches_target_filter(state, id, card_filter, ctx))
        .collect()
}

/// CR 609.3: an exact selection asking for more cards than are eligible takes
/// all that are eligible, so the published prompt is always satisfiable.
pub(crate) fn achievable_cardinality(
    cardinality: ObjectSelectionCardinality,
    available: usize,
) -> ObjectSelectionCardinality {
    match cardinality {
        ObjectSelectionCardinality::Exactly { count } => ObjectSelectionCardinality::Exactly {
            count: count.min(u32::try_from(available).unwrap_or(u32::MAX)),
        },
        ObjectSelectionCardinality::AnyNumber => ObjectSelectionCardinality::AnyNumber,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::visibility::filter_state_for_viewer;
    use crate::game::zones::create_object;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    #[test]
    fn numbered_reveal_hand_uses_its_slot_before_local_player() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::ChosenTargetSlots;
        use crate::types::format::FormatConfig;
        use crate::types::game_state::{StackEntry, StackEntryKind};

        const CLOAK: &str = "Deathtouch, lifelink\nWhen Cloak and Dagger enter, choose target opponent and up to one target creature they control. They reveal their hand. You may exile a nonland card from their hand or the chosen creature until Cloak and Dagger leave the battlefield.";
        let parsed = parse_oracle_text(
            CLOAK,
            "Cloak and Dagger, Entwined",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Hero".to_string()],
        );
        let definition = parsed.triggers[0].execute.as_deref().expect("Cloak ETB");
        let db = crate::test_support::load_fixture();
        let dana = PlayerId(2);
        for public in [true, false] {
            for slot_case in 0..4 {
                let mut scenario =
                    GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 11479);
                let source = scenario.add_real_card(
                    P0,
                    "Cloak and Dagger, Entwined",
                    Zone::Battlefield,
                    &db,
                );
                let creature = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, &db);
                let correct = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, &db);
                let stale = scenario.add_real_card(dana, "Lightning Bolt", Zone::Hand, &db);
                let mut runner = scenario.build();
                let state = runner.state_mut();
                let mut root = build_resolved_from_def(definition, source, P0);
                root.targets = vec![TargetRef::Player(P1)];
                root.chosen_target_slots = ChosenTargetSlots::Recorded(vec![0]);
                let object_slot = root
                    .sub_ability
                    .as_deref_mut()
                    .expect("creature declaration");
                object_slot.targets = vec![TargetRef::Object(creature)];
                object_slot.chosen_target_slots = ChosenTargetSlots::Recorded(vec![0]);
                let mut reveal = object_slot.sub_ability.as_deref().expect("reveal").clone();
                reveal.targets = vec![TargetRef::Player(dana)];
                let Effect::RevealHand {
                    target,
                    reveal: is_public,
                    ..
                } = &mut reveal.effect
                else {
                    panic!("expected numbered hand reveal");
                };
                *is_public = public;
                // Structural perturbations, not additional printed-card claims.
                // Peek's "Look at target player's hand.\nDraw a card." anchors
                // the private audience; no printed numbered-private member is asserted.
                *target = TargetFilter::ParentTargetSlot {
                    index: match slot_case {
                        0 | 2 => 0,
                        1 => 2,
                        3 => 1,
                        _ => unreachable!(),
                    },
                };
                if slot_case == 2 {
                    root.illegal_target_slots = vec![0];
                }
                state.resolving_stack_entry = Some(StackEntry {
                    id: ObjectId(500),
                    source_id: source,
                    controller: P0,
                    kind: StackEntryKind::ActivatedAbility {
                        source_id: source,
                        ability: Box::new(root),
                    },
                });
                // Keep an independent live object declaration even for invalid player cases.
                assert_eq!(
                    crate::game::targeting::resolve_live_parent_slot_from_root(state, &reveal, 1),
                    Some(TargetRef::Object(creature)),
                );
                let mut events = Vec::new();
                resolve(state, &reveal, &mut events).expect("numbered reveal resolves");
                if slot_case == 0 && public {
                    // CR 608.2c + CR 701.20a: reveal the numbered player's full hand.
                    assert!(matches!(
                        events.as_slice(),
                        [GameEvent::CardsRevealed { player, card_ids, .. }, GameEvent::EffectResolved { .. }]
                            if *player == P1 && card_ids == &vec![correct]
                    ));
                    assert!(state.public_revealed_cards.contains(&correct));
                    for viewer in [P0, P1, dana] {
                        let view = filter_state_for_viewer(state, viewer);
                        assert_eq!(view.objects[&correct].name, "Lightning Bolt");
                    }
                } else if slot_case == 0 {
                    // CR 701.20e: only the chooser and owner see a private look.
                    assert_eq!(state.private_look_ids, vec![correct]);
                    assert_eq!(state.private_look_player, Some(P0));
                    let chooser = filter_state_for_viewer(state, P0);
                    let outsider = filter_state_for_viewer(state, dana);
                    assert_eq!(chooser.objects[&correct].name, "Lightning Bolt");
                    assert_eq!(
                        outsider.objects[&correct].name,
                        crate::game::visibility::HIDDEN_CARD_NAME,
                    );
                } else {
                    // CR 608.2b: missing/illegal/object slots never reveal a fallback hand.
                    assert!(events.is_empty());
                    assert!(state.private_look_ids.is_empty());
                    assert!(!state.public_revealed_cards.contains(&correct));
                    // The existing missing-choice signal is preserved as well.
                    let Effect::RevealHand {
                        choice_optional, ..
                    } = &mut reveal.effect
                    else {
                        unreachable!()
                    };
                    *choice_optional = true;
                    resolve(state, &reveal, &mut events).unwrap();
                    assert_eq!(
                        state.last_parent_target_missing_reason,
                        Some(ParentTargetMissingReason::RevealHandChoice),
                    );
                }
                if !public || slot_case != 0 {
                    assert!(!events
                        .iter()
                        .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
                }
                assert!(!state.public_revealed_cards.contains(&stale));
                assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            }
        }
    }
    /// CR 109.5 + CR 608.2c + CR 608.2d: inside a player-scope fan-out the
    /// iterating player is `controller` and the printed controller survives in
    /// `original_controller`; the post-reveal choice (which the parser only
    /// produces there for an instruction addressed to the controller) is made by
    /// the printed controller, while the revealed hand is the iterating player's.
    #[test]
    fn reveal_hand_scoped_choice_is_made_by_printed_controller() {
        use crate::types::card_type::CoreType;

        let run = |original_controller: Option<PlayerId>| {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(10),
                PlayerId(0),
                "Reveal Source".to_string(),
                Zone::Battlefield,
            );
            let creature = create_object(
                &mut state,
                CardId(11),
                PlayerId(1),
                "Opp Bear".to_string(),
                Zone::Hand,
            );
            state
                .objects
                .get_mut(&creature)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            let mut ability = ResolvedAbility::new(
                Effect::RevealHand {
                    choice_count: None,
                    target: TargetFilter::Controller,
                    card_filter: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                    count: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    choice_optional: false,
                    reveal: true,
                    cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
                },
                vec![],
                source,
                PlayerId(1),
            );
            ability.original_controller = original_controller;
            resolve(&mut state, &ability, &mut Vec::new()).expect("scoped reveal resolves");
            match state.waiting_for {
                WaitingFor::RevealChoice { player, cards, .. } => {
                    assert_eq!(
                        cards,
                        vec![creature],
                        "the iterating player's hand is revealed"
                    );
                    player
                }
                other => panic!("expected RevealChoice, got {other:?}"),
            }
        };

        assert_eq!(
            run(Some(PlayerId(0))),
            PlayerId(0),
            "the printed controller chooses"
        );
        // Positive twin: with no fan-out rebinding, the controller chooses.
        assert_eq!(run(None), PlayerId(1));
    }

    /// CR 701.20e + CR 109.5: a player-scoped "look at" choice step privately
    /// shows the iterating player's hand to the printed controller (the
    /// chooser), not to the iterating player that `controller` is rebound to.
    #[test]
    fn reveal_hand_scoped_look_is_shown_to_printed_controller() {
        use crate::types::card_type::CoreType;

        let run = |original_controller: Option<PlayerId>| {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(10),
                PlayerId(0),
                "Look Source".to_string(),
                Zone::Battlefield,
            );
            let creature = create_object(
                &mut state,
                CardId(11),
                PlayerId(1),
                "Opp Bear".to_string(),
                Zone::Hand,
            );
            state
                .objects
                .get_mut(&creature)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            let mut ability = ResolvedAbility::new(
                Effect::RevealHand {
                    choice_count: None,
                    target: TargetFilter::Controller,
                    card_filter: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                    count: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    choice_optional: false,
                    reveal: false,
                    cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
                },
                vec![],
                source,
                PlayerId(1),
            );
            ability.original_controller = original_controller;
            resolve(&mut state, &ability, &mut Vec::new()).expect("scoped look resolves");
            // Reach guard: the look branch ran over the iterating player's hand
            // and parked the choice.
            let chooser = match &state.waiting_for {
                WaitingFor::RevealChoice { player, cards, .. } => {
                    assert_eq!(cards, &vec![creature]);
                    *player
                }
                other => panic!("expected RevealChoice, got {other:?}"),
            };
            assert_eq!(
                state.private_look_ids,
                vec![creature],
                "the iterating player's hand is looked at"
            );
            (chooser, state.private_look_player)
        };

        assert_eq!(
            run(Some(PlayerId(0))),
            (PlayerId(0), Some(PlayerId(0))),
            "the printed controller chooses and privately sees the hand"
        );
        // Positive twin: with no fan-out rebinding, the controller looks.
        assert_eq!(run(None), (PlayerId(1), Some(PlayerId(1))));
    }

    #[test]
    fn deep_cavern_bat_reveal_choice_excludes_lands() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let bat = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Deep-Cavern Bat".to_string(),
            Zone::Battlefield,
        );
        let land = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Plains".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let spell = create_object(
            &mut state,
            CardId(12),
            PlayerId(1),
            "Deduce".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&spell)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);

        let parsed = parse_oracle_text(
            "Flying, lifelink\nWhen this creature enters, look at target opponent's hand. You may exile a nonland card from it until this creature leaves the battlefield.",
            "Deep-Cavern Bat",
            &[],
            &["Creature".to_string()],
            &["Bat".to_string()],
        );
        let execute = parsed.triggers[0]
            .execute
            .as_deref()
            .expect("Bat ETB execute");
        let mut ability = build_resolved_from_def(execute, bat, PlayerId(0));
        ability.targets = vec![TargetRef::Player(PlayerId(1))];
        resolve(&mut state, &ability, &mut Vec::new()).expect("Bat hand look resolves");

        match &state.waiting_for {
            WaitingFor::RevealChoice {
                cards, optional, ..
            } => {
                assert!(*optional);
                assert_eq!(cards, &vec![spell]);
                assert!(!cards.contains(&land));
            }
            other => panic!("expected Bat RevealChoice, got {other:?}"),
        }
    }

    #[test]
    fn deep_cavern_bat_empty_or_land_only_hand_does_not_exile_itself() {
        use crate::ai_support::candidate_actions;
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine::apply_as_current;
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::actions::GameAction;
        use crate::types::card_type::CoreType;

        for land_count in [0, 2] {
            let mut state = GameState::new_two_player(42);
            let bat = create_object(
                &mut state,
                CardId(10),
                PlayerId(0),
                "Deep-Cavern Bat".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&bat)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);

            for index in 0..land_count {
                let land = create_object(
                    &mut state,
                    CardId(11 + index),
                    PlayerId(1),
                    format!("Plains {index}"),
                    Zone::Hand,
                );
                state
                    .objects
                    .get_mut(&land)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Land);
            }

            let parsed = parse_oracle_text(
                "Flying, lifelink\nWhen this creature enters, look at target opponent's hand. You may exile a nonland card from it until this creature leaves the battlefield.",
                "Deep-Cavern Bat",
                &[],
                &["Creature".to_string()],
                &["Bat".to_string()],
            );
            let execute = parsed.triggers[0]
                .execute
                .as_deref()
                .expect("Bat ETB execute");
            let mut ability = build_resolved_from_def(execute, bat, PlayerId(0));
            ability.targets = vec![TargetRef::Player(PlayerId(1))];

            let mut events = Vec::new();
            resolve_ability_chain(&mut state, &ability, &mut events, 0).expect("Bat ETB resolves");

            assert!(matches!(
                &state.waiting_for,
                WaitingFor::RevealChoice {
                    cards,
                    optional: true,
                    decline_runs_continuation: false,
                    ..
                } if cards.is_empty()
            ));
            assert!(state.active_ability_continuation().is_some());
            assert_eq!(
                candidate_actions(&state).len(),
                1,
                "an empty hand choice must be a forced decline"
            );
            apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] })
                .expect("forced decline resolves");

            assert_eq!(state.objects[&bat].zone, Zone::Battlefield);
            assert!(state.battlefield.contains(&bat));
            assert!(state.active_ability_continuation().is_none());
            assert!(events.iter().all(|event| !matches!(
                event,
                GameEvent::ZoneChanged { object_id, .. } if *object_id == bat
            )));
        }
    }

    fn make_reveal_ability(controller: PlayerId, target_player: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Any,
                card_filter: TargetFilter::Any,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            vec![TargetRef::Player(target_player)],
            ObjectId(100),
            controller,
        )
    }

    /// CR 701.20e + CR 608.2d: A non-targeted "look at an opponent's hand"
    /// (Anointed Peacekeeper) carries a controller-scoped `Typed(Opponent)`
    /// target and an Object source slot (no explicit player target). The
    /// resolver must fall back to `collect_player_targets` and privately look at
    /// the OPPONENT's hand — never the controller's, even when both are
    /// non-empty (multi-authority hostile fixture). Reverting the `.or_else`
    /// fallback makes this return `MissingParam` and the assertions below fail.
    #[test]
    fn look_at_an_opponents_hand_falls_back_to_opponent_controller_choice() {
        use crate::types::ability::{ControllerRef, TypedFilter};

        let mut state = GameState::new_two_player(42);
        // Controller (PlayerId(0)) also holds a card — must NOT be looked at.
        let own_card = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "My Secret".to_string(),
            Zone::Hand,
        );
        let opp_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Their Secret".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
                card_filter: TargetFilter::None,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: false,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            // Source object slot only — no explicit player target.
            vec![TargetRef::Object(ObjectId(100))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("opponent-hand look should resolve");

        assert_eq!(
            state.private_look_ids,
            vec![opp_card],
            "must privately look at the opponent's hand"
        );
        assert!(
            !state.private_look_ids.contains(&own_card),
            "must never look at the controller's own hand"
        );
        assert_eq!(
            state.private_look_player,
            Some(PlayerId(0)),
            "the looker is the ability controller"
        );
    }

    /// An explicit `TargetRef::Player` slot (Thoughtseize-style) still wins the
    /// fast path even when the effect also carries a `Typed(Opponent)` filter
    /// that would resolve to a different player — zero regression for targeted
    /// RevealHand.
    #[test]
    fn explicit_player_target_wins_over_controller_filter() {
        use crate::types::ability::{ControllerRef, TypedFilter};

        let mut state = GameState::new_two_player(42);
        let controller_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Controller Card".to_string(),
            Zone::Hand,
        );
        create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Card".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                // Filter would resolve to the opponent (PlayerId(1))…
                target: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
                card_filter: TargetFilter::None,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: false,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            // …but the explicit player target is the controller itself.
            vec![TargetRef::Player(PlayerId(0))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.private_look_ids,
            vec![controller_card],
            "explicit player target must win over the filter fallback"
        );
    }

    /// CR 109.5: a `Controller` reveal is the controller's hand, even when a
    /// trigger bound another `scoped_player` or the chain carries another
    /// player's target. A player-scope seat rebinds `controller`, so it reads
    /// the seat.
    #[test]
    fn controller_reveal_ignores_scoped_player_and_player_target() {
        use crate::game::scenario::{P0, P1};

        for public in [true, false] {
            let mut state = GameState::new_two_player(42);
            let controller_card = create_object(
                &mut state,
                CardId(1),
                P0,
                "Controller Card".to_string(),
                Zone::Hand,
            );
            let other_card = create_object(
                &mut state,
                CardId(2),
                P1,
                "Other Card".to_string(),
                Zone::Hand,
            );
            let mut bound = ResolvedAbility::new(
                Effect::RevealHand {
                    choice_count: None,
                    target: TargetFilter::Controller,
                    card_filter: TargetFilter::None,
                    count: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    choice_optional: false,
                    reveal: public,
                    cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
                },
                vec![],
                ObjectId(100),
                P0,
            );
            bound.scoped_player = Some(P1);
            let mut targeted = bound.clone();
            targeted.targets = vec![TargetRef::Player(P1)];
            let seat = crate::game::effects::bind_scoped_seat(&bound, P0, P1);

            for (ability, expected_player, expected_card) in [
                (&bound, P0, controller_card),
                (&targeted, P0, controller_card),
                (&seat, P1, other_card),
            ] {
                let mut run = state.clone();
                let mut events = Vec::new();
                resolve(&mut run, ability, &mut events).expect("the reveal resolves");
                if public {
                    let revealed: Vec<_> = events
                        .iter()
                        .filter_map(|event| match event {
                            GameEvent::CardsRevealed {
                                player, card_ids, ..
                            } => Some((*player, card_ids.clone())),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(revealed, vec![(expected_player, vec![expected_card])]);
                } else {
                    assert_eq!(run.private_look_ids, vec![expected_card]);
                }
            }
        }
    }

    /// R2: `TargetFilter::Any` (RevealAll/RevealPartial shapes) with no explicit
    /// player target hits `collect_player_targets`' empty arm, so the resolver
    /// still errors `MissingParam` — the fallback is strictly additive.
    #[test]
    fn any_target_without_player_slot_still_missing_param() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Any,
                card_filter: TargetFilter::Any,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            vec![TargetRef::Object(ObjectId(100))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(
            matches!(result, Err(EffectError::MissingParam(_))),
            "Any-target reveal without a player slot must still be MissingParam, got {result:?}"
        );
    }

    #[test]
    fn reveal_hand_sets_reveal_choice_with_opponent_hand() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bolt".to_string(),
            Zone::Hand,
        );
        let card2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Hand,
        );

        let ability = make_reveal_ability(PlayerId(0), PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::RevealChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards.len(), 2);
                assert!(cards.contains(&card1));
                assert!(cards.contains(&card2));
            }
            other => panic!("Expected RevealChoice, got {:?}", other),
        }
    }

    #[test]
    fn reveal_hand_marks_cards_as_revealed() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bolt".to_string(),
            Zone::Hand,
        );

        let ability = make_reveal_ability(PlayerId(0), PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.revealed_cards.contains(&card1));
    }

    #[test]
    fn reveal_hand_emits_cards_revealed_event() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bolt".to_string(),
            Zone::Hand,
        );

        let ability = make_reveal_ability(PlayerId(0), PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
    }

    #[test]
    fn reveal_empty_hand_does_nothing() {
        let mut state = GameState::new_two_player(42);
        // Player 1 has no cards in hand

        let ability = make_reveal_ability(PlayerId(0), PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Should not set RevealChoice — no cards to choose from
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn random_count_reveal_limits_choice_to_one_card() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bolt".to_string(),
            Zone::Hand,
        );
        let card2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Hand,
        );
        let card3 = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Island".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Any,
                card_filter: TargetFilter::Any,
                count: Some(crate::types::ability::QuantityExpr::Fixed { value: 1 }),
                selection: crate::types::ability::CardSelectionMode::Random,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::RevealChoice { cards, .. } => {
                assert_eq!(cards.len(), 1);
                assert!([card1, card2, card3].contains(&cards[0]));
            }
            other => panic!("Expected RevealChoice, got {:?}", other),
        }
        assert_eq!(state.revealed_cards.len(), 1);
    }

    /// CR 701.20a + CR 608.2d + CR 107.1: a compound `Offset` reveal count (Klaw,
    /// "one plus the number of creature cards in your graveyard") resolves to
    /// inner+1. With 2 creature cards in the controller's graveyard and 5 cards in
    /// the target's hand, the target is asked to pick exactly 3 of the 5, and
    /// nothing is revealed before they answer.
    #[test]
    fn reveal_hand_offset_count_asks_the_owner_for_inner_plus_one_cards() {
        use crate::types::ability::{CountScope, QuantityExpr, QuantityRef, TypeFilter, ZoneRef};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);

        // Controller (PlayerId(0)) graveyard: 2 creature cards.
        for cid in 10..12 {
            let gy = create_object(
                &mut state,
                CardId(cid),
                PlayerId(0),
                "Dead Bear".to_string(),
                Zone::Graveyard,
            );
            state
                .objects
                .get_mut(&gy)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        // Target (PlayerId(1)) hand: 5 cards (M > N+1 = 3).
        for cid in 1..6 {
            create_object(
                &mut state,
                CardId(cid),
                PlayerId(1),
                format!("Card {cid}"),
                Zone::Hand,
            );
        }

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Player,
                card_filter: TargetFilter::Any,
                count: Some(QuantityExpr::Offset {
                    offset: 1,
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ZoneCardCount {
                            zone: ZoneRef::Graveyard,
                            card_types: vec![TypeFilter::Creature],
                            filter: None,
                            scope: CountScope::Controller,
                        },
                    }),
                }),
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: true,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // 2 creatures in graveyard + 1 = 3 of the 5 cards.
        match &state.waiting_for {
            WaitingFor::RevealChoice {
                player,
                cards,
                cardinality,
                purpose,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(cards.len(), 5);
                assert_eq!(
                    *cardinality,
                    ObjectSelectionCardinality::Exactly { count: 3 }
                );
                assert_eq!(*purpose, RevealChoicePurpose::SelectCardsToReveal);
            }
            other => panic!("Expected RevealChoice, got {other:?}"),
        }
        assert!(state.revealed_cards.is_empty());
    }

    #[test]
    fn look_at_hand_is_private_to_looker_and_skips_reveal_choice() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Secret Bolt".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Player,
                card_filter: TargetFilter::None,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: false,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.revealed_cards.contains(&card1),
            "private look must not publish cards via revealed_cards"
        );
        assert_eq!(state.private_look_ids, vec![card1]);
        assert_eq!(state.private_look_player, Some(PlayerId(0)));
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::CardsRevealed { .. })),
            "private look must not emit CardsRevealed"
        );

        let looker_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            looker_view.objects[&card1].name, "Secret Bolt",
            "looker must see the privately looked-at hand card"
        );

        let other_player_view = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(
            other_player_view.objects[&card1].name, "Secret Bolt",
            "hand owner always sees their own hand"
        );
    }

    #[test]
    fn look_at_own_hand_does_not_leak_to_opponent() {
        let mut state = GameState::new_two_player(42);
        let card1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Probe Secret".to_string(),
            Zone::Hand,
        );

        let ability = ResolvedAbility::new(
            Effect::RevealHand {
                choice_count: None,
                target: TargetFilter::Player,
                card_filter: TargetFilter::None,
                count: None,
                selection: crate::types::ability::CardSelectionMode::Chosen,
                choice_optional: false,
                reveal: false,
                cardinality: crate::types::ability::ObjectSelectionCardinality::SINGLE,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(1),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let opponent_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            opponent_view.objects[&card1].name, "Hidden Card",
            "Gitaxian Probe self-target look must not leak hand contents to the opponent"
        );
    }

    #[test]
    fn optional_reveal_hand_choice_decline_skips_continuation() {
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::ability::{AbilityKind, QuantityExpr};
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;

        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Duress Target".to_string(),
            Zone::Hand,
        );
        state.revealed_cards.insert(card);
        state.waiting_for = WaitingFor::RevealChoice {
            player: PlayerId(0),
            cards: vec![card],
            filter: TargetFilter::Any,
            optional: true,
            decline_runs_continuation: false,
            cardinality: ObjectSelectionCardinality::SINGLE,
            purpose: RevealChoicePurpose::PickFromRevealed,
            pending_mana_ability: None,
        };
        let mut continuation = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        continuation.kind = AbilityKind::Spell;
        state.park_ability_continuation(PendingContinuation::new(Box::new(continuation), &state));

        let mut events = Vec::new();
        handle_resolution_choice(
            &mut state,
            WaitingFor::RevealChoice {
                player: PlayerId(0),
                cards: vec![card],
                filter: TargetFilter::Any,
                optional: true,
                decline_runs_continuation: false,
                cardinality: ObjectSelectionCardinality::SINGLE,
                purpose: RevealChoicePurpose::PickFromRevealed,
                pending_mana_ability: None,
            },
            GameAction::SelectCards { cards: vec![] },
            &mut events,
        )
        .expect("optional reveal-hand choice decline should succeed");

        assert_eq!(state.players[0].life, 20);
        assert!(
            state.active_ability_continuation().is_none(),
            "declining the optional card choice should skip the follow-up"
        );
        assert!(!state.revealed_cards.contains(&card));
    }
}
