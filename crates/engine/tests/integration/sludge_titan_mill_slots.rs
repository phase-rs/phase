//! "Mill N cards. You may put a X card and/or a Y card from among them ..." is
//! one optional pick per description, and the picked cards move together.
//!
//! CR 608.2d: the picks are made while the ability resolves.
//! CR 205.2b: a card with several types satisfies any of them, so it can fill
//! either slot, but only one.

use std::collections::HashSet;

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::{derive_filtered_views, DerivedViews};
use engine::game::effects::attach::attach_to;
use engine::game::layers::flush_layers;
use engine::game::replay::ReplayPlayer;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::ChooseFromZoneConstraint;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{ReplayHeader, ReplayLog};
use engine::types::zones::Zone;

use crate::support::{assert_complete, shared_card_db};

const P2: PlayerId = PlayerId(2);

const TITAN: &str = "Trample\nWhenever this creature enters or attacks, mill five cards. You may put a creature card and/or a land card from among them into your hand.";
const EIVOR: &str = "Trample, haste\nWhenever Eivor deals combat damage to a player, you mill that many cards. You may put a Saga card and/or a land card from among them onto the battlefield.";
const EIVOR_POWER: u8 = 7;

fn fixture() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_zones(runner: &GameRunner, ids: &[ObjectId], zone: Zone) {
    for &id in ids {
        assert_eq!(
            zone_of(runner, id),
            zone,
            "{}",
            runner.state().objects[&id].name
        );
    }
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn id_set(ids: &[ObjectId]) -> HashSet<ObjectId> {
    ids.iter().copied().collect()
}

/// Puts `names` under P0's library, so the first name of the first call is on top.
fn library_cards<const N: usize>(scenario: &mut GameScenario, names: [&str; N]) -> [ObjectId; N] {
    names.map(|name| scenario.add_real_card(P0, name, Zone::Library, fixture()))
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn at_pick(runner: &GameRunner) -> bool {
    matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { .. }
    )
}

struct Played<const N: usize> {
    runner: GameRunner,
    source: ObjectId,
    cards: [ObjectId; N],
}

/// Sludge Titan cast and resolved over a library of `names`, up to its pick, or
/// past its trigger when there is nothing to pick.
fn titan_enters<const N: usize>(
    names: [&str; N],
    setup: impl FnOnce(&mut GameScenario),
) -> Played<N> {
    let mut scenario = main_phase();
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Sludge Titan", 6, 6, TITAN)
        .id();
    let cards = library_cards(&mut scenario, names);
    setup(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(source).resolve();
    assert_eq!(zone_of(&runner, source), Zone::Battlefield);
    Played {
        runner,
        source,
        cards,
    }
}

/// Attacks P1 and passes priority until the attacker's pick is offered, or its
/// trigger has milled `first_milled` and finished without one.
fn attack(runner: &mut GameRunner, attacker: ObjectId, first_milled: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare the attack");
    for _ in 0..40 {
        if at_pick(runner)
            || (zone_of(runner, first_milled) != Zone::Library && runner.state().stack.is_empty())
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            other => panic!("unexpected prompt: {}", other.variant_name()),
        }
    }
    panic!("the attacker's trigger never milled");
}

fn titan_attacks<const N: usize>(names: [&str; N]) -> Played<N> {
    let mut scenario = main_phase();
    let source = {
        let mut card = scenario.add_creature(P0, "Sludge Titan", 6, 6);
        card.from_oracle_text_with_keywords(&["Trample"], TITAN);
        card.id()
    };
    let cards = library_cards(&mut scenario, names);
    let mut runner = scenario.build();
    attack(&mut runner, source, cards[0]);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    Played {
        runner,
        source,
        cards,
    }
}

/// [`eivor_connects_in`] in a two-player game.
fn eivor_connects<const N: usize>(
    names: [&str; N],
    setup: impl FnOnce(&mut GameScenario),
) -> Played<N> {
    eivor_connects_in(main_phase(), names, setup)
}

/// [`eivor_connects_for`] her printed power.
fn eivor_connects_in<const N: usize>(
    scenario: GameScenario,
    names: [&str; N],
    setup: impl FnOnce(&mut GameScenario),
) -> Played<N> {
    eivor_connects_for(EIVOR_POWER.into(), scenario, names, setup)
}

/// Eivor's unblocked combat damage over a library of `names`, filled with
/// instants to exactly the damage dealt, plus one card that stays. For more than
/// her power, Blackblade Reforged gives her +1/+1 for each Forest P0 controls.
fn eivor_connects_for<const N: usize>(
    damage: usize,
    mut scenario: GameScenario,
    names: [&str; N],
    setup: impl FnOnce(&mut GameScenario),
) -> Played<N> {
    let source = {
        let mut card = scenario.add_creature(P0, "Eivor, Wolf-Kissed", EIVOR_POWER.into(), 6);
        card.from_oracle_text_with_keywords(&["Trample", "Haste"], EIVOR);
        card.id()
    };
    let cards = library_cards(&mut scenario, names);
    let fillers: Vec<ObjectId> = (N..damage)
        .flat_map(|_| library_cards(&mut scenario, ["Opt"]))
        .collect();
    let [stays] = library_cards(&mut scenario, ["Forest"]);
    let forests = damage - usize::from(EIVOR_POWER);
    for _ in 0..forests {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, fixture());
    }
    let blackblade = (forests > 0)
        .then(|| scenario.add_real_card(P0, "Blackblade Reforged", Zone::Battlefield, fixture()));
    setup(&mut scenario);
    let mut runner = scenario.build();
    if let Some(blackblade) = blackblade {
        let _ = attach_to(runner.state_mut(), blackblade, source);
        flush_layers(runner.state_mut());
    }
    attack(&mut runner, source, cards[0]);
    assert_zones(&runner, &cards, Zone::Graveyard);
    assert_zones(&runner, &fillers, Zone::Graveyard);
    assert_eq!(library(&runner), vec![stays], "it mills the damage dealt");
    Played {
        runner,
        source,
        cards,
    }
}

/// The offered cards and the number that may be picked.
fn offered(runner: &GameRunner) -> (HashSet<ObjectId>, usize) {
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        constraint,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(*player, P0);
    assert!(*up_to, "every pick is optional");
    let Some(ChooseFromZoneConstraint::MatchEachFilter { filters }) = constraint else {
        panic!("expected one slot per description, got {constraint:?}");
    };
    assert_eq!(filters.len(), 2);
    (id_set(cards), *count)
}

fn pick(runner: &mut GameRunner, cards: &[ObjectId]) -> Vec<GameEvent> {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .expect("a legal pick")
        .events
}

/// A refused pick leaves the prompt and the cards as they were.
fn assert_refused(runner: &mut GameRunner, cards: &[ObjectId]) {
    let prompt = runner.state().waiting_for.clone();
    let zones: Vec<Zone> = cards.iter().map(|&id| zone_of(runner, id)).collect();
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: cards.to_vec(),
            })
            .is_err(),
        "{cards:?} must be refused"
    );
    assert_eq!(runner.state().waiting_for, prompt);
    let after: Vec<Zone> = cards.iter().map(|&id| zone_of(runner, id)).collect();
    assert_eq!(after, zones);
}

fn views(runner: &GameRunner, viewer: PlayerId) -> DerivedViews {
    let filtered = filter_state_for_viewer(runner.state(), viewer);
    derive_filtered_views(runner.state(), &filtered, Some(viewer))
}

/// Every way to add `taken` cards of `group` to one of `picks`.
fn add_cards(
    picks: Vec<HashSet<ObjectId>>,
    group: &[ObjectId],
    taken: usize,
) -> Vec<HashSet<ObjectId>> {
    if taken == 0 {
        return picks;
    }
    let mut all = Vec::new();
    for (index, &card) in group.iter().enumerate() {
        let grown = picks.iter().map(|pick| {
            let mut pick = pick.clone();
            pick.insert(card);
            pick
        });
        all.extend(add_cards(grown.collect(), &group[index + 1..], taken - 1));
    }
    all
}

/// The selections published to `viewer` for the open prompt, card by card.
fn published_picks(runner: &GameRunner, viewer: PlayerId) -> Option<Vec<HashSet<ObjectId>>> {
    let legal = views(runner, viewer).legal_description_picks?;
    let expand = |pick: &Vec<usize>| {
        legal
            .groups
            .iter()
            .zip(pick)
            .fold(vec![HashSet::new()], |picks, (group, &taken)| {
                add_cards(picks, group, taken)
            })
    };
    Some(legal.picks.iter().flat_map(expand).collect())
}

/// The card sets the engine offers as answers.
fn offered_answers(runner: &GameRunner) -> Vec<HashSet<ObjectId>> {
    legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::SelectCards { cards } => Some(id_set(&cards)),
            _ => None,
        })
        .collect()
}

const MIXED: [&str; 5] = [
    "Grizzly Bears",
    "Colossal Dreadmaw",
    "Forest",
    "Opt",
    "Lightning Bolt",
];

#[test]
fn sludge_titan_enters_and_takes_a_creature_and_a_land_together() {
    let mut older = Vec::new();
    let mut t = titan_enters(MIXED, |scenario| {
        older.push(scenario.add_real_card(P0, "Hill Giant", Zone::Graveyard, fixture()));
        older.push(scenario.add_real_card(P0, "Hill Giant", Zone::Battlefield, fixture()));
    });
    let [bears, dreadmaw, forest, opt, bolt] = t.cards;
    let (cards, count) = offered(&t.runner);
    assert_eq!(count, 2);
    assert_eq!(cards, id_set(&[bears, dreadmaw, forest]));
    assert!(older.iter().all(|id| !cards.contains(id)));

    pick(&mut t.runner, &[bears, forest]);
    assert_zones(&t.runner, &[bears, forest], Zone::Hand);
    assert_zones(&t.runner, &[dreadmaw, opt, bolt], Zone::Graveyard);
    assert_complete(t.runner.state());
}

#[test]
fn sludge_titan_attacks_and_takes_a_creature_and_a_land() {
    let mut t = titan_attacks(MIXED);
    let [bears, dreadmaw, forest, opt, bolt] = t.cards;
    assert_eq!(offered(&t.runner).1, 2);
    pick(&mut t.runner, &[dreadmaw, forest]);
    assert_zones(&t.runner, &[dreadmaw, forest], Zone::Hand);
    assert_zones(&t.runner, &[bears, opt, bolt], Zone::Graveyard);
    assert_complete(t.runner.state());
}

#[test]
fn eivor_puts_a_saga_and_a_land_onto_the_battlefield_together() {
    let mut e = eivor_connects(["History of Benalia", "Forest"], |_| {});
    let [saga, forest] = e.cards;
    assert_eq!(offered(&e.runner), (id_set(&[saga, forest]), 2));

    let entered: Vec<(ObjectId, Zone)> = pick(&mut e.runner, &[saga, forest])
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged { object_id, to, .. } => Some((*object_id, *to)),
            _ => None,
        })
        .collect();
    assert_eq!(entered.len(), 2, "one action moves the two cards");
    assert_eq!(
        entered.into_iter().collect::<HashSet<_>>(),
        HashSet::from([(saga, Zone::Battlefield), (forest, Zone::Battlefield)])
    );
    for id in [saga, forest] {
        assert_eq!(zone_of(&e.runner, id), Zone::Battlefield);
        assert_eq!(e.runner.state().objects[&id].controller, P0);
    }
    assert_eq!(
        e.runner.state().stack.len(),
        1,
        "chapter I waits until both have entered"
    );
    e.runner.advance_until_stack_empty();
    assert_complete(e.runner.state());
}

#[test]
fn either_card_may_be_taken_alone() {
    for index in [0, 2] {
        let mut t = titan_enters(MIXED, |_| {});
        assert_eq!(offered(&t.runner).1, 2);
        let taken = t.cards[index];
        pick(&mut t.runner, &[taken]);
        for id in t.cards {
            let expected = if id == taken {
                Zone::Hand
            } else {
                Zone::Graveyard
            };
            assert_eq!(zone_of(&t.runner, id), expected);
        }
    }
    for index in [0, 1] {
        let mut e = eivor_connects(["History of Benalia", "Forest"], |_| {});
        assert_eq!(offered(&e.runner).1, 2);
        pick(&mut e.runner, &[e.cards[index]]);
        assert_zones(&e.runner, &[e.cards[index]], Zone::Battlefield);
        assert_zones(&e.runner, &[e.cards[1 - index]], Zone::Graveyard);
    }
}

/// CR 608.2c + CR 609.3: declining moves nothing; the move does not fall back to
/// the creature whose entry or attack triggered the ability.
#[test]
fn declining_sludge_titans_pick_moves_nothing() {
    for mut t in [titan_enters(MIXED, |_| {}), titan_attacks(MIXED)] {
        assert_eq!(offered(&t.runner).1, 2);
        pick(&mut t.runner, &[]);
        assert_zones(&t.runner, &t.cards, Zone::Graveyard);
        assert_eq!(zone_of(&t.runner, t.source), Zone::Battlefield);
        assert_complete(t.runner.state());
    }
}

#[test]
fn declining_eivors_pick_leaves_the_milled_cards() {
    let mut e = eivor_connects(["History of Benalia", "Forest"], |_| {});
    assert_eq!(offered(&e.runner).1, 2);
    pick(&mut e.runner, &[]);
    assert_zones(&e.runner, &e.cards, Zone::Graveyard);
    assert_eq!(zone_of(&e.runner, e.source), Zone::Battlefield);
    assert_complete(e.runner.state());
}

#[test]
fn two_cards_for_one_description_are_refused() {
    let mut t = titan_enters(MIXED, |_| {});
    let [bears, dreadmaw, forest, ..] = t.cards;
    assert_refused(&mut t.runner, &[bears, dreadmaw]);
    pick(&mut t.runner, &[bears, forest]);
    assert_zones(&t.runner, &[bears, forest], Zone::Hand);

    let mut e = eivor_connects(
        ["History of Benalia", "The Eldest Reborn", "Forest"],
        |_| {},
    );
    let [history, eldest, forest] = e.cards;
    assert_refused(&mut e.runner, &[history, eldest]);
    pick(&mut e.runner, &[history, forest]);
    assert_zones(&e.runner, &[history, forest], Zone::Battlefield);
    assert_eq!(zone_of(&e.runner, eldest), Zone::Graveyard);
}

/// CR 205.2b: Dryad Arbor is a creature and a land. CR 205.3a: Urza's Saga is a land with the
/// subtype Saga.
#[test]
fn a_card_with_both_descriptions_fills_either_slot_but_not_both() {
    for partner in [1, 2] {
        let mut t = titan_enters(
            ["Dryad Arbor", "Grizzly Bears", "Forest", "Opt", "Opt"],
            |_| {},
        );
        assert_eq!(offered(&t.runner).1, 2);
        assert_refused(&mut t.runner, &[t.cards[0], t.cards[1], t.cards[2]]);
        let pair = [t.cards[0], t.cards[partner]];
        pick(&mut t.runner, &pair);
        assert_zones(&t.runner, &pair, Zone::Hand);

        let mut e = eivor_connects(["Urza's Saga", "History of Benalia", "Forest"], |_| {});
        assert_eq!(offered(&e.runner).1, 2);
        assert_refused(&mut e.runner, &[e.cards[0], e.cards[1], e.cards[2]]);
        let pair = [e.cards[0], e.cards[partner]];
        pick(&mut e.runner, &pair);
        assert_zones(&e.runner, &pair, Zone::Battlefield);
    }
}

#[test]
fn one_eligible_card_offers_one_pick() {
    let mut t = titan_enters(["Grizzly Bears", "Opt", "Opt", "Opt", "Opt"], |_| {});
    let [bears, rest @ ..] = t.cards;
    assert_eq!(offered(&t.runner), (id_set(&[bears]), 1));
    pick(&mut t.runner, &[bears]);
    assert_zones(&t.runner, &[bears], Zone::Hand);
    assert_zones(&t.runner, &rest, Zone::Graveyard);
}

#[test]
fn no_eligible_card_asks_nothing_and_moves_nothing() {
    let t = titan_enters(["Opt"; 5], |_| {});
    assert_complete(t.runner.state());
    assert_zones(&t.runner, &t.cards, Zone::Graveyard);
    assert_eq!(zone_of(&t.runner, t.source), Zone::Battlefield);
}

#[test]
fn two_creatures_without_a_land_allow_one_of_them() {
    let mut t = titan_enters(
        ["Grizzly Bears", "Colossal Dreadmaw", "Opt", "Opt", "Opt"],
        |_| {},
    );
    let [bears, dreadmaw, ..] = t.cards;
    assert_zones(&t.runner, &t.cards, Zone::Graveyard);
    assert_eq!(offered(&t.runner), (id_set(&[bears, dreadmaw]), 2));
    assert_refused(&mut t.runner, &[bears, dreadmaw]);
    let answers = offered_answers(&t.runner);
    assert_eq!(answers.len(), 3);
    for set in [vec![], vec![bears], vec![dreadmaw]] {
        assert!(answers.contains(&id_set(&set)), "{set:?} is legal");
    }
    pick(&mut t.runner, &[dreadmaw]);
    assert_eq!(zone_of(&t.runner, dreadmaw), Zone::Hand);
    assert_eq!(zone_of(&t.runner, bears), Zone::Graveyard);
}

/// CR 701.17c: a milled card is found in the public zone it went to.
#[test]
fn milled_cards_are_found_in_exile() {
    let mut t = titan_enters(MIXED, |scenario| {
        scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, fixture());
    });
    let [bears, dreadmaw, forest, opt, bolt] = t.cards;
    assert_zones(&t.runner, &t.cards, Zone::Exile);
    assert_eq!(offered(&t.runner), (id_set(&[bears, dreadmaw, forest]), 2));
    pick(&mut t.runner, &[bears, forest]);
    assert_zones(&t.runner, &[bears, forest], Zone::Hand);
    assert_zones(&t.runner, &[dreadmaw, opt, bolt], Zone::Exile);
}

#[test]
fn legal_answers_are_the_pairs_the_singles_and_none() {
    let t = titan_enters(MIXED, |_| {});
    let [bears, dreadmaw, forest, ..] = t.cards;
    let answers = offered_answers(&t.runner);
    for set in [
        vec![],
        vec![bears],
        vec![dreadmaw],
        vec![forest],
        vec![bears, forest],
        vec![dreadmaw, forest],
    ] {
        assert!(answers.contains(&id_set(&set)), "{set:?} is legal");
    }
    assert!(!answers
        .iter()
        .any(|set| set.contains(&bears) && set.contains(&dreadmaw)));

    // The chooser's client gets the same answers; another player's gets none.
    let published = published_picks(&t.runner, P0).expect("the picks are published");
    assert_eq!(published.len(), 6);
    assert!(published.iter().all(|pick| answers.contains(pick)));
    assert_eq!(published_picks(&t.runner, P1), None);
}

/// CR 608.2d: the same list for "look at the top six cards" with three descriptions.
#[test]
fn kaalia_publishes_one_pick_per_description() {
    let mut scenario = main_phase();
    let kaalia = scenario.add_real_card(P0, "Kaalia, Zenith Seeker", Zone::Hand, fixture());
    let cards = library_cards(
        &mut scenario,
        [
            "Aegis Angel",
            "Admonition Angel",
            "Abyssal Persecutor",
            "Alabaster Dragon",
            "Forest",
            "Opt",
        ],
    );
    scenario.with_mana_pool(
        P0,
        [ManaType::White, ManaType::Black, ManaType::Red]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut runner = scenario.build();
    let _ = runner.cast(kaalia).commit();
    for _ in 0..8 {
        if matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let [first_angel, second_angel, demon, dragon, ..] = cards;
    let published = published_picks(&runner, P0).expect("the picks are published");
    // Each of the two Angels or neither, with or without the Demon and the Dragon.
    assert_eq!(published.len(), 12);
    assert!(published.contains(&id_set(&[second_angel, demon, dragon])));
    assert!(!published
        .iter()
        .any(|pick| pick.contains(&first_angel) && pick.contains(&second_angel)));
    assert_refused(&mut runner, &[first_angel, second_angel]);
    pick(&mut runner, &[second_angel, demon, dragon]);
    assert_zones(&runner, &[second_angel, demon, dragon], Zone::Hand);
}

/// The enumerated answers cover both descriptions although twelve Sagas come before the
/// only land: Dryad Arbor is offered again, after them, once Grafdigger's Cage is gone.
#[test]
fn a_land_behind_twelve_sagas_is_still_among_the_answers() {
    let mut e = eivor_connects_for(
        13,
        three_players(),
        [
            "Dryad Arbor",
            "History of Benalia",
            "The Eldest Reborn",
            "The Akroan War",
            "The Birth of Meletis",
            "Showdown of the Skalds",
            "The Bath Song",
            "The Bears of Littjara",
            "The Bloodsky Massacre",
            "Elspeth Conquers Death",
            "Founding the Third Path",
            "Ascent of the Worthy",
            "King Narfi's Betrayal",
        ],
        |scenario| {
            scenario.add_real_card(P2, "Grafdigger's Cage", Zone::Battlefield, fixture());
        },
    );
    let [arbor, saga, ..] = e.cards;
    e.runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("concede");
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &e.runner.state().waiting_for else {
        panic!("the choice stays open");
    };
    assert_eq!(cards.iter().position(|&id| id == arbor), Some(12));
    assert!(offered_answers(&e.runner).contains(&id_set(&[saga, arbor])));
    // None, thirteen singles, and each of the twelve Sagas with the land.
    assert_eq!(
        published_picks(&e.runner, P0).map(|picks| picks.len()),
        Some(26)
    );
    pick(&mut e.runner, &[saga, arbor]);
    assert_zones(&e.runner, &[saga, arbor], Zone::Battlefield);
}

/// CR 608.2d: 31 Sagas and 32 lands make 1,056 legal selections, and every one is published.
#[test]
fn eivor_publishes_the_legal_picks_among_63_milled_cards() {
    let mut names = ["History of Benalia"; 63];
    names[31..].fill("Forest");
    let mut e = eivor_connects_for(63, main_phase(), names, |scenario| {
        scenario.with_life(P1, 100);
    });
    let (cards, count) = offered(&e.runner);
    assert_eq!((cards.len(), count), (63, 2));

    let legal = views(&e.runner, P0)
        .legal_description_picks
        .expect("the picks are published");
    assert_eq!((legal.groups.len(), legal.picks.len()), (2, 4));
    let published = published_picks(&e.runner, P0).expect("the picks are published");
    assert_eq!(published.len(), 1 + 63 + 31 * 32);
    let [first_saga, second_saga] = [e.cards[0], e.cards[1]];
    let [first_land, last_land] = [e.cards[31], e.cards[62]];
    for legal in [vec![], vec![second_saga], vec![second_saga, last_land]] {
        assert!(published.contains(&id_set(&legal)), "{legal:?} is legal");
    }
    for illegal in [[first_saga, second_saga], [first_land, last_land]] {
        assert!(!published.contains(&id_set(&illegal)));
        assert_refused(&mut e.runner, &illegal);
    }
    pick(&mut e.runner, &[second_saga, last_land]);
    assert_zones(&e.runner, &[second_saga, last_land], Zone::Battlefield);
}

/// CR 701.23b: a search for one card per description is enumerated the same way.
#[test]
fn a_plains_behind_twelve_forests_is_still_among_krosan_verges_answers() {
    let mut scenario = main_phase();
    let verge = scenario.add_real_card(P0, "Krosan Verge", Zone::Battlefield, fixture());
    let forests = library_cards(&mut scenario, ["Forest"; 12]);
    let [plains] = library_cards(&mut scenario, ["Plains"]);
    let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana; 2]);
    let mut runner = scenario.build();
    // It enters tapped; this one has been there for a turn.
    runner.state_mut().objects.get_mut(&verge).unwrap().tapped = false;
    runner
        .act(GameAction::ActivateAbility {
            source_id: verge,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the search");
    for _ in 0..8 {
        if matches!(runner.state().waiting_for, WaitingFor::SearchChoice { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("got {}", runner.state().waiting_for.variant_name());
    };
    assert_eq!(cards.iter().position(|&id| id == plains), Some(12));
    assert!(offered_answers(&runner).contains(&id_set(&[forests[0], plains])));
}

/// CR 113.7a: the trigger resolves after Condemn has put Eivor under the library. P0's view
/// hides her there, but keeps the public name and text of the ability that asks.
#[test]
fn eivors_prompt_keeps_its_text_after_condemn() {
    let mut scenario = main_phase();
    let eivor = {
        let mut card = scenario.add_creature(P0, "Eivor, Wolf-Kissed", EIVOR_POWER.into(), 6);
        card.from_oracle_text_with_keywords(&["Trample", "Haste"], EIVOR);
        card.id()
    };
    let [saga, ..] = library_cards(
        &mut scenario,
        [
            "History of Benalia",
            "Forest",
            "Opt",
            "Opt",
            "Opt",
            "Opt",
            "Opt",
            "Opt",
        ],
    );
    let condemn = scenario.add_real_card(P1, "Condemn", Zone::Hand, fixture());
    scenario.add_real_card(P1, "Plains", Zone::Battlefield, fixture());
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(eivor, AttackTarget::Player(P1))])
        .expect("declare the attack");
    for _ in 0..40 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::Priority { player: P1 } if !runner.state().stack.is_empty() => break,
            _ => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
        }
    }
    let _ = runner.cast(condemn).target_object(eivor).commit();
    for _ in 0..8 {
        if at_pick(&runner) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_zones(&runner, &[condemn, saga], Zone::Graveyard);
    assert_zones(&runner, &[eivor], Zone::Library);

    let WaitingFor::ChooseFromZoneChoice { source_id, .. } = &runner.state().waiting_for else {
        panic!("got {}", runner.state().waiting_for.variant_name());
    };
    assert_eq!(*source_id, eivor);
    let view = filter_state_for_viewer(runner.state(), P0);
    assert_ne!(view.objects[&eivor].name, "Eivor, Wolf-Kissed");
    let asked = views(&runner, P0);
    let source = asked.choice_source.expect("the prompt names its source");
    assert_eq!(source.name, "Eivor, Wolf-Kissed");
    assert_eq!(source.object_id, None);
    let rules = asked.choice_source_rules.expect("the prompt has its text");
    assert!(rules.contains("You may put a Saga card and/or a land card"));
    assert!(!rules.contains("Eivor"));
    let other = views(&runner, P1);
    assert_eq!(
        (other.choice_source, other.choice_source_rules),
        (None, None)
    );

    // With no captured name the source, hidden now, stays unnamed; the text was public.
    let mut runner = runner;
    let Some(StackEntryKind::TriggeredAbility { source_name, .. }) = runner
        .state_mut()
        .resolving_stack_entry
        .as_mut()
        .map(|entry| &mut entry.kind)
    else {
        panic!("expected a triggered ability");
    };
    source_name.clear();
    let asked = views(&runner, P0);
    assert_eq!(asked.choice_source, None);
    assert_eq!(asked.choice_source_rules, Some(rules));
}

/// The prompt of an ability whose source is in play carries its name and text, for the player
/// who answers it.
#[test]
fn sludge_titans_prompt_carries_its_text() {
    let t = titan_enters(MIXED, |_| {});
    let asked = views(&t.runner, P0);
    assert_eq!(
        asked.choice_source.map(|source| source.name),
        Some("Sludge Titan".to_string())
    );
    assert!(asked
        .choice_source_rules
        .is_some_and(|rules| rules.contains("mill five cards")));
    let other = views(&t.runner, P1);
    assert_eq!(
        (other.choice_source, other.choice_source_rules),
        (None, None)
    );
}

/// CR 608.2d + CR 614.17d: a card that can't enter the battlefield is not an option.
#[test]
fn eivor_does_not_offer_a_card_that_cannot_enter() {
    let cage = |scenario: &mut GameScenario| {
        scenario.add_real_card(P1, "Grafdigger's Cage", Zone::Battlefield, fixture());
    };
    let mut e = eivor_connects(["Dryad Arbor", "History of Benalia", "Forest"], cage);
    let [arbor, saga, forest] = e.cards;
    assert_eq!(offered(&e.runner), (id_set(&[saga, forest]), 2));
    pick(&mut e.runner, &[saga, forest]);
    assert_zones(&e.runner, &[saga, forest], Zone::Battlefield);
    assert_eq!(zone_of(&e.runner, arbor), Zone::Graveyard);

    let e = eivor_connects(["Dryad Arbor"], cage);
    assert_complete(e.runner.state());
    assert_zones(&e.runner, &e.cards, Zone::Graveyard);
}

/// Eerie Ultimatum cast by P0 and resolved, up to its pick.
fn eerie_ultimatum_resolves(mut scenario: GameScenario) -> GameRunner {
    let mana = [
        ManaType::White,
        ManaType::White,
        ManaType::Black,
        ManaType::Black,
        ManaType::Black,
        ManaType::Green,
        ManaType::Green,
    ]
    .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]));
    scenario.with_mana_pool(P0, mana.to_vec());
    let eerie = scenario.add_real_card(P0, "Eerie Ultimatum", Zone::Hand, fixture());
    let mut runner = scenario.build();
    runner.cast(eerie).resolve();
    runner
}

/// CR 608.2d + CR 614.17d + CR 303.4g: Eerie Ultimatum's pool is a graveyard, not
/// a milled set. Neither a creature card under Grafdigger's Cage nor an Aura with
/// nothing to enchant can enter, so neither is offered.
#[test]
fn eerie_ultimatum_does_not_offer_a_card_that_cannot_enter() {
    let mut scenario = main_phase();
    scenario.add_real_card(P1, "Grafdigger's Cage", Zone::Battlefield, fixture());
    let [forest, bears, pacifism] = ["Forest", "Grizzly Bears", "Pacifism"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, fixture()));
    let mut runner = eerie_ultimatum_resolves(scenario);
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("got {}", runner.state().waiting_for.variant_name());
    };
    assert_eq!(cards.as_slice(), [forest]);
    pick(&mut runner, &[forest]);
    assert_eq!(zone_of(&runner, forest), Zone::Battlefield);
    assert_zones(&runner, &[bears, pacifism], Zone::Graveyard);
    assert_complete(runner.state());
}

fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Replays `actions` from `checkpoint` and returns the prompt after the first and
/// the state after the last.
fn replayed(checkpoint: GameState, actions: &[(PlayerId, GameAction)]) -> (WaitingFor, GameState) {
    let mut log = ReplayLog::new(ReplayHeader {
        accepted_registrations: None,
        format_config: FormatConfig::standard(),
        match_config: Default::default(),
        player_count: 3,
        first_player: Some(0),
        seed: 42,
        deck_data: None,
    });
    for (actor, action) in actions {
        log.push_action(*actor, action.clone());
    }
    let mut player = ReplayPlayer::from_test_checkpoint(log, checkpoint);
    let first = player.seek(1).expect("replays").waiting_for.clone();
    let last = player.seek(player.len()).expect("replays").clone();
    (first, last)
}

/// CR 104.3a + CR 800.4a + CR 608.2d: Grafdigger's Cage leaves with its owner, so the
/// milled Dryad Arbor it kept out is offered again, also when the game is replayed.
#[test]
fn eivor_offers_a_milled_card_once_its_entry_ban_leaves() {
    let mut e = eivor_connects_in(three_players(), ["Dryad Arbor", "Forest"], |scenario| {
        scenario.add_real_card(P2, "Grafdigger's Cage", Zone::Battlefield, fixture());
    });
    let [arbor, forest] = e.cards;
    assert_eq!(offered(&e.runner), (id_set(&[forest]), 1));
    assert_refused(&mut e.runner, &[arbor]);

    let checkpoint = e.runner.state().clone();
    let actions = [
        (P2, GameAction::Concede { player_id: P2 }),
        (P0, GameAction::SelectCards { cards: vec![arbor] }),
    ];
    e.runner.act(actions[0].1.clone()).expect("concede");
    let reoffered = e.runner.state().waiting_for.clone();
    assert_eq!(offered(&e.runner), (id_set(&[arbor, forest]), 2));
    assert_refused(&mut e.runner, &[arbor, forest]);
    pick(&mut e.runner, &[arbor]);
    assert_eq!(zone_of(&e.runner, arbor), Zone::Battlefield);
    assert_eq!(zone_of(&e.runner, forest), Zone::Graveyard);
    assert_complete(e.runner.state());

    let (prompt, end) = replayed(checkpoint, &actions);
    assert_eq!(prompt, reoffered);
    assert_eq!(end.objects[&arbor].zone, Zone::Battlefield);
    assert_eq!(end.waiting_for, e.runner.state().waiting_for);
}

/// CR 800.4a + CR 303.4g: Pacifism's only host leaves with its owner, so it is no
/// longer offered. With nothing else to pick, the instruction finishes.
#[test]
fn eerie_ultimatum_drops_an_aura_whose_only_host_left() {
    for with_forest in [true, false] {
        let mut scenario = three_players();
        scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, fixture());
        let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Graveyard, fixture());
        let forest =
            with_forest.then(|| scenario.add_real_card(P0, "Forest", Zone::Graveyard, fixture()));
        let mut runner = eerie_ultimatum_resolves(scenario);
        let offer = |runner: &GameRunner| match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => Some(id_set(cards)),
            _ => None,
        };
        let all: HashSet<ObjectId> = forest.into_iter().chain([pacifism]).collect();
        assert_eq!(offer(&runner), Some(all));

        let checkpoint = runner.state().clone();
        let concede = (P2, GameAction::Concede { player_id: P2 });
        runner.act(concede.1.clone()).expect("concede");
        assert_eq!(offer(&runner), forest.map(|forest| id_set(&[forest])));
        assert_eq!(
            replayed(checkpoint, &[concede]).0,
            runner.state().waiting_for
        );
        if let Some(forest) = forest {
            assert_refused(&mut runner, &[pacifism]);
            pick(&mut runner, &[forest]);
            assert_eq!(zone_of(&runner, forest), Zone::Battlefield);
        }
        assert_eq!(zone_of(&runner, pacifism), Zone::Graveyard);
        assert_complete(runner.state());
    }
}

/// The game as its saved file gives it back.
fn restored(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the game can be saved");
    let state = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the saved game can be read")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the saved game is accepted")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("the saved game can go on");
    GameRunner::from_state(state)
}

/// CR 800.4a + CR 608.2d: P1 took P0's Eerie Ultimatum with Commandeer and picks from their
/// own graveyard, where P2's Grafdigger's Cage keeps Grizzly Bears out of the pick. Each of
/// the three leaves at the prompt, in the running game and in a saved one. When P1 does, the
/// pick isn't made again from the caster's graveyard: a known gap, and nothing else may move.
#[test]
fn a_stolen_eerie_ultimatum_goes_on_whoever_leaves() {
    let mut scenario = three_players();
    scenario.add_real_card(P2, "Grafdigger's Cage", Zone::Battlefield, fixture());
    let [forest, bears] = ["Forest", "Grizzly Bears"]
        .map(|name| scenario.add_real_card(P1, name, Zone::Graveyard, fixture()));
    let plains = scenario.add_real_card(P0, "Plains", Zone::Graveyard, fixture());
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, fixture());
    let mana = |colors: &[(ManaType, usize)]| -> Vec<ManaUnit> {
        colors
            .iter()
            .flat_map(|&(color, count)| {
                vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count]
            })
            .collect()
    };
    scenario.with_mana_pool(
        P0,
        mana(&[
            (ManaType::White, 2),
            (ManaType::Black, 3),
            (ManaType::Green, 2),
        ]),
    );
    scenario.with_mana_pool(P1, mana(&[(ManaType::Blue, 7)]));
    let eerie = scenario.add_real_card(P0, "Eerie Ultimatum", Zone::Hand, fixture());
    let mut runner = scenario.build();
    runner.cast(eerie).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(commandeer).target_object(eerie).commit();
    for _ in 0..12 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            _ => break,
        };
        runner.act(action).expect("the stack resolves");
    }
    let offer = |runner: &GameRunner| match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => Some((*player, id_set(cards))),
        _ => None,
    };
    assert_eq!(zone_of(&runner, commandeer), Zone::Graveyard);
    assert_eq!(offer(&runner), Some((P1, id_set(&[forest]))));

    for leaver in [P0, P1, P2] {
        for mut runner in [
            GameRunner::from_state(runner.state().clone()),
            restored(&runner),
        ] {
            runner
                .act(GameAction::Concede { player_id: leaver })
                .expect("concede");
            let expected = match leaver {
                P0 => vec![forest],
                P1 => vec![],
                _ => vec![forest, bears],
            };
            if leaver != P1 {
                assert_eq!(offer(&runner), Some((P1, id_set(&expected))));
                pick(&mut runner, &expected);
            }
            assert_complete(runner.state());
            assert!(runner.state().resolution_stack.is_empty());
            let battlefield: HashSet<ObjectId> = [forest, bears, plains, eerie]
                .into_iter()
                .filter(|&id| {
                    let object = runner.state().objects.get(&id);
                    object.is_some_and(|object| object.zone == Zone::Battlefield)
                })
                .collect();
            assert_eq!(battlefield, id_set(&expected), "{leaver:?} left");
            for id in expected {
                assert_eq!(runner.state().objects[&id].controller, P1);
            }
            if leaver != P0 {
                assert_eq!(zone_of(&runner, plains), Zone::Graveyard);
                assert_eq!(zone_of(&runner, eerie), Zone::Graveyard);
            }
        }
    }
}

/// CR 724.4 + CR 724.5: P0 controls P1's turn with Mindslaver. P0 answers P1's Sludge Titan,
/// so P0 alone gets the source, its text and the legal picks; P1's cards go to P1's hand.
#[test]
fn the_player_who_controls_the_turn_gets_the_titans_prompt() {
    let mut scenario = main_phase();
    let slaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, fixture());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 4],
    );
    let titan = scenario
        .add_creature_to_hand_from_oracle(P1, "Sludge Titan", 6, 6, TITAN)
        .id();
    let [_drawn, bears, wurm, forest] = ["Opt", "Grizzly Bears", "Craw Wurm", "Forest"]
        .map(|name| scenario.add_real_card(P1, name, Zone::Library, fixture()));
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Opt", Zone::Library, fixture());
        }
    }
    let mut runner = scenario.build();
    runner
        .activate(slaver, 0)
        .target_player(P1)
        .pay_with(&[slaver])
        .resolve();
    for _ in 0..64 {
        if runner.state().active_player == P1 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(runner.state().turn_decision_controller, Some(P0));
    let card_id = runner.state().objects[&titan].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: titan,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts P1's Titan");
    for _ in 0..8 {
        if at_pick(&runner) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let WaitingFor::ChooseFromZoneChoice { player: P1, .. } = runner.state().waiting_for else {
        panic!("got {}", runner.state().waiting_for.variant_name());
    };

    let asked = views(&runner, P0);
    assert_eq!(
        asked.choice_source.map(|source| source.name),
        Some("Sludge Titan".to_string())
    );
    assert!(asked
        .choice_source_rules
        .is_some_and(|rules| rules.contains("mill five cards")));
    let picks = published_picks(&runner, P0).expect("P0 picks");
    assert_eq!(picks.len(), 6, "none, three singles and two pairs");
    assert!(!picks.contains(&id_set(&[bears, wurm])));
    let other = views(&runner, P1);
    assert_eq!(
        (other.choice_source, other.choice_source_rules),
        (None, None)
    );
    assert_eq!(other.legal_description_picks, None);

    assert_refused(&mut runner, &[bears, wurm]);
    pick(&mut runner, &[wurm, forest]);
    assert_zones(&runner, &[wurm, forest], Zone::Hand);
    assert_eq!(
        runner.state().players[1]
            .hand
            .iter()
            .filter(|id| [wurm, forest].contains(id))
            .count(),
        2
    );
    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
    assert_complete(runner.state());
}

/// CR 800.4a: Eivor's controller leaves at the prompt with the milled cards, and the others
/// play on. A Forest in another player's graveyard is not picked up instead.
#[test]
fn eivors_controller_may_leave_at_the_prompt() {
    let mut bystander = None;
    let e = eivor_connects_in(three_players(), ["Urza's Saga", "Forest"], |scenario| {
        bystander = Some(scenario.add_real_card(P1, "Forest", Zone::Graveyard, fixture()));
    });
    assert_eq!(offered(&e.runner).1, 2);
    for mut runner in [
        GameRunner::from_state(e.runner.state().clone()),
        restored(&e.runner),
    ] {
        runner
            .act(GameAction::Concede { player_id: P0 })
            .expect("concede");
        assert_complete(runner.state());
        assert!(runner.state().resolution_stack.is_empty());
        assert!(!matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(zone_of(&runner, bystander.expect("added")), Zone::Graveyard);
    }
}
