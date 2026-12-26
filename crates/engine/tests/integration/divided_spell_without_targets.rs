//! CR 601.2d: a division is announced among "one or more targets". A divided spell
//! announced with none has nothing to divide, so its cast finishes without a
//! division prompt. No answer to that prompt exists: an empty division never adds
//! up to an X above 0.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;

const FIRE_COVENANT: &str = "As an additional cost to cast this spell, pay X life.\nFire Covenant deals X damage divided as you choose among any number of target creatures.";
const ROLLING_THUNDER: &str =
    "Rolling Thunder deals X damage divided as you choose among any number of targets.";
const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.";

struct Spell {
    name: &'static str,
    is_instant: bool,
    text: &'static str,
    cost: ManaCost,
    lands: &'static [ManaColor],
}

fn fire_covenant() -> Spell {
    Spell {
        name: "Fire Covenant",
        is_instant: true,
        text: FIRE_COVENANT,
        cost: ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black, ManaCostShard::Red],
        },
        lands: &[ManaColor::Black, ManaColor::Black, ManaColor::Red],
    }
}

/// Casts `spell` with `x` and `targets` opposing 2/2 creatures, up to the first
/// prompt after the targets. Returns the runner and the creatures.
fn announce(spell: Spell, x: u32, targets: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for &color in spell.lands {
        scenario.add_basic_land(P0, color);
    }
    let bears: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
        .collect();
    let id = scenario
        .add_spell_to_hand_from_oracle(P0, spell.name, spell.is_instant, spell.text)
        .with_mana_cost(spell.cost)
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: id,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is legal");
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("X is legal");
    let mut chosen = bears.iter().take(targets);
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        let target = chosen.next().map(|&id| TargetRef::Object(id));
        runner
            .act(GameAction::ChooseTarget { target })
            .expect("the target is legal");
    }
    assert!(chosen.next().is_none(), "reach guard: every target is used");
    (runner, bears)
}

fn untapped_lands(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == P0 && !object.tapped
        })
        .count()
}

/// The spell is cast and paid for, and resolves without harming a creature.
fn assert_cast_without_targets(mut runner: GameRunner, spell: &str, bears: &[ObjectId]) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{spell}: no division is asked for, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), [spell]);
    assert_eq!(untapped_lands(&runner), 0, "{spell}: the mana is paid");
    runner.advance_until_stack_empty();
    for bear in bears {
        assert!(
            runner.state().battlefield.contains(bear),
            "{spell} hits nothing"
        );
    }
    assert_eq!(runner.life(P1), 20, "{spell} hits nobody");
}

#[test]
fn fire_covenant_without_targets_asks_for_no_division() {
    let (runner, bears) = announce(fire_covenant(), 2, 0);
    assert_eq!(runner.life(P0), 18, "X life is paid");
    assert_cast_without_targets(runner, "Fire Covenant", &bears);
}

#[test]
fn fire_covenant_for_zero_is_cast_without_targets() {
    let (runner, bears) = announce(fire_covenant(), 0, 0);
    assert_eq!(runner.life(P0), 20);
    assert_cast_without_targets(runner, "Fire Covenant", &bears);
}

#[test]
fn rolling_thunder_without_targets_asks_for_no_division() {
    let spell = Spell {
        name: "Rolling Thunder",
        is_instant: false,
        text: ROLLING_THUNDER,
        cost: ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
        },
        lands: &[ManaColor::Red; 4],
    };
    let (runner, bears) = announce(spell, 2, 0);
    assert_cast_without_targets(runner, "Rolling Thunder", &bears);
}

/// An even division has no choice in it, and with no targets it has no shares either.
#[test]
fn fireball_without_targets_asks_for_no_division() {
    let spell = Spell {
        name: "Fireball",
        is_instant: false,
        text: FIREBALL,
        cost: ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
        },
        lands: &[ManaColor::Red; 3],
    };
    let (runner, bears) = announce(spell, 2, 0);
    assert_cast_without_targets(runner, "Fireball", &bears);
}

/// CR 601.2d: with a target the division is still asked for, and each target
/// must receive at least one of what is divided.
#[test]
fn fire_covenant_with_a_target_still_asks_for_the_division() {
    let (mut runner, bears) = announce(fire_covenant(), 2, 1);
    let target = TargetRef::Object(bears[0]);
    match &runner.state().waiting_for {
        WaitingFor::DistributeAmong { total, targets, .. } => {
            assert_eq!((*total, targets.as_slice()), (2, &[target.clone()][..]));
        }
        other => panic!("the division must be asked for, got {other:?}"),
    }
    assert!(
        runner
            .act(GameAction::DistributeAmong {
                distribution: vec![(target.clone(), 0)],
            })
            .is_err(),
        "a target cannot be given nothing"
    );
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(target, 2)],
        })
        .expect("the whole amount on one target is legal");
    assert_eq!(runner.life(P0), 18);
    runner.advance_until_stack_empty();
    assert!(!runner.state().battlefield.contains(&bears[0]));
    assert!(runner.state().battlefield.contains(&bears[1]));
}
