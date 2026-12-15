// Shared by the two trusted-save adapters and the pre-history writer harness.
use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::momir_emblem_ability;
use engine::game::effects::create_emblem::grant_emblem;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use std::sync::Arc;

const GOLLUM: &str = "Gollum, Obsessed Stalker";

// AtomicCards subset. Both one-drops stay in the pool across the save boundary.
pub fn database() -> Arc<CardDatabase> {
    Arc::new(
        CardDatabase::from_mtgjson(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../engine/tests/fixtures/player_damage/momir.json"),
        )
        .unwrap(),
    )
}

fn advance(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..160 {
        if runner.state().active_player == player && runner.state().phase == phase {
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
    panic!("did not reach {player:?}'s {phase:?}");
}

fn roll(runner: &mut GameRunner, player: PlayerId, x: u32, expected: &str) -> ObjectId {
    let state = runner.state();
    assert_eq!(state.active_player, player);
    let emblem = state
        .command_zone
        .iter()
        .copied()
        .find(|id| state.objects[id].is_emblem && state.objects[id].owner == player)
        .unwrap();
    let discard = state.players[usize::from(player.0)].hand[0];
    let outcome = runner
        .activate(emblem, 0)
        .x(x)
        .pay_with(&[discard])
        .resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let obj = &state.objects[id];
            obj.is_token && obj.controller == player && obj.name == expected
        })
        .unwrap_or_else(|| panic!("expected {player:?} to roll {expected}"))
}

pub fn after_cleanup(db: Arc<CardDatabase>) -> GameState {
    // With this seed, the two X=1 activations roll Spitter then Warden.
    let mut board = GameScenario::new_with_format(FormatConfig::momir(), 2, 6);
    board.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        board.with_library_top(player, &["Snow-Covered Plains"; 4]);
        board.add_basic_land(player, ManaColor::White);
    }
    board.add_basic_land(P0, ManaColor::White);
    board.add_card_to_hand(P0, "Snow-Covered Plains");
    let mut runner = board.build();
    engine::game::install_card_db(runner.state_mut(), db);
    for player in [P0, P1] {
        grant_emblem(
            runner.state_mut(),
            player,
            vec![],
            vec![],
            vec![momir_emblem_ability()],
        );
    }

    let first = roll(&mut runner, P0, 2, GOLLUM);
    advance(&mut runner, P1, Phase::PreCombatMain);
    advance(&mut runner, P0, Phase::DeclareAttackers);
    runner
        .declare_attackers(&[(first, AttackTarget::Player(P1))])
        .unwrap();
    advance(&mut runner, P0, Phase::PostCombatMain);
    // CR 120.2a + CR 120.3a: actual combat damage before the token departs.
    assert_eq!(runner.life(P1), 19);
    assert_eq!(runner.state().damage_dealt_this_turn.len(), 1);

    advance(&mut runner, P1, Phase::PreCombatMain);
    let spitter = roll(&mut runner, P1, 1, "Fume Spitter");
    let outcome = runner.activate(spitter, 0).target_object(first).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    // CR 704.5f + CR 704.5d: zero toughness puts Gollum into the graveyard,
    // then both tokens cease to exist. Neither can supply a reader at restore.
    advance(&mut runner, P0, Phase::PreCombatMain);
    assert!(!runner.state().objects.contains_key(&spitter));
    assert!(!runner
        .state()
        .objects
        .values()
        .any(|obj| obj.name == GOLLUM));
    assert!(runner.state().damage_dealt_this_turn.is_empty());
    assert_eq!(runner.life(P1), 19);
    runner.state().clone()
}

pub fn assert_payoff(state: GameState) {
    let mut runner = GameRunner::from_state(state);
    roll(&mut runner, P0, 1, "Soul Warden");
    advance(&mut runner, P1, Phase::PreCombatMain);
    advance(&mut runner, P0, Phase::PreCombatMain);
    let before = runner.life(P0);
    let second = roll(&mut runner, P0, 2, GOLLUM);
    // CR 603.2 + CR 119.3: Warden saw the second Gollum enter.
    assert_eq!(runner.life(P0), before + 1);
    advance(&mut runner, P0, Phase::End);
    assert_eq!(runner.life(P1), 19);
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == second));
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 608.2i + CR 119.3: the departed token's hit qualifies P1.
    assert_eq!(runner.life(P1), 18);
}
