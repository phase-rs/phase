//! CR 614.15: a second line that replaces one PART of the first ("instead of one",
//! "instead of putting it into your hand") keeps the rest of the printed instructions.
//!
//! Caravan Vigil (search destination), See the Unwritten (keep count) and Nissa's
//! Pilgrimage (search count); Peregrination pins the split delivery they share.
//! Oracle text is verbatim from MTGJSON.

use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const CARAVAN_VIGIL: &str = "Search your library for a basic land card, reveal it, put it into your hand, then shuffle.\nMorbid — You may put that card onto the battlefield instead of putting it into your hand if a creature died this turn.";
const SEE_THE_UNWRITTEN: &str = "Reveal the top eight cards of your library. You may put a creature card from among them onto the battlefield. Put the rest into your graveyard.\nFerocious — If you control a creature with power 4 or greater, you may put two creature cards onto the battlefield instead of one.";
const NISSAS_PILGRIMAGE: &str = "Search your library for up to two basic Forest cards, reveal those cards, and put one onto the battlefield tapped and the rest into your hand. Then shuffle.\nSpell mastery — If there are two or more instant and/or sorcery cards in your graveyard, search your library for up to three basic Forest cards instead of two.";
const PEREGRINATION: &str = "Search your library for up to two basic land cards, reveal those cards, and put one onto the battlefield tapped and the other into your hand. Shuffle, then scry 1. (Look at the top card of your library. You may put that card on the bottom.)";
const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";
const SOUL_WARDEN: &str = "Whenever another creature enters, you gain 1 life.";

fn scenario_with_mana(mana: &[(ManaType, usize)]) -> GameScenario {
    table_with_mana(2, mana)
}

fn table_with_mana(players: u8, mana: &[(ManaType, usize)]) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .flat_map(|&(color, count)| std::iter::repeat_n(color, count))
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

/// Put cards staged on the battlefield into their owner's library before the cast.
fn move_to_library(runner: &mut GameRunner, cards: &[ObjectId]) {
    for &card in cards {
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::pregame(card, Zone::Library),
            &mut Vec::new()
        ));
    }
}

/// Pass priority until a player choice opens or the stack is empty. Only the order of
/// simultaneous triggers is answered here; every other choice stays open.
fn pass_to_pause(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..24 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => return,
        };
        events.extend(runner.act(action).unwrap().events);
    }
    panic!("priority did not reach a choice or settle");
}

/// Cast `spell` from hand and pass to its first choice.
fn cast_to_pause(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    runner.cast(spell).commit();
    let mut events = Vec::new();
    pass_to_pause(runner, &mut events);
    events
}

fn select(runner: &mut GameRunner, events: &mut Vec<GameEvent>, cards: &[ObjectId]) {
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: cards.to_vec(),
            })
            .unwrap()
            .events,
    );
}

fn decide(runner: &mut GameRunner, events: &mut Vec<GameEvent>, accept: bool) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected the \"you may\" choice, got {:?}",
        runner.state().waiting_for
    );
    events.extend(
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .unwrap()
            .events,
    );
}

fn assert_settled(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.pending_search_found_batch.is_none());
    assert!(state.active_library_searches.is_empty());
}

fn assert_zones(runner: &GameRunner, cards: &[ObjectId], zone: Zone) {
    for card in cards {
        let object = &runner.state().objects[card];
        assert_eq!(object.zone, zone, "{}", object.name);
    }
}

fn hand_size(runner: &GameRunner) -> usize {
    runner.state().players[0].hand.len()
}

fn sorted(cards: &[ObjectId]) -> Vec<ObjectId> {
    let mut cards = cards.to_vec();
    cards.sort_unstable_by_key(|id| id.0);
    cards
}

fn shuffle_count(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
        })
        .count()
}

fn revealed_cards(events: &[GameEvent]) -> Vec<Vec<ObjectId>> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed { card_ids, .. } => Some(sorted(card_ids)),
            _ => None,
        })
        .collect()
}

/// P0 must be searching with exactly `legal` on offer. Returns (limit, "up to").
fn search_prompt(runner: &GameRunner, legal: &[ObjectId]) -> (usize, bool) {
    let WaitingFor::SearchChoice {
        player: P0,
        cards,
        count,
        up_to,
        reveal: true,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's search choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(sorted(cards), sorted(legal));
    (*count, *up_to)
}

/// Answer the "put one onto the battlefield tapped and the rest into your hand" choice.
fn partition(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    found: &[ObjectId],
    battlefield: ObjectId,
) {
    let WaitingFor::SearchPartitionChoice {
        player: P0,
        cards,
        primary_destination: Zone::Battlefield,
        primary_count: 1,
        rest_destination: Zone::Hand,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's partition choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(sorted(cards), sorted(found));
    select(runner, events, &[battlefield]);
}

// ---------------------------------------------------------------------------
// Caravan Vigil
// ---------------------------------------------------------------------------

struct Vigil {
    runner: GameRunner,
    vigil: ObjectId,
    forest: Option<ObjectId>,
    nonbasic: ObjectId,
}

/// Caravan Vigil in hand and Evolving Wilds on top of the library, above a Forest if
/// `forest`. With `morbid`, a cast Lightning Bolt has already killed a creature.
fn vigil_setup(morbid: bool, forest: bool) -> Vigil {
    vigil_table(2, morbid, forest)
}

fn vigil_table(players: u8, morbid: bool, forest: bool) -> Vigil {
    let mut scenario = table_with_mana(players, &[(ManaType::Green, 1), (ManaType::Red, 1)]);
    let vigil = scenario
        .add_spell_to_hand_from_oracle(P0, "Caravan Vigil", false, CARAVAN_VIGIL)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let bolt = morbid.then(|| {
        let bolt = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Lightning Bolt",
                true,
                "Lightning Bolt deals 3 damage to any target.",
            )
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Red],
            })
            .id();
        (bolt, scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
    });
    let forest = forest.then(|| scenario.add_basic_land(P0, ManaColor::Green));
    let nonbasic = scenario.add_land_to_library_top(P0, "Evolving Wilds").id();
    let mut runner = scenario.build();
    if let Some(forest) = forest {
        move_to_library(&mut runner, &[forest]);
    }
    if let Some((bolt, bears)) = bolt {
        runner
            .cast(bolt)
            .target_object(bears)
            .resolve()
            .assert_zone(&[bears], Zone::Graveyard);
    }
    assert_eq!(hand_size(&runner), 1, "only Caravan Vigil is left in hand");
    Vigil {
        runner,
        vigil,
        forest,
        nonbasic,
    }
}

/// CR 614.15 + CR 614.6: with a creature dead this turn, the found land goes onto the
/// battlefield instead of into the hand, untapped, and the library is shuffled once.
#[test]
fn caravan_vigil_puts_the_found_land_onto_the_battlefield_after_a_death() {
    let mut table = vigil_setup(true, true);
    let forest = table.forest.unwrap();
    let mut events = cast_to_pause(&mut table.runner, table.vigil);
    assert_eq!(search_prompt(&table.runner, &[forest]).0, 1);
    select(&mut table.runner, &mut events, &[forest]);
    decide(&mut table.runner, &mut events, true);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[forest], Zone::Battlefield);
    assert!(!table.runner.state().objects[&forest].tapped);
    assert_eq!(hand_size(&table.runner), 0);
    // CR 701.20a: only the found card is revealed.
    assert_eq!(revealed_cards(&events), vec![vec![forest]]);
    assert_eq!(shuffle_count(&events), 1);
    assert_zones(&table.runner, &[table.nonbasic], Zone::Library);
    assert_zones(&table.runner, &[table.vigil], Zone::Graveyard);
}

/// CR 608.2c: without a death this turn the printed delivery stands and nothing is offered.
#[test]
fn caravan_vigil_puts_the_found_land_into_hand_without_a_death() {
    let mut table = vigil_setup(false, true);
    let forest = table.forest.unwrap();
    let mut events = cast_to_pause(&mut table.runner, table.vigil);
    search_prompt(&table.runner, &[forest]);
    select(&mut table.runner, &mut events, &[forest]);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[forest], Zone::Hand);
    assert_eq!(revealed_cards(&events), vec![vec![forest]]);
    assert_eq!(shuffle_count(&events), 1);
}

/// CR 608.2d: "You can choose to put the basic land card into your hand even if a
/// creature died the turn you cast Caravan Vigil."
#[test]
fn caravan_vigil_declined_put_leaves_the_land_in_hand() {
    let mut table = vigil_setup(true, true);
    let forest = table.forest.unwrap();
    let mut events = cast_to_pause(&mut table.runner, table.vigil);
    search_prompt(&table.runner, &[forest]);
    select(&mut table.runner, &mut events, &[forest]);
    decide(&mut table.runner, &mut events, false);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[forest], Zone::Hand);
    assert_eq!(revealed_cards(&events), vec![vec![forest]]);
    assert_eq!(shuffle_count(&events), 1);
}

/// CR 701.23b + CR 608.2d + CR 609.3: with no card found, no put is offered; the
/// library is still shuffled.
#[test]
fn caravan_vigil_without_a_found_land_offers_no_put() {
    for forest_present in [false, true] {
        let mut table = vigil_setup(true, forest_present);
        let mut events = cast_to_pause(&mut table.runner, table.vigil);
        if let Some(forest) = table.forest {
            search_prompt(&table.runner, &[forest]);
            select(&mut table.runner, &mut events, &[]);
            assert_zones(&table.runner, &[forest], Zone::Library);
        }
        assert_settled(&table.runner);
        assert_zones(&table.runner, &[table.vigil], Zone::Graveyard);
        assert_zones(&table.runner, &[table.nonbasic], Zone::Library);
        assert_eq!(hand_size(&table.runner), 0);
        assert!(revealed_cards(&events).is_empty());
        assert_eq!(shuffle_count(&events), 1);
    }
}

// ---------------------------------------------------------------------------
// See the Unwritten
// ---------------------------------------------------------------------------

struct Unwritten {
    runner: GameRunner,
    spell: ObjectId,
    creatures: Vec<ObjectId>,
    noncreatures: Vec<ObjectId>,
    ninth: ObjectId,
}

/// See the Unwritten in hand. The top eight cards are `creatures` (name, power and
/// toughness, Oracle text) and sorceries; a ninth card, a creature, lies below them.
fn unwritten_setup(
    mut scenario: GameScenario,
    creatures: &[(&str, i32, Option<&str>)],
) -> Unwritten {
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "See the Unwritten", false, SEE_THE_UNWRITTEN)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();
    // The library is built from the bottom up.
    let ninth = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .id();
    let noncreatures = (creatures.len()..8)
        .map(|_| {
            scenario
                .add_spell_to_library_top(P0, "Divination", false)
                .id()
        })
        .collect();
    let creatures = creatures
        .iter()
        .map(|&(name, size, oracle)| {
            let mut card = scenario.add_creature_to_library_top(P0, name, size, size);
            if let Some(oracle) = oracle {
                card.from_oracle_text(oracle);
            }
            card.id()
        })
        .collect();
    Unwritten {
        runner: scenario.build(),
        spell,
        creatures,
        noncreatures,
        ninth,
    }
}

fn unwritten_mana() -> GameScenario {
    scenario_with_mana(&[(ManaType::Green, 6)])
}

const WARDEN: (&str, i32, Option<&str>) = ("Soul Warden", 1, Some(SOUL_WARDEN));

/// P0 must be choosing among the eight revealed cards, with exactly the creatures
/// selectable and none required. Returns the limit.
fn dig_limit(table: &Unwritten) -> usize {
    let WaitingFor::DigChoice {
        player: P0,
        cards,
        keep_count,
        up_to: true,
        selectable_cards,
        ..
    } = &table.runner.state().waiting_for
    else {
        panic!(
            "expected P0's choice among the revealed cards, got {:?}",
            table.runner.state().waiting_for
        );
    };
    let revealed: Vec<_> = table
        .creatures
        .iter()
        .chain(&table.noncreatures)
        .copied()
        .collect();
    assert_eq!(revealed.len(), 8);
    assert_eq!(sorted(cards), sorted(&revealed));
    assert_eq!(sorted(selectable_cards), sorted(&table.creatures));
    *keep_count
}

/// CR 614.15 + CR 603.6a: with a 4-power creature, two creature cards enter at the same
/// time, so each Soul Warden sees the other. Only the upgraded effect happens.
#[test]
fn see_the_unwritten_puts_two_creatures_simultaneously_with_a_four_power_creature() {
    let mut scenario = unwritten_mana();
    scenario.add_creature(P0, "Rumbling Baloth", 4, 4);
    let mut table = unwritten_setup(scenario, &[WARDEN, WARDEN]);
    let life = table.runner.life(P0);
    let mut events = cast_to_pause(&mut table.runner, table.spell);
    assert_eq!(dig_limit(&table), 2);
    let wardens = table.creatures.clone();
    select(&mut table.runner, &mut events, &wardens);
    pass_to_pause(&mut table.runner, &mut events);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &wardens, Zone::Battlefield);
    assert_zones(&table.runner, &table.noncreatures, Zone::Graveyard);
    assert_zones(&table.runner, &[table.ninth], Zone::Library);
    assert_eq!(table.runner.life(P0), life + 2);
}

/// CR 608.2h: ferocious is determined before any creature card is put, from P0's own
/// creatures. Neither P1's Baloth nor the one P0 just put onto the battlefield counts.
#[test]
fn see_the_unwritten_checks_power_once_and_only_for_its_controller() {
    let mut scenario = unwritten_mana();
    scenario.add_creature(P0, "Centaur Courser", 3, 3);
    scenario.add_creature(P1, "Rumbling Baloth", 4, 4);
    let mut table = unwritten_setup(scenario, &[("Rumbling Baloth", 4, None), WARDEN]);
    let mut events = cast_to_pause(&mut table.runner, table.spell);
    assert_eq!(dig_limit(&table), 1);
    let (baloth, warden) = (table.creatures[0], table.creatures[1]);
    select(&mut table.runner, &mut events, &[baloth]);
    pass_to_pause(&mut table.runner, &mut events);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[baloth], Zone::Battlefield);
    assert_eq!(table.runner.state().objects[&baloth].controller, P0);
    assert_zones(&table.runner, &[warden], Zone::Graveyard);
    assert_zones(&table.runner, &table.noncreatures, Zone::Graveyard);
    assert_zones(&table.runner, &[table.ninth], Zone::Library);
}

/// CR 608.2d: the upgrade is optional and the printed choice is optional too, so none
/// or one of the creature cards may be put. CR 609.3: one creature card is all there is.
#[test]
fn see_the_unwritten_upgraded_choice_allows_fewer_than_two() {
    for (revealed, picked) in [(2, 0), (2, 1), (1, 1)] {
        let mut scenario = unwritten_mana();
        scenario.add_creature(P0, "Rumbling Baloth", 4, 4);
        let mut table = unwritten_setup(scenario, &vec![WARDEN; revealed]);
        let mut events = cast_to_pause(&mut table.runner, table.spell);
        assert_eq!(dig_limit(&table).min(revealed), revealed);
        let (put, left) = table.creatures.split_at(picked);
        let (put, left) = (put.to_vec(), left.to_vec());
        select(&mut table.runner, &mut events, &put);
        pass_to_pause(&mut table.runner, &mut events);
        assert_settled(&table.runner);
        assert_zones(&table.runner, &put, Zone::Battlefield);
        assert_zones(&table.runner, &left, Zone::Graveyard);
        assert_zones(&table.runner, &table.noncreatures, Zone::Graveyard);
        assert_zones(&table.runner, &[table.ninth], Zone::Library);
    }
}

// ---------------------------------------------------------------------------
// Nissa's Pilgrimage
// ---------------------------------------------------------------------------

struct Pilgrimage {
    runner: GameRunner,
    spell: ObjectId,
    forests: Vec<ObjectId>,
    plains: ObjectId,
}

/// Nissa's Pilgrimage in hand, `graveyard` (name, is an instant) in P0's graveyard, and
/// `forests` Forests with one Plains in the library.
fn pilgrimage_setup(graveyard: &[(&str, bool)], forests: usize) -> Pilgrimage {
    pilgrimage_table(2, graveyard, forests)
}

fn pilgrimage_table(players: u8, graveyard: &[(&str, bool)], forests: usize) -> Pilgrimage {
    let mut scenario = table_with_mana(players, &[(ManaType::Green, 3)]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Nissa's Pilgrimage", false, NISSAS_PILGRIMAGE)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    for &(name, is_instant) in graveyard {
        scenario.add_spell_to_graveyard(P0, name, is_instant);
    }
    // "Your graveyard": an opponent's cards never count.
    for (name, is_instant) in SPELL_MASTERY {
        scenario.add_spell_to_graveyard(P1, name, is_instant);
    }
    let forests: Vec<_> = (0..forests)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    move_to_library(&mut runner, &forests);
    move_to_library(&mut runner, &[plains]);
    Pilgrimage {
        runner,
        spell,
        forests,
        plains,
    }
}

const SPELL_MASTERY: [(&str, bool); 2] = [("Divination", false), ("Lightning Bolt", true)];

/// CR 608.2c: with one instant or sorcery card in the graveyard the search finds up to
/// two. "The spell itself won't count because it's still on the stack as you make this
/// check."
#[test]
fn nissas_pilgrimage_finds_two_without_spell_mastery() {
    for card in SPELL_MASTERY {
        let mut table = pilgrimage_setup(&[card], 3);
        let forests = table.forests.clone();
        let mut events = cast_to_pause(&mut table.runner, table.spell);
        assert_eq!(search_prompt(&table.runner, &forests), (2, true));
        select(&mut table.runner, &mut events, &forests[..2]);
        partition(&mut table.runner, &mut events, &forests[..2], forests[1]);
        assert_settled(&table.runner);
        assert_zones(&table.runner, &[forests[1]], Zone::Battlefield);
        assert!(table.runner.state().objects[&forests[1]].tapped);
        assert_zones(&table.runner, &[forests[0]], Zone::Hand);
        assert_eq!(hand_size(&table.runner), 1);
        assert_zones(&table.runner, &[forests[2], table.plains], Zone::Library);
        assert_eq!(shuffle_count(&events), 1);
    }
}

/// CR 614.15: "If the spell mastery ability applies, and you find three basic Forest
/// cards, one of them will be put onto the battlefield tapped and two of them will be
/// put into your hand."
#[test]
fn nissas_pilgrimage_finds_three_with_spell_mastery() {
    let mut table = pilgrimage_setup(&SPELL_MASTERY, 4);
    let forests = table.forests.clone();
    let mut events = cast_to_pause(&mut table.runner, table.spell);
    assert_eq!(search_prompt(&table.runner, &forests), (3, true));
    select(&mut table.runner, &mut events, &forests[..3]);
    partition(&mut table.runner, &mut events, &forests[..3], forests[1]);
    // One search only: no second search choice opens.
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[forests[1]], Zone::Battlefield);
    assert!(table.runner.state().objects[&forests[1]].tapped);
    assert_zones(&table.runner, &[forests[0], forests[2]], Zone::Hand);
    assert_eq!(hand_size(&table.runner), 2);
    assert_zones(&table.runner, &[forests[3], table.plains], Zone::Library);
    assert_eq!(revealed_cards(&events), vec![sorted(&forests[..3])]);
    assert_eq!(shuffle_count(&events), 1);
}

/// CR 701.23b + CR 609.3: fewer finds than allowed. "If you only find one basic Forest
/// card, you'll put it onto the battlefield tapped."
#[test]
fn nissas_pilgrimage_with_spell_mastery_delivers_fewer_finds() {
    for (in_library, found) in [(1, 1), (2, 2), (2, 0)] {
        let mut table = pilgrimage_setup(&SPELL_MASTERY, in_library);
        let forests = table.forests.clone();
        let mut events = cast_to_pause(&mut table.runner, table.spell);
        search_prompt(&table.runner, &forests);
        select(&mut table.runner, &mut events, &forests[..found]);
        if found == 2 {
            partition(&mut table.runner, &mut events, &forests, forests[0]);
        }
        assert_settled(&table.runner);
        if found > 0 {
            assert_zones(&table.runner, &[forests[0]], Zone::Battlefield);
            assert!(table.runner.state().objects[&forests[0]].tapped);
            assert_zones(&table.runner, &forests[1..], Zone::Hand);
        } else {
            assert_zones(&table.runner, &forests, Zone::Library);
        }
        assert_eq!(hand_size(&table.runner), found.saturating_sub(1));
        assert_zones(&table.runner, &[table.plains], Zone::Library);
        assert_eq!(shuffle_count(&events), 1);
    }
}

// ---------------------------------------------------------------------------
// Peregrination
// ---------------------------------------------------------------------------

/// CR 608.2c + CR 701.22a: the split is delivered once, and the shuffle and the scry
/// after it still happen. "You can choose to search for only one basic land card with
/// Peregrination. If you do, you'll put that card onto the battlefield tapped."
#[test]
fn peregrination_splits_the_found_lands_then_shuffles_and_scries() {
    for found in [2, 1] {
        let mut scenario = scenario_with_mana(&[(ManaType::Green, 4)]);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Peregrination", false, PEREGRINATION)
            .with_mana_cost(ManaCost::Cost {
                generic: 3,
                shards: vec![ManaCostShard::Green],
            })
            .id();
        let basics = [
            scenario.add_basic_land(P0, ManaColor::Green),
            scenario.add_basic_land(P0, ManaColor::White),
        ];
        let other = scenario
            .add_spell_to_library_top(P0, "Divination", false)
            .id();
        let mut runner = scenario.build();
        move_to_library(&mut runner, &basics);
        let mut events = cast_to_pause(&mut runner, spell);
        assert_eq!(search_prompt(&runner, &basics), (2, true));
        select(&mut runner, &mut events, &basics[..found]);
        if found == 2 {
            partition(&mut runner, &mut events, &basics, basics[1]);
        }
        let WaitingFor::ScryChoice { player: P0, cards } = &runner.state().waiting_for else {
            panic!("expected P0's scry, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(cards.len(), 1);
        let top = cards.clone();
        assert_eq!(shuffle_count(&events), 1);
        select(&mut runner, &mut events, &top);
        assert_settled(&runner);
        let (entered, other_basic, other_zone) = if found == 2 {
            (basics[1], basics[0], Zone::Hand)
        } else {
            (basics[0], basics[1], Zone::Library)
        };
        assert_zones(&runner, &[entered], Zone::Battlefield);
        assert!(runner.state().objects[&entered].tapped);
        assert_zones(&runner, &[other_basic], other_zone);
        assert_eq!(hand_size(&runner), found - 1);
        assert_zones(&runner, &[other], Zone::Library);
        assert_eq!(shuffle_count(&events), 1);
    }
}

// ---------------------------------------------------------------------------
// Another controller, and players who leave
// ---------------------------------------------------------------------------

/// CR 608.2c + CR 109.5: a player who takes the spell with Commandeer is its "you".
/// Their graveyard is checked for spell mastery, their library is searched, and the
/// cards go to them; the caster's own library is left alone.
#[test]
fn nissas_pilgrimage_taken_with_commandeer_reads_the_new_controllers_zones() {
    let mut scenario = scenario_with_mana(&[(ManaType::Green, 3)]);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 7],
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Nissa's Pilgrimage", false, NISSAS_PILGRIMAGE)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .with_mana_cost(ManaCost::Cost {
            generic: 5,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .id();
    // With Commandeer itself, P1 has two such cards; P0 has none.
    scenario.add_spell_to_graveyard(P1, "Divination", false);
    let casters_forest = scenario.add_basic_land(P0, ManaColor::Green);
    let forests: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P1, ManaColor::Green))
        .collect();
    let mut runner = scenario.build();
    move_to_library(&mut runner, &[casters_forest]);
    move_to_library(&mut runner, &forests);

    runner.cast(spell).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(commandeer).target_object(spell).commit();
    let mut events = Vec::new();
    pass_to_pause(&mut runner, &mut events);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        pass_to_pause(&mut runner, &mut events);
    }
    let WaitingFor::SearchChoice {
        player: P1,
        cards,
        count: 3,
        up_to: true,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P1's upgraded search, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(sorted(cards), sorted(&forests));
    select(&mut runner, &mut events, &forests);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::SearchPartitionChoice { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    select(&mut runner, &mut events, &forests[..1]);
    assert_settled(&runner);
    assert_zones(&runner, &forests[..1], Zone::Battlefield);
    assert_eq!(runner.state().objects[&forests[0]].controller, P1);
    assert!(runner.state().objects[&forests[0]].tapped);
    assert_zones(&runner, &forests[1..], Zone::Hand);
    assert_eq!(hand_size(&runner), 0);
    assert_zones(&runner, &[casters_forest], Zone::Library);
    assert!(runner.state().players[0].graveyard.contains(&spell));
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    apply(
        runner.state_mut(),
        player,
        GameAction::Concede { player_id: player },
    )
    .expect("CR 104.3a: a player may concede at any time");
}

/// CR 104.3a + CR 800.4a: the caster may leave while choosing which cards to find or
/// keep. The spell and its choice leave too, and the other two players play on.
#[test]
fn caster_conceding_while_choosing_cards_leaves_a_playable_game() {
    let vigil = {
        let mut table = vigil_table(3, true, true);
        cast_to_pause(&mut table.runner, table.vigil);
        search_prompt(&table.runner, &[table.forest.unwrap()]);
        table.runner
    };
    let unwritten = {
        let mut scenario = table_with_mana(3, &[(ManaType::Green, 6)]);
        scenario.add_creature(P0, "Rumbling Baloth", 4, 4);
        let mut table = unwritten_setup(scenario, &[WARDEN, WARDEN]);
        cast_to_pause(&mut table.runner, table.spell);
        assert_eq!(dig_limit(&table), 2);
        table.runner
    };
    let pilgrimage = {
        let mut table = pilgrimage_table(3, &SPELL_MASTERY, 3);
        cast_to_pause(&mut table.runner, table.spell);
        assert_eq!(search_prompt(&table.runner, &table.forests), (3, true));
        table.runner
    };
    for (spell, mut runner) in [
        ("Caravan Vigil", vigil),
        ("See the Unwritten", unwritten),
        ("Nissa's Pilgrimage", pilgrimage),
    ] {
        concede(&mut runner, P0);
        pass_to_pause(&mut runner, &mut Vec::new());
        assert_settled(&runner);
        let state = runner.state();
        assert!(state.players[0].is_eliminated, "{spell}");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player != P0),
            "{spell}: {:?}",
            state.waiting_for
        );
        assert!(
            state
                .objects
                .values()
                .all(|object| object.zone != Zone::Stack && object.zone != Zone::Battlefield),
            "{spell}"
        );
    }
}

/// CR 800.4a: an opponent leaving at the optional put does not cost the caster that choice.
#[test]
fn caravan_vigil_keeps_its_choice_when_an_opponent_concedes() {
    let mut table = vigil_table(3, true, true);
    let forest = table.forest.unwrap();
    let mut events = cast_to_pause(&mut table.runner, table.vigil);
    search_prompt(&table.runner, &[forest]);
    select(&mut table.runner, &mut events, &[forest]);
    concede(&mut table.runner, P1);
    decide(&mut table.runner, &mut events, true);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[forest], Zone::Battlefield);
    assert_eq!(hand_size(&table.runner), 0);
}

// ---------------------------------------------------------------------------
// Responses, copies and search replacements
// ---------------------------------------------------------------------------

const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const OPPOSITION_AGENT: &str = "Flash\nYou control your opponents while they're searching their libraries.\nWhile an opponent is searching their library, they exile each card they find. You may play those cards for as long as they remain exiled, and you may spend mana as though it were mana of any color to cast them.";

fn mana_cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

fn mana_pool(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count]
}

fn vigil_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Caravan Vigil", false, CARAVAN_VIGIL)
        .with_mana_cost(mana_cost(0, &[ManaCostShard::Green]))
        .id()
}

/// P0's Lightning Bolt and a P1 creature for it.
fn bolt_and_bears(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(mana_cost(0, &[ManaCostShard::Red]))
        .id();
    (bolt, scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
}

fn shuffles_by(events: &[GameEvent], player: PlayerId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } if *player_id == player
            )
        })
        .count()
}

/// CR 608.2c + CR 608.2h: both conditions are read as the spell resolves. A creature
/// dying in response turns morbid on; the only 4-power creature dying in response turns
/// ferocious off.
#[test]
fn conditions_changed_in_response_are_read_on_resolution() {
    // Morbid becomes true while Caravan Vigil is on the stack.
    let mut scenario = scenario_with_mana(&[(ManaType::Green, 1), (ManaType::Red, 1)]);
    let vigil = vigil_in_hand(&mut scenario);
    let (bolt, bears) = bolt_and_bears(&mut scenario);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    move_to_library(&mut runner, &[forest]);
    runner.cast(vigil).commit();
    runner.cast(bolt).target_object(bears).commit();
    let mut events = Vec::new();
    pass_to_pause(&mut runner, &mut events);
    assert_zones(&runner, &[bears], Zone::Graveyard);
    search_prompt(&runner, &[forest]);
    select(&mut runner, &mut events, &[forest]);
    decide(&mut runner, &mut events, true);
    assert_settled(&runner);
    assert_zones(&runner, &[forest], Zone::Battlefield);
    assert_eq!(shuffle_count(&events), 1);

    // Ferocious becomes false while See the Unwritten is on the stack.
    let mut scenario = unwritten_mana();
    scenario.with_mana_pool(P1, mana_pool(ManaType::Black, 3));
    let baloth = scenario.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
        .with_mana_cost(mana_cost(1, &[ManaCostShard::Black, ManaCostShard::Black]))
        .id();
    let mut table = unwritten_setup(scenario, &[WARDEN, WARDEN]);
    table.runner.cast(table.spell).commit();
    table.runner.act(GameAction::PassPriority).unwrap();
    table.runner.cast(murder).target_object(baloth).commit();
    let mut events = Vec::new();
    pass_to_pause(&mut table.runner, &mut events);
    assert_zones(&table.runner, &[baloth], Zone::Graveyard);
    assert_eq!(dig_limit(&table), 1);
    let put = table.creatures[0];
    let left = table.creatures[1];
    select(&mut table.runner, &mut events, &[put]);
    pass_to_pause(&mut table.runner, &mut events);
    assert_settled(&table.runner);
    assert_zones(&table.runner, &[put], Zone::Battlefield);
    assert_zones(&table.runner, &[left], Zone::Graveyard);
    assert_zones(&table.runner, &table.noncreatures, Zone::Graveyard);
}

/// CR 707.10 + CR 109.5: P1's Twincast copy of Caravan Vigil searches P1's library and
/// asks P1. P1's declined put leaves P1's land in P1's hand, and P0's original still
/// gets its own search, choice and shuffle afterwards.
#[test]
fn twincast_copy_and_original_vigil_each_follow_their_own_controller() {
    let mut scenario = scenario_with_mana(&[(ManaType::Green, 1), (ManaType::Red, 1)]);
    scenario.with_mana_pool(P1, mana_pool(ManaType::Blue, 2));
    let vigil = vigil_in_hand(&mut scenario);
    let (bolt, bears) = bolt_and_bears(&mut scenario);
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P1, "Twincast", true, TWINCAST)
        .with_mana_cost(mana_cost(0, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    move_to_library(&mut runner, &[forest, island]);
    runner
        .cast(bolt)
        .target_object(bears)
        .resolve()
        .assert_zone(&[bears], Zone::Graveyard);

    runner.cast(vigil).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(twincast).target_object(vigil).commit();
    let mut events = Vec::new();
    pass_to_pause(&mut runner, &mut events);

    let WaitingFor::SearchChoice {
        player: P1, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P1's search, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(sorted(cards), vec![island]);
    select(&mut runner, &mut events, &[island]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    events.extend(
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap()
            .events,
    );
    assert_zones(&runner, &[island], Zone::Hand);
    assert!(runner.state().players[1].hand.contains(&island));
    assert_zones(&runner, &[forest], Zone::Library);
    assert_eq!(shuffles_by(&events, P1), 1);
    assert_eq!(shuffles_by(&events, P0), 0);

    pass_to_pause(&mut runner, &mut events);
    search_prompt(&runner, &[forest]);
    select(&mut runner, &mut events, &[forest]);
    decide(&mut runner, &mut events, true);
    assert_settled(&runner);
    assert_zones(&runner, &[forest], Zone::Battlefield);
    assert_eq!(runner.state().objects[&forest].controller, P0);
    assert_zones(&runner, &[island], Zone::Hand);
    assert_eq!(shuffles_by(&events, P0), 1);
    assert_eq!(shuffles_by(&events, P1), 1);
}

/// CR 614.6 + CR 608.2d: with P1's Opposition Agent the found card is exiled instead of
/// found for P0, so "that card" is not there to put: no choice opens and the card must
/// not come back from exile. The library is still shuffled.
#[test]
fn opposition_agent_keeps_the_found_land_from_vigils_put() {
    let mut scenario = scenario_with_mana(&[(ManaType::Green, 1), (ManaType::Red, 1)]);
    scenario.add_creature_from_oracle(P1, "Opposition Agent", 3, 2, OPPOSITION_AGENT);
    let vigil = vigil_in_hand(&mut scenario);
    let (bolt, bears) = bolt_and_bears(&mut scenario);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    move_to_library(&mut runner, &[forest]);
    runner
        .cast(bolt)
        .target_object(bears)
        .resolve()
        .assert_zone(&[bears], Zone::Graveyard);
    let mut events = cast_to_pause(&mut runner, vigil);
    search_prompt(&runner, &[forest]);
    select(&mut runner, &mut events, &[forest]);
    assert_settled(&runner);
    assert_zones(&runner, &[forest], Zone::Exile);
    assert_eq!(hand_size(&runner), 0);
    assert_eq!(shuffle_count(&events), 1);
}

/// CR 101.2 + CR 609.3: under Mindlock Orb nobody can search. Neither upgraded spell
/// opens a choice, and each still shuffles once.
#[test]
fn mindlock_orb_leaves_only_the_shuffle() {
    let orb = "Players can't search libraries.";

    let mut scenario = scenario_with_mana(&[(ManaType::Green, 1), (ManaType::Red, 1)]);
    scenario.add_artifact_from_oracle(P1, "Mindlock Orb", orb);
    let vigil = vigil_in_hand(&mut scenario);
    let (bolt, bears) = bolt_and_bears(&mut scenario);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    move_to_library(&mut runner, &[forest]);
    runner
        .cast(bolt)
        .target_object(bears)
        .resolve()
        .assert_zone(&[bears], Zone::Graveyard);
    let events = cast_to_pause(&mut runner, vigil);
    assert_settled(&runner);
    assert_zones(&runner, &[forest], Zone::Library);
    assert_zones(&runner, &[vigil], Zone::Graveyard);
    assert_eq!(hand_size(&runner), 0);
    assert_eq!(shuffle_count(&events), 1);

    let mut scenario = scenario_with_mana(&[(ManaType::Green, 3)]);
    scenario.add_artifact_from_oracle(P1, "Mindlock Orb", orb);
    let pilgrimage = scenario
        .add_spell_to_hand_from_oracle(P0, "Nissa's Pilgrimage", false, NISSAS_PILGRIMAGE)
        .with_mana_cost(mana_cost(2, &[ManaCostShard::Green]))
        .id();
    for (name, is_instant) in SPELL_MASTERY {
        scenario.add_spell_to_graveyard(P0, name, is_instant);
    }
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    move_to_library(&mut runner, &[forest]);
    let events = cast_to_pause(&mut runner, pilgrimage);
    assert_settled(&runner);
    assert_zones(&runner, &[forest], Zone::Library);
    assert_eq!(hand_size(&runner), 0);
    assert_eq!(shuffle_count(&events), 1);
}
