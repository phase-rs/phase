//! A mandatory "put a card from among them onto the battlefield" pick offers only the cards that
//! can be put there (CR 608.2d), and a departure leaves only surviving candidates (CR 800.4a).

use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, EntryWithheldKeep, EntryWithheldPick, GameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{left_the_game, shared_card_db as load_db};

const P2: PlayerId = PlayerId(2);

const CAVALIER_OF_THORNS: &str = "Reach\nWhen this creature enters, reveal the top five cards of your library. Put a land card from among them onto the battlefield and the rest into your graveyard.\nWhen this creature dies, you may exile it. If you do, put another target card from your graveyard on top of your library.";
const GYRUDA: &str = "Companion — Your starting deck contains only cards with even mana values. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nWhen Gyruda enters, each player mills four cards. Put a creature card with an even mana value from among the milled cards onto the battlefield under your control.";
const AURORA_AWAKENER: &str = "Trample\nVivid — When this creature enters, reveal cards from the top of your library until you reveal X permanent cards, where X is the number of colors among permanents you control. Put any number of those permanent cards onto the battlefield, then put the rest of the revealed cards on the bottom of your library in a random order.";
const ANIMATE_ARTIFACT: &str = "Enchant artifact\nAs long as enchanted artifact isn't a creature, it's an artifact creature with power and toughness each equal to its mana value.";

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().library_of(player).iter().copied().collect()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_at_empty_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution must finish; got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

// ---- Birthing Ritual (prior-look keep) ----

struct RitualBoard {
    runner: GameRunner,
    bears: ObjectId,
    elves: ObjectId,
    top_seven: Vec<ObjectId>,
    buried: ObjectId,
}

fn ritual_board(caged: bool) -> RitualBoard {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Birthing Ritual", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    if caged {
        scenario.add_real_card(P1, "Grafdigger's Cage", Zone::Battlefield, db);
    }
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
    let mut top_seven = vec![elves];
    for _ in 0..6 {
        top_seven.push(scenario.add_real_card(P0, "Forest", Zone::Library, db));
    }
    let buried = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    RitualBoard {
        runner: scenario.build(),
        bears,
        elves,
        top_seven,
        buried,
    }
}

/// Reach the end step, resolve Birthing Ritual's look, accept the optional sacrifice and sacrifice
/// the Bears; stops at the first prompt after the sacrifice.
fn sacrifice_bears_to_ritual(board: &mut RitualBoard) {
    let runner = &mut board.runner;
    runner.advance_to_end_step();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => break,
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty attack");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before the sacrifice offer: {other:?}"),
        }
    }
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the sacrifice");
    if let WaitingFor::EffectZoneChoice {
        effect_kind: EffectKind::Sacrifice,
        ..
    } = runner.state().waiting_for
    {
        runner
            .act(GameAction::SelectCards {
                cards: vec![board.bears],
            })
            .expect("sacrifice the Bears");
    }
    assert_eq!(
        zone(runner, board.bears),
        Zone::Graveyard,
        "the sacrifice happened"
    );
}

/// CR 608.2d + CR 614.17d: under Grafdigger's Cage the looked-at Llanowar Elves can't enter, so
/// nothing is offered and all seven cards go to the bottom.
#[test]
fn birthing_ritual_offers_no_caged_creature() {
    let mut board = ritual_board(true);
    sacrifice_bears_to_ritual(&mut board);
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::DigChoice { .. }
        ),
        "no keep is offered; got {:?}",
        board.runner.state().waiting_for
    );
    assert_at_empty_priority(&board.runner);
    let lib = library(&board.runner, P0);
    assert_eq!(
        lib[0], board.buried,
        "the never-looked-at card is now on top"
    );
    let mut below = lib[1..].to_vec();
    below.sort();
    let mut expected = board.top_seven.clone();
    expected.sort();
    assert_eq!(
        below, expected,
        "the seven looked-at cards are on the bottom"
    );
}

/// Control: without the Cage the Elves are offered and can be put onto the battlefield.
#[test]
fn birthing_ritual_offers_the_creature_without_cage() {
    let mut board = ritual_board(false);
    sacrifice_bears_to_ritual(&mut board);
    let WaitingFor::DigChoice {
        selectable_cards, ..
    } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected DigChoice, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(selectable_cards, vec![board.elves]);
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.elves],
        })
        .expect("keep the Elves");
    assert_eq!(zone(&board.runner, board.elves), Zone::Battlefield);
}

fn mana(scenario: &mut GameScenario, color: ManaType, n: usize) {
    scenario.with_mana_pool(
        P0,
        (0..n)
            .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

// ---- Cavalier of Thorns (exact Dig keep) ----

struct CavalierReveal {
    runner: GameRunner,
    cavalier: ObjectId,
    arbor: ObjectId,
    forest: Option<ObjectId>,
    elves: Vec<ObjectId>,
}

/// Cavalier of Thorns cast in a `players`-player game under P1's Grafdigger's Cage, revealing
/// Dryad Arbor, optionally a Forest, and Llanowar Elves (five cards, the whole library); stops at
/// its `DigChoice`.
fn cavalier_reveal(players: u8, with_forest: bool) -> CavalierReveal {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Green, 5);
    let cavalier = scenario
        .add_creature_to_hand_from_oracle(P0, "Cavalier of Thorns", 5, 6, CAVALIER_OF_THORNS)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}{G}{G}"))
        .id();
    scenario.add_real_card(P1, "Grafdigger's Cage", Zone::Battlefield, db);
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Library, db);
    let forest = with_forest.then(|| scenario.add_real_card(P0, "Forest", Zone::Library, db));
    let elves = (0..if with_forest { 3 } else { 4 })
        .map(|_| scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db))
        .collect();
    let mut runner = scenario.build();
    runner.cast(cavalier).resolve();
    let reveal = CavalierReveal {
        runner,
        cavalier,
        arbor,
        forest,
        elves,
    };
    let WaitingFor::DigChoice {
        cards,
        kept_destination,
        up_to,
        ..
    } = reveal.runner.state().waiting_for.clone()
    else {
        panic!(
            "Cavalier must reveal and ask for a keep, got {:?}",
            reveal.runner.state().waiting_for
        );
    };
    let mut revealed = reveal.elves.clone();
    revealed.push(reveal.arbor);
    revealed.extend(reveal.forest);
    assert_eq!(
        sorted(cards),
        sorted(revealed),
        "the five cards are revealed"
    );
    assert_eq!(kept_destination, Some(Zone::Battlefield));
    assert!(!up_to, "the land keep is mandatory");
    assert_eq!(zone(&reveal.runner, reveal.cavalier), Zone::Battlefield);
    reveal
}

/// CR 608.2d + CR 614.17d + CR 609.3: under Grafdigger's Cage, Dryad Arbor (a land creature card
/// in a library) can't enter, so Cavalier keeps nothing and all five go to the graveyard.
#[test]
fn cavalier_of_thorns_keeps_nothing_when_the_only_land_is_caged() {
    let mut reveal = cavalier_reveal(2, false);
    let WaitingFor::DigChoice {
        keep_count,
        selectable_cards,
        ..
    } = reveal.runner.state().waiting_for.clone()
    else {
        unreachable!();
    };
    assert_eq!(keep_count, 0);
    assert!(selectable_cards.is_empty(), "offered {selectable_cards:?}");
    reveal
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("keeping nothing is the only answer");
    for id in reveal.elves.iter().chain([&reveal.arbor]) {
        assert_eq!(zone(&reveal.runner, *id), Zone::Graveyard);
    }
    assert_at_empty_priority(&reveal.runner);
}

/// CR 608.2d: with a Forest also revealed under the Cage, the Forest is the required keep.
#[test]
fn cavalier_of_thorns_must_keep_the_forest_under_cage() {
    let mut reveal = cavalier_reveal(2, true);
    let forest = reveal.forest.unwrap();
    let WaitingFor::DigChoice {
        keep_count,
        selectable_cards,
        ..
    } = reveal.runner.state().waiting_for.clone()
    else {
        unreachable!();
    };
    assert_eq!(selectable_cards, vec![forest]);
    assert_eq!(keep_count, 1);
    for refused in [vec![reveal.arbor], vec![]] {
        assert!(
            reveal
                .runner
                .act(GameAction::SelectCards {
                    cards: refused.clone()
                })
                .is_err(),
            "{refused:?} must be refused"
        );
    }
    reveal
        .runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("keep the Forest");
    assert_eq!(zone(&reveal.runner, forest), Zone::Battlefield);
    for id in reveal.elves.iter().chain([&reveal.arbor]) {
        assert_eq!(zone(&reveal.runner, *id), Zone::Graveyard);
    }
    assert_at_empty_priority(&reveal.runner);
}

// ---- Fetch Quest (ChangeZone zone pick) ----

struct FetchQuest {
    runner: GameRunner,
    familiar: ObjectId,
    milled: Vec<ObjectId>,
}

/// Casts Bramble Familiar's Fetch Quest from hand in a `players`-player game, with a Grafdigger's
/// Cage under each of `cages`, over a library of exactly `library` (top first) and resolves it.
fn cast_fetch_quest(
    players: u8,
    cages: &[PlayerId],
    p1_creature: bool,
    library: &[&str],
) -> FetchQuest {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Green, 7);
    let familiar = scenario.add_real_card(P0, "Bramble Familiar", Zone::Hand, db);
    for &controller in cages {
        scenario.add_real_card(controller, "Grafdigger's Cage", Zone::Battlefield, db);
    }
    if p1_creature {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    }
    let milled = library
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let card_id = runner.state().objects[&familiar].card_id;
    let waiting = runner
        .act(GameAction::CastSpell {
            object_id: familiar,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Bramble Familiar")
        .waiting_for;
    if let WaitingFor::CastOffer {
        kind: CastOfferKind::Adventure { .. },
        ..
    } = waiting
    {
        runner
            .act(GameAction::ChooseAdventureFace { creature: false })
            .expect("cast Fetch Quest");
    }
    runner.resolve_top();
    let quest = FetchQuest {
        runner,
        familiar,
        milled,
    };
    for id in &quest.milled {
        assert_ne!(
            zone(&quest.runner, *id),
            Zone::Library,
            "all seven are milled"
        );
    }
    quest
}

const SORCERIES: [&str; 3] = ["Divination", "Mind Rot", "Duress"];

/// CR 608.2d + CR 614.17d: under Grafdigger's Cage the milled Grizzly Bears can't enter, so the
/// milled Forest is put onto the battlefield with no choice.
#[test]
fn fetch_quest_puts_the_forest_when_the_creatures_are_caged() {
    let quest = cast_fetch_quest(
        2,
        &[P1],
        false,
        &[
            "Grizzly Bears",
            "Grizzly Bears",
            "Forest",
            SORCERIES[0],
            SORCERIES[1],
            SORCERIES[2],
            SORCERIES[0],
        ],
    );
    assert_at_empty_priority(&quest.runner);
    assert_eq!(zone(&quest.runner, quest.milled[2]), Zone::Battlefield);
    for bear in &quest.milled[..2] {
        assert_eq!(zone(&quest.runner, *bear), Zone::Graveyard);
    }
}

/// CR 608.2d + CR 609.3: with only caged creatures milled, nothing enters and nothing is asked.
#[test]
fn fetch_quest_puts_nothing_when_only_caged_creatures_are_milled() {
    let quest = cast_fetch_quest(
        2,
        &[P1],
        false,
        &[
            "Grizzly Bears",
            "Grizzly Bears",
            SORCERIES[0],
            SORCERIES[1],
            SORCERIES[2],
            SORCERIES[0],
            SORCERIES[1],
        ],
    );
    assert_at_empty_priority(&quest.runner);
    for bear in &quest.milled[..2] {
        assert_eq!(zone(&quest.runner, *bear), Zone::Graveyard);
    }
    assert_eq!(zone(&quest.runner, quest.familiar), Zone::Exile);
}

const AURA_AND_FOREST: [&str; 7] = [
    "Pacifism",
    "Forest",
    SORCERIES[0],
    SORCERIES[1],
    SORCERIES[2],
    SORCERIES[0],
    SORCERIES[1],
];

/// CR 303.4g + CR 608.2d: with no creature on the battlefield, Pacifism has nothing to enchant
/// and can't be chosen, so the Forest is the forced pick.
#[test]
fn fetch_quest_refuses_an_aura_with_no_host() {
    let quest = cast_fetch_quest(2, &[], false, &AURA_AND_FOREST);
    assert_at_empty_priority(&quest.runner);
    assert_eq!(zone(&quest.runner, quest.milled[1]), Zone::Battlefield);
    assert_eq!(zone(&quest.runner, quest.milled[0]), Zone::Graveyard);
}

/// Control: with a creature to enchant, Pacifism and the Forest are both options.
#[test]
fn fetch_quest_offers_an_aura_with_a_host() {
    let mut quest = cast_fetch_quest(2, &[], true, &AURA_AND_FOREST);
    let (pacifism, forest) = (quest.milled[0], quest.milled[1]);
    let WaitingFor::EffectZoneChoice {
        cards,
        count,
        up_to,
        ..
    } = quest.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected EffectZoneChoice, got {:?}",
            quest.runner.state().waiting_for
        );
    };
    assert_eq!(sorted(cards), sorted(vec![pacifism, forest]));
    assert_eq!((count, up_to), (1, false));
    quest
        .runner
        .act(GameAction::SelectCards {
            cards: vec![pacifism],
        })
        .expect("put Pacifism");
    let aura = &quest.runner.state().objects[&pacifism];
    assert_eq!(aura.zone, Zone::Battlefield);
    assert!(matches!(aura.attached_to, Some(AttachTarget::Object(_))));
}

/// CR 800.4a + CR 303.4g + CR 608.2d: when the only creature's controller concedes, Pacifism has
/// nothing left to enchant, so the Forest becomes the forced pick.
#[test]
fn fetch_quest_drops_an_aura_whose_only_host_left() {
    let mut quest = cast_fetch_quest(3, &[], true, &AURA_AND_FOREST);
    let (pacifism, forest) = (quest.milled[0], quest.milled[1]);
    let offer = |runner: &GameRunner| match runner.state().waiting_for.clone() {
        WaitingFor::EffectZoneChoice {
            cards,
            count,
            up_to,
            ..
        } => (cards, count, up_to),
        other => panic!("expected EffectZoneChoice, got {other:?}"),
    };
    let (cards, ..) = offer(&quest.runner);
    assert_eq!(sorted(cards), sorted(vec![pacifism, forest]));
    quest
        .runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert_eq!(offer(&quest.runner), (vec![forest], 1, false));
    for refused in [vec![pacifism], vec![]] {
        assert!(
            quest
                .runner
                .act(GameAction::SelectCards {
                    cards: refused.clone()
                })
                .is_err(),
            "{refused:?} must be refused"
        );
    }
    quest
        .runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("put the Forest");
    assert_eq!(zone(&quest.runner, forest), Zone::Battlefield);
    assert_eq!(zone(&quest.runner, pacifism), Zone::Graveyard);
    assert_at_empty_priority(&quest.runner);
}

// ---- Gyruda, Doom of Depths (departure) ----

struct GyrudaPick {
    runner: GameRunner,
    p1_bears: Vec<ObjectId>,
    p2_bear: Option<ObjectId>,
}

/// Three players; P1 mills two Grizzly Bears and two Forests, P0 four Forests, P2 four cards
/// (one Grizzly Bears when `p2_bear`). Casts Gyruda and stops at its pick.
fn gyruda_pick(p2_bear: bool) -> GyrudaPick {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Blue, 6);
    let gyruda = scenario
        .add_creature_to_hand_from_oracle(P0, "Gyruda, Doom of Depths", 6, 6, GYRUDA)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{U/B}{U/B}"))
        .id();
    let p1_bears = (0..2)
        .map(|_| scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db))
        .collect();
    for _ in 0..2 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    for _ in 0..4 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    let p2_bear = p2_bear.then(|| scenario.add_real_card(P2, "Grizzly Bears", Zone::Library, db));
    for _ in p2_bear.iter().count()..4 {
        scenario.add_real_card(P2, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.cast(gyruda).resolve();
    let pick = GyrudaPick {
        runner,
        p1_bears,
        p2_bear,
    };
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = pick.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected EffectZoneChoice, got {:?}",
            pick.runner.state().waiting_for
        );
    };
    let mut offered = pick.p1_bears.clone();
    offered.extend(pick.p2_bear);
    assert_eq!((player, count, up_to), (P0, 1, false));
    assert_eq!(sorted(cards), sorted(offered));
    assert_eq!(zone(&pick.runner, gyruda), Zone::Battlefield);
    pick
}

/// CR 800.4a + CR 400.7 + CR 609.3: when the only candidates' owner concedes, the pick has no
/// candidate left and the trigger finishes with nothing entering.
#[test]
fn gyruda_finishes_when_the_only_candidates_owner_concedes() {
    let mut pick = gyruda_pick(false);
    pick.runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert_at_empty_priority(&pick.runner);
    for bear in &pick.p1_bears {
        assert!(left_the_game(pick.runner.state(), *bear));
    }
}

/// CR 800.4a + CR 608.2d: with another player's creature still among the milled cards, the
/// controller must still take it, and a departed player's card can't be chosen.
#[test]
fn gyruda_still_requires_the_surviving_candidate() {
    let mut pick = gyruda_pick(true);
    let p2_bear = pick.p2_bear.unwrap();
    pick.runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    let WaitingFor::EffectZoneChoice {
        cards,
        count,
        up_to,
        ..
    } = pick.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected EffectZoneChoice, got {:?}",
            pick.runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![p2_bear]);
    assert_eq!((count, up_to), (1, false));
    for refused in [vec![pick.p1_bears[0]], vec![]] {
        assert!(
            pick.runner
                .act(GameAction::SelectCards {
                    cards: refused.clone()
                })
                .is_err(),
            "{refused:?} must be refused"
        );
    }
    pick.runner
        .act(GameAction::SelectCards {
            cards: vec![p2_bear],
        })
        .expect("take P2's Bears");
    let bear = &pick.runner.state().objects[&p2_bear];
    assert_eq!((bear.zone, bear.controller), (Zone::Battlefield, P0));
}

// ---- Aurora Awakener (reveal-until any-number keep) ----

/// CR 608.2d + CR 614.17d: X is 2 (green Aurora, red Goblin Guide), so the reveal stops at the
/// Forest; the caged Llanowar Elves are not an option.
#[test]
fn aurora_awakener_offers_no_caged_creature() {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Green, 7);
    let aurora = scenario.add_real_card(P0, "Aurora Awakener", Zone::Hand, db);
    // Goblin Guide enters before the Cage, which would keep it in the library.
    scenario.add_real_card(P0, "Goblin Guide", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grafdigger's Cage", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Library, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let buried = scenario.add_real_card(P0, "Duress", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(aurora).resolve();
    let WaitingFor::DigChoice {
        cards,
        selectable_cards,
        kept_destination,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected DigChoice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(cards, vec![elves, divination, forest]);
    assert_eq!(kept_destination, Some(Zone::Battlefield));
    assert_eq!(selectable_cards, vec![forest]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("put the Forest");
    assert_eq!(zone(&runner, forest), Zone::Battlefield);
    let lib = library(&runner, P0);
    assert_eq!(lib[0], buried, "the unrevealed card is now on top");
    assert_eq!(sorted(lib[1..].to_vec()), sorted(vec![elves, divination]));
}

/// CR 800.4a + CR 303.4g + CR 608.2d: when the only artifact's controller concedes, the revealed
/// Animate Artifact has nothing left to enchant and stops being an option.
#[test]
fn aurora_awakener_drops_an_aura_whose_only_host_left() {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Green, 7);
    let aurora = scenario
        .add_creature_to_hand_from_oracle(P0, "Aurora Awakener", 7, 7, AURORA_AWAKENER)
        .with_mana_cost(parse_mtgjson_mana_cost("{6}{G}"))
        .id();
    scenario.add_real_card(P0, "Goblin Guide", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P0, "Duress", Zone::Library, db);
    let aura = scenario
        .add_spell_to_library_top(P0, "Animate Artifact", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], ANIMATE_ARTIFACT)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"))
        .id();
    let mut runner = scenario.build();
    runner.cast(aurora).resolve();
    let selectable = |runner: &GameRunner| match runner.state().waiting_for.clone() {
        WaitingFor::DigChoice {
            selectable_cards,
            kept_destination,
            ..
        } => {
            assert_eq!(kept_destination, Some(Zone::Battlefield));
            selectable_cards
        }
        other => panic!("expected DigChoice, got {other:?}"),
    };
    assert_eq!(sorted(selectable(&runner)), sorted(vec![aura, forest]));
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert_eq!(selectable(&runner), vec![forest]);
    assert!(
        runner
            .act(GameAction::SelectCards { cards: vec![aura] })
            .is_err(),
        "the hostless Aura must be refused"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("put the Forest");
    assert_eq!(zone(&runner, forest), Zone::Battlefield);
    assert!(
        library(&runner, P0).contains(&aura),
        "the Aura stays in P0's library"
    );
}

// ---- Muxus, Goblin Grandee (mass put) ----

/// CR 608.2c + CR 614.17d: under Grafdigger's Cage the revealed Goblins can't enter, so they go
/// to the bottom with the rest.
#[test]
fn muxus_sends_caged_goblins_to_the_bottom() {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Red, 6);
    let muxus = scenario.add_real_card(P0, "Muxus, Goblin Grandee", Zone::Hand, db);
    scenario.add_real_card(P1, "Grafdigger's Cage", Zone::Battlefield, db);
    let goblins = vec![
        scenario.add_real_card(P0, "Goblin Guide", Zone::Library, db),
        scenario.add_real_card(P0, "Goblin Piker", Zone::Library, db),
    ];
    let forests: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Library, db))
        .collect();
    let buried = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(muxus).resolve();
    assert_at_empty_priority(&runner);
    let lib = library(&runner, P0);
    assert_eq!(lib[0], buried, "the unrevealed card is now on top");
    let mut revealed = goblins.clone();
    revealed.extend(forests);
    assert_eq!(sorted(lib[1..].to_vec()), sorted(revealed));
}

// ---- Withheld candidates after a departure ----

const CAGED_BEARS_AND_FORESTS: [&str; 7] = [
    "Grizzly Bears",
    "Forest",
    "Forest",
    SORCERIES[0],
    SORCERIES[1],
    SORCERIES[2],
    SORCERIES[0],
];

fn zone_offer(runner: &GameRunner) -> (Vec<ObjectId>, usize, bool) {
    match runner.state().waiting_for.clone() {
        WaitingFor::EffectZoneChoice {
            cards,
            count,
            up_to,
            ..
        } => (cards, count, up_to),
        other => panic!("expected EffectZoneChoice, got {other:?}"),
    }
}

fn zone_withheld(runner: &GameRunner) -> Option<EntryWithheldPick> {
    match runner.state().waiting_for.clone() {
        WaitingFor::EffectZoneChoice { entry_withheld, .. } => entry_withheld,
        other => panic!("expected EffectZoneChoice, got {other:?}"),
    }
}

fn dig_withheld(state: &GameState) -> Option<EntryWithheldKeep> {
    match state.waiting_for.clone() {
        WaitingFor::DigChoice { entry_withheld, .. } => entry_withheld,
        other => panic!("expected DigChoice, got {other:?}"),
    }
}

fn dig_offer(runner: &GameRunner) -> (Vec<ObjectId>, usize) {
    match runner.state().waiting_for.clone() {
        WaitingFor::DigChoice {
            selectable_cards,
            keep_count,
            ..
        } => (selectable_cards, keep_count),
        other => panic!("expected DigChoice, got {other:?}"),
    }
}

/// CR 800.4a + CR 608.2d + CR 614.17d: once the Cage's controller concedes, the milled Grizzly
/// Bears can enter, so it is offered beside the Forests and enters when chosen.
#[test]
fn fetch_quest_offers_a_caged_creature_once_the_cage_leaves() {
    let mut quest = cast_fetch_quest(3, &[P1], false, &CAGED_BEARS_AND_FORESTS);
    let (bears, forests) = (quest.milled[0], vec![quest.milled[1], quest.milled[2]]);
    assert_eq!(sorted(zone_offer(&quest.runner).0), sorted(forests.clone()));
    assert_eq!(
        zone_withheld(&quest.runner).map(|withheld| withheld.cards),
        Some(vec![bears])
    );
    quest
        .runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    let (cards, count, up_to) = zone_offer(&quest.runner);
    assert_eq!(sorted(cards), sorted(vec![bears, forests[0], forests[1]]));
    assert_eq!((count, up_to), (1, false));
    assert_eq!(zone_withheld(&quest.runner), None);
    assert!(
        quest
            .runner
            .act(GameAction::SelectCards { cards: vec![] })
            .is_err(),
        "the pick is still mandatory"
    );
    quest
        .runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("put the Bears");
    let bear = &quest.runner.state().objects[&bears];
    assert_eq!((bear.zone, bear.controller), (Zone::Battlefield, P0));
    for forest in forests {
        assert_eq!(zone(&quest.runner, forest), Zone::Graveyard);
    }
    assert_at_empty_priority(&quest.runner);
}

/// CR 800.4a + CR 614.17d: a second Cage still on the battlefield keeps the Bears withheld.
#[test]
fn fetch_quest_keeps_withholding_under_a_remaining_cage() {
    let mut quest = cast_fetch_quest(3, &[P1, P2], false, &CAGED_BEARS_AND_FORESTS);
    let (bears, forests) = (quest.milled[0], vec![quest.milled[1], quest.milled[2]]);
    quest
        .runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert_eq!(sorted(zone_offer(&quest.runner).0), sorted(forests));
    assert_eq!(
        zone_withheld(&quest.runner).map(|withheld| withheld.cards),
        Some(vec![bears])
    );
    assert!(
        quest
            .runner
            .act(GameAction::SelectCards { cards: vec![bears] })
            .is_err(),
        "the Bears can't enter"
    );
}

/// CR 800.4a + CR 608.2d + CR 614.17d: once the Cage's controller concedes, Dryad Arbor can
/// enter, so the land keep grows from zero to one and the Arbor is the required keep.
#[test]
fn cavalier_of_thorns_keeps_dryad_arbor_once_the_cage_leaves() {
    let mut reveal = cavalier_reveal(3, false);
    assert_eq!(dig_offer(&reveal.runner), (vec![], 0));
    assert_eq!(
        dig_withheld(reveal.runner.state()),
        Some(EntryWithheldKeep {
            cards: vec![reveal.arbor],
            keep_count: 1
        })
    );
    reveal
        .runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    assert_eq!(dig_offer(&reveal.runner), (vec![reveal.arbor], 1));
    assert!(
        reveal
            .runner
            .act(GameAction::SelectCards { cards: vec![] })
            .is_err(),
        "the land keep is mandatory"
    );
    reveal
        .runner
        .act(GameAction::SelectCards {
            cards: vec![reveal.arbor],
        })
        .expect("keep the Arbor");
    assert_eq!(zone(&reveal.runner, reveal.arbor), Zone::Battlefield);
    for id in &reveal.elves {
        assert_eq!(zone(&reveal.runner, *id), Zone::Graveyard);
    }
    assert_at_empty_priority(&reveal.runner);
}

/// CR 800.4a + CR 608.2d + CR 614.17d: once the Cage's controller concedes, the revealed Llanowar
/// Elves join the Forest as options and both enter.
#[test]
fn aurora_awakener_offers_a_caged_creature_once_the_cage_leaves() {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Green, 7);
    let aurora = scenario
        .add_creature_to_hand_from_oracle(P0, "Aurora Awakener", 7, 7, AURORA_AWAKENER)
        .with_mana_cost(parse_mtgjson_mana_cost("{6}{G}"))
        .id();
    scenario.add_real_card(P0, "Goblin Guide", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Grafdigger's Cage", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
    scenario.add_real_card(P0, "Divination", Zone::Library, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P0, "Duress", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(aurora).resolve();
    assert_eq!(dig_offer(&runner), (vec![forest], 1));
    assert_eq!(
        dig_withheld(runner.state()).map(|withheld| withheld.cards),
        Some(vec![elves])
    );
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede");
    let (selectable, keep_count) = dig_offer(&runner);
    assert_eq!(sorted(selectable), sorted(vec![elves, forest]));
    assert_eq!(keep_count, 2);
    assert_eq!(dig_withheld(runner.state()), None);
    runner
        .act(GameAction::SelectCards {
            cards: vec![elves, forest],
        })
        .expect("put both");
    for id in [elves, forest] {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
    }
}

// ---- Collected Company (private look) ----

/// CR 800.4a + CR 608.2d + CR 614.17d: once the Cage's controller concedes, the looked-at Llanowar
/// Elves can enter, so it becomes the one card the up-to-two keep can take.
#[test]
fn collected_company_offers_a_caged_creature_once_the_cage_leaves() {
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, ManaType::Green, 4);
    let coco = scenario.add_real_card(P0, "Collected Company", Zone::Hand, db);
    scenario.add_real_card(P2, "Grafdigger's Cage", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.cast(coco).resolve();
    assert_eq!(dig_offer(&runner), (vec![], 2));
    assert_eq!(
        dig_withheld(runner.state()),
        Some(EntryWithheldKeep {
            cards: vec![elves],
            keep_count: 2
        })
    );
    let view = |viewer| engine::game::visibility::filter_state_for_viewer(runner.state(), viewer);
    assert_eq!(
        dig_withheld(&view(P0)).map(|withheld| withheld.cards),
        Some(vec![elves])
    );
    assert_eq!(
        dig_withheld(&view(P1)),
        None,
        "P1 never sees the withheld card"
    );
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("concede");
    assert_eq!(dig_offer(&runner), (vec![elves], 1));
    assert_eq!(dig_withheld(runner.state()), None);
    runner
        .act(GameAction::SelectCards { cards: vec![elves] })
        .expect("keep the Elves");
    assert_eq!(zone(&runner, elves), Zone::Battlefield);
}
