//! Production-path coverage for Prahv's two conditional restrictions.
//!
//! The exact Oracle text is preserved below. The tests enter the cast and combat
//! pipelines through `GameRunner`, then use the engine's public legality helpers
//! for the unaffected-player controls.

use engine::game::casting::can_cast_object_now;
use engine::game::combat::{get_valid_attacker_ids, validate_attackers, AttackTarget};
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::functioning_abilities::static_kind_present;
use engine::game::layers::flush_layers;
use engine::game::planechase::restamp_planar_objects_to_controller;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaPool, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::StaticModeKind;

const PRAHV_ORACLE: &str = "If you cast a spell this turn, you can't attack with creatures.\n\
If you attacked with creatures this turn, you can't cast spells.\n\
Whenever chaos ensues, you gain life equal to the number of cards in your hand.";

fn white_mana(count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); count]
}

fn whitesun_passage(
    scenario: &mut GameScenario,
    owner: engine::types::player::PlayerId,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(owner, "Whitesun's Passage", true, "You gain 5 life.")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id()
}

/// CR 113.6p + CR 311.2: install Prahv as a real face-up Plane in the
/// command zone, using the same synthesis and planar-object path as production
/// Planechase loading. This is intentionally not a battlefield enchantment
/// approximation: the bug is in the command-zone static consumer.
fn add_prahv(runner: &mut GameRunner) -> ObjectId {
    let parsed = parse_oracle_text(PRAHV_ORACLE, "Prahv", &[], &["Plane".to_string()], &[]);
    let mut face = CardFace {
        name: "Prahv".to_string(),
        card_type: CardType {
            core_types: vec![CoreType::Plane],
            ..Default::default()
        },
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        ..CardFace::default()
    };
    engine::database::synthesis::synthesize_planechase(&mut face);

    let state = runner.state_mut();
    let prahv = create_planar_deck_card(state, &face, P0);
    state.planar_deck.retain(|id| *id != prahv);
    state.objects.get_mut(&prahv).unwrap().face_down = false;
    state.command_zone.push_back(prahv);
    state.planar_controller = Some(P0);
    restamp_planar_objects_to_controller(state);
    flush_layers(state);
    prahv
}

/// CR 508.1c: after the controller casts a spell, that controller's creature
/// declaration is illegal, while an opponent's otherwise-legal declaration is
/// unaffected by the controller-scoped restriction.
#[test]
fn cast_before_combat_restricts_only_the_controller_attackers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 filler"]);
    scenario.with_library_top(P1, &["P1 filler"]);

    let controller_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let opponent_creature = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let controller_spell = whitesun_passage(&mut scenario, P0);
    scenario.with_mana_pool(P0, white_mana(2));

    let mut runner = scenario.build();
    let prahv = add_prahv(&mut runner);
    assert!(
        !runner.state().objects[&prahv].static_definitions.is_empty(),
        "Prahv's exact Oracle text must install its static restrictions"
    );
    assert!(
        static_kind_present(runner.state(), StaticModeKind::CantBeCast),
        "the face-up command-zone Plane must contribute its CantBeCast static"
    );
    assert!(
        can_cast_object_now(runner.state(), P0, controller_spell),
        "the controller's spell must be castable before the restriction is active"
    );

    runner.cast(controller_spell).commit().resolve();
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "the negative declaration must be reached through the real combat prompt"
    );

    // CR 508.1c: a restriction disobeyed by the controller's creature makes the
    // whole attacker declaration illegal, and this is the real GameAction path.
    assert!(
        runner
            .declare_attackers(&[(controller_creature, AttackTarget::Player(P1))])
            .is_err(),
        "the controller's creature must not be declared after the controller cast"
    );

    // Positive scope control: evaluate the same live combat state from the
    // opponent's active-player perspective. The controller-scoped static must
    // leave the opponent's otherwise-legal creature available.
    let mut opponent_state = runner.state().clone();
    opponent_state.active_player = P1;
    assert!(
        get_valid_attacker_ids(&opponent_state).contains(&opponent_creature),
        "the opponent's creature must remain an eligible attacker"
    );
    assert!(
        validate_attackers(&opponent_state, &[opponent_creature]).is_ok(),
        "the opponent's otherwise-legal declaration must remain legal"
    );
}

/// CR 601.3: after the controller attacks, that controller cannot cast spells,
/// while an opponent's otherwise-legal instant remains castable.
#[test]
fn attack_before_cast_restricts_only_the_controller_casts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let controller_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let controller_spell = whitesun_passage(&mut scenario, P0);
    let opponent_spell = whitesun_passage(&mut scenario, P1);
    scenario.with_mana_pool(P0, white_mana(2));
    scenario.with_mana_pool(P1, white_mana(2));

    let mut runner = scenario.build();
    let prahv = add_prahv(&mut runner);
    assert!(
        !runner.state().objects[&prahv].static_definitions.is_empty(),
        "Prahv's exact Oracle text must install its static restrictions"
    );
    assert!(
        static_kind_present(runner.state(), StaticModeKind::CantBeCast),
        "the face-up command-zone Plane must contribute its CantBeCast static"
    );
    assert!(
        can_cast_object_now(runner.state(), P0, controller_spell),
        "the controller's spell must be castable before the attack"
    );
    assert!(
        can_cast_object_now(runner.state(), P1, opponent_spell),
        "the opponent's spell must be castable before the attack"
    );

    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "the attack must be submitted through the real combat prompt"
    );
    assert!(
        validate_attackers(runner.state(), &[controller_creature]).is_ok(),
        "the controller's creature must be legal before it attacks"
    );
    runner
        .declare_attackers(&[(controller_creature, AttackTarget::Player(P1))])
        .expect("the controller's creature must be declared through combat");

    // CR 500.5: mana empties when the precombat-main step ends. Restore real
    // mana in P0's post-declaration priority window so the public cast action
    // is discriminating for Prahv rather than for affordability.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the real attack must leave priority with the planar controller"
    );
    runner.state_mut().players[P0.0 as usize].mana_pool = ManaPool::from_units(white_mana(2));
    assert!(
        !can_cast_object_now(runner.state(), P0, controller_spell),
        "the controller must not cast a spell after attacking with creatures"
    );
    let controller_card_id = runner.state().objects[&controller_spell].card_id;
    let controller_cast = runner.act(GameAction::CastSpell {
        object_id: controller_spell,
        card_id: controller_card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        controller_cast.is_err(),
        "the public cast action must reject the controller's prohibited spell"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&controller_spell),
        "a rejected public cast must not remove the controller's spell from hand"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("the controller must be able to pass after the rejected cast");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "priority must advance to the opponent after the controller passes"
    );
    // CR 500.5: mana empties as the game advances from precombat main to
    // declare attackers. Model P1's later priority window with real mana in
    // the pool so the public cast action tests Prahv, not affordability.
    runner.state_mut().players[P1.0 as usize].mana_pool = ManaPool::from_units(white_mana(2));
    assert!(
        can_cast_object_now(runner.state(), P1, opponent_spell),
        "an opponent's otherwise-legal instant must remain castable"
    );
    assert!(
        runner.state().players[P1.0 as usize]
            .hand
            .contains(&opponent_spell),
        "the opponent's spell must remain available before the public cast"
    );
    let opponent_card_id = runner.state().objects[&opponent_spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: opponent_spell,
            card_id: opponent_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the opponent's otherwise-legal public cast must succeed");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == opponent_spell),
        "the opponent's public cast must reach the stack"
    );
}
