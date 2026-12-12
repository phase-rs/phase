use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::turn_control::decision_audience_for_player;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::{GameEvent, PlayerActionKind};
use crate::types::game_state::{GameState, WaitingFor};
use crate::types::resolved_commands::ResolvedPrivateLookCommand;

/// CR 701.25a: Surveil N — look at top N, put any number into graveyard, rest on top in any order.
///
/// CR 601.2c + CR 115.1: When the parsed `Effect::Surveil { target }` is a
/// player-target filter (e.g. `TargetFilter::Player` from "Target opponent
/// surveils 2"), the surveiling player is whichever `TargetRef::Player` was
/// chosen during spell announcement. `ResolvedAbility::target_player()`
/// extracts that choice and falls back to `ability.controller` when the
/// target is a context-ref (Controller, SelfRef, etc.) — preserving the
/// historical "controller surveils" behavior for plain "surveil N" /
/// "you surveil" patterns.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (surveil_num, surveil_player): (usize, _) = match &ability.effect {
        Effect::Surveil { count, target } => (
            // CR 107.1b + CR 701.25c: a negative instructed count is clamped to
            // 0, matching scry.rs::resolve, so it never counts as an
            // instructed surveil below.
            resolve_quantity_with_targets(state, count, ability).max(0) as usize,
            // CR 121.1 + CR 615.5 + CR 609.7: see draw.rs for rationale —
            // context-ref filters resolve via state slots, not controller.
            super::resolve_player_for_context_ref(state, ability, target),
        ),
        _ => (1, Some(ability.controller)),
    };
    // CR 608.2b: a declared player whose target was illegal does not surveil.
    let Some(surveil_player) = surveil_player else {
        return Ok(());
    };

    let player = state
        .players
        .iter()
        .find(|p| p.id == surveil_player)
        .ok_or(EffectError::PlayerNotFound)?;

    let count = surveil_num.min(state.library_of(player.id).len());
    // CR 701.25c: If a player is instructed to surveil 0, no surveil event occurs.
    if surveil_num == 0 {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    events.push(GameEvent::PlayerPerformedAction {
        player_id: surveil_player,
        action: PlayerActionKind::Surveil,
        look_count: None,
        scry_bottom_count: None,
        scry_top_count: None,
    });

    // CR 701.25a + CR 701.25d: with no cards to look at the surveil still
    // completes, so the event above stands; there is nothing to choose.
    if count == 0 {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let cards: Vec<_> = state
        .library_of(player.id)
        .iter()
        .take(count)
        .copied()
        .collect::<Vec<_>>();

    // CR 701.25a + CR 701.20e: The surveil look discloses library cards to the
    // controller. Record as private knowledge (per-viewer) and journal a
    // private look for the Undo boundary, without publishing to opponents.
    let audience = decision_audience_for_player(state, surveil_player);
    state.remember_card_identities(audience.iter().copied(), &cards);
    let cause = state.current_or_begin_rules_execution_node();
    let _ = state
        .resolved_rules_journal
        .record_private_look(ResolvedPrivateLookCommand {
            player: surveil_player,
            card_ids: cards.clone(),
            cause,
        });

    state.waiting_for = WaitingFor::SurveilChoice {
        player: surveil_player,
        cards,
    };

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn make_surveil_ability(surveil_num: i32) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Surveil {
                count: crate::types::ability::QuantityExpr::Fixed { value: surveil_num },
                target: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    #[test]
    fn test_surveil_2_sets_waiting_for_surveil_choice() {
        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        let top_2: Vec<_> = state.players[0]
            .library
            .iter()
            .take(2)
            .copied()
            .collect::<Vec<_>>();

        let ability = make_surveil_ability(2);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::Surveil,
                ..
            } if *player_id == PlayerId(0)
        )));

        match &state.waiting_for {
            WaitingFor::SurveilChoice { player, cards } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards.len(), 2);
                assert_eq!(*cards, top_2);
            }
            other => panic!("Expected SurveilChoice, got {:?}", other),
        }
    }

    #[test]
    fn test_surveil_keeps_chosen_cards_on_top_in_order_and_mills_rest() {
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        // Library top-to-bottom: [obj0, obj1, obj2, obj3, obj4].
        let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        let (obj0, obj1, obj2, obj3, obj4) =
            (library[0], library[1], library[2], library[3], library[4]);

        // Surveil 3 sets up the choice over the top three cards.
        let ability = make_surveil_ability(3);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let waiting = state.waiting_for.clone();
        assert!(matches!(waiting, WaitingFor::SurveilChoice { .. }));

        // Keep obj2 then obj0 on top (reordered), mill obj1.
        let mut events = Vec::new();
        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards {
                cards: vec![obj2, obj0],
            },
            &mut events,
        )
        .unwrap();

        // CR 701.25a: kept cards rest on top in the submitted order, and the
        // cards below the surveil window are left untouched beneath them.
        let library_after: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        assert_eq!(library_after, vec![obj2, obj0, obj3, obj4]);
        assert!(!library_after.contains(&obj1));

        // CR 701.25a: the unkept card is put into the graveyard.
        let graveyard: Vec<ObjectId> = state.players[0].graveyard.iter().copied().collect();
        assert_eq!(graveyard, vec![obj1]);
    }

    #[test]
    fn test_surveil_rejects_foreign_card_and_duplicate() {
        use crate::game::engine::EngineError;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        let obj0 = library[0];
        let foreign = ObjectId(9999);

        // Surveil 2 looks at the top two cards.
        let ability = make_surveil_ability(2);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let waiting = state.waiting_for.clone();

        // CR 701.25a: a selection containing a card that was not looked at is rejected.
        let mut events = Vec::new();
        let result = handle_resolution_choice(
            &mut state,
            waiting.clone(),
            GameAction::SelectCards {
                cards: vec![obj0, foreign],
            },
            &mut events,
        );
        assert!(matches!(result, Err(EngineError::InvalidAction(_))));

        // CR 701.25a: a selection containing a duplicate is rejected.
        let mut events = Vec::new();
        let result = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards {
                cards: vec![obj0, obj0],
            },
            &mut events,
        );
        assert!(matches!(result, Err(EngineError::InvalidAction(_))));

        // The library must be untouched by the rejected actions.
        let library_after: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        assert_eq!(library_after, library);
        assert!(state.players[0].graveyard.is_empty());
    }

    /// CR 701.25d: an instructed surveil against an empty library still
    /// completes the surveil (no `SurveilChoice` is offered, since there is
    /// nothing to choose), and publishes a `PlayerPerformedAction::Surveil`
    /// event, so "whenever you surveil" triggers.
    #[test]
    fn test_surveil_with_empty_library_still_surveils_without_prompt() {
        let mut state = GameState::new_two_player(42);
        assert!(state.players[0].library.is_empty());

        let ability = make_surveil_ability(2);
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                player_id: PlayerId(0),
                action: PlayerActionKind::Surveil,
                ..
            }
        )));
    }

    /// CR 701.25c: an instructed surveil of 0 is not a surveil event at all.
    #[test]
    fn test_surveil_zero_emits_no_surveil_event() {
        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {i}"),
                Zone::Library,
            );
        }

        let ability = make_surveil_ability(0);
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::Surveil,
                ..
            }
        )));
    }

    /// CR 107.1b: a negative instructed count (e.g. from `X - 2` bottoming
    /// out below 0) is clamped to 0 by `resolve`'s `.max(0)`, so it behaves
    /// exactly like an instructed surveil of 0 (CR 701.25c) — no event, no
    /// prompt, no library change — even though the library is non-empty.
    #[test]
    fn test_surveil_negative_count_emits_no_surveil_event() {
        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {i}"),
                Zone::Library,
            );
        }
        let library_before: Vec<ObjectId> = state.players[0].library.iter().copied().collect();

        let ability = make_surveil_ability(-3);
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::Surveil,
                ..
            }
        )));
        let library_after: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
        assert_eq!(library_after, library_before);
    }
}
