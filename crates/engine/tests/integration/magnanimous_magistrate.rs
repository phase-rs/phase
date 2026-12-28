//! Issue #9620 — Magnanimous Magistrate:
//!   "This creature enters with five reprieve counters on it.
//!    Whenever another nontoken creature you control dies, if its mana value was 1
//!    or greater, you may remove that many reprieve counters from this creature. If
//!    you do, return that card to the battlefield under its owner's control."
//!
//! Runtime regressions through the public production pipeline (`GameScenario` /
//! `GameRunner` / `apply()`):
//! - CR 603.4: intervening-if checks dying creature's mana value >= 1 at trigger
//!   and resolution time (mana value 0 never triggers).
//! - CR 603.10a + CR 202.3 + CR 608.2h: "that many" resolves to the dying
//!   creature's mana value (LKI on battlefield departure).
//! - CR 118.3 + CR 118.12 + CR 608.2d: optional exact counter removal requires
//!   at least that many reprieve counters; with fewer counters the optional
//!   choice is infeasible, no counters are removed, and the creature stays in
//!   the graveyard.
//! - CR 608.2k + CR 110.2: "return that card to the battlefield under its
//!   owner's control" returns the dying creature (not Magnanimous Magistrate)
//!   under its owner's control.
//! - CR 400.7: if the dying card leaves the graveyard before the trigger
//!   resolves, it is a new object and is not returned.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MAGNANIMOUS_MAGISTRATE: &str = "This creature enters with five reprieve counters on it.\n\
Whenever another nontoken creature you control dies, if its mana value was 1 or greater, you may remove that many reprieve counters from this creature. If you do, return that card to the battlefield under its owner's control.";

const ANGELIC_RENEWAL: &str = "Whenever a creature is put into your graveyard from the battlefield, you may sacrifice this enchantment. If you do, return that card to the battlefield.";

const MURDER_ORACLE: &str = "Destroy target creature.";
const CLING_TO_DUST_EXILE_ORACLE: &str = "Exile target card from a graveyard.";

fn reprieve() -> CounterType {
    CounterType::Generic("reprieve".to_string())
}

fn reprieve_count(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&reprieve())
        .copied()
        .unwrap_or(0)
}

fn step_to_optional_or_priority(runner: &mut GameRunner) {
    for _ in 0..40 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            return;
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            return;
        }
    }
}

/// CR 603.4 + CR 603.10a + CR 608.2k + CR 122.1:
/// Accepting the optional removal removes counters equal to the dying creature's
/// mana value (2) from Magnanimous Magistrate (5 -> 3) and returns the dead
/// creature (not the Magistrate) to the battlefield under its owner's control.
#[test]
fn magnanimous_magistrate_accept_removes_mv_counters_and_returns_dead_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 5);

    let bear = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(bear)
        .commit()
        .stop_at_optional()
        .resolve();

    // Unconditionally assert the optional removal prompt is offered to P0.
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "expected OptionalEffectChoice for P0, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "bear must be in the graveyard while awaiting the optional choice"
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting optional reprieve counter removal must succeed");
    runner.advance_until_stack_empty();

    assert_eq!(
        reprieve_count(&runner, magistrate),
        3,
        "CR 603.10a + CR 202.3: removing 'that many' counters for MV 2 must leave 5 - 2 = 3"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "CR 608.2k: 'return that card to the battlefield' must return the dead creature"
    );
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert_eq!(
        runner.state().objects[&magistrate].zone,
        Zone::Battlefield,
        "Magnanimous Magistrate itself must remain on the battlefield"
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must complete back to Priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 608.2d + CR 118.12: Declining the optional counter removal leaves all
/// reprieve counters on Magnanimous Magistrate and leaves the dead creature in
/// the graveyard.
#[test]
fn magnanimous_magistrate_decline_keeps_counters_and_creature_in_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 5);

    let bear = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(bear)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "expected OptionalEffectChoice for P0, got {:?}",
        outcome.final_waiting_for()
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining optional removal must succeed");
    runner.advance_until_stack_empty();

    assert_eq!(reprieve_count(&runner, magistrate), 5);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 603.4: Intervening-if "if its mana value was 1 or greater" prevents the
/// trigger from firing when a nontoken creature with mana value 0 dies.
#[test]
fn magnanimous_magistrate_mv_zero_creature_does_not_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 5);

    let ornithopter = scenario
        .add_creature(P0, "Ornithopter", 0, 2)
        .with_mana_cost(ManaCost::zero())
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(ornithopter)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "CR 603.4: MV 0 creature must not trigger Magnanimous Magistrate: {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(reprieve_count(&runner, magistrate), 5);
    assert_eq!(runner.state().objects[&ornithopter].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 118.3 + CR 118.12 + CR 608.2d: When Magnanimous Magistrate has fewer
/// reprieve counters (2) than the dying creature's mana value (3), the optional
/// exact removal is impossible — no prompt is offered, no counters are removed,
/// and the dead creature remains in the graveyard.
#[test]
fn magnanimous_magistrate_insufficient_reprieve_counters_suppresses_optional_and_does_not_return() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 2);

    let centaur = scenario
        .add_creature(P0, "Centaur Courser", 3, 3)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(centaur)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "CR 118.3 + CR 608.2d: removing 3 reprieve counters with only 2 present must not prompt: {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        reprieve_count(&runner, magistrate),
        2,
        "CR 118.3: unaffordable counter removal must not partially remove counters"
    );
    assert_eq!(
        runner.state().objects[&centaur].zone,
        Zone::Graveyard,
        "CR 118.12: without paying the full counter cost, the creature must stay in the graveyard"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 110.2 + CR 608.2k: When P0 controls a creature owned by P1 and it dies,
/// Magnanimous Magistrate returns that card to the battlefield under P1's
/// (its owner's) control.
#[test]
fn magnanimous_magistrate_returns_stolen_creature_under_owners_control() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 5);

    // Owned by P1, controlled by P0 on the battlefield.
    let stolen = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .controlled_by(P0)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(stolen)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
    ));

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting optional removal must succeed");
    runner.advance_until_stack_empty();

    assert_eq!(reprieve_count(&runner, magistrate), 3);
    assert_eq!(runner.state().objects[&stolen].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&stolen].controller,
        P1,
        "CR 110.2: creature must return under its owner's (P1's) control"
    );
}

/// CR 400.7: If the dead card leaves the graveyard before Magnanimous
/// Magistrate's trigger resolves, it is a new object and cannot be returned to
/// the battlefield even when P0 removes the reprieve counters.
#[test]
fn magnanimous_magistrate_dead_card_exiled_in_response_does_not_return() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 5);

    let bear = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();
    let exile_gy = scenario
        .add_spell_to_hand_from_oracle(P0, "Graveyard Exile", true, CLING_TO_DUST_EXILE_ORACLE)
        .id();

    let mut runner = scenario.build();
    // Cast Murder and pass until Murder resolves, leaving Magistrate's dies trigger on the stack.
    runner.cast(murder).target_object(bear).commit();
    // Resolve Murder (2 passes): bear dies and Magistrate's trigger goes onto the stack.
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "bear must be in the graveyard after Murder resolves"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Magistrate's trigger must be on the stack"
    );

    // In response to Magistrate's trigger, exile the dead bear from the graveyard.
    runner.cast(exile_gy).target_object(bear).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Exile,
        "bear must be exiled before Magistrate's trigger resolves"
    );

    // Now resolve Magistrate's trigger and accept removing 2 reprieve counters.
    step_to_optional_or_priority(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "Magistrate's trigger still offers optional counter removal: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting optional removal must succeed");
    runner.advance_until_stack_empty();

    assert_eq!(reprieve_count(&runner, magistrate), 3);
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Exile,
        "CR 400.7: exiled card is a new object and must not be returned from exile"
    );
}

/// CR 608.2c + CR 608.2k: Class-level runtime test (Angelic Renewal) —
/// sacrificing the source enchantment after a creature dies returns the dead
/// creature to the battlefield rather than returning Angelic Renewal itself.
#[test]
fn angelic_renewal_sacrifice_returns_dying_creature_not_enchantment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let renewal = scenario
        .add_enchantment_from_oracle(P0, "Angelic Renewal", ANGELIC_RENEWAL)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(bear)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "expected OptionalEffectChoice for Angelic Renewal, got {:?}",
        outcome.final_waiting_for()
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting Angelic Renewal sacrifice must succeed");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&renewal].zone,
        Zone::Graveyard,
        "Angelic Renewal must be sacrificed and stay in the graveyard"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "CR 608.2k: Angelic Renewal must return the dead creature to the battlefield"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Coverage-honesty guard: neither Magnanimous Magistrate (#9620) nor Angelic
/// Renewal remains pinned in `ConfirmedMisparses::committed()`, and both faces
/// built from verbatim Oracle text report zero `card_face_gaps`.
#[test]
fn magnanimous_magistrate_and_angelic_renewal_have_no_misparse_or_coverage_gaps() {
    use engine::database::mtgjson::AtomicCard;
    use engine::database::synthesis::build_oracle_face;
    use engine::game::coverage::card_face_gaps;
    use engine::types::confirmed_misparse::ConfirmedMisparses;

    let committed = ConfirmedMisparses::committed();
    for key in ["magnanimous magistrate", "angelic renewal"] {
        assert!(
            committed.get(key).is_none(),
            "fixed card `{key}` must not remain pinned in confirmed-misparses.toml"
        );
    }

    let magistrate_card: AtomicCard = serde_json::from_value(serde_json::json!({
        "name": "Magnanimous Magistrate",
        "manaCost": "{5}{W}",
        "colors": ["W"],
        "colorIdentity": ["W"],
        "type": "Creature — Human Advisor",
        "types": ["Creature"],
        "subtypes": ["Human", "Advisor"],
        "supertypes": [],
        "keywords": [],
        "manaValue": 6.0,
        "layout": "normal",
        "power": "3",
        "toughness": "4",
        "text": MAGNANIMOUS_MAGISTRATE,
        "identifiers": {},
    }))
    .expect("deserialize Magnanimous Magistrate AtomicCard");
    let mut magistrate_face = build_oracle_face(&magistrate_card, None);
    committed.stamp_all([("magnanimous magistrate", &mut magistrate_face)]);
    assert!(
        card_face_gaps(&magistrate_face).is_empty(),
        "Magnanimous Magistrate must have zero coverage gaps: {:?}",
        card_face_gaps(&magistrate_face)
    );

    let renewal_card: AtomicCard = serde_json::from_value(serde_json::json!({
        "name": "Angelic Renewal",
        "manaCost": "{1}{W}",
        "colors": ["W"],
        "colorIdentity": ["W"],
        "type": "Enchantment",
        "types": ["Enchantment"],
        "subtypes": [],
        "supertypes": [],
        "keywords": [],
        "manaValue": 2.0,
        "layout": "normal",
        "text": ANGELIC_RENEWAL,
        "identifiers": {},
    }))
    .expect("deserialize Angelic Renewal AtomicCard");
    let mut renewal_face = build_oracle_face(&renewal_card, None);
    committed.stamp_all([("angelic renewal", &mut renewal_face)]);
    assert!(
        card_face_gaps(&renewal_face).is_empty(),
        "Angelic Renewal must have zero coverage gaps: {:?}",
        card_face_gaps(&renewal_face)
    );
}

/// CR 118.3 + CR 118.12 + CR 608.2d + CR 800.4a: If a counter-bearing permanent
/// loses its counters (e.g. leaves with a conceding owner in multiplayer) while
/// `OptionalEffectChoice` is open, accepting the prompt resolves as declined
/// rather than partially removing counters and firing the "If you do" return.
#[test]
fn magnanimous_magistrate_answer_time_recheck_declines_if_counters_lost_mid_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let magistrate = scenario
        .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .id();
    scenario.with_counter(magistrate, reprieve(), 5);

    let bear = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(murder)
        .target_object(bear)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "precondition: prompt must be open while 5 reprieve counters are present"
    );

    // Simulate counters dropping below required count (2 -> 1) while the prompt
    // is parked (the invariant the CR 800.4a answer-time recheck enforces).
    runner
        .state_mut()
        .objects
        .get_mut(&magistrate)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(reprieve(), 1);

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("submitting accept must succeed and downgrade to decline");
    runner.advance_until_stack_empty();

    assert_eq!(
        reprieve_count(&runner, magistrate),
        1,
        "CR 118.3: answer-time recheck must not partially remove the remaining 1 counter"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "CR 118.12: declined optional removal must not return the dead creature"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
