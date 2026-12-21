//! "Whenever … casts a spell of the chosen color": the cast trigger must read the
//! colour recorded by the source's linked as-enters choice (CR 607.2d, CR 105.4).
//! The qualifier used to be dropped, so all six cards fired on every spell.
//!
//! Every test casts the source for real, answers its one colour prompt, then
//! casts textless filler spells that differ only in colour and caster.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const PRISM_RING: &str = "As this artifact enters, choose a color.\n\
Whenever you cast a spell of the chosen color, you gain 1 life.";
const DIAMOND_MARE: &str = "As this creature enters, choose a color.\n\
Whenever you cast a spell of the chosen color, you gain 1 life.";
const DIAMOND_KNIGHT: &str = "Vigilance (Attacking doesn't cause this creature to tap.)\n\
As this creature enters, choose a color.\n\
Whenever you cast a spell of the chosen color, put a +1/+1 counter on this creature.";
const PARADISE_PLUME: &str = "As this artifact enters, choose a color.\n\
Whenever a player casts a spell of the chosen color, you may gain 1 life.\n\
{T}: Add one mana of the chosen color.";
const JEWELED_TORQUE: &str = "As this artifact enters, choose a color.\n\
Whenever a player casts a spell of the chosen color, you may pay {2}. If you do, you gain 2 life.";
const CURSE_OF_WIZARDRY: &str = "As this enchantment enters, choose a color.\n\
Whenever a player casts a spell of the chosen color, that player loses 1 life.";

/// Textless instant of the given colours, castable for free.
fn filler(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaColor]) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Filler", true, "")
        .with_color(colors.to_vec())
        .id()
}

/// The five spells each card is probed with, in the order they are cast.
struct Probes {
    red: ObjectId,
    blue: ObjectId,
    colorless: ObjectId,
    gold: ObjectId,
    opponent_red: ObjectId,
}

fn probes(scenario: &mut GameScenario) -> Probes {
    Probes {
        red: filler(scenario, P0, &[ManaColor::Red]),
        blue: filler(scenario, P0, &[ManaColor::Blue]),
        colorless: filler(scenario, P0, &[]),
        gold: filler(scenario, P0, &[ManaColor::Blue, ManaColor::Red]),
        opponent_red: filler(scenario, P1, &[ManaColor::Red]),
    }
}

/// Cast `source`, answer its as-enters prompt with `color`, and require that no
/// second prompt follows.
fn enter_choosing(runner: &mut GameRunner, source: ObjectId, color: &str) {
    runner.cast(source).resolve();
    let WaitingFor::NamedChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected a colour prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    runner
        .act(GameAction::ChooseOption {
            choice: color.to_string(),
        })
        .expect("choose the colour");
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "exactly one colour prompt, then priority; got {}",
        runner.waiting_for_kind()
    );
}

/// Cast a filler spell and resolve it and its triggers. `accept` answers any
/// "you may". Returns the life changes of P0 and P1.
fn cast(runner: &mut GameRunner, spell: ObjectId, accept: bool) -> (i32, i32) {
    let before = (runner.life(P0), runner.life(P1));
    if runner.state().objects[&spell].owner == P1 {
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to the opponent");
    }
    let builder = runner.cast(spell);
    if accept {
        builder.accept_optional().resolve();
    } else {
        builder.decline_optional().resolve();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "cast must finish, got {}",
        runner.waiting_for_kind()
    );
    (runner.life(P0) - before.0, runner.life(P1) - before.1)
}

/// Runs the five probes and returns each one's life changes.
fn run(runner: &mut GameRunner, p: &Probes, accept: bool) -> [(i32, i32); 5] {
    [
        cast(runner, p.red, accept),
        cast(runner, p.blue, accept),
        cast(runner, p.colorless, accept),
        cast(runner, p.gold, accept),
        cast(runner, p.opponent_red, accept),
    ]
}

const NONE: (i32, i32) = (0, 0);

#[test]
fn prism_ring_fires_only_on_your_chosen_color_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    assert_eq!(
        run(&mut runner, &p, true),
        [(1, 0), NONE, NONE, (1, 0), NONE]
    );
}

#[test]
fn diamond_mare_fires_only_on_your_chosen_color_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    assert_eq!(
        run(&mut runner, &p, true),
        [(1, 0), NONE, NONE, (1, 0), NONE]
    );
}

#[test]
fn diamond_knight_grows_only_on_your_chosen_color_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Knight", 1, 1, DIAMOND_KNIGHT)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    let counters = |runner: &GameRunner| {
        runner.state().objects[&source]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    let mut seen = Vec::new();
    for spell in [p.red, p.blue, p.colorless, p.gold, p.opponent_red] {
        cast(&mut runner, spell, true);
        seen.push(counters(&runner));
    }
    assert_eq!(seen, [1, 1, 1, 2, 2]);
}

#[test]
fn paradise_plume_offers_life_on_any_players_chosen_color_spell() {
    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_artifact_to_hand_from_oracle(P0, "Paradise Plume", PARADISE_PLUME)
            .id();
        let p = probes(&mut scenario);
        let mut runner = scenario.build();
        enter_choosing(&mut runner, source, "Red");

        let gain = (i32::from(accept), 0);
        assert_eq!(
            run(&mut runner, &p, accept),
            [gain, NONE, NONE, gain, gain],
            "accept = {accept}"
        );
    }
}

#[test]
fn jeweled_torque_offers_the_payment_on_any_players_chosen_color_spell() {
    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_artifact_to_hand_from_oracle(P0, "Jeweled Torque", JEWELED_TORQUE)
            .id();
        let p = probes(&mut scenario);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 6],
        );
        let mut runner = scenario.build();
        enter_choosing(&mut runner, source, "Red");

        let gain = (if accept { 2 } else { 0 }, 0);
        assert_eq!(
            run(&mut runner, &p, accept),
            [gain, NONE, NONE, gain, gain],
            "accept = {accept}"
        );
    }
}

#[test]
fn curse_of_wizardry_drains_whoever_casts_the_chosen_color() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Curse of Wizardry", CURSE_OF_WIZARDRY)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, source, "Red");

    assert_eq!(
        run(&mut runner, &p, true),
        [(-1, 0), NONE, NONE, (-1, 0), (0, -1)]
    );
}

/// CR 607.2d: each source reads its own choice.
#[test]
fn two_prism_rings_read_their_own_colors() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let second = scenario
        .add_artifact_to_hand_from_oracle(P0, "Prism Ring", PRISM_RING)
        .id();
    let p = probes(&mut scenario);
    let mut runner = scenario.build();
    enter_choosing(&mut runner, first, "Red");
    enter_choosing(&mut runner, second, "Blue");

    assert_eq!(cast(&mut runner, p.red, true), (1, 0));
    assert_eq!(cast(&mut runner, p.blue, true), (1, 0));
    assert_eq!(cast(&mut runner, p.gold, true), (2, 0));
    assert_eq!(cast(&mut runner, p.colorless, true), NONE);
}
