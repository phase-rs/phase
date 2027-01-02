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

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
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

const GARNET: &str = "Lifelink\n\
Whenever Garnet attacks, you may remove a lore counter from each of any number of Sagas you control. Put a +1/+1 counter on Garnet for each lore counter removed this way.";
const VAMPIRE_HEXMAGE: &str = "First strike\n\
Sacrifice this creature: Remove all counters from target permanent.";

fn lore_count(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Lore)
        .copied()
        .unwrap_or(0)
}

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

/// Casts `murder` on `victim`, resolves it, and reports whether `source`'s
/// triggered ability then reached the stack. Read off the stack because
/// `GameEvent::AbilityTriggered` is emitted only when something observes it.
fn kill_and_check_trigger(
    runner: &mut GameRunner,
    murder: ObjectId,
    victim: ObjectId,
    source: ObjectId,
) -> bool {
    runner.cast(murder).target_object(victim).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == source)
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
/// trigger from firing when a nontoken creature with mana value 0 dies. The mana
/// value 1 case shows that the same check does see the trigger.
#[test]
fn magnanimous_magistrate_mv_zero_creature_does_not_trigger() {
    for (generic, triggers) in [(0, false), (1, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let magistrate = scenario
            .add_creature_from_oracle(P0, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
            .id();
        scenario.with_counter(magistrate, reprieve(), 5);

        let thopter = scenario
            .add_creature(P0, "Ornithopter", 0, 2)
            .with_mana_cost(ManaCost::generic(generic))
            .id();
        let murder = scenario
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
            .id();

        let mut runner = scenario.build();
        // A trigger that fired for mana value 0 would read "that many" as 0 and
        // be declined as impossible, so the end state can't tell the two apart.
        assert_eq!(
            kill_and_check_trigger(&mut runner, murder, thopter, magistrate),
            triggers,
            "CR 603.4: mana value {generic}"
        );
    }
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
    assert!(
        kill_and_check_trigger(&mut runner, murder, centaur, magistrate),
        "reach guard: the trigger must fire for the missing prompt to mean anything"
    );
    step_to_optional_or_priority(&mut runner);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "CR 118.3 + CR 608.2d: removing 3 reprieve counters with only 2 present must not prompt: {:?}",
        runner.state().waiting_for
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

/// CR 118.3 + CR 118.12 + CR 608.2d + CR 800.4a: the Magistrate's owner leaves
/// the game while its controller's `OptionalEffectChoice` is open, taking the
/// Magistrate with them. Accepting then resolves as declined: there are no
/// counters to remove, so the "If you do" return must not happen.
#[test]
fn magnanimous_magistrate_owner_conceding_mid_prompt_declines_the_return() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // Owned by P1, controlled by P0.
    let magistrate = scenario
        .add_creature_from_oracle(P1, "Magnanimous Magistrate", 3, 4, MAGNANIMOUS_MAGISTRATE)
        .controlled_by(P0)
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
        "precondition: prompt must be open, got {:?}",
        outcome.final_waiting_for()
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concession is accepted");
    assert!(
        runner
            .state()
            .objects
            .get(&magistrate)
            .is_none_or(|object| object.zone != Zone::Battlefield),
        "CR 800.4a: the Magistrate leaves with its owner"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "reach guard: the prompt stays open, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("submitting accept must succeed and downgrade to decline");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "CR 118.12: without the counter removal the dead creature must not return"
    );
    assert!(runner.state().stack.is_empty());
}

/// CR 608.2d + CR 609.3: Garnet's "from each of any number of Sagas" is still
/// offered when one chosen Saga has lost its last lore counter before the
/// trigger resolves; the other Saga loses one and Garnet gets one counter.
#[test]
fn garnet_removes_from_the_saga_that_still_has_a_lore_counter() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let garnet = scenario
        .add_creature_from_oracle(P0, "Garnet, Princess of Alexandria", 2, 2, GARNET)
        .id();
    let [kept, emptied] = [("Saga A", 2), ("Saga B", 1)].map(|(name, lore)| {
        let saga = scenario
            .add_creature(P0, name, 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Saga"])
            .id();
        scenario.with_counter(saga, CounterType::Lore, lore);
        saga
    });
    let hexmage = scenario
        .add_creature_from_oracle(P1, "Vampire Hexmage", 2, 1, VAMPIRE_HEXMAGE)
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(garnet, AttackTarget::Player(P1))])
        .expect("Garnet can attack");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "Garnet's controller chooses Sagas, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(kept), TargetRef::Object(emptied)],
        })
        .expect("choosing both Sagas is legal");

    // P1 responds by removing every counter from Saga B.
    runner.act(GameAction::PassPriority).unwrap();
    runner
        .act(GameAction::ActivateAbility {
            source_id: hexmage,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("Hexmage can be activated");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(emptied)],
            })
            .expect("Saga B is a legal target");
    }
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(lore_count(&runner, emptied), 0);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Garnet's trigger still waits"
    );

    step_to_optional_or_priority(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "CR 609.3: the removal is still offered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting must succeed");
    runner.advance_until_stack_empty();

    assert_eq!(lore_count(&runner, kept), 1);
    assert_eq!(lore_count(&runner, emptied), 0);
    assert_eq!(
        runner.state().objects[&garnet]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(runner.state().stack.is_empty());
}
