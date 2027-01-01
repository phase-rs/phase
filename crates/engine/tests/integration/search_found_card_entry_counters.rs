//! CR 122.6: a library search that puts the found card onto the battlefield "with
//! N counters on it" gives that card those counters as it enters. Captain Jean-Luc
//! Picard finds a Spacecraft with seven charge counters, and Neoform a creature with
//! an additional +1/+1 counter. Both printed clauses used to lose their counters.

use std::collections::HashMap;

use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::coverage::card_face_gaps;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{assert_complete, pass_until_prompt, shared_card_db};

const PICARD: &str = "Other creatures you control get +1/+1.\nWhenever you cast a creature or Spacecraft spell, create a 1/1 red Officer creature token.\nTap seven untapped Officers you control: Search your library for a Spacecraft card, put it onto the battlefield with seven charge counters on it, then shuffle.";
const NEOFORM: &str = "As an additional cost to cast this spell, sacrifice a creature.\nSearch your library for a creature card with mana value equal to 1 plus the sacrificed creature's mana value, put that card onto the battlefield with an additional +1/+1 counter on it, then shuffle.";
const FLESH_IS_WEAK: &str = "When this enchantment enters, put a +1/+1 counter on each creature you control.\nCreatures you control with +1/+1 counters on them are artifacts in addition to their other types.\nNonartifact creatures get -1/-1.";
const MANGLEHORN: &str = "When this creature enters, you may destroy target artifact.\nArtifacts your opponents control enter tapped.";
const MAP_THE_WASTES: &str = "Search your library for a basic land card, put it onto the battlefield tapped, then shuffle. Bolster 1. (Choose a creature with the least toughness among creatures you control and put a +1/+1 counter on it.)";
const YISAN: &str = "{2}{G}, {T}, Put a verse counter on Yisan: Search your library for a creature card with mana value equal to the number of verse counters on Yisan, put it onto the battlefield, then shuffle.";

fn table() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn card(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(P0, name, zone, shared_card_db().expect("printed fixture"))
}

fn add_picard(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Captain Jean-Luc Picard", 2, 3)
        .as_legendary()
        .with_subtypes(vec!["Human", "Officer"])
        .from_oracle_text(PICARD)
        .id()
}

fn add_officers(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| {
            scenario
                .add_creature(player, "Officer", 1, 1)
                .with_subtypes(vec!["Officer"])
                .id()
        })
        .collect()
}

fn fund(runner: &mut GameRunner, mana: &[ManaType]) {
    for &kind in mana {
        let unit = ManaUnit::new(kind, ObjectId(0), false, vec![]);
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

fn begin_activation(source: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// Resolve the search. P0 is offered exactly `offered`, takes `pick`, and shuffles once.
fn finish_search(
    runner: &mut GameRunner,
    offered: ObjectId,
    pick: Option<ObjectId>,
) -> Vec<GameEvent> {
    pass_until_prompt(runner);
    let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("expected the search: {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, cards.as_slice()), (P0, [offered].as_slice()));
    let events = runner
        .act(GameAction::SelectCards {
            cards: pick.into_iter().collect(),
        })
        .expect("search choice")
        .events;
    let shuffles: Vec<PlayerId> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect();
    assert_eq!(shuffles, [P0], "P0 shuffles once");
    assert_complete(runner.state());
    events
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn counters(runner: &GameRunner, id: ObjectId) -> HashMap<CounterType, u32> {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .clone()
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn is_creature(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token)
        .collect()
}

fn charge(count: u32) -> HashMap<CounterType, u32> {
    HashMap::from([(CounterType::Generic("charge".to_string()), count)])
}

fn plus_one(count: u32) -> HashMap<CounterType, u32> {
    HashMap::from([(CounterType::Plus1Plus1, count)])
}

/// CR 602.2b + CR 302.6: the cost has no tap symbol, so Picard himself, a
/// summoning-sick Officer and a new token can pay it. CR 722.2b: seven counters make
/// Sledge-Class Seedship a creature as it arrives.
#[test]
fn picard_puts_seven_charge_counters_on_the_spacecraft_he_finds() {
    let mut scenario = table();
    let picard = add_picard(&mut scenario);
    let sick = scenario
        .add_creature(P0, "Officer", 1, 1)
        .with_subtypes(vec!["Officer"])
        .with_summoning_sickness()
        .id();
    let officers = add_officers(&mut scenario, P0, 5);
    add_officers(&mut scenario, P1, 1);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Hand);
    let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
    let courser = card(&mut scenario, "Centaur Courser", Zone::Library);
    let mut runner = scenario.build();

    fund(&mut runner, &[ManaType::Green; 2]);
    runner.cast(bears).resolve();
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    let [token] = tokens(&runner)[..] else {
        panic!("casting Grizzly Bears makes one Officer");
    };

    runner.act(begin_activation(picard)).expect("activation");
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::TapCreatures { .. },
        choices,
        count: 7,
        min_count: 7,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected the tap cost: {:?}", runner.state().waiting_for);
    };
    let mut offered = choices.clone();
    offered.sort_unstable();
    let mut mine = vec![picard, sick, token];
    mine.extend(&officers);
    mine.sort_unstable();
    assert_eq!(offered, mine, "P0's Officers only");

    let mut paid = vec![picard, sick, token];
    paid.extend(&officers[..4]);
    paid.sort_unstable();
    runner
        .act(GameAction::SelectCards {
            cards: paid.clone(),
        })
        .expect("tap seven");
    let state = runner.state();
    let mut tapped: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].tapped)
        .collect();
    tapped.sort_unstable();
    assert_eq!(tapped, paid);

    finish_search(&mut runner, seedship, Some(seedship));
    assert_eq!(zone(&runner, seedship), Zone::Battlefield);
    assert_eq!(zone(&runner, courser), Zone::Library);
    assert_eq!(counters(&runner, seedship), charge(7));
    assert!(is_creature(&runner, seedship));
    let ship = &runner.state().objects[&seedship];
    assert!(!ship.tapped);
    assert!(ship.card_types.core_types.contains(&CoreType::Artifact));
    assert!(ship.has_keyword(&Keyword::Flying));
    // 4/5, and +1/+1 from Picard.
    assert_eq!(power_toughness(&runner, seedship), (Some(5), Some(6)));
}

/// CR 722.2b: Exploration Broodship is a creature at eight or more counters, so
/// seven leave it an artifact. CR 614.1a: Doubling Season makes them fourteen.
#[test]
fn picard_counters_meet_the_found_spacecrafts_own_threshold() {
    for (doubling, expected) in [(false, 7), (true, 14)] {
        let mut scenario = table();
        let picard = add_picard(&mut scenario);
        let mut officers = add_officers(&mut scenario, P0, 6);
        officers.push(picard);
        if doubling {
            card(&mut scenario, "Doubling Season", Zone::Battlefield);
        }
        let broodship = card(&mut scenario, "Exploration Broodship", Zone::Library);
        let mut runner = scenario.build();
        runner.activate(picard, 0).pay_with(&officers).resolve();
        finish_search(&mut runner, broodship, Some(broodship));
        assert_eq!(zone(&runner, broodship), Zone::Battlefield);
        assert_eq!(counters(&runner, broodship), charge(expected));
        assert_eq!(is_creature(&runner, broodship), doubling);
        if doubling {
            // 4/4, and +1/+1 from Picard.
            assert_eq!(power_toughness(&runner, broodship), (Some(5), Some(5)));
        }
    }
}

fn entered(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == id
        )
    })
}

/// CR 614.12 + CR 722.2b: seven charge counters make the Seedship a creature as it would enter,
/// and it wasn't cast, so P1's Containment Priest exiles it. Whitemane Lion, cast six times and
/// returned each time, makes the Officers. Without the Priest the Seedship enters as a creature.
#[test]
fn containment_priest_exiles_the_spacecraft_that_picards_counters_make_a_creature() {
    for priest in [false, true] {
        let mut scenario = table();
        let picard = add_picard(&mut scenario);
        let lion = card(&mut scenario, "Whitemane Lion", Zone::Hand);
        let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
        if priest {
            let db = shared_card_db().expect("printed fixture");
            scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::White; 12]);
        for casts in 1..=6 {
            runner.cast(lion).commit();
            pass_until_prompt(&mut runner);
            let WaitingFor::EffectZoneChoice {
                player: P0, cards, ..
            } = &runner.state().waiting_for
            else {
                panic!("expected the return: {:?}", runner.state().waiting_for);
            };
            assert!(cards.contains(&lion));
            runner
                .act(GameAction::SelectCards { cards: vec![lion] })
                .expect("return Whitemane Lion");
            runner.advance_until_stack_empty();
            assert_eq!(zone(&runner, lion), Zone::Hand);
            assert_eq!(tokens(&runner).len(), casts);
        }
        let mut officers = tokens(&runner);
        officers.push(picard);
        runner.activate(picard, 0).pay_with(&officers).resolve();

        let events = finish_search(&mut runner, seedship, Some(seedship));
        assert_eq!(entered(&events, seedship), !priest);
        let (expected, held) = if priest {
            (Zone::Exile, HashMap::new())
        } else {
            (Zone::Battlefield, charge(7))
        };
        assert_eq!(zone(&runner, seedship), expected);
        assert_eq!(counters(&runner, seedship), held);
        assert_eq!(is_creature(&runner, seedship), !priest);
    }
}

/// CR 614.16: Containment Priest reads the counters that would really be put on the Spacecraft.
/// Broodship is a creature at eight, so Doubling Season's fourteen exile it and seven don't.
/// With Winding Constrictor too it is fifteen or sixteen. With Solemnity the Seedship gets none.
#[test]
fn containment_priest_reads_the_counters_left_by_counter_replacements() {
    for (ship, others, expected, held) in [
        (
            "Exploration Broodship",
            &[][..],
            Zone::Battlefield,
            charge(7),
        ),
        (
            "Exploration Broodship",
            &["Doubling Season"],
            Zone::Exile,
            HashMap::new(),
        ),
        (
            "Exploration Broodship",
            &["Doubling Season", "Winding Constrictor"],
            Zone::Exile,
            HashMap::new(),
        ),
        (
            "Sledge-Class Seedship",
            &["Solemnity"],
            Zone::Battlefield,
            HashMap::new(),
        ),
    ] {
        let mut scenario = table();
        let picard = add_picard(&mut scenario);
        let mut officers = add_officers(&mut scenario, P0, 6);
        officers.push(picard);
        for name in others {
            card(&mut scenario, name, Zone::Battlefield);
        }
        // Last, so that it doesn't exile the other creatures.
        card(&mut scenario, "Containment Priest", Zone::Battlefield);
        let found = card(&mut scenario, ship, Zone::Library);
        let mut runner = scenario.build();
        runner.activate(picard, 0).pay_with(&officers).resolve();
        finish_search(&mut runner, found, Some(found));
        assert_eq!(zone(&runner, found), expected, "{ship}, {others:?}");
        assert_eq!(counters(&runner, found), held, "{ship}, {others:?}");
    }
}

/// CR 616.1e: P0's Winding Constrictor adds one and P1's Vorinclex halves, rounded down. P0
/// chooses the order only as the counters are placed, but either one leaves four of the seven, so
/// the Seedship isn't a creature and Containment Priest lets it enter.
#[test]
fn containment_priest_reads_halved_counters_before_their_order_is_chosen() {
    for index in [0, 1] {
        let mut scenario = table();
        let picard = add_picard(&mut scenario);
        let mut officers = add_officers(&mut scenario, P0, 6);
        officers.push(picard);
        card(&mut scenario, "Winding Constrictor", Zone::Battlefield);
        let db = shared_card_db().expect("printed fixture");
        // Containment Priest last, so that it doesn't exile Vorinclex.
        for name in ["Vorinclex, Monstrous Raider", "Containment Priest"] {
            scenario.add_real_card(P1, name, Zone::Battlefield, db);
        }
        let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
        let mut runner = scenario.build();
        runner.activate(picard, 0).pay_with(&officers).resolve();
        pass_until_prompt(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![seedship],
            })
            .expect("search choice");
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected the order: {:?}", runner.state().waiting_for);
        };
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the first effect");
        assert_complete(runner.state());
        assert_eq!(zone(&runner, seedship), Zone::Battlefield);
        assert_eq!(counters(&runner, seedship), charge(4));
        assert!(!is_creature(&runner, seedship));
    }
}

/// Containment Priest ruling (2021-03-19): Heliod, Sun-Crowned with too little devotion enters as a noncreature
/// permanent, so it isn't exiled. Centaur Courser is.
#[test]
fn containment_priest_lets_neoform_put_an_undevoted_god() {
    for (name, expected, held) in [
        ("Heliod, Sun-Crowned", Zone::Battlefield, plus_one(1)),
        ("Centaur Courser", Zone::Exile, HashMap::new()),
    ] {
        let mut scenario = table();
        let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
        card(&mut scenario, "Containment Priest", Zone::Battlefield);
        let neoform = add_neoform(&mut scenario);
        let found = card(&mut scenario, name, Zone::Library);
        let mut runner = scenario.build();
        cast_neoform(&mut runner, neoform, bears);
        finish_search(&mut runner, found, Some(found));
        assert_eq!(zone(&runner, found), expected, "{name}");
        assert_eq!(counters(&runner, found), held, "{name}");
        assert!(!is_creature(&runner, found) || expected == Zone::Exile);
    }
}

/// CR 616.1e + CR 616.1f: Arixmethes with slumber counters is a land and not a creature, so
/// Renata's counter applies only if P0 chooses it before Arixmethes's own.
#[test]
fn arixmethes_gets_renatas_counter_only_if_it_is_chosen_first() {
    let slumber = CounterType::Generic("slumber".to_string());
    for renata_first in [false, true] {
        let mut scenario = table();
        let renata = card(
            &mut scenario,
            "Renata, Called to the Hunt",
            Zone::Battlefield,
        );
        let arixmethes = card(&mut scenario, "Arixmethes, Slumbering Isle", Zone::Hand);
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::Green, ManaType::Green]);
        fund(&mut runner, &[ManaType::Blue, ManaType::Blue]);
        runner.cast(arixmethes).commit();
        pass_until_prompt(&mut runner);
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected the order: {:?}", runner.state().waiting_for);
        };
        assert_eq!(candidates.len(), 2);
        let first = if renata_first { renata } else { arixmethes };
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == first)
            .expect("both effects are offered");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the first effect");
        assert_complete(runner.state());
        assert_eq!(zone(&runner, arixmethes), Zone::Battlefield);
        assert!(!is_creature(&runner, arixmethes));
        let mut expected = HashMap::from([(slumber.clone(), 5)]);
        if renata_first {
            expected.extend(plus_one(1));
        }
        assert_eq!(counters(&runner, arixmethes), expected);
    }
}

/// CR 614.12 + CR 616.1e: once Painter's Servant's color is chosen it enters with that color, so
/// Curator Beastie's counters for colorless creatures apply only if P0 chooses them first.
#[test]
fn painters_servant_gets_curator_beasties_counters_only_if_they_are_chosen_first() {
    for beastie_first in [false, true] {
        let mut scenario = table();
        let beastie = card(&mut scenario, "Curator Beastie", Zone::Battlefield);
        let servant = card(&mut scenario, "Painter's Servant", Zone::Hand);
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::Blue; 2]);
        runner.cast(servant).commit();
        pass_until_prompt(&mut runner);
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected the order: {:?}", runner.state().waiting_for);
        };
        assert_eq!(candidates.len(), 2);
        let first = if beastie_first { beastie } else { servant };
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == first)
            .expect("both effects are offered");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the first effect");
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ));
        runner
            .act(GameAction::ChooseOption {
                choice: "Blue".to_string(),
            })
            .expect("choose the color");
        assert_complete(runner.state());
        assert_eq!(zone(&runner, servant), Zone::Battlefield);
        assert!(runner.state().objects[&servant]
            .color
            .contains(&ManaColor::Blue));
        let expected = if beastie_first {
            plus_one(2)
        } else {
            HashMap::new()
        };
        assert_eq!(counters(&runner, servant), expected);
    }
}

/// Bramblewood Paragon's counter makes Elvish Warrior an artifact under The Flesh Is Weak, so
/// P1's Manglehorn taps it as it enters.
#[test]
fn manglehorn_taps_the_warrior_that_its_entry_counter_makes_an_artifact() {
    for paragon in [false, true] {
        let mut scenario = table();
        scenario.add_enchantment_from_oracle(P0, "The Flesh Is Weak", FLESH_IS_WEAK);
        scenario
            .add_creature(P1, "Manglehorn", 2, 2)
            .from_oracle_text(MANGLEHORN);
        if paragon {
            card(&mut scenario, "Bramblewood Paragon", Zone::Battlefield);
        }
        let warrior = card(&mut scenario, "Elvish Warrior", Zone::Hand);
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::Green; 2]);
        runner.cast(warrior).resolve();
        assert_eq!(zone(&runner, warrior), Zone::Battlefield);
        let expected = if paragon { plus_one(1) } else { HashMap::new() };
        assert_eq!(counters(&runner, warrior), expected);
        assert_eq!(runner.state().objects[&warrior].tapped, paragon);
    }
}

/// CR 601.2h: six untapped Officers can't pay the cost. CR 701.23b: P0 may fail to
/// find the Spacecraft, and still shuffles.
#[test]
fn picard_needs_seven_untapped_officers_and_may_find_nothing() {
    let mut scenario = table();
    let picard = add_picard(&mut scenario);
    let mut officers = add_officers(&mut scenario, P0, 6);
    let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
    let mut runner = scenario.build();
    let seventh = officers[0];
    officers.push(picard);

    let set_tapped = |runner: &mut GameRunner, tapped| {
        let objects = &mut runner.state_mut().objects;
        objects.get_mut(&seventh).unwrap().tapped = tapped;
    };
    set_tapped(&mut runner, true);
    assert!(runner.act(begin_activation(picard)).is_err());
    set_tapped(&mut runner, false);
    runner.activate(picard, 0).pay_with(&officers).resolve();

    let before = runner.state().battlefield.len();
    finish_search(&mut runner, seedship, None);
    assert_eq!(runner.state().battlefield.len(), before);
    assert_eq!(zone(&runner, seedship), Zone::Library);
}

/// CR 601.2i + CR 603.3: the trigger resolves before the spell that caused it. A
/// Spacecraft spell need not be a creature spell, and another artifact is neither.
#[test]
fn picard_makes_an_officer_for_creature_and_spacecraft_spells() {
    let mut scenario = table();
    add_picard(&mut scenario);
    let spells = [
        ("Grizzly Bears", 1),
        ("Exploration Broodship", 2),
        ("Sol Ring", 2),
    ]
    .map(|(name, officers)| (card(&mut scenario, name, Zone::Hand), officers));
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::Green; 4]);
    for (spell, officers) in spells {
        let had = tokens(&runner).len();
        runner.cast(spell).commit();
        assert_eq!(runner.state().stack.len(), 1 + officers - had);
        if officers > had {
            runner.resolve_top();
        }
        assert_eq!(tokens(&runner).len(), officers);
        assert_eq!(zone(&runner, spell), Zone::Stack);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, spell), Zone::Battlefield);
    }
    for token in tokens(&runner) {
        let object = &runner.state().objects[&token];
        assert_eq!(object.color, [ManaColor::Red]);
        assert_eq!(object.card_types.core_types, [CoreType::Creature]);
        assert_eq!(object.card_types.subtypes, ["Officer"]);
        // 1/1, and +1/+1 from Picard.
        assert_eq!(power_toughness(&runner, token), (Some(2), Some(2)));
    }
}

fn add_neoform(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Neoform", false, NEOFORM)
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{U}"))
        .id()
}

fn cast_neoform(runner: &mut GameRunner, neoform: ObjectId, sacrifice: ObjectId) {
    fund(runner, &[ManaType::Green, ManaType::Blue]);
    runner.cast(neoform).sacrifice_with(&[sacrifice]).commit();
}

/// The search reads the sacrificed Grizzly Bears (mana value 2), not Hill Giant (4).
/// Fertilid's own two counters and Neoform's one are added together.
#[test]
fn neoform_adds_a_counter_to_the_creature_it_finds() {
    for (name, expected, size) in [("Centaur Courser", 1, 4), ("Fertilid", 3, 3)] {
        let mut scenario = table();
        let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
        let giant = card(&mut scenario, "Hill Giant", Zone::Battlefield);
        let neoform = add_neoform(&mut scenario);
        let found = card(&mut scenario, name, Zone::Library);
        // Mana values 4 and 5.
        card(&mut scenario, "Giant Spider", Zone::Library);
        card(&mut scenario, "Air Elemental", Zone::Library);
        let mut runner = scenario.build();
        cast_neoform(&mut runner, neoform, bears);
        assert_eq!(zone(&runner, bears), Zone::Graveyard);
        finish_search(&mut runner, found, Some(found));
        assert_eq!(zone(&runner, found), Zone::Battlefield);
        assert_eq!(counters(&runner, found), plus_one(expected), "{name}");
        assert_eq!(power_toughness(&runner, found), (Some(size), Some(size)));
        assert_eq!(zone(&runner, giant), Zone::Battlefield);
    }
}

/// CR 202.3a: a Soldier token from Raise the Alarm has no mana cost, so its mana
/// value is 0 and Neoform finds a creature with mana value 1.
#[test]
fn neoform_reads_a_sacrificed_token_as_mana_value_zero() {
    let mut scenario = table();
    let alarm = card(&mut scenario, "Raise the Alarm", Zone::Hand);
    let neoform = add_neoform(&mut scenario);
    let elves = card(&mut scenario, "Llanowar Elves", Zone::Library);
    card(&mut scenario, "Grizzly Bears", Zone::Library);
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::White; 2]);
    runner.cast(alarm).resolve();
    let soldier = tokens(&runner)[0];
    cast_neoform(&mut runner, neoform, soldier);
    finish_search(&mut runner, elves, Some(elves));
    assert_eq!(zone(&runner, elves), Zone::Battlefield);
    assert_eq!(counters(&runner, elves), plus_one(1));
    assert_eq!(power_toughness(&runner, elves), (Some(2), Some(2)));
}

/// Map the Wastes puts its counter on a creature in a later sentence (bolster), not
/// on the land it finds.
#[test]
fn map_the_wastes_bolsters_the_creature_and_not_the_land() {
    let mut scenario = table();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let map = scenario
        .add_spell_to_hand_from_oracle(P0, "Map the Wastes", false, MAP_THE_WASTES)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id();
    let forest = card(&mut scenario, "Forest", Zone::Library);
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::Green; 3]);
    runner.cast(map).commit();
    finish_search(&mut runner, forest, Some(forest));
    assert_eq!(zone(&runner, forest), Zone::Battlefield);
    assert!(runner.state().objects[&forest].tapped);
    assert_eq!(counters(&runner, forest), HashMap::new());
    assert_eq!(counters(&runner, bears), plus_one(1));
}

/// Yisan's counters are on himself and only set the mana value to find.
#[test]
fn yisan_adds_no_counter() {
    let mut scenario = table();
    let yisan = scenario
        .add_creature(P0, "Yisan, the Wanderer Bard", 2, 3)
        .as_legendary()
        .with_subtypes(vec!["Human", "Rogue", "Bard"])
        .from_oracle_text(YISAN)
        .id();
    let elves = card(&mut scenario, "Llanowar Elves", Zone::Library);
    card(&mut scenario, "Grizzly Bears", Zone::Library);
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::Green; 3]);
    runner.activate(yisan, 0).resolve();
    finish_search(&mut runner, elves, Some(elves));
    assert_eq!(zone(&runner, elves), Zone::Battlefield);
    assert_eq!(counters(&runner, elves), HashMap::new());
}

/// Both cards are supported: nothing unparsed, no parser warning, no census row.
#[test]
fn picard_and_neoform_are_released() {
    for (key, value) in [
        (
            "captain jean-luc picard",
            serde_json::json!({
                "name": "Captain Jean-Luc Picard",
                "text": PICARD,
                "type": "Legendary Creature — Human Officer",
                "types": ["Creature"],
                "subtypes": ["Human", "Officer"],
                "supertypes": ["Legendary"],
                "manaCost": "{2}{W}",
                "manaValue": 3.0,
                "power": "2",
                "toughness": "3",
                "colors": ["W"],
                "colorIdentity": ["W"],
                "layout": "normal",
                "identifiers": {},
            }),
        ),
        (
            "neoform",
            serde_json::json!({
                "name": "Neoform",
                "text": NEOFORM,
                "type": "Sorcery",
                "types": ["Sorcery"],
                "subtypes": [],
                "supertypes": [],
                "manaCost": "{G}{U}",
                "manaValue": 2.0,
                "colors": ["G", "U"],
                "colorIdentity": ["G", "U"],
                "layout": "normal",
                "identifiers": {},
            }),
        ),
    ] {
        let atomic: AtomicCard = serde_json::from_value(value).expect("AtomicCard");
        let mut face = build_oracle_face(&atomic, None);
        let census = ConfirmedMisparses::committed();
        assert_eq!(census.class_of(key), None, "{key}");
        census.stamp_all([(key, &mut face)]);
        assert_eq!(card_face_gaps(&face), Vec::<String>::new(), "{key}");
        assert!(
            face.parse_warnings.is_empty(),
            "{key}: {:?}",
            face.parse_warnings
        );
    }
}
