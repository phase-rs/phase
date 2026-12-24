//! CR 115.7d + CR 115.7e: when Redirect chooses new targets, the declaration's
//! group restriction (`target_constraints`) is judged over the final target
//! set — but a target the player leaves unchanged may stay "even if those
//! targets would be illegal", so an unchanged target that is already illegal
//! does not block a legal change to another position.
//!
//! Cards (Oracle text):
//!   * Decompose — "Exile up to three target cards from a single graveyard."
//!   * Noxious Revival — "({G/P} can be paid with either {G} or 2 life.)\nPut
//!     target card from a graveyard on top of its owner's library."
//!   * Redirect — "You may choose new targets for target spell."
//!   * Run Away Together — "Choose two target creatures controlled by
//!     different players. Return those creatures to their owners' hands."
//!   * Unsummon — "Return target creature to its owner's hand."
//!   * Ephemerate — "Exile target creature you control, then return that card
//!     to the battlefield under its owner's control.\nRebound ..."
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DECOMPOSE: &str = "Exile up to three target cards from a single graveyard.";
const NOXIOUS_REVIVAL: &str = "({G/P} can be paid with either {G} or 2 life.)\nPut target card from a graveyard on top of its owner's library.";
const REDIRECT: &str = "You may choose new targets for target spell.";

fn decompose_targets(runner: &GameRunner, decompose: ObjectId) -> Vec<TargetRef> {
    runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == decompose)
        .and_then(|entry| entry.ability())
        .expect("Decompose on the stack")
        .targets
        .clone()
}

#[test]
fn redirect_keeps_an_already_illegal_target_while_changing_another() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 library card"]);
    let cub_1 = scenario
        .add_creature_to_graveyard(P0, "Bear Cub 1", 2, 2)
        .id();
    let cub_2 = scenario
        .add_creature_to_graveyard(P0, "Bear Cub 2", 2, 2)
        .id();
    let cub_3 = scenario
        .add_creature_to_graveyard(P0, "Bear Cub 3", 2, 2)
        .id();
    let p1_cub = scenario
        .add_creature_to_graveyard(P1, "P1 Bear Cub", 2, 2)
        .id();
    let decompose = scenario
        .add_spell_to_hand_from_oracle(P0, "Decompose", false, DECOMPOSE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let revival = scenario
        .add_spell_to_hand_from_oracle(P1, "Noxious Revival", true, NOXIOUS_REVIVAL)
        .with_mana_cost(ManaCost::zero())
        .id();
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P1, "Redirect", true, REDIRECT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(decompose)
        .target_objects(&[cub_1, cub_2])
        .commit();
    assert_eq!(
        decompose_targets(&runner, decompose),
        vec![TargetRef::Object(cub_1), TargetRef::Object(cub_2)]
    );
    let announced_pin = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == decompose)
        .and_then(|entry| entry.ability())
        .and_then(|ability| ability.target_pin_at(0))
        .expect("the first target is pinned to its announced incarnation");

    // P1 puts the first Bear Cub on top of P0's library: that target is now
    // illegal (CR 608.2b — it left the graveyard).
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1's response");
    runner.cast(revival).target_objects(&[cub_1]).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&cub_1].zone, Zone::Library);
    assert_eq!(runner.state().stack.len(), 1, "only Decompose remains");

    // P1 Redirects Decompose: keep the first (now illegal) target, replace the
    // second with the third Bear Cub from the same graveyard.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1's Redirect");
    runner.cast(redirect).target_objects(&[decompose]).commit();
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Redirect's option");
            }
            WaitingFor::RetargetChoice { .. } => break,
            ref other => panic!("unexpected Redirect wait state: {other:?}"),
        }
    }
    let WaitingFor::RetargetChoice {
        current_targets, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Redirect must present the retarget choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        current_targets,
        &vec![TargetRef::Object(cub_1), TargetRef::Object(cub_2)]
    );
    // CR 115.7e + CR 608.2h: the kept card still counts as it last existed, in
    // P0's graveyard, so a card from P1's graveyard is not "from a single
    // graveyard" with it.
    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![None, Some(TargetRef::Object(p1_cub))],
            })
            .is_err(),
        "a replacement from another graveyard is rejected"
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(cub_3))],
        })
        .expect("CR 115.7d: an unchanged illegal target may stay while another changes");

    let ability = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == decompose)
        .and_then(|entry| entry.ability())
        .expect("Decompose on the stack")
        .clone();
    assert_eq!(
        ability.targets,
        vec![TargetRef::Object(cub_1), TargetRef::Object(cub_3)]
    );
    assert_eq!(
        ability.target_pin_at(0),
        Some(announced_pin),
        "the kept position retains its announced occurrence"
    );

    // Decompose resolves: the kept target is illegal (a new object in the
    // library, CR 400.7) and is not exiled; the new target is. The P1 card
    // offered as a replacement above was never chosen.
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&cub_1].zone, Zone::Library);
    assert_eq!(runner.state().objects[&cub_2].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&cub_3].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&p1_cub].zone, Zone::Graveyard);
}

const RUN_AWAY_TOGETHER: &str = "Choose two target creatures controlled by different players. Return those creatures to their owners' hands.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const EPHEMERATE: &str = "Exile target creature you control, then return that card to the battlefield under its owner's control.\nRebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)";

/// How the retained target leaves before Redirect.
#[derive(Clone, Copy, Debug)]
enum Departure {
    /// Unsummon: the Bears go to their owner's (P1's) hand.
    Bounce,
    /// Ephemerate: the Bears return as a new object (CR 400.7) under their
    /// owner's (P1's) control, reusing the storage id.
    Blink,
}

/// CR 115.7d + CR 115.7e + CR 608.2h: P0 controls P1's Grizzly Bears and casts
/// Run Away Together on them and P1's Bear Cub. The Bears then leave (bounce or
/// blink). P0 Redirects, keeping the Bears occurrence: it last existed under
/// P0's control, so replacing Bear Cub with P0's Runeclaw Bear would leave two
/// targets controlled by P0 and is rejected; a P1 creature is accepted, the
/// kept occurrence keeps its announced pin, and only the replacement returns.
fn redirect_run_away_together_after(departure: Departure) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .controlled_by(P0)
        .id();
    let cub = scenario.add_creature(P1, "Bear Cub", 2, 2).id();
    let runeclaw = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let p1_bear = scenario.add_creature(P1, "Balduvian Bears", 2, 2).id();
    let run_away = scenario
        .add_spell_to_hand_from_oracle(P0, "Run Away Together", true, RUN_AWAY_TOGETHER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let departure_spell = match departure {
        Departure::Bounce => scenario
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .with_mana_cost(ManaCost::zero())
            .id(),
        Departure::Blink => scenario
            .add_spell_to_hand_from_oracle(P0, "Ephemerate", true, EPHEMERATE)
            .with_mana_cost(ManaCost::zero())
            .id(),
    };
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P0, "Redirect", true, REDIRECT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(run_away).target_objects(&[bears, cub]).commit();
    let announced_pin = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == run_away)
        .and_then(|entry| entry.ability())
        .and_then(|ability| ability.target_pin_at(0))
        .expect("the Bears are pinned to their announced incarnation");

    runner
        .cast(departure_spell)
        .target_objects(&[bears])
        .commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only Run Away Together remains"
    );
    match departure {
        Departure::Bounce => {
            assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
        }
        Departure::Blink => {
            let returned = &runner.state().objects[&bears];
            assert_eq!(returned.zone, Zone::Battlefield);
            assert_eq!(
                returned.controller, P1,
                "returned under its owner's control"
            );
            assert_ne!(
                returned.incarnation, announced_pin.incarnation,
                "a new object"
            );
        }
    }

    runner.cast(redirect).target_objects(&[run_away]).commit();
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Redirect's option");
            }
            WaitingFor::RetargetChoice { .. } => break,
            ref other => panic!("unexpected Redirect wait state: {other:?}"),
        }
    }
    let WaitingFor::RetargetChoice {
        player,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "{departure:?}: Redirect must present the retarget choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        current_targets,
        &vec![TargetRef::Object(bears), TargetRef::Object(cub)]
    );

    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![None, Some(TargetRef::Object(runeclaw))],
            })
            .is_err(),
        "{departure:?}: the kept Bears last existed under P0, like Runeclaw Bear"
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(p1_bear))],
        })
        .unwrap_or_else(|err| panic!("{departure:?}: a P1 replacement is legal: {err:?}"));

    let ability = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == run_away)
        .and_then(|entry| entry.ability())
        .expect("Run Away Together on the stack")
        .clone();
    assert_eq!(
        ability.targets,
        vec![TargetRef::Object(bears), TargetRef::Object(p1_bear)]
    );
    assert_eq!(
        ability.target_pin_at(0),
        Some(announced_pin),
        "{departure:?}: the kept position retains its announced occurrence"
    );

    // CR 608.2b: the kept occurrence is illegal and is not returned (a blinked
    // Bears is a new object); the replacement is.
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&p1_bear].zone, Zone::Hand);
    assert_eq!(state.objects[&cub].zone, Zone::Battlefield);
    assert_eq!(state.objects[&runeclaw].zone, Zone::Battlefield);
    let expected_bears_zone = match departure {
        Departure::Bounce => Zone::Hand,
        Departure::Blink => Zone::Battlefield,
    };
    assert_eq!(state.objects[&bears].zone, expected_bears_zone);
}

#[test]
fn redirect_compares_a_bounced_kept_target_by_its_last_controller() {
    redirect_run_away_together_after(Departure::Bounce);
}

#[test]
fn redirect_compares_a_blinked_kept_target_by_its_last_controller() {
    redirect_run_away_together_after(Departure::Blink);
}
