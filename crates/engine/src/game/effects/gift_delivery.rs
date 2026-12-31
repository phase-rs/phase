use crate::game::players;
use crate::types::ability::{
    Effect, EffectError, EffectKind, PtValue, QuantityExpr, ResolvedAbility, TargetFilter,
    TokenAttackDestination,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, PendingEffectResolved};
use crate::types::keywords::{GiftKind, GiftToken};
use crate::types::mana::ManaColor;
use crate::types::player::PlayerId;
use crate::types::zones::EtbTapState;

/// CR 702.174: Deliver a gift to the opponent chosen when the gift cost was paid.
/// Gift delivery is a no-op when the gift wasn't promised (`additional_cost_paid == false`).
/// When promised, the chosen opponent receives the gift before the spell's other effects resolve.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let kind = match &ability.effect {
        Effect::GiftDelivery { kind } => kind.clone(),
        _ => {
            return Err(EffectError::InvalidParam(
                "expected GiftDelivery effect".to_string(),
            ))
        }
    };

    // Gift delivery only fires when the gift was promised (additional cost paid).
    // When not promised, this is a no-op — the sub_ability chain continues to the
    // spell's normal effects.
    if !ability.context.additional_cost_paid {
        return Ok(());
    }

    // CR 702.174a/e: Deliver to the opponent chosen when the gift cost was paid.
    // Prefer the cast-time SpellContext latch, then the finalize stamp on the
    // source object. Never fall back to turn-order `next_player`.
    let Some(opponent) = resolve_gift_recipient(state, ability) else {
        // CR 800.4b / CR 609.3: Latched recipient left the game, or the cast
        // path failed to stamp a recipient — do as much as possible (nothing).
        return Ok(());
    };

    // CR 702.174j: the gift happens before the spell's other effects, and per
    // CR 608.2c it has happened only once its work has settled. A replacement
    // choice on the token creation or the draw — an optional "may instead"
    // (CR 614.1a), or the affected player's ordering choice when several
    // replacements apply (CR 616.1) — pauses that work, so the completion is
    // parked below whatever the pause installed and reported when it drains.
    let child_stack_start = state.resolution_stack.capture_child_boundary();
    let (_, progress) = super::LegacyEffectBoundary::run(state, ability, |state, _| {
        deliver(state, kind, ability, opponent, events)
    })?;
    match progress {
        super::ResolutionProgress::Complete => events.push(GameEvent::EffectResolved {
            kind: EffectKind::GiftDelivery,
            source_id: ability.source_id,
            subject: None,
        }),
        super::ResolutionProgress::Queued | super::ResolutionProgress::Waiting => {
            super::counters::park_pending_counter_completion_at_child_boundary(
                state,
                PendingEffectResolved::new(EffectKind::GiftDelivery, ability.source_id),
                child_stack_start,
            );
        }
    }

    Ok(())
}

/// The gift itself, handed to `opponent`.
fn deliver(
    state: &mut GameState,
    kind: GiftKind,
    ability: &ResolvedAbility,
    opponent: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 702.174b: On a permanent, the gift ability triggers when the permanent enters.
    // CR 702.174j: For instants/sorceries, the gift effect always happens first.
    match kind {
        // CR 702.174e: "Gift a card" means the chosen player draws a card.
        GiftKind::Card => {
            deliver_card_draw(state, events, opponent)?;
        }
        GiftKind::Token(token) => {
            create_gift_token(state, ability, opponent, gift_token_body(token), events)?;
        }
        // CR 702.174g: "Gift an extra turn" means "The chosen player takes an
        // extra turn after this one." CR 500.7 owns the queue, so this routes
        // through the same authority `Effect::ExtraTurn` uses rather than
        // touching `extra_turns` directly.
        //
        // "After this one" is the ANCHOR: the extra turn follows the turn during
        // which the gift resolved, which is `state.active_player`'s — not the
        // recipient's next turn. `enqueue_extra_turn` takes that anchor exactly
        // as the effect resolver passes it.
        GiftKind::ExtraTurn => {
            crate::game::turns::enqueue_extra_turn(state, opponent, state.active_player, events);
        }
    }

    Ok(())
}

/// CR 702.174a: Resolve the latched gift recipient.
fn resolve_gift_recipient(state: &GameState, ability: &ResolvedAbility) -> Option<PlayerId> {
    let candidate = ability.context.gift_recipient.or_else(|| {
        state
            .objects
            .get(&ability.source_id)
            .and_then(|obj| obj.gift_recipient)
    })?;
    // CR 800.4: Only deliver if the chosen player is still in the game.
    players::is_alive(state, candidate).then_some(candidate)
}

/// Deliver "gift a card" — opponent draws one card.
/// Routes through the single-authority `start_draw_sequence` path so
/// draw-replacement effects apply and CR 121.1's `allowed_draw_count` gate
/// honors `CantDraw` and `PerTurnDrawLimit` statics. The old direct
/// `select_cards_to_draw` call bypassed that gate for Gift draws.
fn deliver_card_draw(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    opponent: PlayerId,
) -> Result<(), EffectError> {
    // CR 614.1a + CR 614.6 + CR 704.3: The sequence driver retains replacement
    // pauses and drains post-replacement continuations in this resolution step.
    let _ = super::draw::start_draw_sequence(state, opponent, 1, events);

    Ok(())
}

/// The token a gift hands over, in the shape the Oracle parser gives the same
/// token ("create a Treasure token", "create a 1/1 blue Fish creature token").
/// The Octopus differs in its name, which follows CR 111.4.
struct GiftTokenBody {
    name: &'static str,
    subtype: &'static str,
    power_toughness: i32,
    core_type: &'static str,
    colors: Vec<ManaColor>,
    tapped: EtbTapState,
}

impl GiftTokenBody {
    /// CR 111.10a + CR 111.10b: a predefined artifact token (Treasure, Food).
    fn artifact(name: &'static str) -> Self {
        Self {
            name,
            subtype: name,
            power_toughness: 0,
            core_type: "Artifact",
            colors: Vec::new(),
            tapped: EtbTapState::Unspecified,
        }
    }

    /// CR 111.3: a blue creature token whose power equals its toughness.
    fn blue_creature(
        name: &'static str,
        subtype: &'static str,
        power_toughness: i32,
        tapped: EtbTapState,
    ) -> Self {
        Self {
            name,
            subtype,
            power_toughness,
            core_type: "Creature",
            colors: vec![ManaColor::Blue],
            tapped,
        }
    }
}

/// The token each gift's CR 702.174 definition names.
fn gift_token_body(token: GiftToken) -> GiftTokenBody {
    match token {
        // CR 702.174h: "The chosen player creates a Treasure token."
        GiftToken::Treasure => GiftTokenBody::artifact("Treasure"),
        // CR 702.174d: "The chosen player creates a Food token."
        GiftToken::Food => GiftTokenBody::artifact("Food"),
        // CR 702.174f: "The chosen player creates a tapped 1/1 blue Fish creature token."
        GiftToken::TappedFish => {
            GiftTokenBody::blue_creature("Fish", "Fish", 1, EtbTapState::Tapped)
        }
        // CR 702.174i: "The chosen player creates an 8/8 blue Octopus creature token."
        // CR 111.4: the effect gives it no name, so its name is its subtype plus "Token".
        GiftToken::Octopus => {
            GiftTokenBody::blue_creature("Octopus Token", "Octopus", 8, EtbTapState::Unspecified)
        }
    }
}

/// CR 702.174d/f/h/i + CR 111.2: the chosen player creates the gift token, so it
/// resolves as that player's own token creation through the standard token
/// resolver, as `investigate` does for its Clue. That makes it a token for every
/// token rule (CR 111.1, the CR 704.5d cleanup, "token" filters), gives it its
/// predefined abilities (CR 111.10a, CR 111.10b) and exposes the creation to
/// token replacement effects (CR 614.1a).
fn create_gift_token(
    state: &mut GameState,
    ability: &ResolvedAbility,
    recipient: PlayerId,
    token: GiftTokenBody,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let creation = ResolvedAbility::new(
        Effect::Token {
            attack_requirement: None,
            enters_blocking: None,
            name: token.name.to_string(),
            power: PtValue::Fixed(token.power_toughness),
            toughness: PtValue::Fixed(token.power_toughness),
            types: vec![token.core_type.to_string(), token.subtype.to_string()],
            colors: token.colors,
            keywords: Vec::new(),
            tapped: token.tapped.is_tapped(),
            count: QuantityExpr::Fixed { value: 1 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: TokenAttackDestination::ControllerChooses,
            supertypes: Vec::new(),
            static_abilities: Vec::new(),
            enter_with_counters: Vec::new(),
            additional_members: Vec::new(),
        },
        Vec::new(),
        ability.source_id,
        recipient,
    );
    super::token::resolve(state, &creation, events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::object_reads::Reader;
    use crate::game::zones;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::zones::Zone;

    fn make_gift_ability(kind: GiftKind, promised: bool) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::GiftDelivery { kind },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.context.additional_cost_paid = promised;
        if promised {
            // CR 702.174a: Latched recipient (2p sole opponent = P1).
            ability.context.gift_recipient = Some(PlayerId(1));
        }
        ability
    }

    #[test]
    fn gift_card_opponent_draws_when_promised() {
        let mut state = GameState::new_two_player(42);
        let card_id = zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Card".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Card, true);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[1].hand.contains(&card_id));
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::CardDrawn { player_id, .. } if *player_id == PlayerId(1))
        ));
    }

    /// CR 702.174g + CR 500.7: the promised extra turn is queued for the chosen
    /// player, anchored after the turn during which the gift resolved.
    #[test]
    fn gift_extra_turn_queues_a_turn_for_the_recipient() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::ExtraTurn, true);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state
                .extra_turns
                .iter()
                .map(|turn| (turn.player, turn.anchor))
                .collect::<Vec<_>>(),
            vec![(PlayerId(1), state.active_player)],
            "CR 702.174g: the CHOSEN player takes the extra turn, after this one"
        );
        assert_eq!(
            events,
            vec![
                GameEvent::ExtraTurnCreated {
                    player_id: PlayerId(1),
                    anchor: state.active_player,
                },
                GameEvent::EffectResolved {
                    kind: EffectKind::GiftDelivery,
                    source_id: ObjectId(100),
                    subject: None,
                },
            ]
        );
        let turn = &state.extra_turns[0];
        let GameEvent::ExtraTurnCreated { player_id, anchor } = &events[0] else {
            unreachable!();
        };
        assert_eq!((*player_id, *anchor), (turn.player, turn.anchor));
    }

    /// The negative that keeps the row above honest: an unpromised gift queues
    /// nothing, so the assertion is about the promise and not about the queue
    /// being writable.
    #[test]
    fn gift_extra_turn_queues_nothing_when_not_promised() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::ExtraTurn, false);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.extra_turns.is_empty());
        assert!(events.is_empty());
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::ExtraTurnCreated { .. })));
    }

    #[test]
    fn gift_card_uses_source_object_recipient_when_context_is_absent() {
        let mut state = GameState::new_two_player(42);
        let source_id = zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Gift Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source_id).unwrap().gift_recipient = Some(PlayerId(1));
        let card_id = zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Card".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let mut ability = make_gift_ability(GiftKind::Card, true);
        ability.source_id = source_id;
        ability.context.gift_recipient = None;
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[1].hand.contains(&card_id));
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == PlayerId(1))
        ));
    }

    #[test]
    fn gift_card_noops_for_eliminated_recipient() {
        let mut state = GameState::new_two_player(42);
        let card_id = zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Card".to_string(),
            Zone::Library,
        );
        state.players[1].is_eliminated = true;
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Card, true);
        assert_eq!(resolve_gift_recipient(&state, &ability), None);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[1].library.contains(&card_id));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::GiftDelivery,
                ..
            }
        )));
    }

    #[test]
    fn gift_card_noop_when_not_promised() {
        let mut state = GameState::new_two_player(42);
        let card_id = zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Card".to_string(),
            Zone::Library,
        );
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Card, false);
        resolve(&mut state, &ability, &mut events).unwrap();

        // Opponent should NOT have drawn
        assert!(state.players[1].library.contains(&card_id));
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::CardDrawn { .. })));
    }

    /// The gift tokens the recipient (`PlayerId(1)`) owns.
    fn recipient_tokens(state: &GameState) -> Vec<&crate::game::game_object::GameObject> {
        state
            .objects
            .values()
            .filter(|o| o.is_token && o.owner == PlayerId(1) && o.zone == Zone::Battlefield)
            .collect()
    }

    #[test]
    fn gift_treasure_creates_token_for_opponent() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Token(GiftToken::Treasure), true);
        resolve(&mut state, &ability, &mut events).unwrap();

        let tokens = recipient_tokens(&state);
        let [token] = tokens.as_slice() else {
            panic!("one Treasure token for the opponent, got {tokens:?}");
        };
        assert_eq!(token.controller, PlayerId(1));
        assert!(token
            .card_types
            .subtypes
            .iter()
            .any(|i: &String| i == "Treasure"));
        assert!(token.card_types.core_types.contains(&CoreType::Artifact));
        // CR 111.10a: the predefined Treasure mana ability comes with the token.
        assert!(
            token
                .abilities
                .iter()
                .any(|a| matches!(*a.effect, Effect::Mana { .. })),
            "Treasure needs its mana ability"
        );
    }

    #[test]
    fn gift_tapped_fish_creates_tapped_token() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Token(GiftToken::TappedFish), true);
        resolve(&mut state, &ability, &mut events).unwrap();

        let tokens = recipient_tokens(&state);
        let [token] = tokens.as_slice() else {
            panic!("one Fish token for the opponent, got {tokens:?}");
        };
        assert_eq!(token.controller, PlayerId(1));
        assert_eq!(token.power(Reader::Outside), Some(1));
        assert_eq!(token.toughness(Reader::Outside), Some(1));
        assert!(token.tapped, "Fish should enter tapped");
        assert!(token.color.contains(&ManaColor::Blue));
        assert!(token
            .card_types
            .subtypes
            .iter()
            .any(|i: &String| i == "Fish"));
        assert!(token.card_types.core_types.contains(&CoreType::Creature));
    }

    /// CR 702.174i: unlike the Fish, the Octopus is not printed as tapped.
    #[test]
    fn gift_octopus_creates_an_untapped_eight_eight() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Token(GiftToken::Octopus), true);
        resolve(&mut state, &ability, &mut events).unwrap();

        let tokens = recipient_tokens(&state);
        let [token] = tokens.as_slice() else {
            panic!("one Octopus token for the opponent, got {tokens:?}");
        };
        assert_eq!(token.controller, PlayerId(1));
        assert_eq!(token.power(Reader::Outside), Some(8));
        assert_eq!(token.toughness(Reader::Outside), Some(8));
        assert!(!token.tapped, "the Octopus enters untapped");
        assert_eq!(token.name, "Octopus Token", "CR 111.4");
        assert_eq!(token.color, vec![ManaColor::Blue]);
        assert_eq!(token.card_types.core_types, vec![CoreType::Creature]);
        assert_eq!(token.card_types.subtypes, vec!["Octopus".to_string()]);
    }

    #[test]
    fn gift_food_creates_food_token_for_opponent() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();

        let ability = make_gift_ability(GiftKind::Token(GiftToken::Food), true);
        resolve(&mut state, &ability, &mut events).unwrap();

        let tokens = recipient_tokens(&state);
        let [token] = tokens.as_slice() else {
            panic!("one Food token for the opponent, got {tokens:?}");
        };
        assert!(token
            .card_types
            .subtypes
            .iter()
            .any(|i: &String| i == "Food"));
        // CR 111.10b: "{2}, {T}, Sacrifice this token: You gain 3 life."
        assert!(
            token.abilities.iter().any(|a| matches!(
                *a.effect,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                    ..
                }
            )),
            "Food needs its gain-3-life ability"
        );
    }

    /// CR 704.5d: a gift Fish that leaves the battlefield ceases to exist; it
    /// must not stay in its owner's graveyard like a card.
    #[test]
    fn dead_gift_fish_ceases_to_exist() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        resolve(
            &mut state,
            &make_gift_ability(GiftKind::Token(GiftToken::TappedFish), true),
            &mut events,
        )
        .unwrap();
        let fish = recipient_tokens(&state)
            .first()
            .map(|o| o.id)
            .expect("gift Fish on the battlefield");

        zones::move_to_zone(&mut state, fish, Zone::Graveyard, &mut events);
        assert!(
            state.players[1].graveyard.contains(&fish),
            "the Fish goes to the graveyard first (CR 111.7 note: dies triggers see it)"
        );
        crate::game::sba::check_state_based_actions(&mut state, &mut events);

        assert!(
            !state.players[1].graveyard.contains(&fish),
            "CR 704.5d: the Fish ceases to exist"
        );
        assert!(!state.objects.contains_key(&fish));
    }
}
