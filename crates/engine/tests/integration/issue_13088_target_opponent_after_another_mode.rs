//! Issue #13088: "Target opponent sacrifices …" also offered the spell's own
//! controller when its target was chosen after another targeted mode.
//!
//! CR 115.1 + CR 601.2c: each chosen mode's targets obey that mode's own target
//! restriction, whichever other modes are chosen.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

const BLESSED_ALLIANCE: &str = "Escalate {2} (Pay this cost for each mode chosen beyond the first.)\nChoose one or more —\n• Target player gains 4 life.\n• Untap up to two target creatures.\n• Target opponent sacrifices an attacking creature of their choice.";

const BALOR: &str = "Flying\nWhenever this creature attacks or dies, choose one or more. Each mode must target a different player.\n• Target opponent draws three cards, then discards three cards at random.\n• Target opponent sacrifices a nontoken artifact of their choice.\n• This creature deals damage to target opponent equal to the number of cards in their hand.";

/// Choose `first` for the first slot and return what is then offered for the
/// second, as a player picking targets one at a time sees it.
fn offered_after(runner: &mut GameRunner, first: PlayerId) -> Vec<TargetRef> {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(first)),
        })
        .expect("first target");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { selection, .. }
        | WaitingFor::TriggerTargetSelection { selection, .. } => {
            selection.current_legal_targets.clone()
        }
        other => panic!("expected the second target, got {other:?}"),
    }
}

/// The legal targets of every slot of the pending target selection.
fn slot_targets(runner: &GameRunner) -> Vec<Vec<TargetRef>> {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. }
        | WaitingFor::TriggerTargetSelection { target_slots, .. } => target_slots
            .iter()
            .map(|slot| slot.legal_targets.clone())
            .collect(),
        other => panic!("expected a target selection, got {other:?}"),
    }
}

fn cast_blessed_alliance(modes: Vec<usize>) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Blessed Alliance", true, BLESSED_ALLIANCE)
        .id();
    let mut runner = scenario.build();
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for _ in 0..8 {
        pool.add(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Blessed Alliance");
    runner
        .act(GameAction::SelectModes { indices: modes })
        .expect("choose modes");
    runner
}

#[test]
fn sacrifice_mode_alone_offers_only_opponents() {
    let runner = cast_blessed_alliance(vec![2]);
    assert_eq!(
        slot_targets(&runner),
        vec![vec![TargetRef::Player(P1), TargetRef::Player(P2)]]
    );
}

#[test]
fn sacrifice_mode_after_life_gain_offers_only_opponents() {
    let runner = cast_blessed_alliance(vec![0, 2]);
    assert_eq!(
        offered_after(&mut cast_blessed_alliance(vec![0, 2]), P1),
        vec![TargetRef::Player(P1), TargetRef::Player(P2)]
    );
    let mut refused = cast_blessed_alliance(vec![0, 2]);
    offered_after(&mut refused, P1);
    assert!(
        refused
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .is_err(),
        "the caster is not an opponent"
    );
    let slots = slot_targets(&runner);
    assert_eq!(slots.len(), 2, "{slots:?}");
    assert!(
        slots[0].contains(&TargetRef::Player(P0)),
        "any player: {slots:?}"
    );
    assert_eq!(slots[1], vec![TargetRef::Player(P1), TargetRef::Player(P2)]);
}

#[test]
fn balor_sacrifice_mode_after_draw_mode_offers_only_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let balor = scenario
        .add_creature_from_oracle(P0, "Balor", 5, 6, BALOR)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(balor, engine::game::combat::AttackTarget::Player(P1))])
        .expect("attack");
    runner
        .act(GameAction::SelectModes {
            indices: vec![0, 1],
        })
        .expect("choose modes");
    let slots = slot_targets(&runner);
    assert_eq!(slots.len(), 2, "{slots:?}");
    // The modes must name different players (P1 draws), so only P2 remains.
    assert_eq!(offered_after(&mut runner, P1), vec![TargetRef::Player(P2)]);
}

const QUICK_DRAW: &str = "Target creature you control gets +1/+1 and gains first strike until end of turn. Creatures target opponent controls lose first strike and double strike until end of turn.";

#[test]
fn second_sentence_target_opponent_offers_only_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    scenario.add_creature(P0, "Second Bear", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Quick Draw", true, QUICK_DRAW)
        .id();
    let mut runner = scenario.build();
    let pool = &mut runner.state_mut().players[0].mana_pool;
    pool.add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Quick Draw");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choose the creature");
    let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the player target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        selection.current_legal_targets,
        vec![TargetRef::Player(P1), TargetRef::Player(P2)]
    );
}

/// Cast Blessed Alliance's life gain and sacrifice modes, choose `caster` for the
/// life gain, and report who is offered for the sacrifice.
fn sacrifice_targets_for(
    mut scenario: GameScenario,
    caster: PlayerId,
    before_cast: impl FnOnce(&mut GameRunner),
) -> Vec<TargetRef> {
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(caster, "Blessed Alliance", true, BLESSED_ALLIANCE)
        .id();
    let mut runner = scenario.build();
    before_cast(&mut runner);
    for _ in 0..8 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == caster)
        {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let pool = &mut runner.state_mut().players[usize::from(caster.0)].mana_pool;
    for _ in 0..8 {
        pool.add(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Blessed Alliance");
    runner
        .act(GameAction::SelectModes {
            indices: vec![0, 2],
        })
        .expect("choose modes");
    offered_after(&mut runner, caster)
}

#[test]
fn a_teammate_is_not_offered_as_target_opponent() {
    let scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    let offered = sacrifice_targets_for(scenario, P0, |_| {});
    assert_eq!(
        offered,
        vec![TargetRef::Player(P2), TargetRef::Player(PlayerId(3))]
    );
}

#[test]
fn a_caster_outside_their_own_turn_is_not_offered() {
    let scenario = GameScenario::new_n_player(3, 42);
    let offered = sacrifice_targets_for(scenario, P1, |_| {});
    assert_eq!(offered, vec![TargetRef::Player(P0), TargetRef::Player(P2)]);
}

#[test]
fn a_conceded_opponent_is_not_offered() {
    let scenario = GameScenario::new_n_player(3, 42);
    let offered = sacrifice_targets_for(scenario, P0, |runner| {
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("concede");
    });
    assert_eq!(offered, vec![TargetRef::Player(P2)]);
}

/// CR 702.11c: a hexproof opponent can't be targeted, and that leaves no opening
/// for the caster.
#[test]
fn a_hexproof_opponent_is_not_offered() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .add_creature(P1, "Leyline of Sanctity", 0, 0)
        .as_enchantment()
        .from_oracle_text("You have hexproof.");
    let offered = sacrifice_targets_for(scenario, P0, |_| {});
    assert_eq!(offered, vec![TargetRef::Player(P2)]);
}

/// CR 700.2b: with one opponent, no two of Balor's modes can name different
/// players, so only one mode may be chosen.
#[test]
fn balor_with_one_opponent_allows_one_mode() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let balor = scenario
        .add_creature_from_oracle(P0, "Balor", 5, 6, BALOR)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(balor, engine::game::combat::AttackTarget::Player(P1))])
        .expect("attack");
    let WaitingFor::AbilityModeChoice { modal, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the mode choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(modal.max_choices, 1);
    assert!(
        runner
            .act(GameAction::SelectModes {
                indices: vec![0, 1],
            })
            .is_err(),
        "the caster is not a second opponent"
    );
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the sacrifice mode");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "its only legal target is chosen: {:?}",
        runner.state().waiting_for
    );
}

const ROOTCAST: &str = "Choose three. You may choose the same mode more than once.\n• Put two +1/+1 counters on target creature.\n• Create a token that's a copy of target token you control.\n• Target player creates a 1/1 green Squirrel creature token.\n• Target opponent sacrifices a nontoken artifact of their choice.";

/// CR 700.2d: a repeated mode may name the same player again, and the sacrifice
/// mode chosen after it still offers opponents only.
#[test]
fn a_repeated_mode_before_the_sacrifice_mode_offers_only_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Rootcast Apprenticeship", false, ROOTCAST)
        .id();
    let mut runner = scenario.build();
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for _ in 0..4 {
        pool.add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Rootcast Apprenticeship");
    runner
        .act(GameAction::SelectModes {
            indices: vec![2, 2, 3],
        })
        .expect("choose modes");
    let everyone = vec![
        TargetRef::Player(P0),
        TargetRef::Player(P1),
        TargetRef::Player(P2),
    ];
    assert_eq!(offered_after(&mut runner, P0), everyone);
    assert_eq!(
        offered_after(&mut runner, P0),
        vec![TargetRef::Player(P1), TargetRef::Player(P2)]
    );
}
