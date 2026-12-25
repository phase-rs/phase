//! CR 302.6 + CR 805.4a: on a shared team turn the turn-start sweep clears
//! summoning sickness for the whole active team, not just the representative.
//! A teammate's creature cast on the team's turn must be offered as an attacker
//! on the team's next turn, while a creature the opposing team cast on its own
//! turn is still sick at that point.

use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// Advance to a team's pre-combat main with priority in hand, driving empty
/// combats on the way. Declaration prompts before the assertion turn are
/// submitted empty because nothing attacks until then.
fn advance_to_team_main(runner: &mut GameRunner, turn: u32, active_player: PlayerId) {
    for _ in 0..256 {
        let state = runner.state();
        if state.turn_number == turn
            && state.active_player == active_player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == active_player)
        {
            assert!(state.stack.is_empty());
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DiscardToHandSize {
                ref cards, count, ..
            } => {
                // Never discard the Memnites: P1's must survive to be cast on
                // team A's turn and P2's to be cast on team B's turn.
                let discards: Vec<ObjectId> = cards
                    .iter()
                    .copied()
                    .filter(|id| runner.state().objects[id].name != "Memnite")
                    .take(count)
                    .collect();
                assert_eq!(discards.len(), count);
                GameAction::SelectCards { cards: discards }
            }
            WaitingFor::ChooseDrawStepOrder {
                player,
                ref candidates,
                ref ordered,
            } if state.phase == Phase::Draw => {
                // CR 121.2d + CR 805.6a: choose the leading seat to draw first.
                assert_eq!(player, state.active_player);
                assert_eq!(candidates, &[player, PlayerId(player.0 + 1)]);
                assert!(ordered.is_empty());
                GameAction::ChooseDrawStepPlayer { player }
            }
            ref other => panic!("unexpected prompt while advancing to turn {turn}: {other:?}"),
        };
        runner.act(action).expect("advance an ordinary turn");
    }
    panic!("never reached turn {turn} with {active_player:?} in the pre-combat main phase");
}

/// Cast a `{0}` Memnite from `caster`'s hand through the production pipeline
/// and resolve it.
fn cast_memnite(runner: &mut GameRunner, caster: PlayerId, memnite: ObjectId) {
    let card_id = runner.state().objects[&memnite].card_id;
    apply(
        runner.state_mut(),
        caster,
        GameAction::CastSpell {
            object_id: memnite,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("cast Memnite");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "Memnite resolves before the turn moves on"
    );
    assert_eq!(
        runner.state().objects[&memnite].zone,
        Zone::Battlefield,
        "Memnite enters under its caster's control"
    );
}

#[test]
fn teammate_creature_cast_on_shared_turn_attacks_on_next_team_turn() {
    let db = shared_card_db().expect("committed integration card fixture");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, PlayerId(3)] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    // The second seat of the first team casts Memnite; the opposing team gets
    // one of its own to cast on its turn.
    let ally_memnite = scenario.add_real_card(P1, "Memnite", Zone::Hand, db);
    let foe_memnite = scenario.add_real_card(P2, "Memnite", Zone::Hand, db);
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);

    // Team A's turn (`at_phase` starts at turn 2): the teammate casts Memnite
    // through the production pipeline.
    advance_to_team_main(&mut runner, 2, P0);
    cast_memnite(&mut runner, P1, ally_memnite);

    // Team B's turn: the opposing team casts its own Memnite on its own turn.
    advance_to_team_main(&mut runner, 3, P2);
    cast_memnite(&mut runner, P2, foe_memnite);

    // Team A's next turn: the teammate's Memnite is offered as an attacker,
    // while the opposing team's Memnite is still sick. If the sweep never
    // cleared the teammate, no creature could attack, so the engine auto-passes
    // combat and this prompt never appears — the test fails either way.
    advance_to_team_main(&mut runner, 4, P0);
    runner.advance_to_combat();
    let WaitingFor::DeclareAttackers {
        valid_attacker_ids, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the declare-attackers prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        valid_attacker_ids.contains(&ally_memnite),
        "the teammate's Memnite attacks on the team's next turn"
    );
    assert!(
        !runner.state().objects[&ally_memnite].summoning_sick,
        "the team's turn-start sweep cleared the teammate's Memnite"
    );
    assert!(
        runner.state().objects[&foe_memnite].summoning_sick,
        "the opposing team's Memnite keeps its sickness on the other team's turn"
    );
}
