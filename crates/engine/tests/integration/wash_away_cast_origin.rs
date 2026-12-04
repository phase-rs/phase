//! Wash Away's bracketed target restriction reads cast origin, not the spell's
//! current stack zone (CR 601.2a). Cleave removes that restriction (CR
//! 702.148a), so the same production target-selection path must distinguish
//! the printed and text-changed faces.

use engine::game::filter::{matches_target_filter_on_zone_change_record, FilterContext};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::EngineError;
use engine::types::ability::{FilterProp, TargetFilter, TargetRef, TypedFilter};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastingVariant, StackEntry, StackEntryKind, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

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

    let cast_from_exile = TargetFilter::Typed(
        TypedFilter::card().properties(vec![FilterProp::CastFromZone { zone: Zone::Exile }]),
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
}

/// CR 601.2a + CR 702.34a: the production casting path, rather than a fixture
/// stamp, records the non-hand origin used by a later cast-origin filter.
#[test]
fn production_flashback_cast_records_graveyard_origin() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Cast Origin Probe", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Flashback {0}\nYou gain 1 life.")
        .id();
    let mut runner = scenario.build();

    let committed = runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    assert_eq!(
        committed.state().objects[&spell].cast_from_zone,
        Some(Zone::Graveyard),
        "the production flashback cast must preserve its graveyard origin"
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
