//! CR 700.2 / CR 700.2a-b: Engine-authoritative unavailability reasons on
//! `WaitingFor::ModeChoice` and `WaitingFor::AbilityModeChoice`.
//!
//! Verifies that:
//! - Cryptic Command with no legal spell on the stack marks "Counter target spell."
//!   as `ModeUnavailableReason::NoLegalTarget` (never `AlreadyChosen`), rejects
//!   choosing it or choosing 3 modes, and resolves cleanly with 2 legal modes.
//! - Cryptic Command with only a triggered/activated ability on the stack still
//!   marks "Counter target spell." as `NoLegalTarget` (CR 112.1 / CR 115.1).
//! - Cryptic Command with an opponent's spell on the stack leaves "Counter target
//!   spell." available, rejects 3 modes, and counters the spell plus applies the
//!   second chosen mode.
//! - Activated modal abilities (Cankerbloom) mark targetless modes as
//!   `NoLegalTarget` while keeping untargeted modes available.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ModeUnavailableReason, StackEntry, StackEntryKind,
    UnavailableMode, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const CRYPTIC_COMMAND_ORACLE: &str = "Choose two —\n\
    • Counter target spell.\n\
    • Return target permanent to its owner's hand.\n\
    • Tap all creatures your opponents control.\n\
    • Draw a card.";

const CANKERBLOOM_ORACLE: &str = "{1}, Sacrifice this creature: Choose one —\n\
    • Destroy target artifact.\n\
    • Destroy target enchantment.\n\
    • Proliferate.";

fn add_cryptic_command(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Cryptic Command", true, CRYPTIC_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Blue,
                ManaCostShard::Blue,
                ManaCostShard::Blue,
            ],
            generic: 1,
        })
        .id()
}

fn add_four_islands(scenario: &mut GameScenario) {
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
}

#[test]
fn cryptic_command_without_stack_spell_marks_counter_no_legal_target_and_caps_at_two_modes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let command = add_cryptic_command(&mut scenario);
    add_four_islands(&mut scenario);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let drawn = scenario.add_card_to_library_top(P0, "Island");

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&command].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: command,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Cryptic Command is castable with 3 legal modes");

    let WaitingFor::ModeChoice {
        player,
        modal,
        unavailable_modes,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected ModeChoice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert_eq!((modal.min_choices, modal.max_choices), (2, 2));
    assert_eq!(
        unavailable_modes,
        &vec![UnavailableMode::no_legal_target(0)],
        "CR 700.2a + CR 115.5: Counter mode lacks a legal spell target and must not report AlreadyChosen"
    );
    assert_ne!(
        UnavailableMode::reason_for(unavailable_modes, 0),
        Some(ModeUnavailableReason::AlreadyChosen)
    );

    // Selecting the unavailable Counter mode is rejected.
    assert!(
        runner
            .act(GameAction::SelectModes {
                indices: vec![0, 3],
            })
            .is_err(),
        "selecting NoLegalTarget mode 0 must be rejected"
    );
    // Selecting 3 modes is rejected (only 2 allowed).
    assert!(
        runner
            .act(GameAction::SelectModes {
                indices: vec![1, 2, 3],
            })
            .is_err(),
        "selecting 3 modes on a 'Choose two' spell must be rejected"
    );

    // Choosing 2 legal modes (Tap opponents' creatures + Draw a card) pays mana
    // automatically and places Cryptic Command on the stack with priority.
    runner
        .act(GameAction::SelectModes {
            indices: vec![2, 3],
        })
        .expect("choosing two legal modes succeeds");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "auto-pay completes cast to priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, command);

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(runner.state().objects[&bear].tapped);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
}

#[test]
fn cryptic_command_with_only_ability_on_stack_marks_counter_no_legal_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let command = add_cryptic_command(&mut scenario);
    add_four_islands(&mut scenario);
    let pinger = scenario
        .add_creature(P1, "Prodigal Sorcerer", 1, 1)
        .from_oracle_text("{T}: This creature deals 1 damage to any target.")
        .id();

    let mut runner = scenario.build();
    // Pass to P1, activate Prodigal Sorcerer targeting P0 so only an activated
    // ability is on the stack, then pass priority to P0.
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner
        .act(GameAction::ActivateAbility {
            source_id: pinger,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 activates Prodigal Sorcerer");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("target P0");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::ActivatedAbility { .. }
    ));

    let card_id = runner.state().objects[&command].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: command,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Cryptic Command in response to activated ability");

    let WaitingFor::ModeChoice {
        unavailable_modes, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected ModeChoice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(
        unavailable_modes,
        &vec![UnavailableMode::no_legal_target(0)],
        "CR 112.1 + CR 700.2a: an ability on the stack is not a spell; Counter mode is NoLegalTarget"
    );
}

#[test]
fn cryptic_command_with_opponent_spell_on_stack_allows_counter_plus_one_mode_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let command = add_cryptic_command(&mut scenario);
    add_four_islands(&mut scenario);
    let drawn = scenario.add_card_to_library_top(P0, "Island");

    let mut runner = scenario.build();
    let opponent_spell = engine::game::zones::create_object(
        runner.state_mut(),
        CardId(777),
        P1,
        "Shock".to_string(),
        Zone::Stack,
    );
    if let Some(obj) = runner.state_mut().objects.get_mut(&opponent_spell) {
        obj.card_types.core_types = vec![CoreType::Instant];
    }
    runner.state_mut().stack.push_back(StackEntry {
        id: opponent_spell,
        source_id: opponent_spell,
        controller: P1,
        kind: StackEntryKind::Spell {
            card_id: CardId(777),
            ability: None,
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });

    let card_id = runner.state().objects[&command].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: command,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Cryptic Command with opponent spell on stack");

    let WaitingFor::ModeChoice {
        modal,
        unavailable_modes,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected ModeChoice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!((modal.min_choices, modal.max_choices), (2, 2));
    assert!(
        unavailable_modes.is_empty(),
        "all 4 modes are available when a spell is on the stack and lands are on the battlefield: {unavailable_modes:?}"
    );

    // Three modes (Counter + two more) must still be rejected.
    assert!(
        runner
            .act(GameAction::SelectModes {
                indices: vec![0, 1, 3],
            })
            .is_err(),
        "only two modes are allowed"
    );

    // Counter target spell + Draw a card succeeds (sole legal stack target
    // auto-selects and auto-pay completes the cast to Priority).
    runner
        .act(GameAction::SelectModes {
            indices: vec![0, 3],
        })
        .expect("select Counter + Draw");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "sole legal target auto-targets and auto-pay returns priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().stack.back().unwrap().id, command);

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(
        runner.state().objects[&opponent_spell].zone,
        Zone::Graveyard
    );
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
}

#[test]
fn activated_modal_ability_marks_targetless_modes_no_legal_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cankerbloom = scenario
        .add_creature(P0, "Cankerbloom", 3, 2)
        .from_oracle_text(CANKERBLOOM_ORACLE)
        .id();
    scenario.add_basic_land(P0, ManaColor::Green);

    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cankerbloom");

    let WaitingFor::AbilityModeChoice {
        is_activated,
        unavailable_modes,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected AbilityModeChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(*is_activated);
    assert_eq!(
        unavailable_modes,
        &vec![
            UnavailableMode::no_legal_target(0),
            UnavailableMode::no_legal_target(1),
        ],
        "CR 700.2a + CR 602.2b: Destroy artifact and Destroy enchantment lack legal targets"
    );

    // Proliferate (mode 2) is choosable, pays {1} + sacrifices Cankerbloom,
    // and places the activated ability on the stack.
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("select Proliferate");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "completing activation returns priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&cankerbloom].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::ActivatedAbility { source_id, .. } if source_id == cankerbloom
    ));

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}
