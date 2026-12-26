use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use std::sync::Arc;

const GOLLUM: &str = "Gollum, Obsessed Stalker";

pub fn database() -> Arc<CardDatabase> {
    Arc::new(
        CardDatabase::from_mtgjson(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../engine/tests/fixtures/player_damage/gollum.json"),
        )
        .unwrap(),
    )
}

fn advance(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..160 {
        if runner.state().active_player == P0 && runner.state().phase == phase {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            ref prompt => panic!("unexpected prompt {prompt:?}"),
        }
    }
    panic!("did not reach {phase:?}");
}

pub fn after_cleanup(db: &CardDatabase, attack: bool) -> GameState {
    let mut board = GameScenario::new();
    board.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        board.with_library_top(player, &["Plains"; 3]);
    }
    for _ in 0..2 {
        board.add_basic_land(P0, ManaColor::White);
    }
    board
        .add_spell_to_hand_from_oracle(P0, "Sacred Nectar", false, "You gain 4 life.")
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"));
    let source = board.add_creature(P0, GOLLUM, 1, 1).id();
    let mut runner = board.build();
    let obj = runner.state_mut().objects.get_mut(&source).unwrap();
    apply_card_face_to_object(obj, db.get_face_by_name(GOLLUM).unwrap());
    assert!(obj.printed_ref.is_some());
    engine::game::trigger_index::reindex_object_triggers(runner.state_mut(), source);
    advance(&mut runner, Phase::DeclareAttackers);
    let attacks = [(source, AttackTarget::Player(P1))];
    runner
        .declare_attackers(if attack { &attacks } else { &[] })
        .unwrap();
    advance(&mut runner, Phase::PostCombatMain);
    // CR 120.2a + CR 120.3a: verify actual delivery before passing through cleanup.
    assert_eq!(runner.life(P1), if attack { 19 } else { 20 });
    assert_eq!(
        runner.state().damage_dealt_this_turn.len(),
        usize::from(attack)
    );
    advance(&mut runner, Phase::PreCombatMain);
    assert!(runner.state().damage_dealt_this_turn.is_empty());
    runner.state().clone()
}

// Produced by the pre-change parser and TrustedGameStateEnvelope writer at
// f06c7a9c93 from after_cleanup(database(), true), after capturing the RNG.
pub const LEGACY: &str = include_str!("legacy-hit.json");

pub fn assert_legacy_refresh(db: &CardDatabase) {
    use engine::types::game_state::TrustedGameStateEnvelope;

    let saved: serde_json::Value = serde_json::from_str(LEGACY).unwrap();
    assert!(saved["state"].get("player_damage_history").is_none());
    let mut state = serde_json::from_str::<TrustedGameStateEnvelope>(LEGACY)
        .unwrap()
        .into_game_state();
    let source = state
        .objects
        .values()
        .find(|obj| obj.name == GOLLUM)
        .unwrap()
        .id;
    let has_reader = |state: &GameState| {
        state.objects[&source]
            .base_trigger_definitions
            .iter()
            .any(|trigger| {
                matches!(
                    trigger
                        .execute
                        .as_ref()
                        .and_then(|a| a.player_scope.as_ref()),
                    Some(engine::types::ability::PlayerFilter::OpponentDealtDamage {
                        window: engine::types::ability::HistoryWindow::ThisGame,
                        ..
                    })
                )
            })
    };
    assert!(!has_reader(&state));
    assert!(state.damage_dealt_this_turn.is_empty());
    assert_eq!(state.players[1].life, 19);
    engine::game::printed_cards::rehydrate_game_from_card_db(&mut state, db);
    assert!(has_reader(&state));
}

pub fn assert_payoff(state: GameState, hit: bool) {
    let source = state
        .objects
        .values()
        .find(|obj| obj.name == GOLLUM)
        .unwrap()
        .id;
    let nectar = state
        .objects
        .values()
        .find(|obj| obj.name == "Sacred Nectar" && obj.zone == Zone::Hand)
        .unwrap()
        .id;
    assert_eq!(state.player_damage_history.len(), usize::from(hit));
    let mut runner = GameRunner::from_state(state);
    runner.cast(nectar).resolve().assert_life_delta(P0, 4);
    let before = runner.life(P1);
    advance(&mut runner, Phase::End);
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
    // CR 608.2i + CR 119.3: the previous turn's hit determines who loses four.
    assert_eq!(runner.life(P1), before - if hit { 4 } else { 0 });
}
