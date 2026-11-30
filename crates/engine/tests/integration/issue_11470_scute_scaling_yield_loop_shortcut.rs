//! Issue #11470: Loop shortcut not offered when a self-copying token loop also
//! has a yield that scales with the copy count.

use engine::analysis::decision_template::IterationCount;
use engine::analysis::resource::ResourceAxis;
use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

use crate::support::shared_card_db;

fn setup_board(
    extra_card: Option<&str>,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let scute = scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    let retreat = scenario.add_real_card(P0, "Retreat to Coralhelm", Zone::Battlefield, db);
    let gardener = scenario.add_real_card(P0, "Budoka Gardener", Zone::Battlefield, db);

    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }

    let chancery = scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db);

    let _extra = extra_card.map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));

    // Also give P1 a library with cards so Altar of the Brood can mill.
    for _ in 0..100 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }

    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;

    (runner, scute, retreat, gardener, chancery)
}

fn drive_steps(runner: &mut GameRunner, gardener: ObjectId, chancery: ObjectId) -> bool {
    for _step in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return false;
                }
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept optional");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::AbilityModeChoice { .. } => {
                // Mode 0: tap or untap target creature
                runner
                    .act(GameAction::SelectModes { indices: vec![0] })
                    .expect("select mode 0");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                // Retreat targets gardener
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(gardener)),
                    })
                    .expect("choose gardener target");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                // Bounce choice for Chancery: bounce chancery
                let target = if cards.contains(&chancery) {
                    chancery
                } else {
                    cards[0]
                };
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![target],
                    })
                    .expect("select chancery");
            }
            WaitingFor::ChooseOneOfBranch { branches, .. } => {
                let untap_idx = branches
                    .iter()
                    .position(|b| {
                        b.description
                            .as_deref()
                            .unwrap_or("")
                            .to_lowercase()
                            .contains("untap")
                    })
                    .unwrap_or(1);
                runner
                    .act(GameAction::ChooseBranch { index: untap_idx })
                    .expect("choose untap branch");
            }
            WaitingFor::LoopShortcut { .. } => {
                return true;
            }
            other => {
                panic!("Unhandled prompt: {other:?}");
            }
        }
    }
    false
}

fn run_repetition(runner: &mut GameRunner, gardener: ObjectId, chancery: ObjectId) -> bool {
    let act_res = runner.act(GameAction::ActivateAbility {
        source_id: gardener,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
    if matches!(runner.state().waiting_for, WaitingFor::LoopShortcut { .. }) {
        return true;
    }
    act_res.expect("activate gardener");
    drive_steps(runner, gardener, chancery)
}

#[test]
fn scute_swarm_loop_shortcut_offered_with_doubling_season() {
    let Some(db) = shared_card_db() else { return };

    let (mut runner, _scute, _retreat, gardener, chancery) =
        setup_board(Some("Doubling Season"), db);

    let offered = run_repetition(&mut runner, gardener, chancery);
    assert!(offered, "shortcut should be offered with Doubling Season");

    let WaitingFor::LoopShortcut {
        certificate,
        schema,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected LoopShortcut waiting_for");
    };

    assert!(certificate.rising.contains(&ResourceAxis::TokensCreated));
    assert!(matches!(schema.iteration_count, IterationCount::Fixed(_)));
}

#[test]
fn scute_swarm_loop_shortcut_offered_with_altar_of_the_brood() {
    let Some(db) = shared_card_db() else { return };

    let (mut runner, _scute, _retreat, gardener, chancery) =
        setup_board(Some("Altar of the Brood"), db);

    let offered = run_repetition(&mut runner, gardener, chancery);
    assert!(
        offered,
        "shortcut should be offered with Altar of the Brood"
    );

    let WaitingFor::LoopShortcut {
        certificate,
        schema,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected LoopShortcut waiting_for");
    };

    assert!(certificate
        .unbounded
        .contains(&ResourceAxis::LibraryDelta(PlayerId(1))));
    assert!(certificate.rising.contains(&ResourceAxis::TokensCreated));
    assert!(matches!(schema.iteration_count, IterationCount::Fixed(_)));
}

#[test]
fn scute_swarm_loop_shortcut_offered_with_chatterfang() {
    let Some(db) = shared_card_db() else { return };

    let (mut runner, _scute, _retreat, gardener, chancery) =
        setup_board(Some("Chatterfang, Squirrel General"), db);

    let offered = run_repetition(&mut runner, gardener, chancery);
    assert!(
        offered,
        "shortcut should be offered with Chatterfang, Squirrel General"
    );

    let WaitingFor::LoopShortcut {
        certificate,
        schema,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected LoopShortcut waiting_for");
    };

    assert!(certificate.rising.contains(&ResourceAxis::TokensCreated));
    assert!(matches!(schema.iteration_count, IterationCount::Fixed(_)));

    // Verify both Scute Swarm tokens and Squirrel tokens were created
    let battlefield_names: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .map(|o| o.name.as_str())
        .collect();

    assert!(
        battlefield_names.iter().any(|&n| n == "Squirrel"),
        "Squirrel tokens should have been created by Chatterfang"
    );
    assert!(
        battlefield_names
            .iter()
            .filter(|&&n| n == "Scute Swarm")
            .count()
            >= 2,
        "At least one new Scute Swarm token copy should exist"
    );
}
