//! Spells that choose a number while they resolve and then use it: the number
//! used is the number that was chosen (issues #8964 and #12227).
//!
//! Every test casts the printed card through the production pipeline, answers
//! the number prompt it raises, and reads the board afterwards. A number the
//! engine never asks for fails the test. Each "this one survives" sits beside
//! something the same resolution destroyed, except at 7 and 10, which no
//! creature reaches: there the answered prompt and the spell in the graveyard
//! show that it resolved.

use std::collections::BTreeSet;

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::ChoiceType;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim Oracle text (MTGJSON).
const EXPEL_THE_INTERLOPERS: &str = "Choose a number between 0 and 10. Destroy all creatures with power greater than or equal to the chosen number.";
const REVERBERATE: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const TALION: &str = "Flying\nAs Talion enters, choose a number between 1 and 10.\nWhenever an opponent casts a spell with mana value, power, or toughness equal to the chosen number, that player loses 2 life and you draw a card.";
const MINION_OF_THE_WASTES: &str = "Trample\nAs this creature enters, pay any amount of life.\nMinion of the Wastes's power and toughness are each equal to the life paid as it entered.";
const INSPIRATION: &str = "Target player draws two cards.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

/// Adds exactly the mana that pays `spell`'s printed cost to its owner's pool.
fn fund(runner: &mut GameRunner, spell: ObjectId) {
    let object = &runner.state().objects[&spell];
    let owner = object.owner;
    let ManaCost::Cost { shards, generic } = object.mana_cost.clone() else {
        return;
    };
    let mut units = vec![ManaType::Colorless; generic as usize];
    units.extend(shards.iter().map(|shard| match shard {
        ManaCostShard::White => ManaType::White,
        ManaCostShard::Blue => ManaType::Blue,
        ManaCostShard::Black => ManaType::Black,
        ManaCostShard::Red => ManaType::Red,
        ManaCostShard::Green => ManaType::Green,
        other => panic!("no test card prints {other:?}"),
    }));
    for unit in units {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(owner, ManaUnit::new(unit, ObjectId(0), false, vec![]));
    }
}

/// Pays for `spell` and puts it on the stack, choosing `target` if it has one.
fn put_on_stack(runner: &mut GameRunner, spell: ObjectId, target: Option<PlayerId>) {
    fund(runner, spell);
    let mut cast = runner.cast(spell);
    if let Some(player) = target {
        cast = cast.target_player(player);
    }
    cast.commit();
}

/// Passes priority until a number prompt opens and answers it with `number`.
fn answer_number(runner: &mut GameRunner, number: u32) {
    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::NumberRange { .. },
                ..
            } => {
                runner
                    .act(GameAction::ChooseOption {
                        choice: number.to_string(),
                    })
                    .expect("the number is a legal answer");
                return;
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes toward the resolution");
            }
            other => panic!("expected a number prompt, got {other:?}"),
        }
    }
    panic!("no number prompt opened");
}

/// Resolves everything left on the stack. No prompt is expected on the way.
fn drain(runner: &mut GameRunner) {
    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes toward the resolution");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("the stack never emptied");
}

/// Casts `spell`, chooses `number` for it, and resolves it completely.
fn cast_choosing(runner: &mut GameRunner, spell: ObjectId, number: u32) {
    put_on_stack(runner, spell, None);
    answer_number(runner, number);
    drain(runner);
}

fn battlefield(runner: &GameRunner) -> BTreeSet<String> {
    runner.battlefield_names().into_iter().collect()
}

/// The permanents that left the battlefield since `before`, by name.
fn destroyed_since(runner: &GameRunner, before: &BTreeSet<String>) -> Vec<String> {
    before.difference(&battlefield(runner)).cloned().collect()
}

// ---------------------------------------------------------------------------
// Expel the Interlopers
// ---------------------------------------------------------------------------

struct ExpelBoard {
    runner: GameRunner,
    expel: ObjectId,
}

/// Six creatures split between both players, one power apart where it matters:
/// Char-Rumbler -1, Ornithopter 0, Grizzly Bears 2, Hill Giant 3, a Runeclaw
/// Bear whose +1/+1 counter makes its power 3, and Craw Wurm 6.
fn expel_board(set_up: impl FnOnce(&mut GameScenario)) -> ExpelBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Lib 1", "Lib 2", "Lib 3", "Lib 4"]);
    }
    for (player, name, power, toughness, cost) in [
        (P1, "Char-Rumbler", -1, 3, "{2}{R}{R}"),
        (P0, "Ornithopter", 0, 2, "{0}"),
        (P1, "Grizzly Bears", 2, 2, "{1}{G}"),
        (P0, "Hill Giant", 3, 3, "{3}{R}"),
        (P1, "Craw Wurm", 6, 4, "{4}{G}{G}"),
    ] {
        scenario
            .add_creature(player, name, power, toughness)
            .with_mana_cost(parse_mtgjson_mana_cost(cost));
    }
    scenario
        .add_creature(P1, "Runeclaw Bear", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .with_plus_counters(1);
    let expel = scenario
        .add_spell_to_hand_from_oracle(P0, "Expel the Interlopers", false, EXPEL_THE_INTERLOPERS)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{W}{W}"))
        .id();
    set_up(&mut scenario);
    ExpelBoard {
        runner: scenario.build(),
        expel,
    }
}

/// CR 608.2d + CR 701.8a: the number is chosen while the spell resolves, and
/// only creatures whose current power reaches it are destroyed. 0 and 10 are
/// both legal choices, and at 0 a creature with negative power still survives.
#[test]
fn expel_destroys_exactly_the_creatures_whose_power_reaches_the_chosen_number() {
    let rows: [(u32, &[&str]); 6] = [
        (
            0,
            &[
                "Craw Wurm",
                "Grizzly Bears",
                "Hill Giant",
                "Ornithopter",
                "Runeclaw Bear",
            ],
        ),
        (
            1,
            &["Craw Wurm", "Grizzly Bears", "Hill Giant", "Runeclaw Bear"],
        ),
        (3, &["Craw Wurm", "Hill Giant", "Runeclaw Bear"]),
        (4, &["Craw Wurm"]),
        (7, &[]),
        (10, &[]),
    ];
    for (number, destroyed) in rows {
        let ExpelBoard { mut runner, expel } = expel_board(|_| {});
        let before = battlefield(&runner);

        cast_choosing(&mut runner, expel, number);

        assert_eq!(
            destroyed_since(&runner, &before),
            destroyed,
            "choosing {number}"
        );
        assert_eq!(runner.state().objects[&expel].zone, Zone::Graveyard);
    }
}

/// CR 400.7: a spell cast again is a new object, so its second resolution uses
/// the number chosen for it and nothing left over from the first.
#[test]
fn expel_cast_again_uses_the_number_chosen_the_second_time() {
    let ExpelBoard { mut runner, expel } = expel_board(|_| {});
    let before = battlefield(&runner);

    cast_choosing(&mut runner, expel, 6);
    assert_eq!(destroyed_since(&runner, &before), ["Craw Wurm"]);

    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), expel, Zone::Hand, &mut events);
    cast_choosing(&mut runner, expel, 3);
    assert_eq!(
        destroyed_since(&runner, &before),
        ["Craw Wurm", "Hill Giant", "Runeclaw Bear"]
    );
}

/// CR 707.10: a copy of the spell makes its own resolution-time choice. The copy
/// resolves first, and neither number is used for the other object.
#[test]
fn expel_and_its_copy_each_use_their_own_number() {
    let mut reverberate = ObjectId(0);
    let ExpelBoard { mut runner, expel } = expel_board(|scenario| {
        reverberate = scenario
            .add_spell_to_hand_from_oracle(P0, "Reverberate", true, REVERBERATE)
            .with_mana_cost(parse_mtgjson_mana_cost("{R}{R}"))
            .id();
    });
    let before = battlefield(&runner);

    put_on_stack(&mut runner, expel, None);
    fund(&mut runner, reverberate);
    runner.cast(reverberate).target_object(expel).commit();

    answer_number(&mut runner, 6);
    assert_eq!(
        destroyed_since(&runner, &before),
        ["Craw Wurm"],
        "the copy uses 6"
    );
    answer_number(&mut runner, 3);
    drain(&mut runner);
    assert_eq!(
        destroyed_since(&runner, &before),
        ["Craw Wurm", "Hill Giant", "Runeclaw Bear"],
        "the original uses 3"
    );
}

/// CR 607.2d: "the chosen number" on a permanent means the number chosen for
/// that permanent. Talion keeps 1 through a resolution that chose 4, and that
/// resolution does not read Talion's 1.
#[test]
fn expel_and_a_permanent_with_its_own_number_do_not_read_each_other() {
    let mut talion = ObjectId(0);
    let mut inspiration = ObjectId(0);
    let mut bolt = ObjectId(0);
    let ExpelBoard { mut runner, expel } = expel_board(|scenario| {
        talion = scenario
            .add_creature_to_hand_from_oracle(P0, "Talion, the Kindly Lord", 3, 4, TALION)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{B}"))
            .id();
        inspiration = scenario
            .add_spell_to_hand_from_oracle(P1, "Inspiration", true, INSPIRATION)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"))
            .id();
        bolt = scenario
            .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
            .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
            .id();
    });
    cast_choosing(&mut runner, talion, 1);
    let before = battlefield(&runner);
    assert!(before.contains("Talion, the Kindly Lord"));

    cast_choosing(&mut runner, expel, 4);
    assert_eq!(destroyed_since(&runner, &before), ["Craw Wurm"]);

    // A spell with mana value 4 is not Talion's number.
    runner
        .act(GameAction::PassPriority)
        .expect("the opponent gets priority");
    put_on_stack(&mut runner, inspiration, Some(P1));
    drain(&mut runner);
    assert_eq!(runner.life(P1), 20, "Talion chose 1, not 4");

    // A spell with mana value 1 is.
    runner
        .act(GameAction::PassPriority)
        .expect("the opponent gets priority");
    put_on_stack(&mut runner, bolt, Some(P0));
    drain(&mut runner);
    assert_eq!(runner.life(P1), 18, "Talion still answers its own number");
}

/// CR 607.2g + CR 208.2a: Minion of the Wastes' power is the number stored for
/// it, evaluated while Expel looks for creatures to destroy. The number Expel
/// chose must not stand in for it.
#[test]
fn expel_reads_the_power_of_a_creature_defined_by_its_own_number() {
    let mut minion = ObjectId(0);
    let mut second_expel = ObjectId(0);
    let ExpelBoard { mut runner, expel } = expel_board(|scenario| {
        minion = scenario
            .add_creature_to_hand_from_oracle(
                P0,
                "Minion of the Wastes",
                0,
                0,
                MINION_OF_THE_WASTES,
            )
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{B}{B}{B}"))
            .id();
        second_expel = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Expel the Interlopers",
                false,
                EXPEL_THE_INTERLOPERS,
            )
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{W}{W}"))
            .id();
    });
    fund(&mut runner, minion);
    let paying = runner.cast(minion).resolve();
    assert!(
        matches!(
            paying.final_waiting_for(),
            WaitingFor::PayAmountChoice { .. }
        ),
        "the entry payment is asked for, got {:?}",
        paying.final_waiting_for()
    );
    runner
        .act(GameAction::SubmitPayAmount { amount: 3 })
        .expect("3 life is payable");
    drain(&mut runner);
    assert_eq!(
        runner.state().objects[&minion].power(Reader::Outside),
        Some(3)
    );
    let before = battlefield(&runner);

    cast_choosing(&mut runner, expel, 4);
    assert_eq!(destroyed_since(&runner, &before), ["Craw Wurm"]);
    assert_eq!(
        runner.state().objects[&minion].power(Reader::Outside),
        Some(3)
    );

    cast_choosing(&mut runner, second_expel, 3);
    assert_eq!(
        destroyed_since(&runner, &before),
        [
            "Craw Wurm",
            "Hill Giant",
            "Minion of the Wastes",
            "Runeclaw Bear"
        ]
    );
}
