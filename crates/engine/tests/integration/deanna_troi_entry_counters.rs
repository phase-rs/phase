//! Deanna Troi, Psychic Counsel, Thunderous Velocipede and Mysterious Pathlighter: "enters with
//! an additional +1/+1 counter" from another permanent applies to tokens, and reads the entering
//! permanent as it would exist on the battlefield (CR 614.12), as Renata, Called to the Hunt
//! already did.

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DEANNA: &str = "Deanna Troi, Psychic Counsel";
const VELOCIPEDE: &str = "Thunderous Velocipede";

fn card(s: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(P0, name, zone, shared_card_db().expect("card fixture"))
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

/// The +1/+1 counters on the permanent `id`, once everything has resolved.
fn counters(r: &GameRunner, id: ObjectId) -> u32 {
    let state = r.state();
    assert!(state.stack.is_empty(), "{:?}", state.stack);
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

#[test]
fn creature_tokens_get_the_counter() {
    for lords in [&[DEANNA][..], &[VELOCIPEDE], &[DEANNA, VELOCIPEDE]] {
        let mut s = table();
        for lord in lords {
            card(&mut s, lord, Zone::Battlefield);
        }
        let secure = card(&mut s, "Secure the Wastes", Zone::Hand);
        let mut r = s.build();
        r.cast(secure).x(2).resolve();
        let tokens: Vec<usize> = r
            .state()
            .battlefield
            .iter()
            .filter(|id| r.state().objects[id].is_token)
            .map(|&id| counters(&r, id) as usize)
            .collect();
        assert_eq!(tokens, [lords.len(); 2], "{lords:?}");
    }
}

/// March of the Machines makes an entering Sol Ring a creature.
#[test]
fn an_artifact_that_enters_as_a_creature_gets_the_counter() {
    for lord in [DEANNA, VELOCIPEDE] {
        for (march, expected) in [(false, 0), (true, 1)] {
            let mut s = table();
            card(&mut s, lord, Zone::Battlefield);
            if march {
                card(&mut s, "March of the Machines", Zone::Battlefield);
            }
            let ring = card(&mut s, "Sol Ring", Zone::Hand);
            let mut r = s.build();
            r.cast(ring).resolve();
            assert_eq!(counters(&r, ring), expected, "{lord}, March: {march}");
        }
    }
}

/// CR 712.11a: Opalescence makes The Great Synthesis, Jin-Gitaxias's back face, a creature as it
/// enters transformed.
#[test]
fn an_enchantment_that_enters_transformed_as_a_creature_gets_the_counter() {
    let got = [false, true].map(|opalescence| {
        let mut s = table();
        card(&mut s, DEANNA, Zone::Battlefield);
        if opalescence {
            card(&mut s, "Opalescence", Zone::Battlefield);
        }
        let jin = card(&mut s, "Jin-Gitaxias", Zone::Battlefield);
        for zone in [Zone::Hand, Zone::Library] {
            for _ in 0..7 {
                card(&mut s, "Forest", zone);
            }
        }
        let mut r = s.build();
        r.activate(jin, 0).resolve();
        assert_eq!(r.state().objects[&jin].name, "The Great Synthesis");
        counters(&r, jin)
    });
    assert_eq!(got, [0, 1]);
}

/// CR 202.3e: Walking Ballista cast for X = 3 has mana value 6 as a spell and 0 as a permanent,
/// so Velocipede adds one counter to its three. Serra Angel's five is above the bound.
#[test]
fn velocipede_reads_the_mana_value_of_the_permanent() {
    let mut s = table();
    card(&mut s, VELOCIPEDE, Zone::Battlefield);
    let ballista = card(&mut s, "Walking Ballista", Zone::Hand);
    let [bears, angel] =
        ["Grizzly Bears", "Serra Angel"].map(|name| card(&mut s, name, Zone::Hand));
    let mut r = s.build();
    r.cast(ballista).x(3).resolve();
    r.cast(bears).resolve();
    r.cast(angel).resolve();
    let got = [ballista, bears, angel].map(|id| counters(&r, id));
    assert_eq!(got, [4, 1, 3]);
}

/// "Each creature you control that has an Adventure": Bonecrusher Giant has one. Known gap, not
/// covered here: a token copy of it should have one too (CR 716.2b), but the copy doesn't carry
/// the Adventure.
#[test]
fn pathlighter_counts_only_a_creature_with_an_adventure() {
    let mut s = table();
    s.add_creature_from_oracle(
        P0,
        "Mysterious Pathlighter",
        2,
        2,
        "Flying\nEach creature you control that has an Adventure enters with an additional +1/+1 counter on it. (It doesn't need to have gone on the adventure first.)",
    );
    let [giant, bears] =
        ["Bonecrusher Giant", "Grizzly Bears"].map(|name| card(&mut s, name, Zone::Hand));
    let mut r = s.build();
    r.cast(giant).adventure_face(true).resolve();
    r.cast(bears).resolve();
    assert_eq!([giant, bears].map(|id| counters(&r, id)), [1, 0]);
}
