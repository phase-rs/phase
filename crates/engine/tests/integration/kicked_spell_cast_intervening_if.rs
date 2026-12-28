//! "Whenever you cast a spell, if that spell was kicked / bargained" is an
//! intervening-if about the cast spell (CR 603.4), not about the permanent with
//! the triggered ability.

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const HALLAR: &str = "Trample\nWhenever you cast a spell, if that spell was kicked, put a +1/+1 \
counter on Hallar, then Hallar deals damage equal to the number of +1/+1 counters on it to each \
opponent.";
const GOBLIN: &str = "Whenever you cast a spell, if that spell was kicked, this creature gets \
+1/+1 and gains menace until end of turn. (It can't be blocked except by two or more creatures.)";
const DAN: &str = "You can bargain any permanent instead of just artifacts, enchantments, and \
tokens.\nWhenever you cast a spell, if it was bargained, copy that spell. You may choose new \
targets for the copy.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_real(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("card fixture");
    scenario.add_real_card(player, name, zone, db)
}

fn lands(scenario: &mut GameScenario, player: PlayerId, name: &str, count: usize) {
    for _ in 0..count {
        add_real(scenario, player, name, Zone::Battlefield);
    }
}

fn triggers_on_stack(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn on_stack(runner: &GameRunner, spell: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| entry.id == spell)
}

/// Answer every prompt until the stack is empty and a player has priority.
fn settle(runner: &mut GameRunner, target: Option<ObjectId>) {
    for _ in 0..60 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: target.map(TargetRef::Object),
            },
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            WaitingFor::ScryChoice { cards, .. } => GameAction::SelectCards {
                cards: cards.clone(),
            },
            WaitingFor::SearchChoice { .. } => GameAction::SelectCards { cards: vec![] },
            other => panic!("unexpected {}", other.variant_name()),
        };
        runner.act(action).expect("prompt answer");
    }
    panic!("the stack did not empty");
}

struct KickBoard {
    runner: GameRunner,
    source: ObjectId,
    shivan: ObjectId,
    wall: ObjectId,
    response: ObjectId,
}

/// P0 has `name` and a Shivan Fire; P1 holds `response` to cast over it.
fn kick_board(name: &str, oracle: &str, counters: u32, response: &str) -> KickBoard {
    let mut scenario = scenario();
    let source = {
        let mut builder = scenario.add_creature_from_oracle(P0, name, 2, 2, oracle);
        if counters > 0 {
            builder.with_plus_counters(counters);
        }
        builder.id()
    };
    let wall = scenario.add_creature(P1, "Wall", 0, 20).id();
    let shivan = add_real(&mut scenario, P0, "Shivan Fire", Zone::Hand);
    lands(&mut scenario, P0, "Mountain", 5);
    let response = add_real(&mut scenario, P1, response, Zone::Hand);
    lands(&mut scenario, P1, "Island", 2);
    lands(&mut scenario, P1, "Swamp", 3);
    KickBoard {
        runner: scenario.build(),
        source,
        shivan,
        wall,
        response,
    }
}

fn cast_shivan(board: &mut KickBoard, kicked: bool) {
    let cast = board.runner.cast(board.shivan).target_object(board.wall);
    let cast = if kicked {
        cast.accept_optional()
    } else {
        cast.decline_optional()
    };
    cast.commit();
}

/// P1 casts the response over the waiting trigger and lets it resolve.
fn respond(board: &mut KickBoard, target: ObjectId) {
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    board
        .runner
        .cast(board.response)
        .target_object(target)
        .commit();
    board.runner.resolve_top();
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&engine::types::counter::CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn lives(runner: &GameRunner) -> (i32, i32, i32) {
    (runner.life(P0), runner.life(P1), runner.life(P2))
}

#[test]
fn hallar_triggers_for_a_kicked_spell_before_it_resolves() {
    let mut board = kick_board("Hallar, the Firefletcher", HALLAR, 0, "Counterspell");
    let (p0, p1, p2) = lives(&board.runner);
    cast_shivan(&mut board, true);
    assert_eq!(triggers_on_stack(&board.runner, board.source), 1);

    board.runner.resolve_top();

    assert!(on_stack(&board.runner, board.shivan));
    assert_eq!(plus_counters(&board.runner, board.source), 1);
    assert_eq!(lives(&board.runner), (p0, p1 - 1, p2 - 1));
}

#[test]
fn hallar_does_not_trigger_for_an_unkicked_spell() {
    let mut board = kick_board("Hallar, the Firefletcher", HALLAR, 0, "Counterspell");
    let before = lives(&board.runner);
    cast_shivan(&mut board, false);
    assert!(on_stack(&board.runner, board.shivan));
    assert_eq!(triggers_on_stack(&board.runner, board.source), 0);

    settle(&mut board.runner, None);

    assert_eq!(plus_counters(&board.runner, board.source), 0);
    assert_eq!(lives(&board.runner), before);
    assert_eq!(
        board.runner.state().objects[&board.wall].damage_marked(Reader::Outside),
        2
    );
}

#[test]
fn hallar_still_resolves_after_the_kicked_spell_is_countered() {
    let mut board = kick_board("Hallar, the Firefletcher", HALLAR, 0, "Counterspell");
    let (p0, p1, p2) = lives(&board.runner);
    cast_shivan(&mut board, true);
    let shivan = board.shivan;
    respond(&mut board, shivan);
    let fire = &board.runner.state().objects[&shivan];
    assert_eq!(fire.zone, Zone::Graveyard);
    assert!(fire.kickers_paid.is_empty());
    assert_eq!(triggers_on_stack(&board.runner, board.source), 1);

    board.runner.resolve_top();

    assert_eq!(plus_counters(&board.runner, board.source), 1);
    assert_eq!(lives(&board.runner), (p0, p1 - 1, p2 - 1));
}

/// Pass to the next player's turn, attacking with nothing.
fn next_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..60 {
        if runner.state().turn_number != turn {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected {}", other.variant_name()),
        };
        runner.act(action).expect("pass the turn");
    }
    panic!("the turn did not end");
}

fn goblin_stats(runner: &GameRunner, goblin: ObjectId) -> (Option<i32>, Option<i32>, bool) {
    let object = &runner.state().objects[&goblin];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
        object.has_keyword(&Keyword::Menace),
    )
}

#[test]
fn bloodstone_goblin_gets_the_bonus_until_end_of_turn() {
    for countered in [false, true] {
        let mut board = kick_board("Bloodstone Goblin", GOBLIN, 0, "Counterspell");
        cast_shivan(&mut board, true);
        assert_eq!(triggers_on_stack(&board.runner, board.source), 1);
        if countered {
            let shivan = board.shivan;
            respond(&mut board, shivan);
            assert_eq!(board.runner.state().objects[&shivan].zone, Zone::Graveyard);
        }
        settle(&mut board.runner, None);
        assert_eq!(
            goblin_stats(&board.runner, board.source),
            (Some(3), Some(3), true),
            "countered: {countered}"
        );

        next_turn(&mut board.runner);
        assert_eq!(
            goblin_stats(&board.runner, board.source),
            (Some(2), Some(2), false)
        );
    }
}

#[test]
fn bloodstone_goblin_ignores_an_unkicked_spell() {
    let mut board = kick_board("Bloodstone Goblin", GOBLIN, 0, "Counterspell");
    cast_shivan(&mut board, false);
    assert!(on_stack(&board.runner, board.shivan));
    assert_eq!(triggers_on_stack(&board.runner, board.source), 0);
    settle(&mut board.runner, None);
    assert_eq!(
        goblin_stats(&board.runner, board.source),
        (Some(2), Some(2), false)
    );
}

#[test]
fn hallar_leaving_still_deals_damage_from_its_last_counters() {
    let mut board = kick_board("Hallar, the Firefletcher", HALLAR, 2, "Murder");
    let (p0, p1, p2) = lives(&board.runner);
    cast_shivan(&mut board, true);
    let hallar = board.source;
    respond(&mut board, hallar);
    assert_eq!(board.runner.state().objects[&hallar].zone, Zone::Graveyard);

    board.runner.resolve_top();

    assert_eq!(plus_counters(&board.runner, hallar), 0);
    assert_eq!(lives(&board.runner), (p0, p1 - 2, p2 - 2));
}

#[test]
fn an_opponents_kicked_spell_does_not_trigger_hallar() {
    let mut scenario = scenario();
    let hallar = scenario
        .add_creature_from_oracle(P0, "Hallar, the Firefletcher", 3, 3, HALLAR)
        .id();
    let wall = scenario.add_creature(P0, "Wall", 0, 20).id();
    let shivan = add_real(&mut scenario, P1, "Shivan Fire", Zone::Hand);
    lands(&mut scenario, P1, "Mountain", 5);
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).expect("P0 passes");

    runner
        .cast(shivan)
        .target_object(wall)
        .accept_optional()
        .commit();

    assert!(on_stack(&runner, shivan));
    assert!(!runner.state().objects[&shivan].kickers_paid.is_empty());
    assert_eq!(triggers_on_stack(&runner, hallar), 0);
}

#[test]
fn dan_copies_a_bargained_spell_and_not_the_unbargained_recast() {
    let mut scenario = scenario();
    let dan = scenario
        .add_creature_from_oracle(P0, "Dan, Shrewd Trader", 3, 4, DAN)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 20).id();
    let artifact = scenario
        .add_creature(P0, "Artifact", 1, 1)
        .as_artifact()
        .id();
    let torch = add_real(&mut scenario, P0, "Torch the Tower", Zone::Hand);
    let regrowth = add_real(&mut scenario, P0, "Regrowth", Zone::Hand);
    // One Mountain per Torch cast and two Forests for Regrowth, with one spare.
    lands(&mut scenario, P0, "Mountain", 3);
    lands(&mut scenario, P0, "Forest", 2);
    scenario.with_library_top(P0, &["Scry Target", "Second Card"]);
    let mut runner = scenario.build();

    runner
        .cast(torch)
        .target_object(wall)
        .accept_optional()
        .sacrifice_with(&[artifact])
        .commit();
    assert_eq!(runner.state().objects[&artifact].zone, Zone::Graveyard);
    assert_eq!(triggers_on_stack(&runner, dan), 1);
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 2, "the spell and its copy");
    settle(&mut runner, None);
    // Both the copy and the bargained spell deal 3 damage.
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        6
    );
    assert_eq!(runner.state().objects[&torch].zone, Zone::Graveyard);

    runner.cast(regrowth).target_object(torch).resolve();
    settle(&mut runner, None);
    assert_eq!(runner.state().objects[&torch].zone, Zone::Hand);

    runner
        .cast(torch)
        .target_object(wall)
        .decline_optional()
        .commit();
    assert!(on_stack(&runner, torch));
    assert_eq!(triggers_on_stack(&runner, dan), 0);
}

fn mycospawn(kicked: bool) {
    let mut scenario = scenario();
    let spawn = add_real(&mut scenario, P0, "Sowing Mycospawn", Zone::Hand);
    lands(&mut scenario, P0, "Forest", 5);
    lands(&mut scenario, P0, "Wastes", 1);
    let land = add_real(&mut scenario, P1, "Mountain", Zone::Battlefield);
    let counter = add_real(&mut scenario, P1, "Counterspell", Zone::Hand);
    lands(&mut scenario, P1, "Island", 2);
    let mut runner = scenario.build();

    // Two "when you cast" triggers ask for their order during the cast, which
    // the cast driver does not answer, so the cast is submitted directly.
    let card_id = runner.state().objects[&spawn].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spawn,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => break,
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost {
                index: usize::from(!kicked),
            },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(land)),
            },
            other => panic!("unexpected {}", other.variant_name()),
        };
        runner.act(action).expect("cast prompt");
    }
    assert_eq!(
        triggers_on_stack(&runner, spawn),
        if kicked { 2 } else { 1 }
    );
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(counter).target_object(spawn).commit();
    settle(&mut runner, Some(land));

    assert_eq!(runner.state().objects[&spawn].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&land].zone,
        if kicked {
            Zone::Exile
        } else {
            Zone::Battlefield
        }
    );
}

#[test]
fn a_self_cast_kicked_trigger_still_reads_its_own_payment() {
    mycospawn(true);
    mycospawn(false);
}
