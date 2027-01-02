//! CR 122.6: a library search that puts the found card onto the battlefield "with
//! N counters on it" gives that card those counters as it enters. Captain Jean-Luc
//! Picard finds a Spacecraft with seven charge counters, and Neoform a creature with
//! an additional +1/+1 counter. Both printed clauses used to lose their counters.

use std::collections::HashMap;

use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_gaps;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    CastPaymentMode, PayCostKind, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
    ZoneDeparture,
};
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
    add_picard_for(scenario, P0)
}

fn add_picard_for(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Captain Jean-Luc Picard", 2, 3)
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

fn battlefield_entries(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == id
            )
        })
        .count()
}

/// CR 614.12 + CR 722.2b: the charge counters make the Seedship a creature only once it is on the
/// battlefield, so as it would enter it isn't one and P1's Containment Priest doesn't exile it.
/// Whitemane Lion, cast six times and returned each time, makes the Officers.
#[test]
fn containment_priest_lets_in_the_spacecraft_that_picards_counters_make_a_creature() {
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
        assert_eq!(battlefield_entries(&events, seedship), 1);
        assert_eq!(zone(&runner, seedship), Zone::Battlefield);
        assert_eq!(counters(&runner, seedship), charge(7));
        assert!(is_creature(&runner, seedship));
    }
}

/// CR 614.12 + CR 306.5b: the same timing for a planeswalker's own counters. Kaito, Bane of
/// Nightmares is a creature during his controller's turn while he has loyalty counters, and he
/// has none yet as Containment Priest reads him, so ninjutsu puts him onto the battlefield.
#[test]
fn containment_priest_lets_ninjutsu_put_kaito() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let kaito = card(&mut scenario, "Kaito, Bane of Nightmares", Zone::Hand);
    let db = shared_card_db().expect("printed fixture");
    let priest = scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("attack with Grizzly Bears");
    runner.pass_both_players();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));
    runner.declare_blockers(&[]).expect("no blocks");
    fund(
        &mut runner,
        &[ManaType::Blue, ManaType::Black, ManaType::Colorless],
    );
    runner
        .act(GameAction::ActivateNinjutsu {
            ninjutsu_object_id: kaito,
            creature_to_return: bears,
        })
        .expect("ninjutsu");
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, bears), Zone::Hand);
    assert_eq!(zone(&runner, priest), Zone::Battlefield);
    assert_eq!(zone(&runner, kaito), Zone::Battlefield);
    assert_eq!(
        counters(&runner, kaito),
        HashMap::from([(CounterType::Loyalty, 4)])
    );
    assert!(is_creature(&runner, kaito));
}

/// Containment Priest ruling (2021-03-19): Heliod, Sun-Crowned with too little devotion enters as
/// a noncreature permanent, so he isn't exiled. God ruling (2020-01-24): his own mana cost isn't
/// counted yet, so with devotion four he is let in, and his own {W} then makes him a creature.
#[test]
fn containment_priest_reads_the_cards_neoform_puts_before_they_enter() {
    const PRAYER: &str = "Orim's Prayer";
    for (sacrificed, others, name, enters, creature) in [
        ("Grizzly Bears", &[][..], "Heliod, Sun-Crowned", true, false),
        (
            "Grizzly Bears",
            &[PRAYER, PRAYER],
            "Heliod, Sun-Crowned",
            true,
            true,
        ),
        (
            "Grizzly Bears",
            &[PRAYER, PRAYER, "Honor of the Pure"],
            "Heliod, Sun-Crowned",
            false,
            true,
        ),
        ("Grizzly Bears", &[], "Centaur Courser", false, true),
    ] {
        let mut scenario = table();
        let sacrificed = card(&mut scenario, sacrificed, Zone::Battlefield);
        for other in others {
            card(&mut scenario, other, Zone::Battlefield);
        }
        let db = shared_card_db().expect("printed fixture");
        scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
        let neoform = add_neoform(&mut scenario);
        let found = card(&mut scenario, name, Zone::Library);
        let mut runner = scenario.build();
        cast_neoform(&mut runner, neoform, sacrificed);
        finish_search(&mut runner, found, Some(found));
        let (expected, held) = if enters {
            (Zone::Battlefield, plus_one(1))
        } else {
            (Zone::Exile, HashMap::new())
        };
        assert_eq!(zone(&runner, found), expected, "{name}, {others:?}");
        assert_eq!(counters(&runner, found), held, "{name}, {others:?}");
        assert_eq!(is_creature(&runner, found), creature, "{name}, {others:?}");
    }
}

/// Arixmethes ruling (2020-08-07): it would enter as a creature, so the Priest exiles it, even
/// when P0 applies its own "enters tapped with five slumber counters" first (CR 616.1f).
#[test]
fn containment_priest_exiles_arixmethes_in_either_order() {
    for index in [0, 1] {
        let mut scenario = table();
        let courser = card(&mut scenario, "Centaur Courser", Zone::Battlefield);
        let db = shared_card_db().expect("printed fixture");
        scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
        let neoform = add_neoform(&mut scenario);
        let arixmethes = card(&mut scenario, "Arixmethes, Slumbering Isle", Zone::Library);
        let mut runner = scenario.build();
        cast_neoform(&mut runner, neoform, courser);
        pass_until_prompt(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::SearchChoice { player: P0, .. }
        ));
        runner
            .act(GameAction::SelectCards {
                cards: vec![arixmethes],
            })
            .expect("search choice");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ));
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the first effect");
        assert_complete(runner.state());
        assert_eq!(zone(&runner, arixmethes), Zone::Exile);
        assert_eq!(counters(&runner, arixmethes), HashMap::new());
    }
}

/// CR 614.12: a permanent's own ability can also make it a creature as it would enter. Gideon
/// Blackblade is one only during his controller's turn. Kodama of the East Tree puts P0's on P0's
/// turn, and Containment Priest exiles him; Divine Gambit puts P1's on P0's turn, and he stays.
#[test]
fn containment_priest_exiles_gideon_only_on_his_controllers_turn() {
    for player in [P0, P1] {
        let mut scenario = table();
        let db = shared_card_db().expect("printed fixture");
        card(&mut scenario, "Kodama of the East Tree", Zone::Battlefield);
        let ornithopter = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
        let gideon = scenario.add_real_card(player, "Gideon Blackblade", Zone::Hand, db);
        let courser = card(&mut scenario, "Centaur Courser", Zone::Hand);
        let gambit = card(&mut scenario, "Divine Gambit", Zone::Hand);
        let mut runner = scenario.build();
        if player == P0 {
            fund(&mut runner, &[ManaType::Green; 3]);
            runner.cast(courser).commit();
        } else {
            fund(&mut runner, &[ManaType::White; 2]);
            runner.cast(gambit).target_object(ornithopter).commit();
        }
        pass_until_prompt(&mut runner);
        // Gideon is the only card that fits, so he isn't asked for by name.
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: asked, .. } if *asked == player
            ),
            "expected the offer: {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("put Gideon");
        assert_complete(runner.state());
        let expected = if player == P0 {
            Zone::Exile
        } else {
            Zone::Battlefield
        };
        assert_eq!(zone(&runner, gideon), expected, "{player:?}");
        assert!(!is_creature(&runner, gideon));
    }
}

/// Grist, the Hunger Tide is a creature card anywhere but on the battlefield, so Neoform finds it
/// for mana value three, and as it would enter it isn't one: Containment Priest lets it in.
#[test]
fn containment_priest_lets_neoform_put_grist() {
    let mut scenario = table();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let db = shared_card_db().expect("printed fixture");
    scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
    let neoform = add_neoform(&mut scenario);
    let grist = card(&mut scenario, "Grist, the Hunger Tide", Zone::Library);
    let mut runner = scenario.build();
    cast_neoform(&mut runner, neoform, bears);
    finish_search(&mut runner, grist, Some(grist));
    assert_eq!(zone(&runner, grist), Zone::Battlefield);
    let mut held = plus_one(1);
    held.insert(CounterType::Loyalty, 3);
    assert_eq!(counters(&runner, grist), held);
    assert!(!is_creature(&runner, grist));
}

/// CR 614.12: as it would enter, the Seedship isn't a creature, so Renata, Called to the Hunt
/// gives it no counter, though the seven charge counters make it one on the battlefield.
#[test]
fn renata_adds_no_counter_to_the_spacecraft_picard_finds() {
    let mut scenario = table();
    let picard = add_picard(&mut scenario);
    let mut officers = add_officers(&mut scenario, P0, 6);
    officers.push(picard);
    card(
        &mut scenario,
        "Renata, Called to the Hunt",
        Zone::Battlefield,
    );
    let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
    let mut runner = scenario.build();
    runner.activate(picard, 0).pay_with(&officers).resolve();
    finish_search(&mut runner, seedship, Some(seedship));
    assert_eq!(counters(&runner, seedship), charge(7));
    assert!(is_creature(&runner, seedship));
}

/// CR 113.7a: the ability resolves without its source. Swords to Plowshares exiles Picard while
/// the search waits, and the Seedship still gets seven counters, but no longer his +1/+1.
#[test]
fn picard_gone_before_the_search_still_gives_seven_counters() {
    let mut scenario = table();
    let picard = add_picard(&mut scenario);
    let mut officers = add_officers(&mut scenario, P0, 6);
    officers.push(picard);
    let swords = card(&mut scenario, "Swords to Plowshares", Zone::Hand);
    let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::White]);
    runner.act(begin_activation(picard)).expect("activation");
    runner
        .act(GameAction::SelectCards { cards: officers })
        .expect("tap seven");
    runner.cast(swords).target_object(picard).commit();
    finish_search(&mut runner, seedship, Some(seedship));
    assert_eq!(zone(&runner, picard), Zone::Exile);
    assert_eq!(counters(&runner, seedship), charge(7));
    assert_eq!(power_toughness(&runner, seedship), (Some(4), Some(5)));
}

/// CR 109.5: "you" is the player who activated the ability. P0 takes P1's Picard with Act of
/// Treason and searches P0's library, not that of Picard's owner.
#[test]
fn a_stolen_picard_searches_the_library_of_the_player_who_stole_him() {
    let mut scenario = table();
    let picard = add_picard_for(&mut scenario, P1);
    let mut officers = add_officers(&mut scenario, P0, 6);
    officers.push(picard);
    let treason = card(&mut scenario, "Act of Treason", Zone::Hand);
    let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
    let db = shared_card_db().expect("printed fixture");
    scenario.add_real_card(P1, "Sledge-Class Seedship", Zone::Library, db);
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::Red; 3]);
    runner.cast(treason).target_object(picard).resolve();
    runner.activate(picard, 0).pay_with(&officers).resolve();
    finish_search(&mut runner, seedship, Some(seedship));
    assert_eq!(runner.state().objects[&seedship].controller, P0);
    assert_eq!(counters(&runner, seedship), charge(7));
}

/// CR 707.10: a copy of Neoform has the same sacrificed creature, so both search for mana value
/// three, and both creatures get a counter.
#[test]
fn a_copied_neoform_adds_its_counter_too() {
    let mut scenario = table();
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let neoform = add_neoform(&mut scenario);
    let twincast = card(&mut scenario, "Twincast", Zone::Hand);
    let mut coursers = [
        card(&mut scenario, "Centaur Courser", Zone::Library),
        card(&mut scenario, "Centaur Courser", Zone::Library),
    ];
    coursers.sort_unstable();
    card(&mut scenario, "Hill Giant", Zone::Library);
    let mut runner = scenario.build();
    cast_neoform(&mut runner, neoform, bears);
    fund(&mut runner, &[ManaType::Blue; 2]);
    runner.cast(twincast).target_object(neoform).commit();
    pass_until_prompt(&mut runner);
    let WaitingFor::SearchChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the copy's search: {:?}",
            runner.state().waiting_for
        );
    };
    let mut offered = cards.clone();
    offered.sort_unstable();
    assert_eq!(offered, coursers);
    runner
        .act(GameAction::SelectCards {
            cards: vec![coursers[0]],
        })
        .expect("the copy's search");
    finish_search(&mut runner, coursers[1], Some(coursers[1]));
    for courser in coursers {
        assert_eq!(zone(&runner, courser), Zone::Battlefield);
        assert_eq!(counters(&runner, courser), plus_one(1));
    }
}

/// Arixmethes ruling (2020-08-07): replacement effects that modify how creatures enter see
/// Arixmethes entering as a creature rather than a land. So Renata's counter always applies, no
/// order matters, and P0 isn't asked for one.
#[test]
fn arixmethes_enters_with_renatas_counter_and_its_own() {
    let mut scenario = table();
    card(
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
    assert_complete(runner.state());
    assert_eq!(zone(&runner, arixmethes), Zone::Battlefield);
    let mut expected = plus_one(1);
    expected.insert(CounterType::Generic("slumber".to_string()), 5);
    assert_eq!(counters(&runner, arixmethes), expected);
    let object = &runner.state().objects[&arixmethes];
    assert!(object.tapped);
    assert_eq!(object.card_types.core_types, [CoreType::Land]);
}

/// Cast Painter's Servant and expect the order of its color choice and Curator Beastie's counters.
fn cast_servant_to_the_order(runner: &mut GameRunner, servant: ObjectId) {
    fund(runner, &[ManaType::Blue; 2]);
    runner.cast(servant).commit();
    pass_until_prompt(runner);
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected the order: {:?}", runner.state().waiting_for);
    };
    assert_eq!(candidates.len(), 2);
}

fn choose_first(runner: &mut GameRunner, first: ObjectId) {
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("expected the order: {:?}", runner.state().waiting_for);
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == first)
        .expect("both effects are offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the first effect");
}

fn choose_blue(runner: &mut GameRunner) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ),
        "expected the color: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "Blue".to_string(),
        })
        .expect("choose the color");
}

/// The engine's own save and restore.
fn save_and_restore(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("save is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    GameRunner::from_state(state)
}

/// CR 614.12 + CR 616.1e: once Painter's Servant's color is chosen it enters with that color, so
/// Curator Beastie's counters for colorless creatures apply only if P0 chooses them first. A save
/// made at either prompt goes on the same way.
#[test]
fn painters_servant_gets_curator_beasties_counters_only_if_they_are_chosen_first() {
    for (beastie_first, saved) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut scenario = table();
        let beastie = card(&mut scenario, "Curator Beastie", Zone::Battlefield);
        let servant = card(&mut scenario, "Painter's Servant", Zone::Hand);
        let mut runner = scenario.build();
        cast_servant_to_the_order(&mut runner, servant);
        if saved {
            runner = save_and_restore(&runner);
        }
        choose_first(&mut runner, if beastie_first { beastie } else { servant });
        if saved {
            runner = save_and_restore(&runner);
        }
        choose_blue(&mut runner);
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

/// CR 614.12: no order is asked where Curator Beastie can't apply. The first Servant already makes
/// the second one blue as it would enter, and P1's Beastie only helps P1's creatures.
#[test]
fn painters_servant_asks_no_order_when_curator_beastie_cant_apply() {
    for opposing in [false, true] {
        let mut scenario = table();
        let db = shared_card_db().expect("printed fixture");
        let owner = if opposing { P1 } else { P0 };
        let beastie = scenario.add_real_card(owner, "Curator Beastie", Zone::Battlefield, db);
        let first = card(&mut scenario, "Painter's Servant", Zone::Hand);
        let second = card(&mut scenario, "Painter's Servant", Zone::Hand);
        let mut runner = scenario.build();
        if !opposing {
            cast_servant_to_the_order(&mut runner, first);
            choose_first(&mut runner, beastie);
            choose_blue(&mut runner);
        }
        fund(&mut runner, &[ManaType::Blue; 2]);
        runner.cast(second).commit();
        pass_until_prompt(&mut runner);
        choose_blue(&mut runner);
        assert_complete(runner.state());
        assert_eq!(zone(&runner, second), Zone::Battlefield);
        assert_eq!(counters(&runner, second), HashMap::new());
    }
}

/// CR 708.2a: a manifested Painter's Servant is a colorless 2/2 with no color to choose, so
/// Curator Beastie's counters apply and nothing is asked.
#[test]
fn a_manifested_painters_servant_gets_curator_beasties_counters() {
    let mut scenario = table();
    card(&mut scenario, "Curator Beastie", Zone::Battlefield);
    let summons = card(&mut scenario, "Soul Summons", Zone::Hand);
    let servant = card(&mut scenario, "Painter's Servant", Zone::Library);
    let mut runner = scenario.build();
    fund(&mut runner, &[ManaType::White; 2]);
    runner.cast(summons).commit();
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(zone(&runner, servant), Zone::Battlefield);
    assert!(runner.state().objects[&servant].face_down);
    assert_eq!(counters(&runner, servant), plus_one(2));
}

const P2: PlayerId = PlayerId(2);

/// `leaver` concedes. Returns whether `card` left the game as its owner's (CR 800.4a) rather than
/// being exiled, or `None` if it stayed where it was.
fn concede_mid_entry(runner: &mut GameRunner, leaver: PlayerId, card: ObjectId) -> Option<bool> {
    let events = runner
        .act(GameAction::Concede { player_id: leaver })
        .expect("concede")
        .events;
    let state = runner.state();
    assert!(state.players[usize::from(leaver.0)].is_eliminated);
    let departures: Vec<bool> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Exile,
                record,
                ..
            } if *object_id == card => Some(record.departure == ZoneDeparture::LeftGame),
            _ => None,
        })
        .collect();
    assert!(departures.len() <= 1, "one departure: {departures:?}");
    departures.first().copied()
}

/// The entry is over, and the players who stay pass priority among themselves into later steps.
fn assert_survivors_play_on(runner: &mut GameRunner, gone: PlayerId) {
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(state.pending_replacement.is_none());
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());
    for _ in 0..4 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            panic!("expected priority: {:?}", runner.state().waiting_for);
        };
        assert_ne!(player, gone);
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
}

/// CR 800.4a: P0 leaves a three-player game at the order, at the color or at Picard's search, also
/// after a save and restore. The entering card leaves the game too, and the other two play on.
#[test]
fn a_player_may_concede_at_the_order_the_color_or_the_search() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum At {
        Order,
        Color,
        Search,
    }
    for (at, saved) in [
        (At::Order, false),
        (At::Color, false),
        (At::Search, false),
        (At::Order, true),
        (At::Color, true),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let picard = add_picard(&mut scenario);
        let mut officers = add_officers(&mut scenario, P0, 6);
        officers.push(picard);
        card(&mut scenario, "Curator Beastie", Zone::Battlefield);
        let servant = card(&mut scenario, "Painter's Servant", Zone::Hand);
        let seedship = card(&mut scenario, "Sledge-Class Seedship", Zone::Library);
        let mut runner = scenario.build();
        let (entrant, waits_in) = if at == At::Search {
            runner.activate(picard, 0).pay_with(&officers).resolve();
            pass_until_prompt(&mut runner);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::SearchChoice { player: P0, .. }
            ));
            (seedship, Zone::Library)
        } else {
            cast_servant_to_the_order(&mut runner, servant);
            if at == At::Color {
                choose_first(&mut runner, servant);
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::NamedChoice { player: P0, .. }
                ));
            }
            (servant, Zone::Stack)
        };
        if saved {
            runner = save_and_restore(&runner);
        }
        assert_eq!(zone(&runner, entrant), waits_in, "{at:?}");
        assert_eq!(
            concede_mid_entry(&mut runner, P0, entrant),
            Some(true),
            "{at:?}"
        );
        assert_eq!(zone(&runner, entrant), Zone::Exile, "{at:?}");
        assert_survivors_play_on(&mut runner, P0);
    }
}

/// CR 800.4a: P0 casts P1's Painter's Servant, which Hostage Taker exiled. At the order the card
/// goes with its owner P1, and with P0, who controls the spell, but not with P2.
#[test]
fn another_players_servant_leaves_with_its_owner_or_its_caster() {
    for leaver in [P0, P1, P2] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        let db = shared_card_db().expect("printed fixture");
        let servant = scenario.add_real_card(P1, "Painter's Servant", Zone::Battlefield, db);
        scenario.at_phase(Phase::PreCombatMain);
        let beastie = card(&mut scenario, "Curator Beastie", Zone::Battlefield);
        let taker = card(&mut scenario, "Hostage Taker", Zone::Hand);
        let mut runner = scenario.build();
        fund(
            &mut runner,
            &[
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Black,
            ],
        );
        runner.cast(taker).target_object(servant).resolve();
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, servant), Zone::Exile);
        cast_servant_to_the_order(&mut runner, servant);
        let departure = concede_mid_entry(&mut runner, leaver, servant);
        if leaver == P2 {
            assert_eq!(departure, None);
            choose_first(&mut runner, beastie);
            choose_blue(&mut runner);
            assert_eq!(zone(&runner, servant), Zone::Battlefield);
            assert_eq!(counters(&runner, servant), plus_one(2));
            assert_eq!(runner.state().objects[&servant].controller, P0);
        } else {
            assert_eq!(departure, Some(leaver == P1), "{leaver:?}");
            assert_eq!(zone(&runner, servant), Zone::Exile, "{leaver:?}");
        }
        assert_survivors_play_on(&mut runner, leaver);
    }
}

/// CR 800.4a: P1 takes P0's Painter's Servant with Aethersnatch. If P1 leaves at the color, the
/// effect that gave P1 the spell ends, and P0 finishes the entry. If P0 leaves, so does the card.
#[test]
fn a_taken_servant_returns_to_its_caster_when_the_taker_leaves() {
    for leaver in [P0, P1, P2] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let db = shared_card_db().expect("printed fixture");
        let servant = card(&mut scenario, "Painter's Servant", Zone::Hand);
        let snatch = scenario.add_real_card(P1, "Aethersnatch", Zone::Hand, db);
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 6],
        );
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::Blue; 2]);
        runner.cast(servant).commit();
        runner.act(GameAction::PassPriority).expect("P0 passes");
        runner.cast(snatch).target_object(servant).commit();
        runner.resolve_top();
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("P1 chooses no new targets");
        assert_eq!(runner.state().objects[&servant].controller, P1);
        pass_until_prompt(&mut runner);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&servant].controller, P1);
        let departure = concede_mid_entry(&mut runner, leaver, servant);
        if leaver == P0 {
            assert_eq!(departure, Some(true));
            assert_eq!(zone(&runner, servant), Zone::Exile);
        } else {
            assert_eq!(departure, None, "{leaver:?}");
            let keeps = if leaver == P1 { P0 } else { P1 };
            assert_eq!(runner.state().objects[&servant].controller, keeps);
            runner
                .act(GameAction::ChooseOption {
                    choice: "Blue".to_string(),
                })
                .expect("choose the color");
            assert_eq!(zone(&runner, servant), Zone::Battlefield, "{leaver:?}");
            assert_eq!(runner.state().objects[&servant].controller, keeps);
        }
        assert_survivors_play_on(&mut runner, leaver);
    }
}

/// CR 608.3f + CR 800.4a: Double Major's copy of Painter's Servant waits at its color while the
/// card is still on the stack below it. Both leave with P0.
#[test]
fn a_copied_servant_leaves_with_the_card_it_copies() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let servant = card(&mut scenario, "Painter's Servant", Zone::Hand);
    let major = card(&mut scenario, "Double Major", Zone::Hand);
    let mut runner = scenario.build();
    fund(
        &mut runner,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Green,
            ManaType::Blue,
        ],
    );
    runner.cast(servant).commit();
    runner.cast(major).target_object(servant).commit();
    runner.resolve_top();
    pass_until_prompt(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, .. }
    ));
    assert_eq!(runner.state().stack.len(), 1, "the card waits below");
    let copy = runner
        .state()
        .resolving_stack_entry
        .as_ref()
        .expect("the copy is resolving")
        .id;
    assert_ne!(copy, servant);
    assert_eq!(concede_mid_entry(&mut runner, P0, servant), Some(true));
    assert_eq!(zone(&runner, servant), Zone::Exile);
    let state = runner.state();
    assert!(state
        .objects
        .values()
        .all(|object| !matches!(object.zone, Zone::Stack)));
    assert!(!state.battlefield.contains(&copy));
    assert_survivors_play_on(&mut runner, P0);
}

/// CR 800.4a: the same holds at three other questions: whether and what Clone copies, and the
/// creature type of Metallic Mimic.
#[test]
fn a_permanent_spell_leaves_with_its_owner_at_other_entry_questions() {
    for (name, mana, questions) in [("Clone", 4, 2), ("Metallic Mimic", 2, 1)] {
        for at in 0..questions {
            let mut scenario = GameScenario::new_n_player(3, 7);
            scenario.at_phase(Phase::PreCombatMain);
            let db = shared_card_db().expect("printed fixture");
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
            scenario.add_real_card(P2, "Curator Beastie", Zone::Battlefield, db);
            let spell = card(&mut scenario, name, Zone::Hand);
            let mut runner = scenario.build();
            fund(&mut runner, &vec![ManaType::Blue; mana]);
            runner.cast(spell).commit();
            pass_until_prompt(&mut runner);
            if at == 1 {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("copy a creature");
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::CopyTargetChoice { player: P0, .. }
                ));
            }
            assert!(!matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert_eq!(zone(&runner, spell), Zone::Stack, "{name} {at}");
            assert_eq!(
                concede_mid_entry(&mut runner, P0, spell),
                Some(true),
                "{name} {at}"
            );
            assert_eq!(zone(&runner, spell), Zone::Exile, "{name} {at}");
            assert_survivors_play_on(&mut runner, P0);
        }
    }
}

/// CR 614.12: Bramblewood Paragon's counter makes Elvish Warrior an artifact under The Flesh Is
/// Weak only once it is on the battlefield, so P1's Manglehorn doesn't tap it as it enters.
/// Ornithopter is an artifact without a counter, and enters tapped.
#[test]
fn manglehorn_leaves_untapped_the_warrior_that_its_entry_counter_makes_an_artifact() {
    for (name, held, tapped) in [
        ("Elvish Warrior", plus_one(1), false),
        ("Ornithopter", HashMap::new(), true),
    ] {
        let mut scenario = table();
        scenario.add_enchantment_from_oracle(P0, "The Flesh Is Weak", FLESH_IS_WEAK);
        scenario
            .add_creature(P1, "Manglehorn", 2, 2)
            .from_oracle_text(MANGLEHORN);
        card(&mut scenario, "Bramblewood Paragon", Zone::Battlefield);
        let entrant = card(&mut scenario, name, Zone::Hand);
        let mut runner = scenario.build();
        fund(&mut runner, &[ManaType::Green; 2]);
        runner.cast(entrant).resolve();
        assert_eq!(zone(&runner, entrant), Zone::Battlefield, "{name}");
        assert_eq!(counters(&runner, entrant), held, "{name}");
        let object = &runner.state().objects[&entrant];
        assert!(object.card_types.core_types.contains(&CoreType::Artifact));
        assert_eq!(object.tapped, tapped, "{name}");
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
