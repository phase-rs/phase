//! Another permanent's "enters" replacement reads the entering card as it would exist on the
//! battlefield (CR 614.12): the effects of the card's own static abilities apply, and for riot
//! or unleash that another permanent gives, so do other type effects and the player the card
//! enters under. Official rulings are quoted at each test.

use crate::support::shared_card_db;
use engine::game::filter::{
    battlefield_entry_projection_builds, reset_battlefield_entry_projection_builds,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const HELIOD: &str = "Heliod, Sun-Crowned";
/// A creature whose mana cost has one white symbol.
const LIONS: &str = "Savannah Lions";
const RIOT_SOURCES: [&str; 2] = ["Rhythm of the Wild", "Uncivil Unrest"];

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, shared_card_db().expect("card fixture"))
}

/// P0's main phase, with enough mana.
fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
    .collect();
    s.with_mana_pool(P0, mana);
    s
}

fn build(s: GameScenario) -> GameRunner {
    let mut r = s.build();
    r.state_mut().all_creature_types = ["Bear", "Dog", "Spider"].map(str::to_string).to_vec();
    r
}

/// Takes the +1/+1 counter at each riot or unleash choice, then returns the number of +1/+1
/// counters on `id`, which is on the battlefield.
fn counters(r: &mut GameRunner, id: ObjectId) -> u32 {
    while matches!(r.state().waiting_for, WaitingFor::ReplacementChoice { .. }) {
        r.act(GameAction::ChooseReplacement { index: 0 })
            .expect("take the counter");
        r.advance_until_stack_empty();
    }
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&id].zone, Zone::Battlefield);
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn cast(r: &mut GameRunner, id: ObjectId) -> u32 {
    r.cast(id).resolve();
    counters(r, id)
}

/// Containment Priest: "if a creature card wasn't cast and is entering the battlefield as a
/// noncreature permanent (for example, Heliod, Sun-Crowned with insufficient devotion), it won't
/// be exiled." Heliod: "the mana symbols in its mana cost won't be counted", so the Priest's white
/// symbol and three others are not enough. Grist: "Once it enters the battlefield, it is no longer a creature".
#[test]
fn containment_priest_leaves_a_card_that_enters_as_a_noncreature() {
    for (name, lions, expected) in [
        (HELIOD, 0, Zone::Battlefield),
        (HELIOD, 3, Zone::Battlefield),
        (HELIOD, 4, Zone::Exile),
        ("Grist, the Hunger Tide", 0, Zone::Battlefield),
        ("Grizzly Bears", 0, Zone::Exile),
    ] {
        let mut s = table();
        for _ in 0..lions {
            card(&mut s, P0, LIONS, Zone::Battlefield);
        }
        card(&mut s, P0, "Containment Priest", Zone::Battlefield);
        let entrant = card(&mut s, P0, name, Zone::Graveyard);
        let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
        let mut r = build(s);
        r.cast(reanimate).target_object(entrant).resolve();
        let zone = r.state().objects[&entrant].zone;
        assert_eq!(zone, expected, "{name}, {lions} Lions");
    }
}

/// Heliod: "your devotion to its color will determine whether any replacement effects that
/// affect creatures entering the battlefield apply to that God." Copy Enchantment entering as
/// Heliod has the same ability.
#[test]
fn renata_adds_a_counter_only_when_heliod_enters_as_a_creature() {
    for (lions, expected) in [(0, 0), (4, 0), (5, 1)] {
        let mut s = table();
        for _ in 0..lions {
            card(&mut s, P0, LIONS, Zone::Battlefield);
        }
        card(&mut s, P0, "Renata, Called to the Hunt", Zone::Battlefield);
        let heliod = card(&mut s, P0, HELIOD, Zone::Hand);
        let mut r = build(s);
        assert_eq!(cast(&mut r, heliod), expected, "{lions} Lions");
    }
    // The original Heliod adds one white symbol.
    for (lions, expected) in [(0, 0), (4, 1)] {
        let mut s = table();
        let heliod = card(&mut s, P0, HELIOD, Zone::Battlefield);
        for _ in 0..lions {
            card(&mut s, P0, LIONS, Zone::Battlefield);
        }
        card(&mut s, P0, "Renata, Called to the Hunt", Zone::Battlefield);
        let copy = card(&mut s, P0, "Copy Enchantment", Zone::Hand);
        let mut r = build(s);
        r.cast(copy).resolve();
        for answer in [
            GameAction::ChooseReplacement { index: 0 },
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(heliod)),
            },
            // The legend rule (CR 704.5j) leaves the copy.
            GameAction::ChooseLegend { keep: copy },
        ] {
            r.act(answer).expect("copy Heliod");
        }
        r.advance_until_stack_empty();
        let got = counters(&mut r, copy);
        assert_eq!(r.state().objects[&copy].name, HELIOD);
        assert_eq!(got, expected, "copy, {lions} Lions");
    }
}

/// Rhythm of the Wild: "A noncreature card that happens to be entering the battlefield as a
/// creature will have riot (for example, Rusted Relic while you control three other artifacts).
/// Similarly, a creature card entering the battlefield as a noncreature permanent won't".
#[test]
fn riot_reads_the_type_the_card_enters_with() {
    let nothing: &[&str] = &[];
    for (others, name, expected) in [
        (&["Ornithopter"; 2][..], "Rusted Relic", 0),
        (&["Ornithopter"; 3][..], "Rusted Relic", 1),
        (&[LIONS; 4][..], HELIOD, 0),
        (&[LIONS; 5][..], HELIOD, 1),
        (nothing, "Sol Ring", 0),
        (&["March of the Machines"][..], "Sol Ring", 1),
    ] {
        for source in RIOT_SOURCES {
            let mut s = table();
            for other in others {
                card(&mut s, P0, other, Zone::Battlefield);
            }
            card(&mut s, P0, source, Zone::Battlefield);
            let entrant = card(&mut s, P0, name, Zone::Hand);
            let mut r = build(s);
            let got = cast(&mut r, entrant);
            assert_eq!(got, expected, "{source}, {name} with {others:?}");
        }
    }
}

/// Spider-Punk ("Other Spiders you control have riot") and Tesak ("Other Dogs you control have
/// unleash") see the type Xenograft gives.
#[test]
fn xenograft_makes_a_bear_count_for_riot_and_unleash() {
    for (source, named, expected) in [
        ("Spider-Punk", "Spider", 1),
        ("Spider-Punk", "Dog", 0),
        ("Tesak, Judith's Hellhound", "Dog", 1),
        ("Tesak, Judith's Hellhound", "Spider", 0),
    ] {
        let mut s = table();
        let [source_id, xenograft, bear] =
            [source, "Xenograft", "Runeclaw Bear"].map(|name| card(&mut s, P0, name, Zone::Hand));
        let mut r = build(s);
        cast(&mut r, source_id);
        r.cast(xenograft).choose_option(named).resolve();
        assert_eq!(cast(&mut r, bear), expected, "{source}, {named}");
    }
}

/// CR 110.2a: P0 returns P1's creature, so it enters under P0's control and only P0's riot
/// applies. An entry no effect can change builds no projected board.
#[test]
fn riot_belongs_to_the_player_the_creature_enters_under() {
    for source in RIOT_SOURCES {
        for (controller, expected) in [(P0, 1), (P1, 0)] {
            let mut s = table();
            card(&mut s, controller, source, Zone::Battlefield);
            let bears = card(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
            let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
            let mut r = build(s);
            reset_battlefield_entry_projection_builds();
            r.cast(reanimate).target_object(bears).resolve();
            let got = counters(&mut r, bears);
            assert_eq!(got, expected, "{source} of {controller:?}");
            assert_eq!(battlefield_entry_projection_builds(), 0, "{source}");
        }
    }
}

/// CR 616.1b: Xantcha, cast by P0, enters under P1, so only P1's effects reach it.
#[test]
fn xantcha_counts_for_the_player_it_enters_under() {
    for source in ["Deanna Troi, Psychic Counsel", "Rhythm of the Wild"] {
        for (controller, expected) in [(P0, 0), (P1, 1)] {
            let mut s = table();
            card(&mut s, controller, source, Zone::Battlefield);
            let xantcha = card(&mut s, P0, "Xantcha, Sleeper Agent", Zone::Hand);
            let mut r = build(s);
            r.cast(xantcha).resolve();
            if source == "Rhythm of the Wild" && controller == P1 {
                assert!(
                    matches!(
                        r.state().waiting_for,
                        WaitingFor::ReplacementChoice { player: P1, .. }
                    ),
                    "P1 chooses for riot: {:?}",
                    r.state().waiting_for
                );
            }
            let got = counters(&mut r, xantcha);
            assert_eq!(got, expected, "{source} of {controller:?}");
            assert_eq!(r.state().objects[&xantcha].controller, P1);
        }
    }
}

/// CR 110.2b: P1 takes the Rusted Relic that P0 casts, so it enters under P1, and P1 makes the
/// choice of P1's Rhythm of the Wild. With P1's three Ornithopters it enters as a creature.
#[test]
fn riot_is_chosen_by_the_player_who_took_the_spell() {
    for (index, expected) in [(0, 1), (1, 0)] {
        let mut s = table();
        s.with_mana_pool(
            P1,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        for name in [
            "Ornithopter",
            "Ornithopter",
            "Ornithopter",
            "Rhythm of the Wild",
        ] {
            card(&mut s, P1, name, Zone::Battlefield);
        }
        let snatch = card(&mut s, P1, "Aethersnatch", Zone::Hand);
        let relic = card(&mut s, P0, "Rusted Relic", Zone::Hand);
        let mut r = build(s);
        r.cast(relic).commit();
        r.act(GameAction::PassPriority).expect("P0 passes");
        r.cast(snatch).target_object(relic).resolve();
        r.advance_until_stack_empty();
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P1, .. }
            ),
            "P1 chooses for riot: {:?}",
            r.state().waiting_for
        );
        r.act(GameAction::ChooseReplacement { index })
            .expect("P1 answers");
        r.advance_until_stack_empty();
        assert_eq!(counters(&mut r, relic), expected, "answer {index}");
        assert_eq!(r.state().objects[&relic].controller, P1);
    }
}

/// Displaced Dinosaurs: P0 returns P1's Ornithopter, so it is "a historic permanent you control"
/// for P0 as it enters (CR 110.2a).
#[test]
fn displaced_dinosaurs_sees_the_player_a_permanent_enters_under() {
    for (controller, expected) in [(P0, 7), (P1, 0)] {
        let mut s = table();
        s.add_creature_from_oracle(
            controller,
            "Displaced Dinosaurs",
            7,
            7,
            "As a historic permanent you control enters, it becomes a 7/7 Dinosaur creature in addition to its other types. (Artifacts, legendaries, and Sagas are historic.)",
        );
        let ornithopter = card(&mut s, P1, "Ornithopter", Zone::Graveyard);
        let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
        let mut r = build(s);
        r.cast(reanimate).target_object(ornithopter).resolve();
        let ornithopter = &r.state().objects[&ornithopter];
        assert_eq!(ornithopter.zone, Zone::Battlefield);
        assert_eq!(
            ornithopter.power(Reader::Outside),
            Some(expected),
            "{controller:?}"
        );
    }
}

/// Land Equilibrium: "it doesn't matter under whose control the land enters." P0 puts their own
/// land onto the battlefield under P1's control, so no opponent put one there.
#[test]
fn land_equilibrium_asks_who_puts_the_land() {
    let mut s = table();
    let equilibrium = card(&mut s, P0, "Land Equilibrium", Zone::Battlefield);
    for player in [P0, P1] {
        card(&mut s, player, "Forest", Zone::Battlefield);
    }
    let land = card(&mut s, P0, "Forest", Zone::Hand);
    let mut r = build(s);
    let request =
        ZoneMoveRequest::effect(land, Zone::Battlefield, equilibrium).under_control_of(P1);
    move_object_for_test(r.state_mut(), request, &mut Vec::new());
    let state = r.state();
    assert_eq!(state.objects[&land].controller, P1);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "no sacrifice: {:?}",
        state.waiting_for
    );
}
