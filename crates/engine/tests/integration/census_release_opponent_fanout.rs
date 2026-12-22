//! Runtime witnesses for `wrong_player` census rows whose clause is an
//! "each opponent ..." instruction. Three seats, so an instruction that fans out
//! once per opponent cannot hide behind a single opponent.
//!
//! CR 109.5: "you" in these abilities is their controller, not the opponent the
//! instruction is currently being performed for.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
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
/// resolving whatever triggers there (CR 714.3c: the Saga's next lore counter).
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
