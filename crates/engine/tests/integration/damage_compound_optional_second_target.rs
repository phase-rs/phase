//! CR 115.6 + CR 601.2c: "N damage to <target> and M damage to up to one
//! target <Y>" lets the second target be skipped, and a skipped second target
//! damages nothing.

use engine::game::ability_utils::chain_retarget_slots;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{RetargetScope, WaitingFor};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::{ObjectId, TargetRef};

const TRICK_SHOT: &str =
    "Trick Shot deals 6 damage to target creature and 2 damage to up to one other target creature token.";
const QUASIDUPLICATE: &str = "Create a token that's a copy of target creature you control.\nJump-start (You may cast this card from your graveyard by discarding a card in addition to paying its other costs. Then exile this card.)";
const FIREWHEELER: &str = "When this creature enters, it deals 2 damage to target opponent and 2 damage to up to one target creature or planeswalker.";

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn answer_targets(runner: &mut GameRunner, answers: &[Option<TargetRef>]) {
    for target in answers.iter().cloned() {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
            ),
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget { target })
            .expect("target answer accepted");
    }
}

/// CR 608.2: the ability finished resolving: nothing is left on the stack and
/// priority is back.
fn assert_resolved(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "{:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn trick_shot_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_mana_pool(P1, mana(&[ManaType::Blue; 3]));
    let brontodon = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let wurm = scenario.add_creature(P1, "Craw Wurm", 6, 4).id();
    let quasiduplicate = scenario
        .add_spell_to_hand_from_oracle(P1, "Quasiduplicate", false, QUASIDUPLICATE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}{U}"))
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Trick Shot", true, TRICK_SHOT)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{R}"))
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner.cast(quasiduplicate).target_object(wurm).resolve();
    assert_resolved(&runner);
    let state = runner.state();
    // CR 111.1: Quasiduplicate puts the creature token onto the battlefield.
    let token = state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &state.objects[id];
            object.is_token && object.controller == P1 && object.name == "Craw Wurm"
        })
        .expect("Quasiduplicate created a Craw Wurm token");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.act(GameAction::PassPriority).unwrap();
    (runner, brontodon, token, spell)
}

#[test]
fn trick_shot_hits_the_token_it_chose() {
    let (mut runner, brontodon, token, spell) = trick_shot_board();
    runner
        .cast(spell)
        .target_objects(&[brontodon, token])
        .commit();
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(
        runner.state().objects[&brontodon].damage_marked(Reader::Outside),
        6
    );
    assert_eq!(
        runner.state().objects[&token].damage_marked(Reader::Outside),
        2
    );
}

#[test]
fn trick_shot_with_no_second_target_damages_only_the_first() {
    let (mut runner, brontodon, token, spell) = trick_shot_board();
    // The builder answers the optional second slot with no target once its
    // listed objects run out.
    runner.cast(spell).target_object(brontodon).commit();
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(
        runner.state().objects[&brontodon].damage_marked(Reader::Outside),
        6
    );
    assert_eq!(
        runner.state().objects[&token].damage_marked(Reader::Outside),
        0
    );
}

/// The second segment must not fall back to the first segment's player.
#[test]
fn firewheeler_with_no_second_target_damages_only_the_opponent() {
    for choose_creature in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            mana(&[
                ManaType::Black,
                ManaType::Black,
                ManaType::Red,
                ManaType::Red,
            ]),
        );
        let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let firewheeler = scenario
            .add_creature_to_hand_from_oracle(P0, "Rakdos Firewheeler", 4, 3, FIREWHEELER)
            .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}{R}{R}"))
            .id();
        let mut runner = scenario.build();
        let life = runner.state().players[1].life;
        runner.cast(firewheeler).commit();
        runner.advance_until_stack_empty();
        let second = choose_creature.then_some(TargetRef::Object(bear));
        answer_targets(&mut runner, &[Some(TargetRef::Player(P1)), second]);
        runner.advance_until_stack_empty();
        assert_resolved(&runner);

        assert_eq!(
            runner.state().players[1].life,
            life - 2,
            "{choose_creature}"
        );
        let bear_damage = runner
            .state()
            .objects
            .get(&bear)
            .map(|bear| bear.damage_marked(Reader::Outside));
        if choose_creature {
            assert!(
                runner.state().players[1].graveyard.contains(&bear),
                "2 damage kills the Bears"
            );
        } else {
            assert_eq!(bear_damage, Some(0));
        }
    }
}

const DRAKUSETH: &str = "Flying\nWhenever Drakuseth attacks, Drakuseth deals 4 damage to any target and 3 damage to each of up to two other targets.";
const STRIONIC_RESONATOR: &str = "{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words \"when,\" \"whenever,\" or \"at.\")";

fn drakuseth_attacks(
    answers: impl Fn(ObjectId, ObjectId) -> Vec<Option<TargetRef>>,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drakuseth = scenario
        .add_creature(P0, "Drakuseth, Maw of Flames", 7, 7)
        .as_legendary()
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(&["Flying"], DRAKUSETH)
        .id();
    let first = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let second = scenario.add_creature(P1, "Craw Wurm", 6, 4).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(drakuseth, AttackTarget::Player(P1))])
        .unwrap();
    answer_targets(&mut runner, &answers(first, second));
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    (runner, first, second)
}

/// CR 115.3 + CR 601.2c: 4 to one target, then 3 to each of up to two other
/// targets.
#[test]
fn drakuseth_damages_up_to_two_other_targets() {
    let (runner, first, second) = drakuseth_attacks(|first, second| {
        vec![
            Some(TargetRef::Player(P1)),
            Some(TargetRef::Object(first)),
            Some(TargetRef::Object(second)),
        ]
    });
    assert_eq!(runner.state().players[1].life, 20 - 4);
    assert_eq!(
        runner.state().objects[&first].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(
        runner.state().objects[&second].damage_marked(Reader::Outside),
        3
    );
}

/// With no other targets, only the first target is dealt damage.
#[test]
fn drakuseth_with_no_other_targets_damages_only_the_first() {
    let (runner, first, second) =
        drakuseth_attacks(|first, _| vec![Some(TargetRef::Object(first)), None]);
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(
        runner.state().objects[&first].damage_marked(Reader::Outside),
        4
    );
    assert_eq!(
        runner.state().objects[&second].damage_marked(Reader::Outside),
        0
    );
}

/// CR 115.3: "other" — the first target can't be chosen again.
#[test]
fn drakuseth_other_targets_exclude_the_first_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drakuseth = scenario
        .add_creature(P0, "Drakuseth, Maw of Flames", 7, 7)
        .as_legendary()
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(&["Flying"], DRAKUSETH)
        .id();
    let brontodon = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(drakuseth, AttackTarget::Player(P1))])
        .unwrap();
    answer_targets(&mut runner, &[Some(TargetRef::Object(brontodon))]);
    assert!(runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(brontodon)),
        })
        .is_err());
}

/// CR 115.6: only the second target is optional; "target opponent" can't be
/// skipped.
#[test]
fn firewheeler_opponent_target_is_mandatory() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Red,
            ManaType::Red,
        ]),
    );
    let firewheeler = scenario
        .add_creature_to_hand_from_oracle(P0, "Rakdos Firewheeler", 4, 3, FIREWHEELER)
        .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}{R}{R}"))
        .id();
    let mut runner = scenario.build();
    runner.cast(firewheeler).commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    assert!(runner
        .act(GameAction::ChooseTarget { target: None })
        .is_err());
}

/// CR 115.3: "other" separates the later targets from the first one only, so
/// Drakuseth itself is a legal "other target".
#[test]
fn drakuseth_can_choose_itself_as_an_other_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drakuseth = scenario
        .add_creature(P0, "Drakuseth, Maw of Flames", 7, 7)
        .as_legendary()
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(&["Flying"], DRAKUSETH)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(drakuseth, AttackTarget::Player(P1))])
        .unwrap();
    answer_targets(
        &mut runner,
        &[
            Some(TargetRef::Player(P1)),
            Some(TargetRef::Object(drakuseth)),
            None,
        ],
    );
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(runner.state().players[1].life, 20 - 4);
    assert_eq!(
        runner.state().objects[&drakuseth].damage_marked(Reader::Outside),
        3
    );
}

const DEFLECTING_SWAT: &str =
    "If you control a commander, you may cast this spell without paying its mana cost.\n\
     You may choose new targets for target spell or ability.";

fn drakuseth_retarget_prompt(target_drakuseth: bool) -> (GameRunner, ObjectId, usize, TargetRef) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drakuseth = scenario
        .add_creature(P0, "Drakuseth, Maw of Flames", 7, 7)
        .as_legendary()
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(&["Flying"], DRAKUSETH)
        .id();
    let brontodon = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let swat = scenario
        .add_spell_to_hand_from_oracle(P1, "Deflecting Swat", true, DEFLECTING_SWAT)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}"))
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(drakuseth, AttackTarget::Player(P1))])
        .unwrap();
    let second = TargetRef::Object(if target_drakuseth {
        drakuseth
    } else {
        brontodon
    });
    answer_targets(
        &mut runner,
        &[Some(TargetRef::Player(P1)), Some(second.clone()), None],
    );
    let trigger_id = runner.state().stack.back().expect("Drakuseth trigger").id;

    if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    for unit in mana(&[ManaType::Red, ManaType::Colorless, ManaType::Colorless]) {
        runner.state_mut().players[1].mana_pool.add(unit);
    }
    runner
        .cast(swat)
        .target_object(trigger_id)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P1
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();

    let WaitingFor::RetargetChoice {
        player,
        scope,
        stack_entry_index,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Deflecting Swat's retarget prompt");
    };
    assert_eq!(*player, P1);
    assert!(matches!(scope, RetargetScope::All));
    assert_eq!(current_targets, &[TargetRef::Player(P1), second.clone()]);
    let index = *stack_entry_index;
    assert_eq!(runner.state().stack[index].id, trigger_id);
    (runner, drakuseth, index, second)
}

fn drakuseth_trigger_targets(runner: &GameRunner, index: usize) -> Vec<TargetRef> {
    chain_retarget_slots(runner.state().stack[index].ability().unwrap())
        .into_iter()
        .map(|binding| binding.current)
        .collect()
}

#[test]
fn drakuseth_retarget_rejects_duplicates_and_accepts_a_swap() {
    let (mut runner, drakuseth, index, second) = drakuseth_retarget_prompt(true);
    let player = TargetRef::Player(P1);
    let original = vec![player.clone(), second.clone()];
    for new_targets in [
        vec![None, Some(player.clone())],
        vec![Some(second.clone()), None],
    ] {
        assert!(runner
            .act(GameAction::RetargetSpell { new_targets })
            .is_err());
        assert_eq!(drakuseth_trigger_targets(&runner, index), original);
    }
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(second.clone()), Some(player.clone())],
        })
        .expect("a swap preserves distinctness in the final target set");
    assert_eq!(
        drakuseth_trigger_targets(&runner, index),
        vec![second, player]
    );

    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(runner.life(P1), 20 - 3);
    assert_eq!(
        runner.state().objects[&drakuseth].damage_marked(Reader::Outside),
        4
    );
}

#[test]
fn drakuseth_retarget_changes_only_the_second_damage_recipient() {
    let (mut runner, drakuseth, _, second) = drakuseth_retarget_prompt(false);
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(drakuseth))],
        })
        .expect("a distinct new second target is legal");
    runner.advance_until_stack_empty();
    assert_resolved(&runner);

    assert_eq!(runner.life(P1), 20 - 4);
    assert_eq!(
        runner.state().objects[&drakuseth].damage_marked(Reader::Outside),
        3
    );
    let TargetRef::Object(brontodon) = second else {
        unreachable!("the original second target was Ancient Brontodon");
    };
    assert_eq!(
        runner.state().objects[&brontodon].damage_marked(Reader::Outside),
        0
    );
}

#[test]
fn drakuseth_copy_retarget_offers_a_swap_of_distinct_targets() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drakuseth = scenario
        .add_creature(P0, "Drakuseth, Maw of Flames", 7, 7)
        .as_legendary()
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(&["Flying"], DRAKUSETH)
        .id();
    let resonator = scenario
        .add_artifact_from_oracle(P0, "Strionic Resonator", STRIONIC_RESONATOR)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(drakuseth, AttackTarget::Player(P1))])
        .unwrap();
    let opponent = TargetRef::Player(P1);
    let dragon = TargetRef::Object(drakuseth);
    answer_targets(
        &mut runner,
        &[Some(opponent.clone()), Some(dragon.clone()), None],
    );
    let trigger = runner.state().stack.back().expect("Drakuseth trigger").id;
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    for unit in mana(&[ManaType::Colorless; 2]) {
        runner.state_mut().players[0].mana_pool.add(unit);
    }
    runner
        .activate(resonator, 0)
        .target_object(trigger)
        .accept_optional()
        .resolve();

    let WaitingFor::CopyRetarget {
        player,
        current_slot,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected first copy retarget prompt");
    };
    assert_eq!(*player, P0);
    assert_eq!(*current_slot, 0);
    assert_eq!(target_slots.len(), 2);
    assert_eq!(target_slots[0].current.as_ref(), Some(&opponent));
    assert_eq!(target_slots[1].current.as_ref(), Some(&dragon));
    // CR 707.10c + CR 115.7d: the first change can be completed by moving
    // the second target away from Drakuseth.
    assert!(target_slots[0].legal_alternatives.contains(&dragon));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(dragon.clone()),
        })
        .unwrap();

    let WaitingFor::CopyRetarget {
        player,
        current_slot,
        target_slots,
        can_keep_rest,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected second copy retarget prompt");
    };
    assert_eq!(*player, P0);
    assert_eq!(*current_slot, 1);
    assert!(!target_slots[1].can_keep);
    assert!(!can_keep_rest);
    assert!(!target_slots[1].legal_alternatives.contains(&dragon));
    assert!(target_slots[1].legal_alternatives.contains(&opponent));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(opponent),
        })
        .unwrap();

    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, trigger);
    assert_eq!(runner.life(P1), 20 - 3);
    assert_eq!(
        runner.state().objects[&drakuseth].damage_marked(Reader::Outside),
        4
    );

    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(runner.life(P1), 20 - 3 - 4);
    // CR 704.5g: the original trigger's 3 damage brings Drakuseth to 7.
    assert!(!runner.state().battlefield.contains(&drakuseth));
}
