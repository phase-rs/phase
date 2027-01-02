//! Turn-long, untargeted "If a creature would die this turn, exile it instead"
//! (CR 700.4 + CR 614.1a) on Malicious Malfunction, Flaying Tendrils, Cry of the
//! Carnarium and Malicious Eclipse (which says "a creature an opponent
//! controls"). The clause installs a floating replacement that lasts until
//! cleanup and applies to every matching creature that would die, not only to
//! those the -2/-2 kills.

use engine::game::scenario::{CastOutcome, GameScenario, P0, P1};
use engine::types::ability::RestrictionExpiry;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MALICIOUS_MALFUNCTION: &str = "All creatures get -2/-2 until end of turn. If a creature would die this turn, exile it instead.";
const FLAYING_TENDRILS: &str = "Devoid (This card has no color.)\nAll creatures get -2/-2 until end of turn. If a creature would die this turn, exile it instead.";
const CRY_OF_THE_CARNARIUM: &str = "All creatures get -2/-2 until end of turn. Exile all creature cards in all graveyards that were put there from the battlefield this turn. If a creature would die this turn, exile it instead.";
const MALICIOUS_ECLIPSE: &str = "All creatures get -2/-2 until end of turn. If a creature an opponent controls would die this turn, exile it instead.";

const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";

const MURDER: &str = "Destroy target creature.";
const DIABOLIC_EDICT: &str = "Target player sacrifices a creature of their choice.";
const DEMOLISH: &str = "Destroy target artifact or land.";
const TOME_SCOUR: &str = "Target player mills five cards.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const DONATE: &str = "Target player gains control of target permanent you control.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const THAWING_GLACIERS: &str = "This land enters tapped.\n{1}, {T}: Search your library for a basic land card, put that card onto the battlefield tapped, then shuffle. Return this land to its owner's hand at the beginning of the next cleanup step.";
const MUTAVAULT: &str = "{T}: Add {C}.\n{1}: This land becomes a 2/2 creature with all creature types until end of turn. It's still a land.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn free_spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn sorcery(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    free_spell(scenario, P0, name, false, text)
}

fn instant(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    free_spell(scenario, P0, name, true, text)
}

fn bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Grizzly Bears", 2, 2).id()
}

/// A 3/3, so it survives the -2/-2.
fn giant(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Hill Giant", 3, 3).id()
}

/// CR 704.5f + CR 614.6: the creatures the -2/-2 kills are exiled, whoever
/// controls them, while the spell itself goes to the graveyard (CR 608.2n).
#[test]
fn creatures_killed_by_the_sweeper_are_exiled() {
    for (name, text) in [
        ("Malicious Malfunction", MALICIOUS_MALFUNCTION),
        ("Flaying Tendrils", FLAYING_TENDRILS),
    ] {
        let mut scenario = main_phase();
        let mine = bears(&mut scenario, P0);
        let theirs = bears(&mut scenario, P1);
        let sweeper = sorcery(&mut scenario, name, text);
        let mut runner = scenario.build();

        let outcome = runner.cast(sweeper).resolve();

        outcome.assert_zone(&[mine, theirs], Zone::Exile);
        assert_eq!(outcome.zone_of(sweeper), Zone::Graveyard, "{name}");
    }
}

/// CR 611.2c + CR 614.5: the replacement covers any cause of death, any number
/// of times in the turn, and creatures that entered after it was installed.
#[test]
fn later_deaths_from_any_cause_are_exiled() {
    let mut scenario = main_phase();
    let destroyed = giant(&mut scenario, P1);
    let sacrificed = giant(&mut scenario, P1);
    let late = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::zero())
        .id();
    let malfunction = sorcery(
        &mut scenario,
        "Malicious Malfunction",
        MALICIOUS_MALFUNCTION,
    );
    let murder = instant(&mut scenario, "Murder", MURDER);
    let second_murder = instant(&mut scenario, "Murder", MURDER);
    let edict = instant(&mut scenario, "Diabolic Edict", DIABOLIC_EDICT);
    let mut runner = scenario.build();

    let swept = runner.cast(malfunction).resolve();
    swept.assert_zone(&[destroyed, sacrificed], Zone::Battlefield);

    let outcome = runner.cast(murder).target_object(destroyed).resolve();
    outcome.assert_zone(&[destroyed], Zone::Exile);

    let entered = runner.cast(late).resolve();
    entered.assert_zone(&[late], Zone::Battlefield);
    entered.assert_power_toughness(late, 2, 2);
    let outcome = runner.cast(second_murder).target_object(late).resolve();
    outcome.assert_zone(&[late], Zone::Exile);

    let outcome = runner.cast(edict).target_player(P1).resolve();
    outcome.assert_zone(&[sacrificed], Zone::Exile);
    assert_eq!(outcome.state().pending_damage_replacements.len(), 1);
}

/// CR 109.2 + CR 611.2c: "a creature" is read when the permanent would die, so a
/// land animated after the install is covered and an unanimated one is not.
#[test]
fn only_a_permanent_that_is_a_creature_when_it_dies_is_exiled() {
    let mut scenario = main_phase();
    let animated = scenario
        .add_land_from_oracle(P0, "Mutavault", MUTAVAULT)
        .id();
    let still_land = scenario
        .add_land_from_oracle(P0, "Mutavault", MUTAVAULT)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let malfunction = sorcery(
        &mut scenario,
        "Malicious Malfunction",
        MALICIOUS_MALFUNCTION,
    );
    let demolish = sorcery(&mut scenario, "Demolish", DEMOLISH);
    let murder = instant(&mut scenario, "Murder", MURDER);
    let mut runner = scenario.build();

    runner.cast(malfunction).resolve();
    let outcome = runner.cast(demolish).target_object(still_land).resolve();
    outcome.assert_zone(&[still_land], Zone::Graveyard);

    let outcome = runner.activate(animated, 1).resolve();
    assert!(outcome.state().objects[&animated]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    let outcome = runner.cast(murder).target_object(animated).resolve();
    outcome.assert_zone(&[animated], Zone::Exile);
}

/// CR 700.4: a creature card put into a graveyard from the library does not die.
#[test]
fn milled_creature_cards_are_not_exiled() {
    let mut scenario = main_phase();
    let survivor = giant(&mut scenario, P1);
    let milled: Vec<ObjectId> = (0..5)
        .map(|_| {
            scenario
                .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
                .id()
        })
        .collect();
    let malfunction = sorcery(
        &mut scenario,
        "Malicious Malfunction",
        MALICIOUS_MALFUNCTION,
    );
    let tome_scour = sorcery(&mut scenario, "Tome Scour", TOME_SCOUR);
    let murder = instant(&mut scenario, "Murder", MURDER);
    let mut runner = scenario.build();

    runner.cast(malfunction).resolve();
    let outcome = runner.cast(tome_scour).target_player(P1).resolve();
    outcome.assert_zone(&milled, Zone::Graveyard);

    let outcome = runner.cast(murder).target_object(survivor).resolve();
    outcome.assert_zone(&[survivor], Zone::Exile);
}

/// CR 109.5: "an opponent" is an opponent of the spell's controller, and the
/// creature's controller is read when it would die, not its owner.
#[test]
fn eclipse_exiles_only_creatures_an_opponent_controls_as_they_die() {
    let mut scenario = main_phase();
    let mine = bears(&mut scenario, P0);
    let theirs = bears(&mut scenario, P1);
    let stolen = giant(&mut scenario, P1);
    let donated = giant(&mut scenario, P0);
    let eclipse = sorcery(&mut scenario, "Malicious Eclipse", MALICIOUS_ECLIPSE);
    let treason = sorcery(&mut scenario, "Act of Treason", ACT_OF_TREASON);
    let donate = sorcery(&mut scenario, "Donate", DONATE);
    let murder = instant(&mut scenario, "Murder", MURDER);
    let second_murder = instant(&mut scenario, "Murder", MURDER);
    let mut runner = scenario.build();

    let outcome = runner.cast(eclipse).resolve();
    outcome.assert_zone(&[theirs], Zone::Exile);
    outcome.assert_zone(&[mine], Zone::Graveyard);

    let outcome = runner.cast(treason).target_object(stolen).resolve();
    outcome.assert_controls(P0, stolen);
    let outcome = runner.cast(murder).target_object(stolen).resolve();
    outcome.assert_zone(&[stolen], Zone::Graveyard);

    let outcome = runner
        .cast(donate)
        .target_player(P1)
        .target_object(donated)
        .resolve();
    outcome.assert_controls(P1, donated);
    let outcome = runner.cast(second_murder).target_object(donated).resolve();
    outcome.assert_zone(&[donated], Zone::Exile);
}

/// CR 109.5: P1 takes P0's Malicious Eclipse with Commandeer, so "an opponent" is P0, although P0
/// cast it.
#[test]
fn a_stolen_eclipse_exiles_its_casters_creatures() {
    let mut scenario = main_phase();
    let casters = bears(&mut scenario, P0);
    let thiefs = bears(&mut scenario, P1);
    let eclipse = sorcery(&mut scenario, "Malicious Eclipse", MALICIOUS_ECLIPSE);
    let commandeer = free_spell(&mut scenario, P1, "Commandeer", true, COMMANDEER);
    let mut runner = scenario.build();

    runner.cast(eclipse).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with Malicious Eclipse on the stack");
    runner.cast(commandeer).target_object(eclipse).commit();
    let mut stolen = false;
    for _ in 0..12 {
        if runner.state().stack.is_empty() {
            break;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                stolen |= runner.state().objects[&eclipse].controller == P1;
                GameAction::PassPriority
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            ref other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("a legal answer");
    }

    assert!(stolen, "P1 controls Malicious Eclipse on the stack");
    let zones = [casters, thiefs, eclipse, commandeer].map(|id| runner.state().objects[&id].zone);
    assert_eq!(
        zones,
        [
            Zone::Exile,
            Zone::Graveyard,
            Zone::Graveyard,
            Zone::Graveyard
        ]
    );
}

/// CR 513.1 + CR 514.2 + CR 514.3a: the replacement still applies in the end step and is over
/// during the same turn's cleanup step, where Thawing Glaciers' delayed trigger gives priority.
#[test]
fn the_replacement_ends_at_cleanup() {
    let mut scenario = main_phase();
    let in_end_step = giant(&mut scenario, P1);
    let in_cleanup = giant(&mut scenario, P1);
    let malfunction = sorcery(
        &mut scenario,
        "Malicious Malfunction",
        MALICIOUS_MALFUNCTION,
    );
    let murders = [(); 2].map(|()| instant(&mut scenario, "Murder", MURDER));
    let glaciers = scenario
        .add_land_from_oracle(P0, "Thawing Glaciers", THAWING_GLACIERS)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();

    let outcome = runner.cast(malfunction).resolve();
    let installed: Vec<_> = outcome
        .state()
        .pending_damage_replacements
        .iter()
        .map(|def| def.expiry.clone())
        .collect();
    assert_eq!(installed, vec![Some(RestrictionExpiry::EndOfTurn)]);
    runner.activate(glaciers, 0).resolve();

    runner.advance_to_end_step();
    assert_eq!(runner.state().active_player, P0);
    let outcome = runner.cast(murders[0]).target_object(in_end_step).resolve();
    assert_eq!(outcome.state().phase, Phase::End);
    outcome.assert_zone(&[in_end_step], Zone::Exile);

    runner.advance_to_phase(Phase::Cleanup);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().stack.len(), 1, "Thawing Glaciers' trigger");
    let outcome = runner.cast(murders[1]).target_object(in_cleanup).resolve();
    assert_eq!(outcome.state().phase, Phase::Cleanup);
    outcome.assert_zone(&[in_cleanup], Zone::Graveyard);
}

/// Cry of the Carnarium sweeps the creature that died before it, and exiles
/// what its -2/-2 kills afterwards, tokens included.
#[test]
fn cry_of_the_carnarium_exiles_earlier_and_later_deaths() {
    let mut scenario = main_phase();
    let earlier = bears(&mut scenario, P1);
    let later = bears(&mut scenario, P1);
    let murder = instant(&mut scenario, "Murder", MURDER);
    let alarm = instant(&mut scenario, "Raise the Alarm", RAISE_THE_ALARM);
    let cry = sorcery(&mut scenario, "Cry of the Carnarium", CRY_OF_THE_CARNARIUM);
    let mut runner = scenario.build();

    let outcome = runner.cast(murder).target_object(earlier).resolve();
    outcome.assert_zone(&[earlier], Zone::Graveyard);
    let outcome = runner.cast(alarm).resolve();
    let tokens: Vec<ObjectId> = outcome
        .state()
        .objects
        .iter()
        .filter(|(_, object)| object.is_token)
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(tokens.len(), 2);

    let outcome = runner.cast(cry).resolve();
    outcome.assert_zone(&[earlier, later], Zone::Exile);
    for token in tokens {
        assert_eq!(zone_change_destination(&outcome, token), Some(Zone::Exile));
    }
}

/// CR 111.7: a token that left the battlefield is gone from `objects`, so its
/// destination is read from the event.
fn zone_change_destination(outcome: &CastOutcome, id: ObjectId) -> Option<Zone> {
    outcome.events().iter().find_map(|event| match event {
        GameEvent::ZoneChanged { object_id, to, .. } if *object_id == id => Some(*to),
        _ => None,
    })
}
