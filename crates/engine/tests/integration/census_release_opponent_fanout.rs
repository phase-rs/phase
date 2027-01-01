//! Runtime witnesses for `wrong_player` census rows whose clause is an
//! "each opponent ..." instruction. Three seats, so an instruction that fans out
//! once per opponent cannot hide behind a single opponent.
//!
//! CR 109.5: "you" in these abilities is their controller, not the opponent the
//! instruction is currently being performed for.

use engine::game::casting::can_cast_object_now;
use engine::game::combat::AttackTarget;
use engine::game::game_object::RoomDoor;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// Three seats with libraries and no mana anywhere.
fn bare_table() -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        s.with_library_top(player, &["Top Card", "Second Card"]);
    }
    s
}

fn table() -> GameScenario {
    let mut s = bare_table();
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

/// Resolve everything on the stack. Every offered pick must belong to the player
/// making it (CR 701.21a: a player sacrifices a permanent they control).
fn settle(r: &mut GameRunner) {
    for _ in 0..200 {
        match r.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                for id in cards.iter() {
                    assert_eq!(r.state().objects[id].controller, player);
                }
                let cards = cards.iter().take(count).copied().collect();
                r.act(GameAction::SelectCards { cards })
                    .expect("offered cards are a legal pick");
            }
            WaitingFor::DiscardChoice {
                player,
                cards,
                count,
                ..
            } => {
                for id in cards.iter() {
                    assert_eq!(r.state().objects[id].owner, player);
                }
                let cards = cards.iter().take(count).copied().collect();
                r.act(GameAction::SelectCards { cards })
                    .expect("offered cards are a legal discard");
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                })
                .expect("attack with nothing");
            }
            // The only cost paid with a pick here is Boast's creature
            // sacrifice; the first choice is the caster's other creature.
            WaitingFor::PayCost { choices, .. } => {
                r.act(GameAction::SelectCards {
                    cards: vec![choices[0]],
                })
                .expect("pay the sacrifice cost");
            }
            // The only replacement offered here is Stinkweed Imp's dredge.
            WaitingFor::ReplacementChoice { .. } => {
                r.act(GameAction::ChooseReplacement { index: 0 })
                    .expect("take the dredge replacement");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("stack never settled: {:?}", r.state().waiting_for);
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn lives(r: &GameRunner) -> [i32; 3] {
    [r.life(P0), r.life(P1), r.life(P2)]
}

fn hands(r: &GameRunner) -> [usize; 3] {
    [0, 1, 2].map(|seat| r.state().players[seat].hand.len())
}

fn cast(r: &mut GameRunner, spell: ObjectId) {
    r.cast(spell).resolve();
    settle(r);
}

fn arterial_flow(vampire_controller: PlayerId) -> GameRunner {
    let mut s = table();
    card(
        &mut s,
        vampire_controller,
        "Vampire Nighthawk",
        Zone::Battlefield,
    );
    let flow = card(&mut s, P0, "Arterial Flow", Zone::Hand);
    s.with_cards_in_hand(P0, &["Held A", "Held B"]);
    s.with_cards_in_hand(P1, &["One A", "One B", "One C"]);
    s.with_cards_in_hand(P2, &["Two A", "Two B", "Two C"]);
    let mut r = s.build();
    cast(&mut r, flow);
    r
}

#[test]
fn arterial_flow_drains_each_opponent_and_gains_once_for_the_caster() {
    let r = arterial_flow(P0);
    assert_eq!(hands(&r), [2, 1, 1]);
    assert_eq!(lives(&r), [22, 18, 18]);
}

#[test]
fn arterial_flow_ignores_an_opponents_vampire() {
    let r = arterial_flow(P1);
    assert_eq!(hands(&r), [2, 1, 1]);
    assert_eq!(lives(&r), [20, 20, 20]);
}

fn unholy_annex(demon_controller: Option<PlayerId>) -> GameRunner {
    let mut s = table();
    if let Some(player) = demon_controller {
        card(&mut s, player, "Abyssal Persecutor", Zone::Battlefield);
    }
    let annex = card(&mut s, P0, "Unholy Annex", Zone::Hand);
    let mut r = s.build();
    r.cast(annex).modal_back_face(false).resolve();
    settle(&mut r);
    r.advance_to_end_step();
    settle(&mut r);
    // With a Demon out, the first advance stops at declare attackers.
    if r.state().phase != Phase::End {
        r.advance_to_end_step();
        settle(&mut r);
    }
    assert_eq!(r.state().phase, Phase::End);
    r
}

#[test]
fn unholy_annex_without_a_demon_costs_only_its_controller() {
    let r = unholy_annex(None);
    assert_eq!(hands(&r), [1, 0, 0]);
    assert_eq!(lives(&r), [18, 20, 20]);
}

#[test]
fn unholy_annex_with_a_demon_drains_each_opponent_and_gains_once() {
    let r = unholy_annex(Some(P0));
    assert_eq!(hands(&r), [1, 0, 0]);
    assert_eq!(lives(&r), [22, 18, 18]);
}

#[test]
fn unholy_annex_ignores_an_opponents_demon() {
    let r = unholy_annex(Some(P1));
    assert_eq!(lives(&r), [18, 20, 20]);
}

struct Board {
    mine: ObjectId,
    one_small: ObjectId,
    one_big: ObjectId,
    two_small: ObjectId,
    two_big: ObjectId,
}

/// The opponents' greatest creatures differ, so a maximum taken across the
/// table would spare one opponent's creature.
fn board(s: &mut GameScenario) -> Board {
    Board {
        mine: card(s, P0, "Colossal Dreadmaw", Zone::Battlefield),
        one_small: card(s, P1, "Grizzly Bears", Zone::Battlefield),
        one_big: card(s, P1, "Craw Wurm", Zone::Battlefield),
        two_small: card(s, P2, "Savannah Lions", Zone::Battlefield),
        two_big: card(s, P2, "Hill Giant", Zone::Battlefield),
    }
}

fn assert_each_opponent_lost_the_big_one(r: &GameRunner, b: &Board) {
    assert_eq!(zone(r, b.one_big), Zone::Graveyard);
    assert_eq!(zone(r, b.two_big), Zone::Graveyard);
    assert_eq!(zone(r, b.one_small), Zone::Battlefield);
    assert_eq!(zone(r, b.two_small), Zone::Battlefield);
    assert_eq!(zone(r, b.mine), Zone::Battlefield);
}

#[test]
fn flare_of_malice_takes_each_opponents_own_greatest_mana_value() {
    let mut s = table();
    let mut b = board(&mut s);
    // P1's greatest mana value is a planeswalker. P2's greatest power is a
    // one-mana creature, so it is not P2's greatest mana value.
    let wurm = b.one_big;
    b.one_big = card(&mut s, P1, "Karn Liberated", Zone::Battlefield);
    let dreadnought = card(&mut s, P2, "Phyrexian Dreadnought", Zone::Battlefield);
    let flare = card(&mut s, P0, "Flare of Malice", Zone::Hand);
    let mut r = s.build();
    r.cast(flare).commit();
    // Reach guard: Karn has its loyalty, so only the sacrifice can move it.
    assert_eq!(zone(&r, b.one_big), Zone::Battlefield);
    assert_eq!(
        r.state().objects[&b.one_big].loyalty(Reader::Outside),
        Some(6)
    );
    settle(&mut r);
    assert_each_opponent_lost_the_big_one(&r, &b);
    assert_eq!(zone(&r, wurm), Zone::Battlefield);
    assert_eq!(zone(&r, dreadnought), Zone::Battlefield);
}

/// CR 118.9: the sacrifice is paid rather than the mana cost.
#[test]
fn flare_of_malice_cast_by_sacrificing_a_black_creature_needs_no_mana() {
    let mut s = bare_table();
    let b = board(&mut s);
    let fodder = card(&mut s, P0, "Vampire Nighthawk", Zone::Battlefield);
    let flare = card(&mut s, P0, "Flare of Malice", Zone::Hand);
    let mut r = s.build();
    r.cast(flare)
        .accept_optional()
        .sacrifice_with(&[fodder])
        .resolve();
    settle(&mut r);
    assert_eq!(zone(&r, flare), Zone::Graveyard);
    assert_eq!(zone(&r, fodder), Zone::Graveyard);
    assert_each_opponent_lost_the_big_one(&r, &b);
}

#[test]
fn crackling_doom_takes_each_opponents_own_greatest_power() {
    let mut s = table();
    let mut b = board(&mut s);
    // Lower mana value, higher power than the board's "big" creatures.
    let wurm = b.one_big;
    let giant = b.two_big;
    b.one_big = card(&mut s, P1, "Phyrexian Dreadnought", Zone::Battlefield);
    b.two_big = card(&mut s, P2, "Ball Lightning", Zone::Battlefield);
    let doom = card(&mut s, P0, "Crackling Doom", Zone::Hand);
    let mut r = s.build();
    cast(&mut r, doom);
    assert_eq!(lives(&r), [20, 18, 18]);
    assert_each_opponent_lost_the_big_one(&r, &b);
    assert_eq!(zone(&r, wurm), Zone::Battlefield);
    assert_eq!(zone(&r, giant), Zone::Battlefield);
}

#[test]
fn origin_of_black_widow_makes_each_opponent_sacrifice_their_own() {
    let mut s = table();
    let b = board(&mut s);
    let saga = card(&mut s, P0, "Origin of Black Widow", Zone::Hand);
    let mut r = s.build();
    r.cast(saga).commit();
    let mut picks = Vec::new();
    for _ in 0..200 {
        match r.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                let own = if player == P1 {
                    [b.one_small, b.one_big]
                } else {
                    [b.two_small, b.two_big]
                };
                assert_eq!(count, 1);
                assert_eq!(cards.len(), 2);
                assert!(own.iter().all(|id| cards.contains(id)));
                // Not the first offered, so a default pick cannot pass.
                let pick = cards[1];
                let kept = cards[0];
                picks.push((player, pick, kept));
                r.act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("offered card is a legal pick");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(r.state().stack.is_empty());
    let choosers: Vec<PlayerId> = picks.iter().map(|(player, ..)| *player).collect();
    assert_eq!(choosers, [P1, P2]);
    for (_, pick, kept) in picks {
        assert_eq!(zone(&r, pick), Zone::Graveyard);
        assert_eq!(zone(&r, kept), Zone::Battlefield);
    }
    assert_eq!(zone(&r, b.mine), Zone::Battlefield);
}

/// Pass through the other seats' turns until P0's next precombat main phase,
/// resolving whatever triggers there (CR 715.3c: the Saga's next lore counter).
fn to_my_next_main(r: &mut GameRunner) {
    let start = r.state().turn_number;
    for _ in 0..200 {
        settle(r);
        let state = r.state();
        if state.turn_number > start
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        r.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("never reached the next main phase: {:?}", r.state().phase);
}

fn has_deathtouch(r: &GameRunner, id: ObjectId) -> bool {
    r.state().objects[&id].has_keyword(&Keyword::Deathtouch)
}

#[test]
fn origin_of_black_widow_later_chapters_read_each_players_own_side() {
    let mut s = table();
    let mine = card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield);
    let one = [
        card(&mut s, P1, "Grizzly Bears", Zone::Battlefield),
        card(&mut s, P1, "Craw Wurm", Zone::Battlefield),
    ];
    let two = [
        card(&mut s, P2, "Savannah Lions", Zone::Battlefield),
        card(&mut s, P2, "Hill Giant", Zone::Battlefield),
    ];
    card(&mut s, P0, "Llanowar Elves", Zone::Graveyard);
    card(&mut s, P1, "Llanowar Elves", Zone::Graveyard);
    card(&mut s, P1, "Vampire Nighthawk", Zone::Graveyard);
    card(&mut s, P2, "Shock", Zone::Graveyard);
    let saga = card(&mut s, P0, "Origin of Black Widow", Zone::Hand);
    let mut r = s.build();
    cast(&mut r, saga);
    assert!(!has_deathtouch(&r, mine));

    to_my_next_main(&mut r);
    assert!(has_deathtouch(&r, mine));
    for id in one.into_iter().chain(two) {
        if zone(&r, id) == Zone::Battlefield {
            assert!(!has_deathtouch(&r, id));
        }
    }
    assert_eq!(lives(&r), [20, 20, 20]);

    to_my_next_main(&mut r);
    // Chapter I put one more creature card into each opponent's graveyard:
    // three for P1, one for P2. P0's own creature card costs P0 nothing.
    assert_eq!(lives(&r), [20, 17, 19]);
    // Chapter II's grant ended with the turn it was made.
    assert!(!has_deathtouch(&r, mine));
}

#[test]
fn eradicator_valkyrie_boast_makes_each_opponent_sacrifice_their_own() {
    let mut s = table();
    let b = board(&mut s);
    let valkyrie = card(&mut s, P0, "Eradicator Valkyrie", Zone::Battlefield);
    let mut r = s.build();
    // CR 702.142a: Boast requires the source to have attacked this turn.
    r.state_mut().creatures_attacked_this_turn.insert(valkyrie);
    r.act(GameAction::ActivateAbility {
        source_id: valkyrie,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .expect("activate Boast");
    settle(&mut r);
    let graveyard = |ids: [ObjectId; 2]| {
        ids.iter()
            .filter(|id| zone(&r, **id) == Zone::Graveyard)
            .count()
    };
    assert_eq!(graveyard([b.one_small, b.one_big]), 1);
    assert_eq!(graveyard([b.two_small, b.two_big]), 1);
    // Only the cost's sacrifice comes from the activating player.
    assert_eq!(zone(&r, b.mine), Zone::Graveyard);
    assert_eq!(zone(&r, valkyrie), Zone::Battlefield);
}

#[test]
fn eradicator_valkyrie_boast_takes_a_lone_planeswalker() {
    let mut s = table();
    let mine = card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield);
    let jace = card(&mut s, P1, "Jace Beleren", Zone::Battlefield);
    let two = [
        card(&mut s, P2, "Savannah Lions", Zone::Battlefield),
        card(&mut s, P2, "Hill Giant", Zone::Battlefield),
    ];
    let valkyrie = card(&mut s, P0, "Eradicator Valkyrie", Zone::Battlefield);
    let mut r = s.build();
    // CR 702.142a: Boast requires the source to have attacked this turn.
    r.state_mut().creatures_attacked_this_turn.insert(valkyrie);
    r.act(GameAction::ActivateAbility {
        source_id: valkyrie,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .expect("activate Boast");
    // Reach guard: Jace has its loyalty, so only the sacrifice can move it.
    assert_eq!(zone(&r, jace), Zone::Battlefield);
    assert_eq!(r.state().objects[&jace].loyalty(Reader::Outside), Some(3));
    settle(&mut r);
    assert_eq!(zone(&r, jace), Zone::Graveyard);
    let gone = two
        .iter()
        .filter(|id| zone(&r, **id) == Zone::Graveyard)
        .count();
    assert_eq!(gone, 1);
    assert_eq!(zone(&r, mine), Zone::Graveyard);
    assert_eq!(zone(&r, valkyrie), Zone::Battlefield);
}

#[test]
fn arterial_flow_with_no_vampire_changes_no_life() {
    let mut s = table();
    let flow = card(&mut s, P0, "Arterial Flow", Zone::Hand);
    s.with_cards_in_hand(P1, &["One A", "One B", "One C"]);
    s.with_cards_in_hand(P2, &["Two A", "Two B", "Two C"]);
    let mut r = s.build();
    cast(&mut r, flow);
    assert_eq!(hands(&r), [0, 1, 1]);
    assert_eq!(lives(&r), [20, 20, 20]);
}

fn dawnhand_eulogist(elf_owner: Option<PlayerId>) -> GameRunner {
    let mut s = table();
    if let Some(player) = elf_owner {
        card(&mut s, player, "Llanowar Elves", Zone::Graveyard);
    }
    let eulogist = card(&mut s, P0, "Dawnhand Eulogist", Zone::Hand);
    let mut r = s.build();
    cast(&mut r, eulogist);
    r
}

fn graveyard_size(r: &GameRunner) -> usize {
    r.state().players[0].graveyard.len()
}

#[test]
fn dawnhand_eulogist_without_an_elf_card_changes_no_life() {
    let r = dawnhand_eulogist(None);
    // Reach guard: the enters trigger milled the two library cards.
    assert_eq!(graveyard_size(&r), 2);
    assert_eq!(lives(&r), [20, 20, 20]);
}

#[test]
fn dawnhand_eulogist_with_an_elf_card_drains_each_opponent_once() {
    let r = dawnhand_eulogist(Some(P0));
    assert_eq!(lives(&r), [22, 18, 18]);
}

#[test]
fn dawnhand_eulogist_ignores_an_opponents_elf_card() {
    let r = dawnhand_eulogist(Some(P1));
    assert_eq!(graveyard_size(&r), 2);
    assert_eq!(lives(&r), [20, 20, 20]);
}

#[test]
fn diregraf_scavenger_exiling_a_noncreature_card_changes_no_life() {
    let mut s = table();
    let bolt = card(&mut s, P1, "Shock", Zone::Graveyard);
    let scavenger = card(&mut s, P0, "Diregraf Scavenger", Zone::Hand);
    let mut r = s.build();
    r.cast(scavenger).target_object(bolt).resolve();
    settle(&mut r);
    assert_eq!(zone(&r, bolt), Zone::Exile);
    assert_eq!(lives(&r), [20, 20, 20]);
}

#[test]
fn diregraf_scavenger_exiling_a_creature_card_drains_each_opponent_once() {
    let mut s = table();
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
    let scavenger = card(&mut s, P0, "Diregraf Scavenger", Zone::Hand);
    let mut r = s.build();
    r.cast(scavenger).target_object(bears).resolve();
    settle(&mut r);
    assert_eq!(zone(&r, bears), Zone::Exile);
    assert_eq!(lives(&r), [22, 18, 18]);
}

/// Each opponent is judged by their own hand, so this gate stays per seat.
#[test]
fn tinybones_drains_only_the_empty_handed_opponent() {
    let mut s = table();
    let tinybones = card(&mut s, P0, "Tinybones, Trinket Thief", Zone::Battlefield);
    s.with_cards_in_hand(P2, &["Held"]);
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: tinybones,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .expect("activate the drain");
    settle(&mut r);
    assert_eq!(lives(&r), [20, 10, 20]);
}

/// Activate Vohar's loot and discard `discarded` at the paused choice.
fn vohar_discarding(discarded: &str) -> GameRunner {
    let mut s = table();
    let vohar = card(&mut s, P0, "Vohar, Vodalian Desecrator", Zone::Battlefield);
    let pick = card(&mut s, P0, discarded, Zone::Hand);
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: vohar,
        ability_index: 0,
        payment_mode: Default::default(),
    })
    .expect("activate the loot");
    while matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        && !r.state().stack.is_empty()
    {
        r.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::DiscardChoice { .. }
    ));
    r.act(GameAction::SelectCards { cards: vec![pick] })
        .expect("discard the chosen card");
    settle(&mut r);
    assert_eq!(zone(&r, pick), Zone::Graveyard);
    r
}

#[test]
fn vohar_discarding_a_land_changes_no_life() {
    let r = vohar_discarding("Island");
    assert_eq!(lives(&r), [20, 20, 20]);
}

#[test]
fn vohar_discarding_an_instant_drains_each_opponent_and_gains_once() {
    let r = vohar_discarding("Shock");
    assert_eq!(lives(&r), [21, 19, 19]);
}

/// Dredge pauses the draw, so the gated clause resumes without its parent's
/// sub-walk having checked the condition.
#[test]
fn unholy_annex_resumed_after_dredge_costs_only_its_controller_once() {
    let mut s = table();
    let imp = card(&mut s, P0, "Stinkweed Imp", Zone::Graveyard);
    s.with_library_top(P0, &["Third", "Fourth", "Fifth"]);
    let annex = card(&mut s, P0, "Unholy Annex", Zone::Hand);
    let mut r = s.build();
    r.cast(annex).modal_back_face(false).resolve();
    settle(&mut r);
    r.advance_to_end_step();
    settle(&mut r);
    // Reach guard: the draw was replaced.
    assert_eq!(zone(&r, imp), Zone::Hand);
    assert_eq!(lives(&r), [18, 20, 20]);
}

/// Advance to the caster's end step, attacking with nothing on the way.
fn to_end_step(r: &mut GameRunner) {
    r.advance_to_end_step();
    if r.state().phase != Phase::End {
        settle(r);
        r.advance_to_end_step();
    }
    assert_eq!(r.state().phase, Phase::End);
}

fn activate(r: &mut GameRunner, source: ObjectId, ability_index: usize) {
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: Default::default(),
    })
    .expect("activate the ability");
}

/// Golbez with `artifacts` artifacts, returning `returned` from a graveyard that
/// holds Craw Wurm (power 6) and Grizzly Bears (power 2).
fn golbez(artifacts: usize, returned: &str, expected: [i32; 3]) {
    let mut s = table();
    for _ in 0..artifacts {
        card(&mut s, P0, "Darksteel Relic", Zone::Battlefield);
    }
    card(&mut s, P0, "Golbez, Crystal Collector", Zone::Battlefield);
    let wurm = card(&mut s, P0, "Craw Wurm", Zone::Graveyard);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Graveyard);
    let mut r = s.build();
    to_end_step(&mut r);
    // Two creature cards are legal, so the return has to ask.
    match &r.state().waiting_for {
        WaitingFor::TriggerTargetSelection { selection, .. } => {
            for id in [wurm, bears] {
                assert!(selection
                    .current_legal_targets
                    .contains(&TargetRef::Object(id)));
            }
        }
        other => panic!("expected a target choice, got {other:?}"),
    }
    let (pick, left) = if returned == "Craw Wurm" {
        (wurm, bears)
    } else {
        (bears, wurm)
    };
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(pick)),
    })
    .expect("target the returned card");
    settle(&mut r);
    assert_eq!(zone(&r, pick), Zone::Hand);
    assert_eq!(zone(&r, left), Zone::Graveyard);
    assert_eq!(lives(&r), expected);
}

#[test]
fn golbez_with_eight_artifacts_drains_the_returned_cards_power() {
    golbez(8, "Craw Wurm", [20, 14, 14]);
}

/// The greatest power in the graveyard is not the returned card's.
#[test]
fn golbez_with_eight_artifacts_drains_the_lower_power_returned_card() {
    golbez(8, "Grizzly Bears", [20, 18, 18]);
}

#[test]
fn golbez_with_seven_artifacts_returns_the_card_without_life_loss() {
    golbez(7, "Craw Wurm", [20, 20, 20]);
}

/// Betor (toughness 7) plus five Colossal Dreadmaws (6 each) and `last`.
fn betor(last: &str) -> (GameRunner, ObjectId) {
    let mut s = table();
    s.with_life(P1, 17);
    s.with_life(P2, 7);
    card(&mut s, P0, "Betor, Kin to All", Zone::Battlefield);
    let tapped = card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield);
    for _ in 0..4 {
        card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield);
    }
    card(&mut s, P0, last, Zone::Battlefield);
    // An opponent's toughness must not count toward "creatures you control".
    card(&mut s, P1, "Craw Wurm", Zone::Battlefield);
    let mut r = s.build();
    r.state_mut().objects.get_mut(&tapped).unwrap().tapped = true;
    to_end_step(&mut r);
    settle(&mut r);
    (r, tapped)
}

#[test]
fn betor_at_total_toughness_forty_halves_each_opponents_life_rounded_up() {
    // 7 + 30 + 3 = 40.
    let (r, tapped) = betor("Hill Giant");
    assert_eq!(hands(&r), [1, 0, 0]);
    assert!(!r.state().objects[&tapped].tapped);
    assert_eq!(lives(&r), [20, 8, 3]);
}

#[test]
fn betor_at_total_toughness_thirty_nine_draws_and_untaps_only() {
    // 7 + 30 + 2 = 39.
    let (r, tapped) = betor("Grizzly Bears");
    assert_eq!(hands(&r), [1, 0, 0]);
    assert!(!r.state().objects[&tapped].tapped);
    assert_eq!(lives(&r), [20, 17, 7]);
}

fn hour_counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("hour".into()))
        .copied()
        .unwrap_or(0)
}

/// Cast The Bus Runner and set its token's hour counters to `hours`.
fn bus_runner(hours: u32) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = table();
    let bus = card(&mut s, P0, "The Bus Runner", Zone::Hand);
    let mut r = s.build();
    cast(&mut r, bus);
    let token = r
        .state()
        .objects
        .values()
        .find(|o| o.zone == Zone::Battlefield && o.is_token && o.name == "Desert Vehicle Token")
        .expect("the Desert Vehicle token")
        .id;
    assert_eq!(hour_counters(&r, token), 8);
    r.state_mut()
        .objects
        .get_mut(&token)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Generic("hour".into()), hours);
    (r, bus, token)
}

#[test]
fn bus_runner_token_with_hours_left_changes_no_life() {
    let (mut r, _, token) = bus_runner(2);
    activate(&mut r, token, 0);
    settle(&mut r);
    assert!(r.state().objects[&token].tapped);
    assert_eq!(hour_counters(&r, token), 1);
    assert_eq!(lives(&r), [20, 20, 20]);
}

#[test]
fn bus_runner_removing_the_last_hour_drains_each_opponent_once() {
    let (mut r, _, token) = bus_runner(1);
    activate(&mut r, token, 0);
    settle(&mut r);
    assert_eq!(lives(&r), [21, 19, 19]);
    assert_eq!(hour_counters(&r, token), 8);
}

/// The Bus Runner is a Gamer, so tapping it to crew also removes an hour.
#[test]
fn bus_runner_tapping_a_gamer_removes_the_last_hour() {
    let (mut r, bus, token) = bus_runner(1);
    for creature_ids in [vec![], vec![bus]] {
        r.act(GameAction::CrewVehicle {
            vehicle_id: token,
            creature_ids,
        })
        .expect("crew the Vehicle");
    }
    settle(&mut r);
    assert!(r.state().objects[&bus].tapped);
    assert_eq!(lives(&r), [21, 19, 19]);
    assert_eq!(hour_counters(&r, token), 8);
}

fn trespasser(exiled: &str, expected: [i32; 3]) {
    let mut s = table();
    let target = card(&mut s, P1, exiled, Zone::Graveyard);
    let trespasser = card(&mut s, P0, "Graveyard Trespasser", Zone::Hand);
    let mut r = s.build();
    r.cast(trespasser).target_object(target).resolve();
    settle(&mut r);
    assert_eq!(zone(&r, target), Zone::Exile);
    assert_eq!(lives(&r), expected);
}

#[test]
fn graveyard_trespasser_exiling_a_creature_card_drains_each_opponent_once() {
    trespasser("Grizzly Bears", [21, 19, 19]);
}

#[test]
fn graveyard_trespasser_exiling_a_noncreature_card_changes_no_life() {
    trespasser("Shock", [20, 20, 20]);
}

fn soul_shackled_zombie(exiled: [&str; 2], expected: [i32; 3]) {
    let mut s = table();
    let targets = exiled.map(|name| card(&mut s, P1, name, Zone::Graveyard));
    let zombie = card(&mut s, P0, "Soul-Shackled Zombie", Zone::Hand);
    let mut r = s.build();
    r.cast(zombie).target_objects(&targets).resolve();
    settle(&mut r);
    for target in targets {
        assert_eq!(zone(&r, target), Zone::Exile);
    }
    assert_eq!(lives(&r), expected);
}

#[test]
fn soul_shackled_zombie_exiling_one_creature_card_drains_each_opponent() {
    soul_shackled_zombie(["Grizzly Bears", "Shock"], [22, 18, 18]);
}

#[test]
fn soul_shackled_zombie_exiling_two_creature_cards_drains_only_once() {
    soul_shackled_zombie(["Grizzly Bears", "Craw Wurm"], [22, 18, 18]);
}

#[test]
fn soul_shackled_zombie_exiling_no_creature_card_changes_no_life() {
    soul_shackled_zombie(["Shock", "Island"], [20, 20, 20]);
}

/// Liliana's +1 with `third` as the third card of a three-card library.
fn liliana_mill(mut s: GameScenario, third: &str) -> GameRunner {
    let liliana = card(&mut s, P0, "Liliana, Untouched by Death", Zone::Battlefield);
    card(&mut s, P0, third, Zone::Library);
    let mut r = s.build();
    let before = graveyard_size(&r);
    activate(&mut r, liliana, 0);
    settle(&mut r);
    assert_eq!(graveyard_size(&r), before + 3);
    assert_eq!(
        r.state().objects[&liliana].loyalty(Reader::Outside),
        Some(5)
    );
    r
}

#[test]
fn liliana_milling_a_zombie_drains_each_opponent() {
    let s = table();
    let r = liliana_mill(s, "Walking Corpse");
    assert_eq!(lives(&r), [22, 18, 18]);
}

/// Zombies already on the battlefield or in the graveyard were not milled.
#[test]
fn liliana_milling_no_zombie_changes_no_life() {
    let mut s = table();
    card(&mut s, P0, "Walking Corpse", Zone::Battlefield);
    card(&mut s, P0, "Walking Corpse", Zone::Graveyard);
    let r = liliana_mill(s, "Grizzly Bears");
    assert_eq!(lives(&r), [20, 20, 20]);
}

/// Furnace of Rath doubles damage and leaves life loss alone (CR 120.3a).
#[test]
fn crackling_doom_deals_damage_rather_than_life_loss() {
    let mut s = table();
    card(&mut s, P0, "Furnace of Rath", Zone::Battlefield);
    let doom = card(&mut s, P0, "Crackling Doom", Zone::Hand);
    let mut r = s.build();
    cast(&mut r, doom);
    assert_eq!(lives(&r), [20, 16, 16]);
}

/// Ritual Chamber's Demon is the black creature token.
#[test]
fn flare_of_malice_cannot_be_paid_for_with_a_black_token() {
    let mut s = bare_table();
    let mana = [ManaType::Black, ManaType::Black]
        .into_iter()
        .chain([ManaType::Colorless; 3])
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    s.with_mana_pool(P0, mana);
    let room = card(&mut s, P0, "Unholy Annex", Zone::Hand);
    let flare = card(&mut s, P0, "Flare of Malice", Zone::Hand);
    let mut r = s.build();
    r.cast(room).modal_back_face(true).resolve();
    settle(&mut r);
    let demons = demons(&r);
    assert_eq!(demons.len(), 1);
    assert!(r.state().objects[&demons[0]]
        .color
        .contains(&ManaColor::Black));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert!(!can_cast_object_now(r.state(), P0, flare));
}

/// Reach guard for the token case: beside a nontoken black creature, only that
/// creature is offered.
#[test]
fn flare_of_malice_offers_only_the_nontoken_black_creature() {
    let mut s = bare_table();
    let mana = [ManaType::Black, ManaType::Black]
        .into_iter()
        .chain([ManaType::Colorless; 3])
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    s.with_mana_pool(P0, mana);
    let room = card(&mut s, P0, "Unholy Annex", Zone::Hand);
    let nighthawk = card(&mut s, P0, "Vampire Nighthawk", Zone::Battlefield);
    let flare = card(&mut s, P0, "Flare of Malice", Zone::Hand);
    let mut r = s.build();
    r.cast(room).modal_back_face(true).resolve();
    settle(&mut r);
    assert_eq!(demons(&r).len(), 1);
    assert!(can_cast_object_now(r.state(), P0, flare));
    let card_id = r.state().objects[&flare].card_id;
    r.act(GameAction::CastSpell {
        object_id: flare,
        card_id,
        targets: vec![],
        payment_mode: Default::default(),
    })
    .expect("cast for the alternative cost");
    if matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }) {
        r.act(GameAction::DecideOptionalCost { index: 0 })
            .expect("pay by sacrificing");
    }
    match &r.state().waiting_for {
        WaitingFor::PayCost { choices, .. } => assert_eq!(choices, &[nighthawk]),
        other => panic!("expected the sacrifice choice, got {other:?}"),
    }
}

/// CR 702.9b, CR 702.15b: flying and lifelink in a real attack.
#[test]
fn eradicator_valkyrie_flies_and_has_lifelink() {
    let mut s = table();
    let valkyrie = card(&mut s, P0, "Eradicator Valkyrie", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let thopter = card(&mut s, P1, "Ornithopter", Zone::Battlefield);
    let mut r = s.build();
    r.advance_to_combat();
    r.declare_attackers(&[(valkyrie, AttackTarget::Player(P1))])
        .expect("attack P1");
    for _ in 0..10 {
        if matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. }) {
            break;
        }
        r.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(r.declare_blockers(&[(bears, valkyrie)]).is_err());
    r.declare_blockers(&[(thopter, valkyrie)])
        .expect("a flyer can block");
    r.combat_damage();
    assert_eq!(zone(&r, thopter), Zone::Graveyard);
    assert_eq!(lives(&r), [24, 20, 20]);
}

/// CR 702.11d: an opponent's planeswalker cannot target it; their instant can.
#[test]
fn eradicator_valkyrie_has_hexproof_from_planeswalkers() {
    let mut s = table();
    let liliana = card(&mut s, P0, "Liliana, Untouched by Death", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let valkyrie = card(&mut s, P1, "Eradicator Valkyrie", Zone::Battlefield);
    let others = [
        card(&mut s, P1, "Craw Wurm", Zone::Battlefield),
        card(&mut s, P2, "Hill Giant", Zone::Battlefield),
    ];
    let mut r = s.build();
    r.cast(shock).target_object(valkyrie).resolve();
    settle(&mut r);
    assert_eq!(
        r.state().objects[&valkyrie].damage_marked(Reader::Outside),
        2
    );
    activate(&mut r, liliana, 1);
    match &r.state().waiting_for {
        WaitingFor::TargetSelection { selection, .. } => {
            let legal = &selection.current_legal_targets;
            for id in others {
                assert!(legal.contains(&TargetRef::Object(id)));
            }
            assert!(!legal.contains(&TargetRef::Object(valkyrie)));
        }
        other => panic!("expected a target choice, got {other:?}"),
    }
}

/// CR 702.142a: a second activation in the same turn is refused.
#[test]
fn eradicator_valkyrie_boasts_only_once_each_turn() {
    let mut s = table();
    let fodder = [
        card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield),
        card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield),
    ];
    let valkyrie = card(&mut s, P0, "Eradicator Valkyrie", Zone::Battlefield);
    let mut r = s.build();
    r.state_mut().creatures_attacked_this_turn.insert(valkyrie);
    activate(&mut r, valkyrie, 0);
    settle(&mut r);
    let left: Vec<ObjectId> = fodder
        .into_iter()
        .filter(|id| zone(&r, *id) == Zone::Battlefield)
        .collect();
    assert_eq!(left.len(), 1);
    assert!(r.state().players[0].mana_pool.total() >= 2);
    assert!(r
        .act(GameAction::ActivateAbility {
            source_id: valkyrie,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .is_err());
    assert_eq!(zone(&r, left[0]), Zone::Battlefield);
}

/// CR 715.4: the Saga is sacrificed once chapter III has left the stack.
#[test]
fn origin_of_black_widow_is_sacrificed_after_chapter_three() {
    let mut s = table();
    card(&mut s, P1, "Llanowar Elves", Zone::Graveyard);
    let saga = card(&mut s, P0, "Origin of Black Widow", Zone::Hand);
    let mut r = s.build();
    cast(&mut r, saga);
    to_my_next_main(&mut r);
    assert_eq!(zone(&r, saga), Zone::Battlefield);
    to_my_next_main(&mut r);
    // Reach guard: chapter III resolved.
    assert_eq!(lives(&r), [20, 19, 20]);
    assert_eq!(zone(&r, saga), Zone::Graveyard);
}

fn demons(r: &GameRunner) -> Vec<ObjectId> {
    r.state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.is_token && o.name == "Demon Token")
        .map(|o| o.id)
        .collect()
}

fn assert_one_flying_demon(r: &GameRunner) {
    let demons = demons(r);
    assert_eq!(demons.len(), 1);
    let demon = &r.state().objects[&demons[0]];
    assert_eq!(demon.controller, P0);
    assert_eq!(
        (
            demon.power(Reader::Outside),
            demon.toughness(Reader::Outside),
        ),
        (Some(6), Some(6))
    );
    assert!(demon.color.contains(&ManaColor::Black));
    assert!(demon.has_keyword(&Keyword::Flying));
}

/// The Annex door stays locked, so its end step ability does nothing.
#[test]
fn ritual_chamber_cast_creates_one_demon_and_leaves_the_annex_locked() {
    let mut s = table();
    let room = card(&mut s, P0, "Unholy Annex", Zone::Hand);
    let mut r = s.build();
    r.cast(room).modal_back_face(true).resolve();
    settle(&mut r);
    assert_one_flying_demon(&r);
    to_end_step(&mut r);
    settle(&mut r);
    assert_eq!(hands(&r), [0, 0, 0]);
    assert_eq!(lives(&r), [20, 20, 20]);
}

/// CR 709.5e: paying the locked door's cost unlocks it.
#[test]
fn unlocking_ritual_chamber_creates_the_demon_that_the_annex_reads() {
    let mut s = table();
    let room = card(&mut s, P0, "Unholy Annex", Zone::Hand);
    let mut r = s.build();
    r.cast(room).modal_back_face(false).resolve();
    settle(&mut r);
    assert!(demons(&r).is_empty());
    let pool = r.state().players[0].mana_pool.total();
    r.act(GameAction::UnlockRoomDoor {
        object_id: room,
        door: RoomDoor::Right,
    })
    .expect("unlock Ritual Chamber");
    assert_eq!(r.state().players[0].mana_pool.total(), pool - 5);
    settle(&mut r);
    assert_one_flying_demon(&r);
    to_end_step(&mut r);
    settle(&mut r);
    assert_eq!(hands(&r), [1, 0, 0]);
    assert_eq!(lives(&r), [22, 18, 18]);
}
