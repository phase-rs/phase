//! CR 704.5a + CR 704.5b: "You don't lose the game for having 0 or less life" and "Players …
//! don't lose the game for drawing from an empty library" each switch off one state-based loss.
//! Every other way to lose stays open, unlike under Platinum Angel's "You can't lose the game"
//! (CR 101.2).
//!
//! P0 is the active player and casts every spell. The cards under test are placed with their
//! verbatim Oracle text, so no enters ability of theirs runs.

use std::collections::{BTreeMap, BTreeSet};

use engine::game::effects::attach::attach_to;
use engine::game::effects::deal_damage::DivisionDamage;
use engine::game::sba::check_state_based_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, LossReason};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, DistributionScope, LoopDetectionMode, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{Player, PlayerId};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

#[derive(Clone, Copy)]
enum Kind {
    Artifact,
    Enchantment,
    Creature(i32, i32),
}

#[derive(Clone, Copy)]
struct Card {
    name: &'static str,
    kind: Kind,
    text: &'static str,
}

const TRANSCENDENCE: Card = Card {
    name: "Transcendence",
    kind: Kind::Enchantment,
    text: "You don't lose the game for having 0 or less life.\nWhen you have 20 or more life, you lose the game.\nWhenever you lose life, you gain 2 life for each 1 life you lost. (Damage dealt to you causes you to lose life.)",
};
const PHYREXIAN_UNLIFE: Card = Card {
    name: "Phyrexian Unlife",
    kind: Kind::Enchantment,
    text: "You don't lose the game for having 0 or less life.\nAs long as you have 0 or less life, all damage is dealt to you as though its source had infect. (Damage is dealt to you in the form of poison counters.)",
};
const LICH: Card = Card {
    name: "Lich",
    kind: Kind::Enchantment,
    text: "As this enchantment enters, you lose life equal to your life total.\nYou don't lose the game for having 0 or less life.\nIf you would gain life, draw that many cards instead.\nWhenever you're dealt damage, sacrifice that many nontoken permanents. If you can't, you lose the game.\nWhen this enchantment is put into a graveyard from the battlefield, you lose the game.",
};
const LICHS_TOMB: Card = Card {
    name: "Lich's Tomb",
    kind: Kind::Artifact,
    text: "You don't lose the game for having 0 or less life.\nWhenever you lose life, sacrifice a permanent for each 1 life you lost. (Damage causes loss of life.)",
};
const SOUL_ECHO: Card = Card {
    name: "Soul Echo",
    kind: Kind::Enchantment,
    text: "This enchantment enters with X echo counters on it.\nYou don't lose the game for having 0 or less life.\nAt the beginning of your upkeep, sacrifice this enchantment if there are no echo counters on it. Otherwise, target opponent may choose that for each 1 damage that would be dealt to you until your next upkeep, you remove an echo counter from this enchantment instead.",
};
const GEORGIOU: Card = Card {
    name: "Georgiou, Terran Emperor",
    kind: Kind::Creature(4, 6),
    text: "You don't lose the game for having 0 or less life.\nAt the beginning of your end step, you lose 3 life and draw a card. Then if your life total is 0 or less, create ten 1/1 red Officer creature tokens.",
};
const PACT_WEAPON: Card = Card {
    name: "Pact Weapon",
    kind: Kind::Artifact,
    text: "As long as this Equipment is attached to a creature, you don't lose the game for having 0 or less life.\nWhenever equipped creature attacks, draw a card and reveal it. The creature gets +X/+X until end of turn and you lose X life, where X is that card's mana value.\nEquip\u{2014}Discard a card.",
};
const GRIMOIRE: Card = Card {
    name: "Marina Vendrell's Grimoire",
    kind: Kind::Artifact,
    text: "When Marina Vendrell's Grimoire enters, if you cast it, draw five cards.\nYou have no maximum hand size and don't lose the game for having 0 or less life.\nWhenever you gain life, draw that many cards.\nWhenever you lose life, discard that many cards. Then if you have no cards in hand, you lose the game.",
};
const MINE_MINE_MINE: Card = Card {
    name: "Mine, Mine, Mine!",
    kind: Kind::Enchantment,
    text: "When this enchantment enters, each player puts their library into their hand.\nPlayers have no maximum hand size and don't lose the game for drawing from an empty library.\nEach player can't cast more than one spell each turn.\nWhen this enchantment leaves the battlefield, each player shuffles their hand and graveyard into their library.",
};

/// P0's precombat main phase with four mana of each color. Libraries are empty.
fn board() -> GameScenario {
    fund(GameScenario::new())
}

fn fund(mut scenario: GameScenario) -> GameScenario {
    scenario.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ]
    .into_iter()
    .flat_map(|color| [color; 4])
    .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
    .collect();
    scenario.with_mana_pool(P0, mana);
    scenario
}

fn place(scenario: &mut GameScenario, owner: PlayerId, card: Card) -> ObjectId {
    match card.kind {
        Kind::Artifact => scenario
            .add_artifact_from_oracle(owner, card.name, card.text)
            .id(),
        Kind::Enchantment => scenario
            .add_enchantment_from_oracle(owner, card.name, card.text)
            .id(),
        Kind::Creature(power, toughness) => scenario
            .add_creature_from_oracle(owner, card.name, power, toughness, card.text)
            .id(),
    }
}

fn place_pact_weapon(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(owner, PACT_WEAPON.name, PACT_WEAPON.text)
        .with_subtypes(vec!["Equipment"])
        .id()
}

fn real(scenario: &mut GameScenario, owner: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("integration card fixture");
    scenario.add_real_card(owner, name, zone, db)
}

fn lands(scenario: &mut GameScenario, owner: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(owner, ManaColor::White))
        .collect()
}

fn hand(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario.add_card_to_hand(player, "Plains");
    }
}

fn library(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario.add_card_to_library_top(player, "Plains");
    }
}

fn player(runner: &GameRunner, id: PlayerId) -> &Player {
    &runner.state().players[usize::from(id.0)]
}

fn in_game(runner: &GameRunner, id: PlayerId) -> bool {
    !player(runner, id).is_eliminated
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn losses(events: &[GameEvent]) -> BTreeMap<PlayerId, BTreeSet<LossReason>> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, reasons } => Some((*player_id, reasons.clone())),
            _ => None,
        })
        .collect()
}

fn lost(players: &[PlayerId], reason: LossReason) -> BTreeMap<PlayerId, BTreeSet<LossReason>> {
    players
        .iter()
        .map(|&id| (id, BTreeSet::from([reason])))
        .collect()
}

/// `id` alone lost, for exactly `reason`, and a two-player game went to the other player.
fn assert_lost(runner: &GameRunner, events: &[GameEvent], id: PlayerId, reason: LossReason) {
    assert_eq!(losses(events), lost(&[id], reason));
    assert!(!in_game(runner, id));
    let other = if id == P0 { P1 } else { P0 };
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::GameOver { winner } if winner == Some(other)),
        "{:?}",
        runner.state().waiting_for
    );
}

/// Nobody lost, and the stack is empty at a priority window.
fn assert_play_continues(runner: &GameRunner, events: &[GameEvent]) {
    assert_eq!(losses(events), BTreeMap::new());
    assert!(runner.state().players.iter().all(|p| !p.is_eliminated));
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

/// Both sides pass once, so exactly the top object of the stack resolves (CR 117.4).
fn resolve_one(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = runner.pass_holding_team().expect("the first side passes");
    events.extend(runner.pass_holding_team().expect("the second side passes"));
    events
}

/// Resolves everything on the stack. A sacrifice prompt takes `sacrifices`; a discard prompt takes
/// the first cards offered. Stops at an empty stack or the end of the game.
fn settle(runner: &mut GameRunner, sacrifices: &[ObjectId]) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..30 {
        let state = runner.state();
        let cards = match &state.waiting_for {
            WaitingFor::GameOver { .. } => return events,
            WaitingFor::Priority { .. } if state.stack.is_empty() => return events,
            WaitingFor::Priority { .. } => {
                events.extend(runner.pass_holding_team().expect("pass priority"));
                continue;
            }
            WaitingFor::EffectZoneChoice { cards, count, .. } => sacrifices
                .iter()
                .copied()
                .filter(|id| cards.contains(id))
                .take(*count)
                .collect(),
            WaitingFor::DiscardChoice { cards, count, .. } => {
                cards.iter().copied().take(*count).collect()
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        events.extend(
            runner
                .act(GameAction::SelectCards { cards })
                .expect("the prompt takes the declared cards")
                .events,
        );
    }
    panic!("the stack did not settle: {:?}", runner.state().waiting_for);
}

/// CR 704.5a: with "You don't lose the game for having 0 or less life", a player at 0 stays in the
/// game. Lich and Lich's Tomb also make that player sacrifice three permanents: with three lands
/// to give, "If you can't, you lose the game" does not apply.
#[test]
fn zero_life_is_survived_by_every_plain_card() {
    for card in [
        TRANSCENDENCE,
        PHYREXIAN_UNLIFE,
        LICH,
        LICHS_TOMB,
        SOUL_ECHO,
        GEORGIOU,
    ] {
        let mut scenario = board();
        scenario.with_life(P1, 3);
        let source = place(&mut scenario, P1, card);
        let spare = lands(&mut scenario, P1, 3);
        let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
        let mut runner = scenario.build();
        runner.cast(spike).target_player(P1).commit();

        let mut events = resolve_one(&mut runner);
        assert_eq!(runner.life(P1), 0, "{}", card.name);
        assert!(in_game(&runner, P1), "{}", card.name);

        events.extend(settle(&mut runner, &spare));
        assert_play_continues(&runner, &events);
        assert_eq!(zone(&runner, source), Zone::Battlefield, "{}", card.name);
        let (life, spare_zone) = match card.name {
            "Transcendence" => (6, Zone::Battlefield),
            "Lich" | "Lich's Tomb" => (0, Zone::Graveyard),
            _ => (0, Zone::Battlefield),
        };
        assert_eq!(runner.life(P1), life, "{}", card.name);
        for land in spare {
            assert_eq!(zone(&runner, land), spare_zone, "{}", card.name);
        }
    }

    let mut scenario = board();
    scenario.with_life(P1, 3);
    let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(spike).target_player(P1).commit();
    let events = resolve_one(&mut runner);
    assert_lost(&runner, &events, P1, LossReason::LifeTotal);
}

/// CR 104.3e + CR 603.8: Transcendence's own "When you have 20 or more life, you lose the game" is
/// not stopped by its first line. 17 − 3 + 6 = 20 loses; 16 − 3 + 6 = 19 does not.
#[test]
fn transcendence_loses_at_twenty_life() {
    for (start, reaches_twenty) in [(17, true), (16, false)] {
        let mut scenario = board();
        scenario.with_life(P1, start);
        place(&mut scenario, P1, TRANSCENDENCE);
        let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
        let mut runner = scenario.build();
        runner.cast(spike).target_player(P1).commit();

        let mut events = resolve_one(&mut runner);
        assert_eq!(runner.life(P1), start - 3);
        events.extend(resolve_one(&mut runner));
        assert_eq!(runner.life(P1), start + 3);
        if reaches_twenty {
            assert_eq!(runner.state().stack.len(), 1, "the state trigger");
            assert_eq!(losses(&events), BTreeMap::new());
            let events = resolve_one(&mut runner);
            assert_lost(&runner, &events, P1, LossReason::EffectStatedLoss);
        } else {
            assert_play_continues(&runner, &events);
        }
    }
}

/// CR 104.3e + CR 611.3a: Lich's last ability loses the game at a positive life total.
#[test]
fn lich_put_into_a_graveyard_loses_the_game() {
    let mut scenario = board();
    scenario.with_life(P1, 5);
    let lich = place(&mut scenario, P1, LICH);
    let disenchant = real(&mut scenario, P0, "Disenchant", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(disenchant).target_object(lich).commit();

    let events = resolve_one(&mut runner);
    assert_eq!(zone(&runner, lich), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "Lich's trigger");
    assert_eq!(losses(&events), BTreeMap::new());

    let events = resolve_one(&mut runner);
    assert_lost(&runner, &events, P1, LossReason::EffectStatedLoss);
}

/// CR 704.5c: "You can still lose the game for other reasons, including having ten or more poison
/// counters" (Phyrexian Unlife ruling).
#[test]
fn ten_poison_counters_still_lose() {
    for card in [PHYREXIAN_UNLIFE, GEORGIOU, LICH] {
        for (start, loses) in [(9, true), (8, false)] {
            let mut scenario = board();
            place(&mut scenario, P1, card);
            library(&mut scenario, P0, 1);
            let prologue = real(&mut scenario, P0, "Prologue to Phyresis", Zone::Hand);
            let mut runner = scenario.build();
            runner.state_mut().players[1].poison_counters = start;
            runner.cast(prologue).commit();

            let events = resolve_one(&mut runner);
            assert_eq!(player(&runner, P1).poison_counters, start + 1);
            if loses {
                assert_lost(&runner, &events, P1, LossReason::Poison);
            } else {
                assert_play_continues(&runner, &events);
            }
        }
    }
}

/// CR 704.5b: drawing from an empty library still loses the game (the same ruling).
#[test]
fn drawing_from_an_empty_library_still_loses() {
    for card in [PHYREXIAN_UNLIFE, GEORGIOU, LICH] {
        for (cards, loses) in [(0, true), (3, false)] {
            let mut scenario = board();
            place(&mut scenario, P1, card);
            library(&mut scenario, P1, cards);
            let recall = real(&mut scenario, P0, "Ancestral Recall", Zone::Hand);
            let mut runner = scenario.build();
            runner.cast(recall).target_player(P1).commit();

            let events = resolve_one(&mut runner);
            if loses {
                assert_lost(&runner, &events, P1, LossReason::DrewFromEmptyLibrary);
            } else {
                assert_play_continues(&runner, &events);
                assert_eq!(player(&runner, P1).hand.len(), 3);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Route {
    ZeroLife,
    Poison,
    EmptyLibraryDraw,
    DoorToNothingness,
    LichDies,
}

/// Sends P1 down one way to lose the game, with or without Platinum Angel.
fn take_route(route: Route, angel: bool) -> (GameRunner, Vec<GameEvent>) {
    let mut scenario = board();
    if angel {
        real(&mut scenario, P1, "Platinum Angel", Zone::Battlefield);
    }
    library(&mut scenario, P0, 1);
    let (card, lich) = match route {
        Route::ZeroLife => {
            scenario.with_life(P1, 3);
            (real(&mut scenario, P0, "Lava Spike", Zone::Hand), None)
        }
        Route::Poison => (
            real(&mut scenario, P0, "Prologue to Phyresis", Zone::Hand),
            None,
        ),
        Route::EmptyLibraryDraw => (
            real(&mut scenario, P0, "Ancestral Recall", Zone::Hand),
            None,
        ),
        Route::DoorToNothingness => (
            real(&mut scenario, P0, "Door to Nothingness", Zone::Battlefield),
            None,
        ),
        Route::LichDies => {
            scenario.with_life(P1, 5);
            let lich = place(&mut scenario, P1, LICH);
            (
                real(&mut scenario, P0, "Disenchant", Zone::Hand),
                Some(lich),
            )
        }
    };
    let mut runner = scenario.build();
    match route {
        Route::ZeroLife | Route::EmptyLibraryDraw => {
            runner.cast(card).target_player(P1).commit();
        }
        Route::Poison => {
            runner.state_mut().players[1].poison_counters = 9;
            runner.cast(card).commit();
        }
        Route::DoorToNothingness => {
            runner.state_mut().objects.get_mut(&card).unwrap().tapped = false;
            let events = runner
                .activate(card, 0)
                .target_player(P1)
                .resolve()
                .events()
                .to_vec();
            return (runner, events);
        }
        Route::LichDies => {
            let lich = lich.expect("the route places Lich");
            runner.cast(card).target_object(lich).commit();
        }
    }
    let events = settle(&mut runner, &[]);
    (runner, events)
}

/// CR 101.2 + CR 104.3b-e: Platinum Angel's "You can't lose the game" stops every way to lose.
#[test]
fn platinum_angel_still_blocks_every_way_to_lose() {
    for (route, reason) in [
        (Route::ZeroLife, LossReason::LifeTotal),
        (Route::Poison, LossReason::Poison),
        (Route::EmptyLibraryDraw, LossReason::DrewFromEmptyLibrary),
        (Route::DoorToNothingness, LossReason::EffectStatedLoss),
        (Route::LichDies, LossReason::EffectStatedLoss),
    ] {
        let (runner, events) = take_route(route, true);
        assert_play_continues(&runner, &events);

        let (runner, events) = take_route(route, false);
        assert_lost(&runner, &events, P1, reason);
    }
}

/// CR 704.5a: at 0 life under both cards, either protection alone keeps P1 in the game.
#[test]
fn zero_life_is_survived_while_either_protection_remains() {
    let mut scenario = board();
    scenario.with_life(P1, 0);
    let unlife = place(&mut scenario, P1, PHYREXIAN_UNLIFE);
    let angel = real(&mut scenario, P1, "Platinum Angel", Zone::Battlefield);
    let murder = real(&mut scenario, P0, "Murder", Zone::Hand);
    let disenchant = real(&mut scenario, P0, "Disenchant", Zone::Hand);
    let mut runner = scenario.build();

    runner.cast(murder).target_object(angel).commit();
    let events = resolve_one(&mut runner);
    assert_eq!(zone(&runner, angel), Zone::Graveyard);
    assert_play_continues(&runner, &events);

    runner.cast(disenchant).target_object(unlife).commit();
    let events = resolve_one(&mut runner);
    assert_lost(&runner, &events, P1, LossReason::LifeTotal);
}

/// P1 at 17 life with Transcendence and Platinum Angel, and Lava Spike cast at P1.
fn transcendence_and_angel() -> GameRunner {
    let mut scenario = board();
    scenario.with_life(P1, 17);
    place(&mut scenario, P1, TRANSCENDENCE);
    real(&mut scenario, P1, "Platinum Angel", Zone::Battlefield);
    let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(spike).target_player(P1).commit();
    runner
}

/// CR 101.2 + CR 603.8: with Platinum Angel, Transcendence's "you lose the game" does nothing and
/// triggers again.
#[test]
fn transcendence_with_platinum_angel_never_loses() {
    let mut runner = transcendence_and_angel();
    let mut events = resolve_one(&mut runner);
    events.extend(resolve_one(&mut runner));
    for _ in 0..3 {
        assert_eq!(runner.life(P1), 20);
        assert!(!losses(&events).contains_key(&P1));
        if matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: None }
        ) {
            return;
        }
        assert!(in_game(&runner, P1));
        assert_eq!(runner.state().stack.len(), 1, "a new state trigger");
        events.extend(resolve_one(&mut runner));
    }
    assert_eq!(runner.life(P1), 20);
    assert!(!losses(&events).contains_key(&P1));
}

/// CR 104.4b: "If neither player wants to end the loop by removing one of these two cards from the
/// battlefield, the game ends in a draw" (Transcendence ruling).
#[test]
fn transcendence_with_platinum_angel_is_a_draw() {
    let mut runner = transcendence_and_angel();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let mut events = resolve_one(&mut runner);
    events.extend(resolve_one(&mut runner));
    for _ in 0..60 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(
            runner
                .act(GameAction::SetAutoPass {
                    mode: AutoPassRequest::UntilStackEmpty,
                })
                .expect("resolve the stack")
                .events,
        );
    }
    assert!(!losses(&events).contains_key(&P1));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: None }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// CR 611.3a: "If you're at 0 or less life and Phyrexian Unlife leaves the battlefield, you'll lose
/// the game"; the same when an opponent takes control of Lich (their rulings). Lich never reached
/// a graveyard, so only the state-based action explains that loss.
#[test]
fn the_exemption_ends_with_its_source() {
    let mut scenario = board();
    scenario.with_life(P1, -1);
    let unlife = place(&mut scenario, P1, PHYREXIAN_UNLIFE);
    let disenchant = real(&mut scenario, P0, "Disenchant", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(disenchant).target_object(unlife).commit();
    assert!(in_game(&runner, P1));
    let events = resolve_one(&mut runner);
    assert_lost(&runner, &events, P1, LossReason::LifeTotal);

    let mut scenario = board();
    scenario.with_life(P1, 0);
    let lich = place(&mut scenario, P1, LICH);
    let steal = real(&mut scenario, P0, "Steal Enchantment", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(steal).target_object(lich).commit();
    assert!(in_game(&runner, P1));
    let events = resolve_one(&mut runner);
    assert_lost(&runner, &events, P1, LossReason::LifeTotal);
}

/// CR 109.5: "you" is Lich's current controller, so the player who takes it is protected.
#[test]
fn the_exemption_follows_its_source_to_a_new_controller() {
    for stolen in [true, false] {
        let mut scenario = board();
        scenario.with_life(P0, 3);
        let spare = lands(&mut scenario, P0, 3);
        let lich = stolen.then(|| place(&mut scenario, P1, LICH));
        let steal = real(&mut scenario, P0, "Steal Enchantment", Zone::Hand);
        let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
        let mut runner = scenario.build();
        if let Some(lich) = lich {
            runner.cast(steal).target_object(lich).commit();
            resolve_one(&mut runner);
            assert_eq!(runner.state().objects[&lich].controller, P0);
        }
        runner.cast(spike).target_player(P0).commit();
        let mut events = resolve_one(&mut runner);
        assert_eq!(runner.life(P0), 0);
        let Some(lich) = lich else {
            assert_lost(&runner, &events, P0, LossReason::LifeTotal);
            continue;
        };
        assert!(in_game(&runner, P0));

        events.extend(settle(&mut runner, &spare));
        assert_play_continues(&runner, &events);
        assert_eq!((runner.life(P0), runner.life(P1)), (0, 20));
        assert_eq!(zone(&runner, lich), Zone::Battlefield);
        assert_eq!(zone(&runner, steal), Zone::Battlefield);
        for land in spare {
            assert_eq!(zone(&runner, land), Zone::Graveyard);
        }
    }
}

/// CR 611.3a + CR 704.5a: Pact Weapon protects its controller while it is attached to a creature,
/// whoever controls that creature, and only from the zero-life loss.
#[test]
fn pact_weapon_protects_only_while_attached_and_only_from_zero_life() {
    for creature_owner in [P1, P0] {
        let mut scenario = board();
        scenario.with_life(P1, 3);
        let weapon = place_pact_weapon(&mut scenario, P1);
        let creature = scenario.add_vanilla(creature_owner, 2, 2);
        let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
        let murder = real(&mut scenario, P0, "Murder", Zone::Hand);
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), weapon, creature);
        runner.cast(spike).target_player(P1).commit();
        let events = resolve_one(&mut runner);
        assert_eq!(runner.life(P1), 0);
        assert_play_continues(&runner, &events);

        runner.cast(murder).target_object(creature).commit();
        let events = resolve_one(&mut runner);
        assert_eq!(zone(&runner, creature), Zone::Graveyard);
        assert_lost(&runner, &events, P1, LossReason::LifeTotal);
    }

    let mut scenario = board();
    let weapon = place_pact_weapon(&mut scenario, P1);
    let creature = scenario.add_vanilla(P1, 2, 2);
    library(&mut scenario, P0, 1);
    let prologue = real(&mut scenario, P0, "Prologue to Phyresis", Zone::Hand);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), weapon, creature);
    runner.state_mut().players[1].poison_counters = 9;
    runner.cast(prologue).commit();
    let events = resolve_one(&mut runner);
    assert_lost(&runner, &events, P1, LossReason::Poison);
}

/// P0 ends its turn with nine cards in hand and `source`'s card under its player.
fn end_turn_with_nine_cards(source: Option<(PlayerId, Card)>) -> GameRunner {
    let mut scenario = board();
    if let Some((owner, card)) = source {
        place(&mut scenario, owner, card);
    }
    hand(&mut scenario, P0, 9);
    library(&mut scenario, P0, 2);
    library(&mut scenario, P1, 2);
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    runner
}

/// CR 402.2 + CR 514.1: the "no maximum hand size" half of the line. Mine, Mine, Mine! says
/// "Players", so it covers P0 whoever controls it.
#[test]
fn no_maximum_hand_size_is_kept_beside_the_exemption() {
    for source in [(P0, GRIMOIRE), (P0, MINE_MINE_MINE), (P1, MINE_MINE_MINE)] {
        let runner = end_turn_with_nine_cards(Some(source));
        assert_eq!(
            (runner.state().active_player, runner.state().phase),
            (P1, Phase::Upkeep),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(player(&runner, P0).hand.len(), 9);
    }

    let runner = end_turn_with_nine_cards(None);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardToHandSize {
                player: P0,
                count: 2,
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// CR 104.3e + CR 704.5a: Marina Vendrell's Grimoire keeps its controller in the game at 0 life,
/// but "Then if you have no cards in hand, you lose the game" still applies.
#[test]
fn grimoire_loses_with_an_empty_hand_but_not_at_zero_life() {
    for (life, cards, loses) in [(20, 0, true), (20, 5, false), (3, 5, false)] {
        let mut scenario = board();
        scenario.with_life(P1, life);
        place(&mut scenario, P1, GRIMOIRE);
        hand(&mut scenario, P1, cards);
        let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
        let mut runner = scenario.build();
        runner.cast(spike).target_player(P1).commit();

        let events = resolve_one(&mut runner);
        assert_eq!(runner.life(P1), life - 3);
        assert_eq!(losses(&events), BTreeMap::new());
        assert_eq!(runner.state().stack.len(), 1, "the life-loss trigger");

        let events = settle(&mut runner, &[]);
        if loses {
            assert_lost(&runner, &events, P1, LossReason::EffectStatedLoss);
        } else {
            assert_play_continues(&runner, &events);
        }
    }
}

/// CR 704.5b: Mine, Mine, Mine! covers every player's draw from an empty library and nothing else.
#[test]
fn mine_mine_mine_covers_only_the_empty_library_draw() {
    for (mine, affected) in [(true, P0), (true, P1), (false, P0), (false, P1)] {
        let mut scenario = board();
        if mine {
            place(&mut scenario, P0, MINE_MINE_MINE);
        }
        let recall = real(&mut scenario, P0, "Ancestral Recall", Zone::Hand);
        let mut runner = scenario.build();
        runner.cast(recall).target_player(affected).commit();
        let events = resolve_one(&mut runner);
        if mine {
            assert_play_continues(&runner, &events);
            assert!(
                player(&runner, affected).drew_from_empty_library,
                "reach guard: the draw was attempted"
            );
        } else {
            assert_lost(&runner, &events, affected, LossReason::DrewFromEmptyLibrary);
        }
    }

    for affected in [P0, P1] {
        let mut scenario = board();
        scenario.with_life(affected, 3);
        place(&mut scenario, P0, MINE_MINE_MINE);
        let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
        let mut runner = scenario.build();
        runner.cast(spike).target_player(affected).commit();
        let events = resolve_one(&mut runner);
        assert_lost(&runner, &events, affected, LossReason::LifeTotal);
    }
}

/// CR 704.5a: the damage forecast calls 2 damage lethal to a player at 2 life unless that player
/// survives having 0 life.
#[test]
fn damage_forecast_reads_the_zero_life_exemption() {
    for (card, lethal) in [
        (None, true),
        (Some(PHYREXIAN_UNLIFE), false),
        (Some(MINE_MINE_MINE), true),
    ] {
        let mut scenario = board();
        scenario.with_life(P1, 2);
        if let Some(card) = card {
            place(&mut scenario, P1, card);
        }
        let creature = scenario.add_vanilla(P1, 2, 2);
        let arc = real(&mut scenario, P0, "Arc Lightning", Zone::Hand);
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&arc].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: arc,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .expect("announce Arc Lightning");
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(creature), TargetRef::Player(P1)],
            })
            .expect("announce its targets");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DistributeAmong { .. }
        ));
        let forecast =
            DivisionDamage::pending(runner.state(), &DistributionScope::AnnouncedTargets)
                .forecast(&TargetRef::Player(P1), 2);
        assert_eq!(forecast.life_loss, 2, "reach guard: the hit takes life");
        assert_eq!(forecast.lethal_to_player, lethal);
    }
}

/// Two-Headed Giant: P0 and P1 against P2 and P3, with Phyrexian Unlife under P2.
fn two_headed_giant() -> GameScenario {
    let mut scenario = fund(GameScenario::new_with_format(
        FormatConfig::two_headed_giant(),
        4,
        42,
    ));
    place(&mut scenario, P2, PHYREXIAN_UNLIFE);
    scenario
}

/// CR 704.6a + CR 810.8a: the team shares one life total, so the exemption covers the team, and
/// only the team that has it.
#[test]
fn two_headed_giant_team_survives_zero_life() {
    let mut scenario = two_headed_giant();
    scenario.with_life(P2, 3);
    scenario.with_life(P3, 0);
    let spike = real(&mut scenario, P0, "Lava Spike", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(spike).target_player(P2).commit();
    let events = resolve_one(&mut runner);
    assert_eq!(player(&runner, P2).life + player(&runner, P3).life, 0);
    assert_play_continues(&runner, &events);

    let mut scenario = two_headed_giant();
    for id in [P0, P1, P2, P3] {
        scenario.with_life(id, 0);
    }
    let mut runner = scenario.build();
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(losses(&events), lost(&[P0, P1], LossReason::LifeTotal));
    assert!(in_game(&runner, P2) && in_game(&runner, P3));
}

/// CR 704.6b + CR 704.5b: the team still loses to fifteen poison counters, and to a teammate's draw
/// from an empty library.
#[test]
fn two_headed_giant_team_still_loses_for_other_reasons() {
    for (start, loses) in [(13, true), (12, false)] {
        let mut scenario = two_headed_giant();
        library(&mut scenario, P0, 1);
        let prologue = real(&mut scenario, P0, "Prologue to Phyresis", Zone::Hand);
        let mut runner = scenario.build();
        runner.state_mut().players[2].poison_counters = start;
        runner.cast(prologue).commit();
        let events = resolve_one(&mut runner);
        assert_eq!(
            player(&runner, P2).poison_counters + player(&runner, P3).poison_counters,
            start + 2
        );
        if loses {
            assert_eq!(losses(&events), lost(&[P2, P3], LossReason::Poison));
        } else {
            assert_play_continues(&runner, &events);
        }
    }

    for (cards, loses) in [(0, true), (3, false)] {
        let mut scenario = two_headed_giant();
        library(&mut scenario, P3, cards);
        let recall = real(&mut scenario, P0, "Ancestral Recall", Zone::Hand);
        let mut runner = scenario.build();
        runner.cast(recall).target_player(P3).commit();
        let events = resolve_one(&mut runner);
        if loses {
            assert_eq!(
                losses(&events),
                lost(&[P2, P3], LossReason::DrewFromEmptyLibrary)
            );
        } else {
            assert_play_continues(&runner, &events);
        }
    }
}
