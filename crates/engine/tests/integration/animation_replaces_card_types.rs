//! CR 205.1a: an animation that names a card type and retains nothing replaces
//! the permanent's card types (#9648), so an enchantment that "becomes a
//! creature" stops being one. CR 205.1b: "still a [type]" and "artifact
//! creature" keep the prior types.

use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::object_reads::Reader;
use engine::game::planeswalker::can_activate_loyalty_ability;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::targeting::find_legal_targets;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const CARYATID: &str = "When an opponent casts a creature spell, if this permanent is an \
enchantment, it becomes a 2/2 Soldier creature.";
const PREDATORS: &str = "When an opponent controls a creature with power 4 or greater, if this \
permanent is an enchantment, it becomes a 4/4 Beast creature.";
const JACKALS: &str = "When an opponent has 10 or less life, if this permanent is an enchantment, \
it becomes a 3/2 Jackal creature.";
const AVENGER: &str = "When you have 10 or less life, if this permanent is an enchantment, it \
becomes a 3/5 Soldier creature.";
const CROCODILE: &str = "When a player has no cards in hand, if this permanent is an enchantment, \
it becomes a 4/4 Crocodile creature.";
const SENTRY: &str = "When an opponent casts a spell, if this permanent is an enchantment, it \
becomes an Illusion creature with power and toughness each equal to that spell's mana value.";
const ACROLITH: &str = "Whenever an opponent casts a creature spell, if this permanent is an \
enchantment, it becomes a 2/4 Soldier creature.\n{0}: This permanent becomes an enchantment.";
const STAG: &str = "Whenever an opponent plays a land, if this permanent is an enchantment, it \
becomes a 3/2 Elk Beast creature.\nWhenever you play a land, if this permanent is a creature, it \
becomes an enchantment.";
const SCULPTOR: &str = "{1}{W}, {T}: Target creature becomes an enchantment and loses all \
abilities until a player casts a creature spell.";
const FEEDBACK: &str = "Enchant enchantment\nAt the beginning of the upkeep of enchanted \
enchantment's controller, this Aura deals 1 damage to that player.";
const UPRISING: &str = "Target land you control becomes a 4/4 Elemental creature with haste until \
end of turn. It's still a land. It must be blocked this turn if able.";
const CACOPHONY: &str = "When this enchantment enters, if you cast it, destroy all nonenchantment \
creatures.\nWhenever this enchantment or another enchantment you control enters, until end of \
turn, this enchantment becomes a legendary 6/6 Nightmare God creature with menace and \
deathtouch. It's still an enchantment.";
const DANCE: &str = "Until end of turn, target creature you control becomes a blue Dragon \
Illusion with base power and toughness 4/4, loses all abilities, and gains flying.";
const KARNS_TOUCH: &str = "Target noncreature artifact becomes an artifact creature with power \
and toughness each equal to its mana value until end of turn. (It retains its abilities.)";
const SARKHAN: &str = "Whenever a creature attacks you or a planeswalker you control, each Dragon \
you control deals 1 damage to that creature.\n[+1]: Until end of turn, each planeswalker you \
control becomes a 4/4 red Dragon creature and gains flying.\n[\u{2212}3]: Create a 4/4 red \
Dragon creature token with flying.";
const JACE: &str = "[+2]: Each player draws a card.\n[\u{2212}1]: Target player draws a card.\n\
[\u{2212}10]: Target player mills twenty cards.";
const DEMYSTIFY: &str = "Destroy target enchantment.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const PLASMA: &str = "As this creature enters, it becomes your choice of a 3/3 creature, a 2/2 \
creature with flying, or a 1/6 creature with defender.";
const SHAPESHIFTER: &str = "Devoid (This card has no color.)\nAs this creature enters, it becomes \
your choice of a 3/3 creature with flying, a 2/5 creature with vigilance, or a 0/12 creature with \
defender.";
const LATTICE: &str =
    "All permanents are artifacts in addition to their other types.\nAll cards that \
aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though \
it were mana of any color.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Card A", "Card B", "Card C", "Card D"]);
    }
    scenario
}

fn add_real(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("card fixture");
    scenario.add_real_card(player, name, zone, db)
}

fn enchantment(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario.add_enchantment_from_oracle(P0, name, text).id()
}

fn instant(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn vanilla_spell(scenario: &mut GameScenario, player: PlayerId, power: i32) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Vanilla", power, power)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

/// Make `player` the active player holding priority in their main phase.
fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.lands_played_this_turn = 0;
    state.waiting_for = WaitingFor::Priority { player };
}

fn settle(runner: &mut GameRunner) {
    for _ in 0..60 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => runner.advance_until_stack_empty(),
            other => panic!("unexpected {}", other.variant_name()),
        }
    }
    panic!("the stack did not empty");
}

fn triggers_on_stack(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn types(runner: &GameRunner, id: ObjectId) -> Vec<CoreType> {
    let mut types = runner.state().objects[&id].card_types.core_types.clone();
    types.sort_by_key(|t| format!("{t:?}"));
    types
}

fn has_subtype(runner: &GameRunner, id: ObjectId, name: &str) -> bool {
    runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == name)
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Whether `spell`'s "destroy target ..." could target `id` right now.
fn can_destroy(runner: &GameRunner, spell: ObjectId, id: ObjectId) -> bool {
    let object = &runner.state().objects[&spell];
    let Effect::Destroy { target, .. } = object.abilities[0].effect.as_ref() else {
        panic!("expected a destroy effect");
    };
    find_legal_targets(runner.state(), target, object.controller, spell)
        .contains(&TargetRef::Object(id))
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play land");
    settle(runner);
}

#[test]
fn opal_caryatid_stops_being_an_enchantment_and_escapes_enchantment_removal() {
    let mut scenario = scenario();
    let caryatid = enchantment(&mut scenario, "Opal Caryatid", CARYATID);
    let other = enchantment(&mut scenario, "Opal Titan", "");
    let demystify = instant(&mut scenario, P2, "Demystify", DEMYSTIFY);
    let bears = vanilla_spell(&mut scenario, P1, 2);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.cast(bears).commit();
    assert_eq!(triggers_on_stack(&runner, caryatid), 1);
    assert!(can_destroy(&runner, demystify, caryatid));
    runner.resolve_top();

    assert_eq!(zone(&runner, bears), Zone::Stack);
    assert_eq!(types(&runner, caryatid), vec![CoreType::Creature]);
    assert_eq!(pt(&runner, caryatid), (Some(2), Some(2)));
    assert!(has_subtype(&runner, caryatid, "Soldier"));
    assert!(!can_destroy(&runner, demystify, caryatid));
    assert!(can_destroy(&runner, demystify, other));
}

#[test]
fn enchantment_removal_fizzles_when_the_trigger_resolves_first() {
    for creature_cast in [true, false] {
        let mut scenario = scenario();
        let caryatid = enchantment(&mut scenario, "Opal Caryatid", CARYATID);
        let demystify = instant(&mut scenario, P2, "Demystify", DEMYSTIFY);
        let viper = add_real(&mut scenario, P1, "Ambush Viper", Zone::Hand);
        for _ in 0..2 {
            add_real(&mut scenario, P1, "Forest", Zone::Battlefield);
        }
        let mut runner = scenario.build();
        give_turn(&mut runner, P1);

        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes to P2");
        runner.cast(demystify).target_object(caryatid).commit();
        if creature_cast {
            // P2 and P0 pass, and P1 answers with a flash creature.
            runner.act(GameAction::PassPriority).expect("P2 passes");
            runner.act(GameAction::PassPriority).expect("P0 passes");
            runner.cast(viper).commit();
            assert_eq!(triggers_on_stack(&runner, caryatid), 1);
        }
        settle(&mut runner);

        let expected = if creature_cast {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(
            zone(&runner, caryatid),
            expected,
            "creature_cast={creature_cast}"
        );
    }
}

/// Pass priority until `spell` has left the stack.
fn resolve_spell(runner: &mut GameRunner, spell: ObjectId) {
    for _ in 0..12 {
        if zone(runner, spell) != Zone::Stack {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("the spell did not resolve");
}

/// CR 603.8: after the trigger resolves the condition still holds, and the
/// permanent is no longer an enchantment, so nothing happens again.
fn assert_settled_as_creature(
    runner: &mut GameRunner,
    card: ObjectId,
    subtype: &str,
    size: (i32, i32),
) {
    assert_eq!(triggers_on_stack(runner, card), 1);
    runner.resolve_top();
    for _ in 0..9 {
        assert_eq!(triggers_on_stack(runner, card), 0);
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(types(runner, card), vec![CoreType::Creature]);
    assert!(has_subtype(runner, card, subtype));
    assert_eq!(pt(runner, card), (Some(size.0), Some(size.1)));
}

#[test]
fn hidden_predators_triggers_once() {
    let mut scenario = scenario();
    let predators = enchantment(&mut scenario, "Hidden Predators", PREDATORS);
    let big = vanilla_spell(&mut scenario, P1, 4);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.cast(big).commit();
    assert_eq!(triggers_on_stack(&runner, predators), 0);
    resolve_spell(&mut runner, big);

    assert_eq!(zone(&runner, big), Zone::Battlefield);
    assert_settled_as_creature(&mut runner, predators, "Beast", (4, 4));
    assert_eq!(pt(&runner, big), (Some(4), Some(4)));
}

#[test]
fn lurking_jackals_triggers_once_and_stays_a_creature() {
    let mut scenario = scenario();
    scenario.with_life(P2, 12);
    let jackals = enchantment(&mut scenario, "Lurking Jackals", JACKALS);
    let shock = instant(&mut scenario, P0, "Shock", SHOCK);
    let gain = instant(&mut scenario, P2, "Whitesun's Passage", "You gain 5 life.");
    let mut runner = scenario.build();

    runner.cast(shock).target_player(P2).commit();
    resolve_spell(&mut runner, shock);
    assert_eq!(runner.state().players[2].life, 10);
    assert_settled_as_creature(&mut runner, jackals, "Jackal", (3, 2));

    give_turn(&mut runner, P2);
    runner.cast(gain).resolve();
    assert_eq!(runner.state().players[2].life, 15);
    assert_eq!(triggers_on_stack(&runner, jackals), 0);
    assert_eq!(types(&runner, jackals), vec![CoreType::Creature]);
}

#[test]
fn opal_avenger_triggers_once() {
    let mut scenario = scenario();
    scenario.with_life(P0, 12);
    let avenger = enchantment(&mut scenario, "Opal Avenger", AVENGER);
    let shock = instant(&mut scenario, P0, "Shock", SHOCK);
    let mut runner = scenario.build();

    runner.cast(shock).target_player(P0).commit();
    resolve_spell(&mut runner, shock);
    assert_eq!(runner.state().players[0].life, 10);
    assert_settled_as_creature(&mut runner, avenger, "Soldier", (3, 5));
}

#[test]
fn veiled_crocodile_triggers_once() {
    let mut scenario = scenario();
    let crocodile = enchantment(&mut scenario, "Veiled Crocodile", CROCODILE);
    for player in [P0, P1] {
        scenario.add_card_to_hand(player, "Held Card");
    }
    let shock = instant(&mut scenario, P2, "Shock", SHOCK);
    let mut runner = scenario.build();
    give_turn(&mut runner, P2);
    assert_eq!(types(&runner, crocodile), vec![CoreType::Enchantment]);

    runner.cast(shock).target_player(P1).commit();
    assert_settled_as_creature(&mut runner, crocodile, "Crocodile", (4, 4));
    assert!(runner.state().players[2].hand.is_empty());
}

#[test]
fn veiled_sentry_keeps_the_size_of_the_spell_that_woke_it() {
    let mut scenario = scenario();
    let sentry = enchantment(&mut scenario, "Veiled Sentry", SENTRY);
    let bears = add_real(&mut scenario, P1, "Grizzly Bears", Zone::Hand);
    for _ in 0..2 {
        add_real(&mut scenario, P1, "Forest", Zone::Battlefield);
    }
    let counter = instant(&mut scenario, P0, "Counterspell", "Counter target spell.");
    let shock = add_real(&mut scenario, P2, "Shock", Zone::Hand);
    add_real(&mut scenario, P2, "Mountain", Zone::Battlefield);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.cast(bears).commit();
    assert_eq!(triggers_on_stack(&runner, sentry), 1);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P2");
    runner
        .act(GameAction::PassPriority)
        .expect("P2 passes to P0");
    runner.cast(counter).target_object(bears).commit();
    runner.resolve_top();
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    settle(&mut runner);
    assert_eq!(types(&runner, sentry), vec![CoreType::Creature]);
    assert_eq!(pt(&runner, sentry), (Some(2), Some(2)));

    give_turn(&mut runner, P2);
    runner.cast(shock).target_player(P0).commit();
    assert_eq!(zone(&runner, shock), Zone::Stack);
    assert_eq!(triggers_on_stack(&runner, sentry), 0);
    settle(&mut runner);
    assert_eq!(pt(&runner, sentry), (Some(2), Some(2)));
}

#[test]
fn opal_acrolith_switches_between_enchantment_and_creature() {
    let mut scenario = scenario();
    let acrolith = enchantment(&mut scenario, "Opal Acrolith", ACROLITH);
    let spells = [0; 3].map(|_| vanilla_spell(&mut scenario, P1, 1));
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.cast(spells[0]).commit();
    assert_eq!(triggers_on_stack(&runner, acrolith), 1);
    settle(&mut runner);
    assert_eq!(types(&runner, acrolith), vec![CoreType::Creature]);

    runner.cast(spells[1]).commit();
    assert_eq!(triggers_on_stack(&runner, acrolith), 0);
    settle(&mut runner);

    give_turn(&mut runner, P0);
    runner.activate(acrolith, 0).resolve();
    assert_eq!(types(&runner, acrolith), vec![CoreType::Enchantment]);
    assert!(!has_subtype(&runner, acrolith, "Soldier"));

    give_turn(&mut runner, P1);
    runner.cast(spells[2]).commit();
    assert_eq!(triggers_on_stack(&runner, acrolith), 1);
    settle(&mut runner);
    assert_eq!(types(&runner, acrolith), vec![CoreType::Creature]);
}

#[test]
fn hidden_stag_switches_on_each_players_land() {
    let mut scenario = scenario();
    let stag = enchantment(&mut scenario, "Hidden Stag", STAG);
    let first = add_real(&mut scenario, P0, "Forest", Zone::Hand);
    let theirs = add_real(&mut scenario, P1, "Forest", Zone::Hand);
    let second = add_real(&mut scenario, P0, "Forest", Zone::Hand);
    let mut runner = scenario.build();

    play_land(&mut runner, first);
    assert_eq!(types(&runner, stag), vec![CoreType::Enchantment]);

    give_turn(&mut runner, P1);
    play_land(&mut runner, theirs);
    assert_eq!(types(&runner, stag), vec![CoreType::Creature]);

    give_turn(&mut runner, P0);
    play_land(&mut runner, second);
    assert_eq!(types(&runner, stag), vec![CoreType::Enchantment]);
}

#[test]
fn soul_sculptor_leaves_only_an_enchantment_until_a_creature_spell() {
    let mut scenario = scenario();
    let sculptor = scenario
        .add_creature_from_oracle(P0, "Soul Sculptor", 1, 1, SCULPTOR)
        .id();
    for _ in 0..2 {
        add_real(&mut scenario, P0, "Plains", Zone::Battlefield);
    }
    let thopter = add_real(&mut scenario, P1, "Ornithopter", Zone::Battlefield);
    let spell = vanilla_spell(&mut scenario, P1, 1);
    let mut runner = scenario.build();
    assert_eq!(
        types(&runner, thopter),
        vec![CoreType::Artifact, CoreType::Creature]
    );

    runner
        .activate(sculptor, 0)
        .target_object(thopter)
        .resolve();
    assert_eq!(types(&runner, thopter), vec![CoreType::Enchantment]);
    assert!(!runner.state().objects[&thopter].has_keyword(&Keyword::Flying));

    give_turn(&mut runner, P1);
    runner.cast(spell).resolve();
    assert_eq!(
        types(&runner, thopter),
        vec![CoreType::Artifact, CoreType::Creature]
    );
}

#[test]
fn feedback_falls_off_when_its_enchantment_becomes_a_creature() {
    let mut scenario = scenario();
    let caryatid = enchantment(&mut scenario, "Opal Caryatid", CARYATID);
    let other = enchantment(&mut scenario, "Opal Titan", "");
    let auras = [0; 2].map(|_| {
        let mut builder = scenario.add_spell_to_hand(P1, "Feedback", true);
        builder.as_enchantment();
        builder.with_subtypes(vec!["Aura"]);
        builder.from_oracle_text_with_keywords(&["Enchant"], FEEDBACK);
        builder.with_mana_cost(ManaCost::zero());
        builder.id()
    });
    let spell = vanilla_spell(&mut scenario, P1, 1);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    runner.cast(auras[0]).target_object(caryatid).resolve();
    runner.cast(auras[1]).target_object(other).resolve();
    for aura in auras {
        assert_eq!(zone(&runner, aura), Zone::Battlefield);
    }
    runner.cast(spell).commit();
    settle(&mut runner);

    assert_eq!(types(&runner, caryatid), vec![CoreType::Creature]);
    assert_eq!(zone(&runner, auras[0]), Zone::Graveyard);
    assert!(runner.state().players[1].graveyard.contains(&auras[0]));
    assert_eq!(zone(&runner, auras[1]), Zone::Battlefield);
}

#[test]
fn elemental_uprising_keeps_every_card_type_of_the_land() {
    for (name, kept) in [
        ("Forest", vec![CoreType::Creature, CoreType::Land]),
        (
            "Darksteel Citadel",
            vec![CoreType::Artifact, CoreType::Creature, CoreType::Land],
        ),
    ] {
        let mut scenario = scenario();
        let land = add_real(&mut scenario, P0, name, Zone::Battlefield);
        let uprising = instant(&mut scenario, P0, "Elemental Uprising", UPRISING);
        let mut runner = scenario.build();

        runner.cast(uprising).target_object(land).resolve();

        assert_eq!(types(&runner, land), kept, "{name}");
        assert_eq!(pt(&runner, land), (Some(4), Some(4)), "{name}");
        if name == "Forest" {
            assert!(has_subtype(&runner, land, "Forest"));
            let (_, _, grouped) = legal_actions_full(runner.state());
            let selection = grouped
                .get(&land)
                .into_iter()
                .flatten()
                .find_map(|action| match action {
                    GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
                    _ => None,
                })
                .expect("the animated Forest still taps for mana");
            runner
                .act(GameAction::TapLandForMana {
                    selection,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("tap the Forest");
            assert_eq!(runner.state().players[0].mana_pool.total(), 1);
        }
    }
}

#[test]
fn cacophony_unleashed_stays_an_enchantment() {
    let mut scenario = scenario();
    let cacophony = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Cacophony Unleashed", CACOPHONY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let demystify = instant(&mut scenario, P2, "Demystify", DEMYSTIFY);
    let mut runner = scenario.build();

    runner.cast(cacophony).commit();
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, cacophony), Zone::Battlefield);
    assert_eq!(
        types(&runner, cacophony),
        vec![CoreType::Creature, CoreType::Enchantment]
    );
    assert!(can_destroy(&runner, demystify, cacophony));
}

#[test]
fn dance_of_the_skywise_and_karns_touch_keep_artifact() {
    let mut scenario = scenario();
    let thopter = add_real(&mut scenario, P0, "Ornithopter", Zone::Battlefield);
    let ring = add_real(&mut scenario, P0, "Sol Ring", Zone::Battlefield);
    let dance = instant(&mut scenario, P0, "Dance of the Skywise", DANCE);
    let touch = instant(&mut scenario, P0, "Karn's Touch", KARNS_TOUCH);
    let mut runner = scenario.build();
    let both = vec![CoreType::Artifact, CoreType::Creature];

    runner.cast(dance).target_object(thopter).resolve();
    assert_eq!(types(&runner, thopter), both);
    assert_eq!(pt(&runner, thopter), (Some(4), Some(4)));

    runner.cast(touch).target_object(ring).resolve();
    assert_eq!(types(&runner, ring), both);
    assert_eq!(pt(&runner, ring), (Some(1), Some(1)));
}

struct SarkhanBoard {
    runner: GameRunner,
    sarkhan: ObjectId,
    jace: ObjectId,
    shock: ObjectId,
}

/// Sarkhan's +1 has resolved unless `animate` is false.
fn sarkhan_board(animate: bool) -> SarkhanBoard {
    let mut scenario = scenario();
    let sarkhan = scenario
        .add_planeswalker_from_oracle(P0, "Sarkhan the Masterless", "Sarkhan", 5, SARKHAN)
        .id();
    let jace = scenario
        .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE)
        .id();
    let shock = instant(&mut scenario, P0, "Shock", SHOCK);
    let mut runner = scenario.build();
    if animate {
        runner.activate(sarkhan, 0).resolve();
    }
    SarkhanBoard {
        runner,
        sarkhan,
        jace,
        shock,
    }
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Loyalty)
        .copied()
        .unwrap_or(0)
}

#[test]
fn sarkhan_the_masterless_makes_planeswalkers_only_creatures_that_keep_their_abilities() {
    let mut board = sarkhan_board(true);
    let (sarkhan, jace) = (board.sarkhan, board.jace);
    for id in [sarkhan, jace] {
        assert_eq!(types(&board.runner, id), vec![CoreType::Creature]);
        assert_eq!(pt(&board.runner, id), (Some(4), Some(4)));
        assert!(has_subtype(&board.runner, id, "Dragon"));
        assert!(board.runner.state().objects[&id].has_keyword(&Keyword::Flying));
    }
    let may = |runner: &GameRunner, id, player| {
        can_activate_loyalty_ability(runner.state(), id, player, 0)
    };
    assert!(!may(&board.runner, sarkhan, P0), "already activated");
    assert!(!may(&board.runner, jace, P1), "not P1's permanent");
    assert!(may(&board.runner, jace, P0));

    board.runner.activate(jace, 0).resolve();

    assert_eq!(loyalty(&board.runner, jace), 5);
    assert!(!may(&board.runner, jace, P0), "once each turn");
}

#[test]
fn damage_to_an_animated_planeswalker_leaves_its_loyalty() {
    for animate in [true, false] {
        let mut board = sarkhan_board(animate);
        let jace = board.jace;
        board.runner.cast(board.shock).target_object(jace).resolve();

        let object = &board.runner.state().objects[&jace];
        let (counters, damage) = if animate { (3, 2) } else { (1, 0) };
        assert_eq!(loyalty(&board.runner, jace), counters, "animate={animate}");
        assert_eq!(object.damage_marked(Reader::Outside), damage);

        if animate {
            // Through cleanup into the next turn, attacking with nothing.
            let turn = board.runner.state().turn_number;
            for _ in 0..40 {
                if board.runner.state().turn_number > turn {
                    break;
                }
                let action = match board.runner.state().waiting_for {
                    WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    },
                    _ => GameAction::PassPriority,
                };
                board.runner.act(action).expect("finish the turn");
            }
            assert!(board.runner.state().turn_number > turn);
            assert_eq!(types(&board.runner, jace), vec![CoreType::Planeswalker]);
            assert_eq!(loyalty(&board.runner, jace), 3);
        }
    }
}

/// CR 613.2a: the choice made as the creature enters is copiable (layer 1a), so
/// an older type-adding effect in layer 4 still applies to it.
#[test]
fn an_as_enters_choice_keeps_the_types_mycosynth_lattice_adds() {
    for (name, text, chosen, size) in [
        ("Primal Plasma", PLASMA, "2/2 Flying", (2, 2)),
        (
            "Corrupted Shapeshifter",
            SHAPESHIFTER,
            "2/5 Vigilance",
            (2, 5),
        ),
    ] {
        let mut scenario = scenario();
        scenario.add_artifact_from_oracle(P0, "Mycosynth Lattice", LATTICE);
        let creature = scenario
            .add_creature_to_hand_from_oracle(P0, name, 0, 0, text)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        runner.cast(creature).commit();
        runner.advance_until_stack_empty();
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
            "{name}: the entry must ask for a mode"
        );
        runner
            .act(GameAction::ChooseOption {
                choice: chosen.to_string(),
            })
            .expect("choose a mode");
        runner.advance_until_stack_empty();

        assert_eq!(zone(&runner, creature), Zone::Battlefield, "{name}");
        assert_eq!(
            types(&runner, creature),
            vec![CoreType::Artifact, CoreType::Creature],
            "{name}"
        );
        assert_eq!(
            pt(&runner, creature),
            (Some(size.0), Some(size.1)),
            "{name}"
        );
    }
}
