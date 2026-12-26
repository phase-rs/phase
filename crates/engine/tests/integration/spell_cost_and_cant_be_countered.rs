//! phase-rs/phase#6910: "<spells> cost {1} less to cast and can't be countered"
//! is both a cost reducer and a counter prohibition over the same spells.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::{ObjectId, PlayerId};

const THRYX: &str = "Flash (You may cast this spell any time you could cast an instant.)\nFlying\nSpells you cast with mana value 5 or greater cost {1} less to cast and can't be countered.";
const NIGHTBONDER: &str =
    "Flash\nSpells with flash you cast cost {1} less to cast and can't be countered.";
const ASHCOAT_BEAR: &str = "Flash (You may cast this spell any time you could cast an instant.)";
const GORECLAW: &str = "Creature spells you cast with power 4 or greater cost {2} less to cast.\nWhenever Goreclaw attacks, each creature you control with power 4 or greater gets +1/+1 and gains trample until end of turn.";
const COUNTERSPELL: &str = "Counter target spell.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const OPPORTUNITY: &str = "Target player draws four cards.";
const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

/// A precombat-main scenario with a generous pool for both players, so every
/// payment is read as a pool delta.
fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        let units = [
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Green,
            ManaType::Red,
        ]
        .into_iter()
        .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
        .collect();
        scenario.with_mana_pool(player, units);
    }
    scenario
}

fn thryx_on_battlefield(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Thryx, the Sudden Storm", 4, 5)
        .from_oracle_text_with_keywords(&["Flash", "Flying"], THRYX)
        .id()
}

fn thryx_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Thryx, the Sudden Storm", 4, 5)
        .from_oracle_text_with_keywords(&["Flash", "Flying"], THRYX)
        .with_mana_cost(cost(3, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id()
}

fn nightbonder_on_battlefield(scenario: &mut GameScenario) {
    scenario
        .add_creature(P0, "Cunning Nightbonder", 2, 2)
        .from_oracle_text_with_keywords(&["Flash"], NIGHTBONDER);
}

fn ashcoat_bear(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Ashcoat Bear", 2, 2)
        .from_oracle_text_with_keywords(&["Flash"], ASHCOAT_BEAR)
        .with_mana_cost(cost(1, &[ManaCostShard::Green]))
        .id()
}

fn air_elemental(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Air Elemental", 4, 4)
        .with_mana_cost(cost(3, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id()
}

fn counterspell(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Counterspell", true, COUNTERSPELL)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id()
}

fn aethersnatch(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Aethersnatch", true, AETHERSNATCH)
        .with_mana_cost(cost(4, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id()
}

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

/// Cast `spell`, leave it on the stack, and return the mana spent on it.
fn cast_paying(runner: &mut GameRunner, player: PlayerId, spell: ObjectId) -> usize {
    let before = pool_total(runner, player);
    runner.cast(spell).commit();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    before - pool_total(runner, player)
}

fn pass(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("priority passes")
        .events
}

/// Aethersnatch's "you may choose new targets for it" is offered even for a
/// creature spell, which has none to change.
fn decline_new_targets(runner: &mut GameRunner, player: PlayerId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: chooser, .. } if chooser == player
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline choosing new targets");
}

/// Both players pass, resolving the top of the stack.
fn resolve_one(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = pass(runner);
    events.extend(pass(runner));
    events
}

/// The priority holder casts `counter` at `target` and it resolves. Returns
/// whether `target` was countered.
fn counter_resolves(runner: &mut GameRunner, counter: ObjectId, target: ObjectId) -> bool {
    runner.cast(counter).target_object(target).commit();
    let events = resolve_one(runner);
    assert_eq!(runner.state().objects[&counter].zone, Zone::Graveyard);
    events.iter().any(|event| {
        matches!(event, GameEvent::SpellCountered { object_id, .. } if *object_id == target)
    })
}

/// `spell` is on the stack and its caster holds priority: they pass, the other
/// player counters, and the stack empties. Returns whether it was countered.
fn answer_with_counterspell(runner: &mut GameRunner, spell: ObjectId, counter: ObjectId) -> bool {
    pass(runner);
    let countered = counter_resolves(runner, counter, spell);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&spell].zone,
        if countered {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        }
    );
    countered
}

#[test]
fn thryx_discounts_and_protects_only_mana_value_five_or_greater() {
    use ManaCostShard::{Blue, Green, Red};
    for (with_thryx, name, pt, printed, paid, countered) in [
        (true, "Air Elemental", 4, cost(3, &[Blue, Blue]), 4, false),
        (true, "Gray Ogre", 2, cost(2, &[Red]), 3, true),
        (
            true,
            "Rumbling Baloth",
            4,
            cost(2, &[Green, Green]),
            4,
            true,
        ),
        (false, "Air Elemental", 4, cost(3, &[Blue, Blue]), 5, true),
    ] {
        let mut scenario = scenario();
        if with_thryx {
            thryx_on_battlefield(&mut scenario);
        }
        let spell = scenario
            .add_creature_to_hand(P0, name, pt, pt)
            .with_mana_cost(printed)
            .id();
        let counter = counterspell(&mut scenario, P1);
        let mut runner = scenario.build();
        assert_eq!(cast_paying(&mut runner, P0, spell), paid, "{name}");
        assert_eq!(
            answer_with_counterspell(&mut runner, spell, counter),
            countered,
            "{name}, Thryx in play: {with_thryx}"
        );
    }
}

#[test]
fn thryx_does_not_cover_an_opponents_spell() {
    let mut scenario = scenario();
    thryx_on_battlefield(&mut scenario);
    let spell = air_elemental(&mut scenario, P1);
    let counter = counterspell(&mut scenario, P0);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    assert_eq!(cast_paying(&mut runner, P1, spell), 5);
    assert!(answer_with_counterspell(&mut runner, spell, counter));
}

/// Ruling: Thryx's last ability doesn't apply to itself while it's a spell; a
/// second Thryx is covered by the one on the battlefield.
#[test]
fn thryx_covers_another_thryx_but_not_itself() {
    for (in_play, paid, countered) in [(false, 5, true), (true, 4, false)] {
        let mut scenario = scenario();
        if in_play {
            thryx_on_battlefield(&mut scenario);
        }
        let spell = thryx_in_hand(&mut scenario);
        let counter = counterspell(&mut scenario, P1);
        let mut runner = scenario.build();
        assert_eq!(cast_paying(&mut runner, P0, spell), paid);
        assert_eq!(
            answer_with_counterspell(&mut runner, spell, counter),
            countered,
            "another Thryx in play: {in_play}"
        );
    }
}

/// CR 611.3a: the prohibition isn't locked in when the spell is cast.
#[test]
fn thryx_entering_later_protects_a_spell_already_on_the_stack() {
    let mut scenario = scenario();
    let spell = air_elemental(&mut scenario, P0);
    let thryx = thryx_in_hand(&mut scenario);
    let counter = counterspell(&mut scenario, P1);
    let mut runner = scenario.build();
    assert_eq!(cast_paying(&mut runner, P0, spell), 5);
    assert_eq!(cast_paying(&mut runner, P0, thryx), 5);
    resolve_one(&mut runner);
    assert_eq!(runner.state().objects[&thryx].zone, Zone::Battlefield);
    assert!(!answer_with_counterspell(&mut runner, spell, counter));
}

#[test]
fn removing_thryx_in_response_lets_the_counterspell_work() {
    let mut scenario = scenario();
    let thryx = thryx_on_battlefield(&mut scenario);
    let spell = air_elemental(&mut scenario, P0);
    let counter = counterspell(&mut scenario, P1);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue]))
        .id();
    let mut runner = scenario.build();
    assert_eq!(cast_paying(&mut runner, P0, spell), 4);
    pass(&mut runner);
    runner.cast(counter).target_object(spell).commit();
    runner.cast(unsummon).target_object(thryx).commit();
    resolve_one(&mut runner);
    assert_eq!(runner.state().objects[&thryx].zone, Zone::Hand);
    let events = resolve_one(&mut runner);
    assert!(events.iter().any(|event| {
        matches!(event, GameEvent::SpellCountered { object_id, .. } if *object_id == spell)
    }));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// CR 707.10: a copy of a spell isn't cast, so "spells you cast" doesn't cover
/// it, while the original stays protected.
#[test]
fn thryx_protects_the_original_but_not_a_copy() {
    let mut scenario = scenario();
    thryx_on_battlefield(&mut scenario);
    let opportunity = scenario
        .add_spell_to_hand_from_oracle(P0, "Opportunity", true, OPPORTUNITY)
        .with_mana_cost(cost(4, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id();
    let first_counter = counterspell(&mut scenario, P1);
    let second_counter = counterspell(&mut scenario, P1);
    let mut runner = scenario.build();

    let before = pool_total(&runner, P0);
    runner.cast(opportunity).target_player(P0).commit();
    assert_eq!(before - pool_total(&runner, P0), 5);
    runner.cast(twincast).target_object(opportunity).commit();
    resolve_one(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, .. }
    ));
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keep the copy's target");
    let copy = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.id)
        .find(|id| *id != opportunity)
        .expect("copy on the stack");

    pass(&mut runner);
    assert!(counter_resolves(&mut runner, first_counter, copy));
    pass(&mut runner);
    assert!(!counter_resolves(&mut runner, second_counter, opportunity));
    assert_eq!(runner.state().objects[&opportunity].zone, Zone::Stack);
}

#[test]
fn nightbonder_discounts_and_protects_only_flash_spells() {
    for (flash, paid, countered) in [(true, 1, false), (false, 2, true)] {
        let mut scenario = scenario();
        nightbonder_on_battlefield(&mut scenario);
        let spell = if flash {
            ashcoat_bear(&mut scenario, P0)
        } else {
            scenario
                .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
                .with_mana_cost(cost(1, &[ManaCostShard::Green]))
                .id()
        };
        let counter = counterspell(&mut scenario, P1);
        let mut runner = scenario.build();
        assert_eq!(cast_paying(&mut runner, P0, spell), paid);
        assert_eq!(
            answer_with_counterspell(&mut runner, spell, counter),
            countered,
            "flash: {flash}"
        );
    }
}

/// Ruling: the discount reduces only generic mana, so a {U/B}{U/B} spell costs
/// the same, and is still protected.
#[test]
fn nightbonder_protects_a_second_nightbonder_without_discounting_it() {
    let mut scenario = scenario();
    nightbonder_on_battlefield(&mut scenario);
    let spell = scenario
        .add_creature_to_hand(P0, "Cunning Nightbonder", 2, 2)
        .from_oracle_text_with_keywords(&["Flash"], NIGHTBONDER)
        .with_mana_cost(cost(
            0,
            &[ManaCostShard::BlueBlack, ManaCostShard::BlueBlack],
        ))
        .id();
    let counter = counterspell(&mut scenario, P1);
    let mut runner = scenario.build();
    assert_eq!(cast_paying(&mut runner, P0, spell), 2);
    assert!(!answer_with_counterspell(&mut runner, spell, counter));
}

/// Ruling: a spell with flash that you control but didn't cast can be countered.
#[test]
fn nightbonder_does_not_protect_a_taken_spell() {
    let mut scenario = scenario();
    nightbonder_on_battlefield(&mut scenario);
    let bear = ashcoat_bear(&mut scenario, P1);
    let snatch = aethersnatch(&mut scenario, P0);
    let counter = counterspell(&mut scenario, P1);
    let mut runner = scenario.build();
    pass(&mut runner);
    assert_eq!(cast_paying(&mut runner, P1, bear), 2);
    pass(&mut runner);
    runner.cast(snatch).target_object(bear).commit();
    resolve_one(&mut runner);
    decline_new_targets(&mut runner, P0);
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert!(answer_with_counterspell(&mut runner, bear, counter));
}

/// The converse: the spell Nightbonder's controller cast stays protected after
/// an opponent takes it.
#[test]
fn nightbonder_still_protects_its_controllers_cast_spell_after_it_is_taken() {
    let mut scenario = scenario();
    nightbonder_on_battlefield(&mut scenario);
    let bear = ashcoat_bear(&mut scenario, P0);
    let snatch = aethersnatch(&mut scenario, P1);
    let counter = counterspell(&mut scenario, P1);
    let mut runner = scenario.build();
    assert_eq!(cast_paying(&mut runner, P0, bear), 1);
    pass(&mut runner);
    runner.cast(snatch).target_object(bear).commit();
    resolve_one(&mut runner);
    decline_new_targets(&mut runner, P1);
    assert_eq!(runner.state().objects[&bear].controller, P1);
    assert!(!answer_with_counterspell(&mut runner, bear, counter));
    assert_eq!(runner.state().objects[&bear].controller, P1);
}

/// Goreclaw and Thryx keep their own filters and each applies once.
#[test]
fn goreclaw_and_thryx_reductions_apply_independently() {
    use ManaCostShard::{Blue, Green};
    for (name, power, toughness, printed, paid, countered) in [
        (
            "Colossal Dreadmaw",
            6,
            6,
            cost(4, &[Green, Green]),
            3,
            false,
        ),
        ("Rumbling Baloth", 4, 4, cost(2, &[Green, Green]), 2, true),
        ("Air Elemental", 4, 4, cost(3, &[Blue, Blue]), 2, false),
    ] {
        let mut scenario = scenario();
        thryx_on_battlefield(&mut scenario);
        scenario
            .add_creature_from_oracle(P0, "Goreclaw, Terror of Qal Sisma", 4, 3, GORECLAW)
            .as_legendary();
        let spell = scenario
            .add_creature_to_hand(P0, name, power, toughness)
            .with_mana_cost(printed)
            .id();
        let counter = counterspell(&mut scenario, P1);
        let mut runner = scenario.build();
        assert_eq!(cast_paying(&mut runner, P0, spell), paid, "{name}");
        assert_eq!(
            answer_with_counterspell(&mut runner, spell, counter),
            countered,
            "{name}"
        );
    }
}
