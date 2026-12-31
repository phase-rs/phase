//! Brass Infiniscope (verbatim): "{T}: Add {C}{C}. When you next cast a spell
//! with {X} in its mana cost this turn, you draw a card and gain half X
//! life, rounded down."
//!
//! CR 603.7a + CR 608.2c: the gain nests inside the "when you next cast"
//! watcher payload — it is not a spell-body sibling. Activating gains no
//! life; casting Ballista with X=2 draws one card and gains one life (half
//! of 2, rounded down) when the delayed trigger resolves, before the spell
//! itself resolves.
//!
//! Revert guard: with the gain back as a payload sibling, the activation
//! gains life eagerly (or the gain never fires with the trigger), flipping
//! the life assertions below.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);

fn hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// Pass priority until `done` holds.
fn drain_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool, what: &str) {
    for _ in 0..24 {
        if done(runner) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while waiting for {what}: {other:?}"),
        }
    }
    panic!("{what} never happened");
}

#[test]
fn brass_infiniscope_gain_waits_for_the_x_spell() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Brass from the refreshed fixture row (gain nested in the watcher).
    let brass = scenario.add_real_card(P0, "Brass Infiniscope", Zone::Battlefield, db);
    let ballista = scenario.add_real_card(P0, "Walking Ballista", Zone::Hand, db);
    scenario.add_card_to_library_top(P0, "Draw Filler");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Activate Brass for real ({T}: Add {C}{C}); fund two more colorless in
    // place of the witness's two basic lands. Ballista X=2 costs {X}{X} = 4.
    runner.activate(brass, 0).resolve();
    assert_eq!(life(&runner, P0), 20, "the activation gains no life");
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    for _ in 0..2 {
        runner
            .state_mut()
            .add_mana_to_pool(P0, unit(ManaType::Colorless));
    }
    let hand_before_cast = hand_count(&runner, P0);

    // Cast Ballista with X=2; the watcher trigger fires above it.
    runner.cast(ballista).x(2).commit();
    assert_eq!(
        hand_count(&runner, P0),
        hand_before_cast - 1,
        "the cast spends Ballista from hand"
    );

    // The delayed trigger resolves first: one draw, one life (half of 2).
    drain_until(
        &mut runner,
        |r| hand_count(r, P0) == hand_before_cast,
        "the watcher trigger drawing",
    );
    assert_eq!(life(&runner, P0), 21, "half of X=2 rounds down to one");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == ballista || entry.source_id == ballista),
        "the trigger resolves before the spell itself"
    );

    // Then Ballista resolves and enters with two counters.
    drain_until(
        &mut runner,
        |r| r.state().objects[&ballista].zone == Zone::Battlefield,
        "Ballista resolving",
    );
    assert_eq!(
        runner.state().objects[&ballista]
            .counters(Reader::Outside)
            .get(&engine::types::counter::CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        2,
        "X=2 enters with two counters"
    );
    assert_eq!(life(&runner, P0), 21, "no further life changes");
}
