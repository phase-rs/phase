//! Wash Away's bracketed target restriction reads cast origin, not the spell's
//! current stack zone (CR 601.2a). Cleave removes that restriction (CR
//! 702.148a), so the same production target-selection path must distinguish
//! the printed and text-changed faces.

use engine::game::filter::{matches_target_filter_on_zone_change_record, FilterContext};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::EngineError;
use engine::types::ability::{Effect, FilterProp, TargetFilter, TargetRef, TypedFilter};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastingVariant, StackEntry, StackEntryKind, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const WASH_AWAY: &str = "Cleave {1}{U}{U} (You may cast this spell for its cleave cost. If you do, remove the words in square brackets.)\nCounter target spell [that wasn't cast from its owner's hand].";

fn put_spell_on_stack(runner: &mut GameRunner, origin: Option<Zone>) -> ObjectId {
    let id = engine::game::zones::create_object(
        runner.state_mut(),
        CardId(9001),
        P1,
        "Stack Test Spell".to_string(),
        Zone::Stack,
    );
    let object = runner.state_mut().objects.get_mut(&id).unwrap();
    object.card_types.core_types = vec![CoreType::Instant];
    object.cast_from_zone = origin;
    runner.state_mut().stack.push_back(StackEntry {
        id,
        source_id: id,
        controller: P1,
        kind: StackEntryKind::Spell {
            card_id: CardId(9001),
            ability: None,
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
    id
}

fn wash_away_targets(
    origin: Option<Zone>,
    outside_game: bool,
    choice: AlternativeCastDecision,
) -> Vec<TargetRef> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let wash = {
        let mut builder = scenario.add_spell_to_hand(P0, "Wash Away", true);
        builder.with_mana_cost(ManaCost::zero());
        builder.from_oracle_text_with_keywords(&["cleave"], WASH_AWAY);
        builder.id()
    };
    let mut runner = scenario.build();
    let target = put_spell_on_stack(&mut runner, origin);
    assert!(
        runner.state().objects[&wash].cleave_variant.is_some(),
        "the scenario must build Wash Away's bracket-removed cleave face"
    );
    if outside_game {
        // CR 400.11: a card cast from outside the game has no cast-origin zone;
        // the exile object is only a staging location for this test fixture.
        runner
            .state_mut()
            .objects
            .get_mut(&target)
            .unwrap()
            .created_outside_game = true;
    }
    if origin != Some(Zone::Hand) || choice == AlternativeCastDecision::Alternative {
        runner
            .cast(wash)
            .alternative_cast(choice)
            .target_object(target)
            .commit();
        return vec![TargetRef::Object(target)];
    }
    let card_id = runner.state().objects[&wash].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: wash,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("Wash Away should enter casting");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        if let Err(error) = runner.act(GameAction::ChooseAlternativeCast { choice }) {
            assert!(
                matches!(
                    &error,
                    EngineError::ActionNotAllowed(message)
                        if message == "No legal targets available"
                ),
                "the Wash Away cast should only fail for an empty legal-target set: {error:?}"
            );
            return Vec::new();
        }
    }
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => {
            assert_eq!(target_slots.len(), 1);
            target_slots[0].legal_targets.clone()
        }
        WaitingFor::Priority { .. } => Vec::new(),
        other => panic!(
            "Wash Away should request a target or settle with no legal targets, got {other:?}"
        ),
    }
}

#[test]
fn wash_away_base_rejects_hand_cast_but_accepts_other_origins() {
    let hand = wash_away_targets(Some(Zone::Hand), false, AlternativeCastDecision::Normal);
    assert_eq!(
        hand.len(),
        0,
        "the base face must reject a spell cast from its owner's hand: {hand:?}"
    );

    let graveyard = wash_away_targets(
        Some(Zone::Graveyard),
        false,
        AlternativeCastDecision::Normal,
    );
    assert_eq!(
        graveyard.len(),
        1,
        "the base face should leave the graveyard-cast stack spell legal: {graveyard:?}"
    );

    let copy = wash_away_targets(Some(Zone::Exile), true, AlternativeCastDecision::Normal);
    assert_eq!(
        copy.len(),
        1,
        "an outside-game copy staged in exile satisfies the negated origin restriction: {copy:?}"
    );
}

#[test]
fn outside_game_copy_never_matches_cast_from_zone_in_zone_change_history() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut runner = scenario.build();
    let target = put_spell_on_stack(&mut runner, Some(Zone::Exile));
    runner
        .state_mut()
        .objects
        .get_mut(&target)
        .expect("stack spell exists")
        .created_outside_game = true;

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), target, Zone::Graveyard, &mut events);
    let record = events
        .iter()
        .find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id, record, ..
            } if *object_id == target => Some(record.as_ref()),
            _ => None,
        })
        .expect("the production zone-change path must emit a record");
    assert!(
        record
            .trigger_source_context()
            .is_some_and(|context| context.created_outside_game),
        "reach guard: the zone-change record must retain outside-game provenance"
    );

    let cast_from_exile =
        TargetFilter::Typed(
            TypedFilter::card().properties(vec![FilterProp::CastFromZone {
                zone: Zone::Exile,
                owner: None,
            }]),
        );
    assert!(
        !matches_target_filter_on_zone_change_record(
            runner.state(),
            record,
            &cast_from_exile,
            &FilterContext::neutral(),
        ),
        "CR 400.11: a staging zone is not the cast origin of an outside-game copy"
    );

    let ordinary_target = put_spell_on_stack(&mut runner, Some(Zone::Exile));
    let mut ordinary_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        ordinary_target,
        Zone::Graveyard,
        &mut ordinary_events,
    );
    let ordinary_record = ordinary_events
        .iter()
        .find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id, record, ..
            } if *object_id == ordinary_target => Some(record.as_ref()),
            _ => None,
        })
        .expect("the ordinary zone-change path must emit a record");
    assert!(
        matches_target_filter_on_zone_change_record(
            runner.state(),
            ordinary_record,
            &cast_from_exile,
            &FilterContext::neutral(),
        ),
        "reach guard: an ordinary exile cast must match cast-from-exile"
    );
}

/// CR 601.2a + CR 702.34a + CR 702.148a: use printed card data and the public
/// casting pipeline to put Think Twice onto the stack once from the graveyard
/// with Flashback and once from hand. Wash Away's base face must accept only
/// the former, its Cleave face must accept either, and Laquatus's Disdain must
/// accept only the former. The second Think Twice cast keeps both spell objects
/// live on the stack so each target decision is made against production cast
/// provenance rather than a hand-written `cast_from_zone` stamp.
#[test]
fn printed_cast_origin_filters_reach_real_casts() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blue_mana: Vec<ManaUnit> = (0..12)
        .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, blue_mana.clone());
    scenario.with_mana_pool(P1, blue_mana);

    let flashback_think_twice = scenario.add_real_card(P1, "Think Twice", Zone::Graveyard, db);
    let hand_think_twice = scenario.add_real_card(P1, "Think Twice", Zone::Hand, db);
    let wash_base = scenario.add_real_card(P0, "Wash Away", Zone::Hand, db);
    let wash_cleave = scenario.add_real_card(P0, "Wash Away", Zone::Hand, db);
    let wash_reject = scenario.add_real_card(P0, "Wash Away", Zone::Hand, db);
    let disdain_flashback = scenario.add_real_card(P0, "Laquatus's Disdain", Zone::Hand, db);
    let disdain_reject = scenario.add_real_card(P0, "Laquatus's Disdain", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let mut committed = runner
        .cast(flashback_think_twice)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    assert_eq!(
        committed.state().objects[&flashback_think_twice].cast_origin_zone(),
        Some(Zone::Graveyard)
    );

    // P1 holds the ordinary priority window after the Flashback cast and casts
    // the printed sibling from hand before P0 responds.
    let mut committed = committed
        .cast(hand_think_twice)
        .alternative_cast(AlternativeCastDecision::Normal)
        .commit();
    assert_eq!(
        committed.state().objects[&hand_think_twice].cast_origin_zone(),
        Some(Zone::Hand)
    );

    // The harness normally leaves priority with P1 after P1's cast. Move the
    // live priority window to P0 to model P0 taking the response window without
    // resolving either Think Twice.
    committed.state_mut().priority_player = P0;
    committed.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // Wash Away's base printed face can target the real Flashback cast.
    let mut committed = committed
        .cast(wash_base)
        .alternative_cast(AlternativeCastDecision::Normal)
        .target_object(flashback_think_twice)
        .commit();

    let base_target_filter = match committed.state().objects[&wash_base].abilities[0]
        .effect
        .as_ref()
    {
        Effect::Counter { target, .. } => target,
        other => panic!("Wash Away's printed effect must be Counter, got {other:?}"),
    };
    assert!(
        !engine::game::filter::matches_target_filter(
            committed.state(),
            hand_think_twice,
            base_target_filter,
            &FilterContext::from_source(committed.state(), wash_base),
        ),
        "Wash Away's live target filter must reject the hand-cast Think Twice"
    );

    // The same base face cannot target the hand-cast sibling. This is the
    // production target-enumeration path used by cast-time target prompts.
    let legal_base_targets = engine::game::targeting::find_legal_targets(
        committed.state(),
        base_target_filter,
        P0,
        wash_reject,
    );
    assert!(
        !legal_base_targets.contains(&TargetRef::Object(hand_think_twice)),
        "Wash Away's base face must reject the hand-cast Think Twice"
    );

    // Laquatus's Disdain is a printed positive cast-origin restriction: it can
    // answer the Flashback cast, but not the hand-cast sibling.
    let disdain_target_filter = match committed.state().objects[&disdain_flashback].abilities[0]
        .effect
        .as_ref()
    {
        Effect::Counter { target, .. } => target,
        other => panic!("Laquatus's Disdain effect must be Counter, got {other:?}"),
    };
    let legal_disdain_targets = engine::game::targeting::find_legal_targets(
        committed.state(),
        disdain_target_filter,
        P0,
        disdain_reject,
    );
    assert!(
        !legal_disdain_targets.contains(&TargetRef::Object(hand_think_twice)),
        "Laquatus's Disdain must reject the hand-cast Think Twice"
    );

    let mut committed = committed
        .cast(disdain_flashback)
        .target_object(flashback_think_twice)
        .commit();
    // Cleave removes the bracketed restriction through the production face
    // swap, so the hand-cast sibling is legal on the same live stack. Resolve
    // the response stack so the assertion below proves the chosen target was
    // actually countered, rather than merely accepted as cast intent.
    let cleave_outcome = committed
        .cast(wash_cleave)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(hand_think_twice)
        .resolve();
    assert!(
        cleave_outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::SpellCountered {
                object_id,
                countered_by,
                ..
            } if *object_id == hand_think_twice && *countered_by == wash_cleave
        )),
        "Wash Away's Cleave face must counter the targeted hand-cast Think Twice"
    );
}

#[test]
fn wash_away_cleave_removes_cast_origin_restriction() {
    let cleaved = wash_away_targets(
        Some(Zone::Hand),
        false,
        AlternativeCastDecision::Alternative,
    );
    assert_eq!(
        cleaved.len(),
        1,
        "the cleave face must allow the hand-cast spell: {cleaved:?}"
    );
}
