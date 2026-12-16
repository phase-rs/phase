// Shared scenario for the engine, both trusted-save adapters and the old writer.
use engine::database::{CardDatabase, ComboTable};
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::{load_and_hydrate_decks, resolve_deck_list, DeckList};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{GameAction, OutsideGameSelection};
use engine::types::format::FormatConfig;
use engine::types::game_state::{BoosterShelf, GameState, OutsideGameChoiceSource, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::sync::Arc;

const P2: PlayerId = PlayerId(2);
const GOLLUM: &str = "Gollum, Obsessed Stalker";

pub fn database() -> Arc<CardDatabase> {
    Arc::new(
        CardDatabase::from_mtgjson(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../engine/tests/fixtures/player_damage/booster.json"),
        )
        .unwrap(),
    )
}

include!("advance.rs");

fn assert_stocked(state: &GameState) {
    let BoosterShelf::Cube(cards) = state.booster_shelf.as_ref() else {
        panic!("expected the persisted Cube");
    };
    assert_eq!(cards.len(), 15);
    assert_eq!(cards.iter().filter(|face| face.name == GOLLUM).count(), 1);
}

pub fn after_cleanup(db: &CardDatabase) -> GameState {
    let mut board = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    board.at_phase(Phase::PreCombatMain);
    let source = board.add_real_card(P2, GOLLUM, Zone::Battlefield, db);
    board.add_real_card(P0, "Booster Tutor", Zone::Hand, db);
    board.add_real_card(P0, "Sacred Nectar", Zone::Hand, db);
    for _ in 0..3 {
        board.add_basic_land(P0, ManaColor::Black);
        board.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = board.build();
    // Stage a token copy of the printed face. The departure sweep retains
    // ordinary cards in exile, where they would independently supply a reader.
    runner
        .state_mut()
        .objects
        .get_mut(&source)
        .unwrap()
        .is_token = true;
    let mut cube = vec!["Plains"; 14];
    cube.push(GOLLUM);
    let deck = serde_json::json!({"main_deck": vec!["Plains"; 3]});
    let list: DeckList = serde_json::from_value(serde_json::json!({
        "player": deck, "opponent": deck, "ai_decks": [deck], "booster_pack_pool": cube,
    }))
    .unwrap();
    load_and_hydrate_decks(
        runner.state_mut(),
        &resolve_deck_list(db, &ComboTable::default(), &list),
        Some(db),
    );
    assert_stocked(runner.state());
    advance(&mut runner, P2, Phase::DeclareAttackers);
    runner
        .declare_attackers(&[(source, AttackTarget::Player(P1))])
        .unwrap();
    advance(&mut runner, P2, Phase::PostCombatMain);
    // CR 120.2a + CR 120.3a: the sole hit was delivered before cleanup.
    assert_eq!(runner.life(P1), 19);
    assert_eq!(runner.state().damage_dealt_this_turn.len(), 1);
    // CR 104.3a + CR 800.4a + CR 704.5d: the token leaves with its owner.
    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    advance(&mut runner, P0, Phase::PreCombatMain);
    let state = runner.state();
    assert!(state.players[2].is_eliminated);
    assert!(!state.objects.values().any(|obj| obj.name == GOLLUM));
    assert!(state.damage_dealt_this_turn.is_empty());
    assert_eq!(runner.life(P1), 19);
    state.clone()
}

fn in_hand(state: &GameState, name: &str) -> ObjectId {
    state.players[0]
        .hand
        .iter()
        .copied()
        .find(|id| state.objects[id].name == name)
        .unwrap_or_else(|| panic!("expected {name} in P0's hand"))
}

pub fn assert_payoff(state: GameState) {
    assert_stocked(&state);
    let tutor = in_hand(&state, "Booster Tutor");
    let nectar = in_hand(&state, "Sacred Nectar");
    let mut runner = GameRunner::from_state(state);
    let departed_life = runner.life(P2);
    let outcome = runner.cast(tutor).resolve();
    let WaitingFor::OutsideGameChoice { choices, .. } = outcome.final_waiting_for() else {
        panic!(
            "expected Booster Tutor pack, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(choices.len(), 15);
    let pack_slot = choices
        .iter()
        .find_map(|choice| match &choice.source {
            OutsideGameChoiceSource::BoosterPack {
                pack_slot, card, ..
            } if card.name == GOLLUM => Some(*pack_slot),
            _ => None,
        })
        .expect("the opened pack offers Gollum");
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::BoosterPack { pack_slot }],
        })
        .unwrap();
    // CR 400.11b: only the selected card enters the game.
    let source = in_hand(runner.state(), GOLLUM);
    runner
        .cast(source)
        .resolve()
        .assert_zone(&[source], Zone::Battlefield);
    runner.cast(nectar).resolve().assert_life_delta(P0, 4);
    advance(&mut runner, P0, Phase::End);
    assert_eq!(runner.life(P1), 19);
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == source));
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 608.2i + CR 119.3: P2's earlier Gollum hit only P1.
    assert_eq!(runner.life(P1), 15);
    assert_eq!(runner.life(P2), departed_life);
}
