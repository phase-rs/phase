//! phase-rs/phase#11383: "regenerate each/all ..." names no target (CR 115.10a)
//! and shields every member of its population as it resolves (CR 701.19a +
//! CR 608.2h), while "regenerate target ..." keeps its one announced target.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, EffectScope, ShieldKind};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const WRAP_IN_VIGOR: &str = "Regenerate each creature you control.";
const DAY_OF_JUDGMENT: &str = "Destroy all creatures.";
const DAMNATION: &str = "Destroy all creatures. They can't be regenerated.";
const GOLGARI_CHARM: &str = "Choose one \u{2014}\n\u{2022} All creatures get -1/-1 until end of turn.\n\u{2022} Destroy target enchantment.\n\u{2022} Regenerate each creature you control.";
const WAIL_OF_THE_NIM: &str = "Choose one \u{2014}\n\u{2022} Regenerate each creature you control.\n\u{2022} Wail of the Nim deals 1 damage to each creature and each player.\nEntwine {B} (Choose both if you pay the entwine cost.)";
const DARK_DABBLING: &str = "Regenerate target creature. Draw a card. (The next time the creature would be destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)\nSpell mastery \u{2014} If there are two or more instant and/or sorcery cards in your graveyard, also regenerate each other creature you control.";
const LOXODON_HIERARCH: &str = "When this creature enters, you gain 4 life.\n{G}{W}, Sacrifice this creature: Regenerate each creature you control.";
const FULL_MOONS_RISE: &str = "Werewolf creatures you control get +1/+0 and have trample.\nSacrifice this enchantment: Regenerate all Werewolf creatures you control.";
const DEATH_WARD: &str = "Regenerate target creature.";
const FURNACE_BROOD: &str = "{R}: Target creature can't be regenerated this turn.";
const MURDER: &str = "Destroy target creature.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";

fn scenario(seed: u64) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, seed);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    mana_cost: ManaCost,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, is_instant, oracle)
        .with_mana_cost(mana_cost)
        .id()
}

fn pay(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &color in mana {
        runner.state_mut().players[usize::from(player.0)]
            .mana_pool
            .add(ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn shields(runner: &GameRunner, id: ObjectId) -> usize {
    runner.state().objects[&id]
        .replacement_definitions
        .iter_unchecked()
        .filter(|r| matches!(r.shield_kind, ShieldKind::Regeneration) && !r.is_consumed)
        .count()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn wrap_in_vigor(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P0,
        "Wrap in Vigor",
        true,
        cost(&[ManaCostShard::Green], 1),
        WRAP_IN_VIGOR,
    )
}

fn day_of_judgment(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P0,
        "Day of Judgment",
        false,
        cost(&[ManaCostShard::White, ManaCostShard::White], 2),
        DAY_OF_JUDGMENT,
    )
}

const WRAP_MANA: [ManaType; 2] = [ManaType::Green, ManaType::Colorless];
const WRATH_MANA: [ManaType; 4] = [
    ManaType::White,
    ManaType::White,
    ManaType::Colorless,
    ManaType::Colorless,
];

fn resolve_spell(runner: &mut GameRunner, id: ObjectId, mana: &[ManaType]) {
    pay(runner, P0, mana);
    runner.cast(id).resolve();
}

#[test]
fn wrap_in_vigor_shields_every_own_creature_and_token() {
    let mut scenario = scenario(11383);
    let a = scenario.add_vanilla(P0, 2, 2);
    let b = scenario.add_vanilla(P0, 3, 3);
    let token = scenario.add_vanilla(P0, 1, 1);
    let theirs = scenario.add_vanilla(P1, 2, 2);
    let third = scenario.add_vanilla(P2, 2, 2);
    let wrap = wrap_in_vigor(&mut scenario);
    let wrath = day_of_judgment(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;

    resolve_spell(&mut runner, wrap, &WRAP_MANA);
    for id in [a, b, token] {
        assert_eq!(shields(&runner, id), 1);
    }
    resolve_spell(&mut runner, wrath, &WRATH_MANA);

    for id in [a, b, token] {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
        assert!(runner.state().objects[&id].tapped);
    }
    assert_eq!(zone(&runner, theirs), Zone::Graveyard);
    assert_eq!(zone(&runner, third), Zone::Graveyard);
}

/// CR 701.19c: "can't be regenerated" makes the shields not apply.
#[test]
fn damnation_destroys_through_the_shields() {
    let mut scenario = scenario(11384);
    let a = scenario.add_vanilla(P0, 2, 2);
    let wrap = wrap_in_vigor(&mut scenario);
    let damnation = spell(
        &mut scenario,
        P0,
        "Damnation",
        false,
        cost(&[ManaCostShard::Black, ManaCostShard::Black], 2),
        DAMNATION,
    );
    let mut runner = scenario.build();

    resolve_spell(&mut runner, wrap, &WRAP_MANA);
    assert_eq!(shields(&runner, a), 1);
    resolve_spell(
        &mut runner,
        damnation,
        &[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );

    assert_eq!(zone(&runner, a), Zone::Graveyard);
}

#[test]
fn wrap_in_vigor_can_be_cast_with_no_creatures() {
    let mut scenario = scenario(11385);
    let wrap = wrap_in_vigor(&mut scenario);
    let mut runner = scenario.build();

    resolve_spell(&mut runner, wrap, &WRAP_MANA);

    assert!(runner.state().stack.is_empty());
    assert_eq!(zone(&runner, wrap), Zone::Graveyard);
}

/// CR 608.2h: the population is read once, as the spell resolves.
#[test]
fn creature_entering_after_resolution_has_no_shield() {
    let mut scenario = scenario(11386);
    let a = scenario.add_vanilla(P0, 2, 2);
    let late = scenario
        .add_creature_to_hand(P0, "Late Bear", 2, 2)
        .with_mana_cost(cost(&[ManaCostShard::Green], 1))
        .id();
    let wrap = wrap_in_vigor(&mut scenario);
    let wrath = day_of_judgment(&mut scenario);
    let mut runner = scenario.build();

    resolve_spell(&mut runner, wrap, &WRAP_MANA);
    resolve_spell(&mut runner, late, &WRAP_MANA);
    assert_eq!(zone(&runner, late), Zone::Battlefield);
    assert_eq!(shields(&runner, late), 0);
    resolve_spell(&mut runner, wrath, &WRATH_MANA);

    assert_eq!(zone(&runner, a), Zone::Battlefield);
    assert_eq!(zone(&runner, late), Zone::Graveyard);
}

#[test]
fn creature_that_changes_control_in_response_has_no_shield() {
    let mut scenario = scenario(11387);
    let stolen = scenario.add_vanilla(P0, 2, 2);
    let kept = scenario.add_vanilla(P0, 2, 2);
    let wrap = wrap_in_vigor(&mut scenario);
    let ray = spell(
        &mut scenario,
        P1,
        "Ray of Command",
        true,
        cost(&[ManaCostShard::Blue], 3),
        RAY_OF_COMMAND,
    );
    let mut runner = scenario.build();

    pay(&mut runner, P0, &WRAP_MANA);
    runner.cast(wrap).commit();
    runner.act(GameAction::PassPriority).unwrap();
    pay(
        &mut runner,
        P1,
        &[
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner.cast(ray).target_object(stolen).commit();
    runner.advance_until_stack_empty();

    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&stolen].controller, P1);
    assert_eq!(shields(&runner, stolen), 0);
    assert_eq!(shields(&runner, kept), 1);
}

#[test]
fn golgari_charm_third_mode_shields_each_own_creature() {
    let mut scenario = scenario(11388);
    let a = scenario.add_vanilla(P0, 2, 2);
    let b = scenario.add_vanilla(P0, 2, 2);
    let theirs = scenario.add_vanilla(P1, 2, 2);
    let charm = spell(
        &mut scenario,
        P0,
        "Golgari Charm",
        true,
        cost(&[ManaCostShard::Black, ManaCostShard::Green], 0),
        GOLGARI_CHARM,
    );
    let mut runner = scenario.build();

    pay(&mut runner, P0, &[ManaType::Black, ManaType::Green]);
    runner.cast(charm).modes(&[2]).resolve();

    assert_eq!(shields(&runner, a), 1);
    assert_eq!(shields(&runner, b), 1);
    assert_eq!(shields(&runner, theirs), 0);
}

#[test]
fn entwined_wail_of_the_nim_regenerates_then_damages() {
    let mut scenario = scenario(11389);
    let a = scenario.add_vanilla(P0, 1, 1);
    let b = scenario.add_vanilla(P0, 2, 1);
    let theirs = scenario.add_vanilla(P1, 1, 1);
    let wail = scenario
        .add_spell_to_hand_from_oracle(P0, "Wail of the Nim", true, "")
        .from_oracle_text_with_keywords(&["Entwine"], WAIL_OF_THE_NIM)
        .with_mana_cost(cost(&[ManaCostShard::Black], 2))
        .id();
    let mut runner = scenario.build();

    pay(
        &mut runner,
        P0,
        &[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let outcome = runner.cast(wail).modes(&[0, 1]).resolve();

    outcome.assert_life_delta(P0, -1);
    assert_eq!(zone(&runner, a), Zone::Battlefield);
    assert_eq!(zone(&runner, b), Zone::Battlefield);
    assert_eq!(zone(&runner, theirs), Zone::Graveyard);
}

#[test]
fn loxodon_hierarch_shields_each_other_own_creature_after_its_sacrifice() {
    let mut scenario = scenario(11390);
    let a = scenario.add_vanilla(P0, 2, 2);
    let b = scenario.add_vanilla(P0, 2, 2);
    let theirs = scenario.add_vanilla(P1, 2, 2);
    let hierarch = scenario
        .add_creature_from_oracle(P0, "Loxodon Hierarch", 4, 4, LOXODON_HIERARCH)
        .id();
    let mut runner = scenario.build();

    pay(&mut runner, P0, &[ManaType::Green, ManaType::White]);
    runner.activate(hierarch, 0).resolve();

    assert_eq!(zone(&runner, hierarch), Zone::Graveyard);
    assert_eq!(shields(&runner, a), 1);
    assert_eq!(shields(&runner, b), 1);
    assert_eq!(shields(&runner, theirs), 0);
}

#[test]
fn full_moons_rise_shields_only_own_werewolves() {
    let mut scenario = scenario(11391);
    let wolf = scenario
        .add_creature(P0, "Wolf A", 2, 2)
        .with_subtypes(vec!["Werewolf"])
        .id();
    let other_wolf = scenario
        .add_creature(P0, "Wolf B", 2, 2)
        .with_subtypes(vec!["Werewolf"])
        .id();
    let human = scenario.add_vanilla(P0, 2, 2);
    let their_wolf = scenario
        .add_creature(P1, "Wolf C", 2, 2)
        .with_subtypes(vec!["Werewolf"])
        .id();
    let rise = scenario
        .add_enchantment_from_oracle(P0, "Full Moon's Rise", FULL_MOONS_RISE)
        .id();
    let mut runner = scenario.build();

    runner.activate(rise, 0).resolve();

    assert_eq!(zone(&runner, rise), Zone::Graveyard);
    assert_eq!(shields(&runner, wolf), 1);
    assert_eq!(shields(&runner, other_wolf), 1);
    assert_eq!(shields(&runner, human), 0);
    assert_eq!(shields(&runner, their_wolf), 0);
}

struct Dabbling {
    runner: GameRunner,
    target: ObjectId,
    others: [ObjectId; 2],
    dabbling: ObjectId,
    murder: ObjectId,
}

fn dabbling_setup(seed: u64, graveyard_instants: usize) -> Dabbling {
    let mut scenario = scenario(seed);
    let target = scenario.add_vanilla(P0, 2, 2);
    let others = [
        scenario.add_vanilla(P0, 2, 2),
        scenario.add_vanilla(P0, 2, 2),
    ];
    for _ in 0..graveyard_instants {
        scenario.add_spell_to_graveyard(P0, "Spent Instant", true);
    }
    scenario.with_library_top(P0, &["Forest"]);
    let dabbling = spell(
        &mut scenario,
        P0,
        "Dark Dabbling",
        true,
        cost(&[ManaCostShard::Black], 2),
        DARK_DABBLING,
    );
    let murder = spell(
        &mut scenario,
        P1,
        "Murder",
        true,
        cost(&[ManaCostShard::Black, ManaCostShard::Black], 1),
        MURDER,
    );
    let mut runner = scenario.build();
    pay(
        &mut runner,
        P0,
        &[ManaType::Black, ManaType::Colorless, ManaType::Colorless],
    );
    Dabbling {
        runner,
        target,
        others,
        dabbling,
        murder,
    }
}

/// CR 608.2c: the spell's "each other creature" is every creature but the one
/// it targeted, so no creature is shielded twice.
#[test]
fn dark_dabbling_with_spell_mastery_shields_each_creature_once() {
    let mut game = dabbling_setup(11392, 2);

    let outcome = game
        .runner
        .cast(game.dabbling)
        .target_object(game.target)
        .resolve();

    outcome.assert_hand_drawn(P0, 1);
    assert_eq!(shields(&game.runner, game.target), 1);
    for id in game.others {
        assert_eq!(shields(&game.runner, id), 1);
    }
}

#[test]
fn dark_dabbling_without_spell_mastery_shields_only_its_target() {
    let mut game = dabbling_setup(11393, 1);

    let outcome = game
        .runner
        .cast(game.dabbling)
        .target_object(game.target)
        .resolve();

    outcome.assert_hand_drawn(P0, 1);
    assert_eq!(shields(&game.runner, game.target), 1);
    for id in game.others {
        assert_eq!(shields(&game.runner, id), 0);
    }
}

/// CR 608.2b: with its only target illegal the spell does nothing at all.
#[test]
fn dark_dabbling_with_an_illegal_target_shields_and_draws_nothing() {
    let mut game = dabbling_setup(11394, 2);

    game.runner
        .cast(game.dabbling)
        .target_object(game.target)
        .commit();
    let hand = game.runner.state().players[0].hand.len();
    game.runner.act(GameAction::PassPriority).unwrap();
    pay(
        &mut game.runner,
        P1,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    game.runner
        .cast(game.murder)
        .target_object(game.target)
        .commit();
    game.runner.advance_until_stack_empty();

    assert!(game.runner.state().stack.is_empty());
    assert_eq!(zone(&game.runner, game.target), Zone::Graveyard);
    assert_eq!(zone(&game.runner, game.dabbling), Zone::Graveyard);
    assert_eq!(game.runner.state().players[0].hand.len(), hand);
    for id in game.others {
        assert_eq!(shields(&game.runner, id), 0);
    }
}

#[test]
fn death_ward_still_announces_one_target() {
    let mut with_creatures = scenario(11395);
    with_creatures.add_vanilla(P0, 2, 2);
    with_creatures.add_vanilla(P1, 2, 2);
    let ward = spell(
        &mut with_creatures,
        P0,
        "Death Ward",
        true,
        cost(&[ManaCostShard::White], 0),
        DEATH_WARD,
    );
    let mut runner = with_creatures.build();
    pay(&mut runner, P0, &[ManaType::White]);
    let card_id = runner.state().objects[&ward].card_id;
    let cast = GameAction::CastSpell {
        object_id: ward,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    runner.act(cast).unwrap();
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => assert_eq!(target_slots.len(), 1),
        other => panic!("expected a target prompt, got {other:?}"),
    }

    let mut without = scenario(11396);
    let ward = spell(
        &mut without,
        P0,
        "Death Ward",
        true,
        cost(&[ManaCostShard::White], 0),
        DEATH_WARD,
    );
    let mut runner = without.build();
    pay(&mut runner, P0, &[ManaType::White]);
    let card_id = runner.state().objects[&ward].card_id;
    let cast = GameAction::CastSpell {
        object_id: ward,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(runner.act(cast).is_err());
}

fn first_effect(oracle: &str, core_type: &str) -> Effect {
    let parsed = parse_oracle_text(oracle, "Probe", &[], &[core_type.to_string()], &[]);
    (*parsed.abilities[0].effect).clone()
}

/// Guards the grammar against an over-broad `All`. Except "enchanted creature"
/// (16 cards), no printed regenerate card has these shapes; the nearest are
/// Loxodon Hierarch for the quantifier and Cromat for "blocking or blocked by".
#[test]
fn only_a_quantified_population_parses_as_all() {
    assert!(matches!(
        first_effect(WRAP_IN_VIGOR, "Instant"),
        Effect::Regenerate {
            scope: EffectScope::All,
            ..
        }
    ));
    for (oracle, core_type) in [
        ("Regenerate a creature you control.", "Instant"),
        ("Regenerate each of up to two target creatures.", "Instant"),
        ("{G}: Regenerate enchanted creature.", "Enchantment"),
    ] {
        let effect = first_effect(oracle, core_type);
        assert!(
            matches!(
                effect,
                Effect::Regenerate {
                    scope: EffectScope::Single,
                    ..
                }
            ),
            "{oracle}: {effect:?}"
        );
    }
    let effect = first_effect(
        "Regenerate each creature blocking or blocked by it.",
        "Instant",
    );
    assert!(matches!(effect, Effect::Unimplemented { .. }), "{effect:?}");
}

/// CR 701.19c: Furnace Brood's creature keeps its shield but cannot use it.
#[test]
fn creature_that_cannot_be_regenerated_dies_and_the_others_survive() {
    let mut scenario = scenario(11397);
    let doomed = scenario.add_vanilla(P0, 2, 2);
    let saved = scenario.add_vanilla(P0, 2, 2);
    let brood = scenario
        .add_creature_from_oracle(P0, "Furnace Brood", 3, 3, FURNACE_BROOD)
        .id();
    let wrap = wrap_in_vigor(&mut scenario);
    let wrath = day_of_judgment(&mut scenario);
    let mut runner = scenario.build();

    resolve_spell(&mut runner, wrap, &WRAP_MANA);
    pay(&mut runner, P0, &[ManaType::Red]);
    runner.activate(brood, 0).target_object(doomed).resolve();
    resolve_spell(&mut runner, wrath, &WRATH_MANA);

    assert_eq!(zone(&runner, doomed), Zone::Graveyard);
    assert_eq!(zone(&runner, saved), Zone::Battlefield);
    assert_eq!(zone(&runner, brood), Zone::Battlefield);
}
