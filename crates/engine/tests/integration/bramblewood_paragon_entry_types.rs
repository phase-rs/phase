//! Bramblewood Paragon, Oona's Blackguard, Slinza, the Spiked Stampede and Bloodspore Thrinax:
//! creatures that enter with additional +1/+1 counters because of another creature.
//!
//! Xenograft ruling (2017-09-29): "if Warrior is the chosen creature type and you control
//! Bramblewood Paragon, a Runeclaw Bear would enter the battlefield with an additional +1/+1
//! counter." Grumgully, Curator Beastie, Containment Priest and Aethersnatch check the same
//! reading of the entering permanent (CR 614.12) for a type that stops a match, for color, for
//! "wasn't cast", and for a stolen spell.

use crate::support::{pass_until_prompt, shared_card_db};
use engine::game::filter::{
    battlefield_entry_projection_builds, reset_battlefield_entry_projection_builds,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Lord, a creature with its type, and the type.
const LORDS: [(&str, &str, &str); 3] = [
    ("Bramblewood Paragon", "Elvish Warrior", "Warrior"),
    ("Oona's Blackguard", "Bane Alley Blackguard", "Rogue"),
    ("Slinza, the Spiked Stampede", "Kalonian Tusker", "Beast"),
];

/// How a card gets onto the battlefield.
#[derive(Clone, Copy)]
enum EntryMode {
    Cast,
    /// Put there from the graveyard by an effect.
    Put,
}

impl EntryMode {
    fn origin(self) -> Zone {
        match self {
            Self::Cast => Zone::Hand,
            Self::Put => Zone::Graveyard,
        }
    }
}

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, shared_card_db().expect("card fixture"))
}

/// P0's main phase, with enough mana for both players.
fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let kinds = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ];
    for player in [P0, P1] {
        let mana = kinds
            .into_iter()
            .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
            .collect();
        s.with_mana_pool(player, mana);
    }
    s
}

fn build(s: GameScenario) -> GameRunner {
    let mut r = s.build();
    r.state_mut().all_creature_types = ["Bear", "Beast", "Human", "Rogue", "Warrior"]
        .map(str::to_string)
        .to_vec();
    r
}

/// The zone `id` ended in, once everything has resolved.
fn settled_zone(r: &GameRunner, id: ObjectId) -> Zone {
    let state = r.state();
    assert!(state.stack.is_empty(), "{:?}", state.stack);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    state.objects[&id].zone
}

/// The +1/+1 counters on the permanent `id`.
fn counters(r: &GameRunner, id: ObjectId) -> u32 {
    assert_eq!(settled_zone(r, id), Zone::Battlefield);
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Casts the creature `id` and counts its +1/+1 counters.
fn cast(r: &mut GameRunner, id: ObjectId) -> u32 {
    r.cast(id).resolve();
    counters(r, id)
}

/// Returns `id` from a graveyard under P0's control and counts its +1/+1 counters.
fn reanimate(r: &mut GameRunner, reanimate: ObjectId, id: ObjectId) -> u32 {
    r.cast(reanimate).target_object(id).resolve();
    assert_eq!(r.state().objects[&id].controller, P0);
    counters(r, id)
}

#[test]
fn a_lord_counts_its_own_type_and_changelings() {
    for (lord, member, _) in LORDS {
        let mut s = table();
        card(&mut s, P0, lord, Zone::Battlefield);
        let [member, bears, changeling] = [member, "Grizzly Bears", "Woodland Changeling"]
            .map(|name| card(&mut s, P0, name, Zone::Hand));
        let mut r = build(s);
        reset_battlefield_entry_projection_builds();
        assert_eq!([member, bears].map(|id| cast(&mut r, id)), [1, 0], "{lord}");
        // No effect here changes a type or color, so neither entry needed a projected board.
        assert_eq!(battlefield_entry_projection_builds(), 0, "{lord}");
        assert_eq!(cast(&mut r, changeling), 1, "{lord}");
    }
}

#[test]
fn two_paragons_each_add_a_counter_to_warrior_tokens() {
    let mut s = table();
    for _ in 0..2 {
        card(&mut s, P0, "Bramblewood Paragon", Zone::Battlefield);
    }
    let secure = card(&mut s, P0, "Secure the Wastes", Zone::Hand);
    let mut r = build(s);
    r.cast(secure).x(2).resolve();
    let state = r.state();
    let tokens: Vec<u32> = state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].is_token)
        .map(|&id| counters(&r, id))
        .collect();
    assert_eq!(tokens, [2, 2]);
}

#[test]
fn a_creature_from_an_opponents_graveyard_counts_for_its_new_controllers_lord() {
    for (lord, member, _) in LORDS {
        let got = [P0, P1].map(|lord_controller| {
            let mut s = table();
            card(&mut s, lord_controller, lord, Zone::Battlefield);
            let member = card(&mut s, P1, member, Zone::Graveyard);
            let spell = card(&mut s, P0, "Reanimate", Zone::Hand);
            reanimate(&mut build(s), spell, member)
        });
        assert_eq!(got, [1, 0], "{lord}");
    }
}

#[test]
fn a_lord_entering_at_the_same_time_adds_no_counter() {
    for (lord, member, _) in LORDS {
        let got = [Zone::Battlefield, Zone::Graveyard].map(|lord_zone| {
            let mut s = table();
            let lord = card(&mut s, P0, lord, lord_zone);
            let member = card(&mut s, P0, member, Zone::Graveyard);
            let call = card(&mut s, P0, "Twilight's Call", Zone::Hand);
            let mut r = build(s);
            r.cast(call).resolve();
            assert_eq!(settled_zone(&r, lord), Zone::Battlefield);
            counters(&r, member)
        });
        assert_eq!(got, [1, 0], "{lord}");
    }
}

/// P0 has `lord` and Xenograft naming `chosen`: counters on Runeclaw Bear when it is cast and
/// when it is returned from the graveyard.
fn bear_with_xenograft(lord: &str, chosen: &str) -> [u32; 2] {
    [EntryMode::Cast, EntryMode::Put].map(|mode| {
        let mut s = table();
        card(&mut s, P0, lord, Zone::Battlefield);
        let xenograft = card(&mut s, P0, "Xenograft", Zone::Hand);
        let bear = card(&mut s, P0, "Runeclaw Bear", mode.origin());
        let spell = card(&mut s, P0, "Reanimate", Zone::Hand);
        let mut r = build(s);
        r.cast(xenograft).choose_option(chosen).resolve();
        assert_eq!(settled_zone(&r, xenograft), Zone::Battlefield);
        match mode {
            EntryMode::Cast => cast(&mut r, bear),
            EntryMode::Put => reanimate(&mut r, spell, bear),
        }
    })
}

#[test]
fn xenograft_makes_a_bear_count_for_the_lord_of_the_chosen_type() {
    let got = LORDS.map(|(lord, _, own)| {
        [own, "Bear"].map(|chosen| (lord, chosen, bear_with_xenograft(lord, chosen)))
    });
    let expected = LORDS.map(|(lord, _, own)| [(lord, own, [1, 1]), (lord, "Bear", [0, 0])]);
    assert_eq!(got, expected);
}

/// Every Paragon reads the same entering creature, so one projected board serves each pass over
/// the replacement effects however many Paragons there are.
#[test]
fn many_paragons_share_the_projected_entrant() {
    let builds = [1u32, 4, 8].map(|lords| {
        let mut s = table();
        for _ in 0..lords {
            card(&mut s, P0, "Bramblewood Paragon", Zone::Battlefield);
        }
        let xenograft = card(&mut s, P0, "Xenograft", Zone::Hand);
        let bear = card(&mut s, P0, "Runeclaw Bear", Zone::Hand);
        let mut r = build(s);
        r.cast(xenograft).choose_option("Warrior").resolve();
        reset_battlefield_entry_projection_builds();
        assert_eq!(cast(&mut r, bear), lords);
        battlefield_entry_projection_builds()
    });
    // One pass per applied Paragon. Projecting for every check instead gave [2, 14, 44].
    assert_eq!(builds, [1, 4, 8]);
}

/// "Each other non-Human creature you control": here the added type stops the match.
#[test]
fn xenograft_naming_human_turns_off_grumgullys_counter() {
    let got =
        ["Human", "Warrior"].map(|chosen| bear_with_xenograft("Grumgully, the Generous", chosen));
    assert_eq!(got, [[0, 0], [1, 1]]);
}

/// "Colorless creatures you control": Darkest Hour makes the entering Ornithopter black.
#[test]
fn darkest_hour_turns_off_curator_beasties_counters() {
    let got = [false, true].map(|darkest_hour| {
        let mut s = table();
        card(&mut s, P0, "Curator Beastie", Zone::Battlefield);
        if darkest_hour {
            card(&mut s, P0, "Darkest Hour", Zone::Battlefield);
        }
        let ornithopter = card(&mut s, P0, "Ornithopter", Zone::Hand);
        cast(&mut build(s), ornithopter)
    });
    assert_eq!(got, [2, 0]);
}

/// Containment Priest ruling: a noncreature card that wasn't cast and enters as a creature
/// because of March of the Machines is exiled. A cast one is not.
#[test]
fn containment_priest_exiles_an_animated_sol_ring_only_if_it_was_not_cast() {
    let zone = |march: bool, mode: EntryMode| {
        let mut s = table();
        card(&mut s, P0, "Containment Priest", Zone::Battlefield);
        if march {
            card(&mut s, P0, "March of the Machines", Zone::Battlefield);
        }
        let ring = card(&mut s, P0, "Sol Ring", mode.origin());
        let beacon = card(&mut s, P0, "Beacon of Unrest", Zone::Hand);
        let mut r = build(s);
        match mode {
            EntryMode::Cast => r.cast(ring).resolve(),
            EntryMode::Put => r.cast(beacon).target_object(ring).resolve(),
        };
        settled_zone(&r, ring)
    };
    assert_eq!(zone(true, EntryMode::Cast), Zone::Battlefield, "cast");
    assert_eq!(zone(true, EntryMode::Put), Zone::Exile, "put");
    assert_eq!(
        zone(false, EntryMode::Put),
        Zone::Battlefield,
        "put, not a creature"
    );
}

#[test]
fn a_stolen_bear_counts_for_the_thiefs_paragon_and_xenograft() {
    let mut s = table();
    card(&mut s, P0, "Bramblewood Paragon", Zone::Battlefield);
    let xenograft = card(&mut s, P0, "Xenograft", Zone::Hand);
    let snatch = card(&mut s, P0, "Aethersnatch", Zone::Hand);
    let bear = card(&mut s, P1, "Ashcoat Bear", Zone::Hand);
    let mut r = build(s);
    r.cast(xenograft).choose_option("Warrior").resolve();
    r.act(GameAction::PassPriority).expect("P0 passes");
    r.cast(bear).commit();
    r.act(GameAction::PassPriority).expect("P1 passes");
    r.cast(snatch).target_object(bear).resolve();
    r.advance_until_stack_empty();
    let got = &r.state().objects[&bear];
    assert_eq!((got.owner, got.controller), (P1, P0));
    assert_eq!(counters(&r, bear), 1);
}

/// Kalonian Tusker is 3/3; its extra counter gives it the power 4 that Slinza's trigger needs.
/// CR 603.12: the fight is a second trigger, so its target is chosen only after the payment, and
/// declining to pay asks for no target.
#[test]
fn slinza_fights_when_a_beast_enters_with_its_counter_and_you_pay() {
    let mana = |r: &GameRunner| r.state().players[0].mana_pool.total();
    let fight = |pay: bool| {
        let mut s = table();
        let slinza = card(&mut s, P0, "Slinza, the Spiked Stampede", Zone::Battlefield);
        let tusker = card(&mut s, P0, "Kalonian Tusker", Zone::Hand);
        let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let mut r = build(s);
        drop(r.cast(tusker).commit());
        pass_until_prompt(&mut r);
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{:?}",
            r.state().waiting_for
        );
        let unpaid = mana(&r);
        r.act(GameAction::DecideOptionalEffect { accept: pay })
            .expect("the payment choice is answered");
        pass_until_prompt(&mut r);
        if pay {
            let WaitingFor::TriggerTargetSelection { target_slots, .. } = &r.state().waiting_for
            else {
                panic!("the fight asks for a target: {:?}", r.state().waiting_for);
            };
            assert_eq!(target_slots[0].legal_targets, [TargetRef::Object(giant)]);
            assert_eq!(mana(&r), unpaid - 2, "paid before the target is chosen");
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(giant)),
            })
            .expect("Hill Giant is a legal target");
            pass_until_prompt(&mut r);
        } else {
            assert_eq!(mana(&r), unpaid);
        }
        assert_eq!(counters(&r, tusker), 1);
        (
            settled_zone(&r, giant),
            r.state().objects[&slinza].damage_marked(Reader::Outside),
        )
    };
    assert_eq!(fight(true), (Zone::Graveyard, 3));
    assert_eq!(fight(false), (Zone::Battlefield, 0));
}

#[test]
fn thrinax_gives_as_many_counters_as_it_has() {
    for own in [0, 2] {
        let mut s = table();
        let thrinax = card(&mut s, P0, "Bloodspore Thrinax", Zone::Battlefield);
        s.with_counter(thrinax, CounterType::Plus1Plus1, own);
        let mine = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let theirs = card(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
        let spell = card(&mut s, P0, "Reanimate", Zone::Hand);
        let mut r = build(s);
        assert_eq!(cast(&mut r, mine), own);
        assert_eq!(reanimate(&mut r, spell, theirs), own);
    }
}
