//! Skyline Savior — "Flying / When this creature enters, return a permanent
//! you control to its owner's hand. If it's a non-Angel creature card, it
//! perpetually gets +1/+1, gains flying, and becomes an Angel in addition to
//! its other types." (CR 608.2c-family gate/move semantics; "perpetually" is
//! digital-only with no CR entry).
//!
//! F9 creature-gate card: the ETB trigger bounces a permanent chosen at
//! resolution. Per Oracle the returned card is then buffed when it is a
//! non-Angel creature — but the buff gate is dead at runtime (pre-existing,
//! out of scope for this measurement phase): the `TargetMatchesFilter`
//! carries no subject binding to the bounced card, so the gate never reads
//! it (the trigger has no declared targets; the event subject is the
//! entering Savior itself, an Angel), and the parsed `Subtype("non-angel")`
//! is a literal subtype name the matcher never negates (a staged card with
//! a literal "non-angel" subtype still gets no buff, proving the referent —
//! not just the subtype spelling — never resolves). Every test observes the
//! trigger on the stack (reach-guard) and the return (zone Hand) before
//! asserting the buff outcome; the Bear test pins the working return plus
//! the dead gate, and the Angel/Forest siblings pin the same no-buff outcome
//! for non-matching cards. If the gate is ever fixed, the Bear test fails
//! and must be rewritten to assert the buff.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{
    AbilityCondition, BounceSelection, ContinuousModification, Effect, PerpetualModification,
    QuantityExpr, TargetFilter, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const SAVIOR: &str = "Flying\nWhen this creature enters, return a permanent you control to its owner's hand. If it's a non-Angel creature card, it perpetually gets +1/+1, gains flying, and becomes an Angel in addition to its other types.";

fn savior_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::White, ManaCostShard::White],
        generic: 1,
    }
}

fn mana_pool() -> Vec<ManaUnit> {
    vec![
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
    ]
}

struct SaviorBoard {
    savior: ObjectId,
}

/// Stage Savior in hand (3/4 Angel, `{1}{W}{W}`) with pool mana; the caller
/// stages the battlefield permanents the trigger may return.
fn setup() -> (GameScenario, SaviorBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut savior = scenario.add_creature_to_hand_from_oracle(P0, "Skyline Savior", 3, 4, SAVIOR);
    savior.with_mana_cost(savior_cost());
    savior.with_subtypes(vec!["Angel"]);
    // Re-run synthesis with the Flying hint so the first line is recognized
    // as the keyword, mirroring how card-data supplies it (chord precedent).
    savior.from_oracle_text_with_keywords(&["Flying"], SAVIOR);
    let savior = savior.id();
    scenario.with_mana_pool(P0, mana_pool());
    (scenario, SaviorBoard { savior })
}

fn stage_bear(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Staged Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

fn stage_angel(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Staged Angel", 3, 3)
        .with_subtypes(vec!["Angel"])
        .id()
}

fn stage_forest(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_land(P0, "Staged Forest").id()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Spell,
    Activated,
    Triggered,
    Other,
}

fn stack(r: &GameRunner) -> Vec<(Kind, ObjectId, PlayerId)> {
    r.state()
        .stack
        .iter()
        .map(|entry| {
            let kind = match &entry.kind {
                StackEntryKind::Spell { .. } => Kind::Spell,
                StackEntryKind::ActivatedAbility { .. } => Kind::Activated,
                StackEntryKind::TriggeredAbility { .. } => Kind::Triggered,
                _ => Kind::Other,
            };
            (kind, entry.source_id, entry.controller)
        })
        .collect()
}

fn stack_triggers_from(r: &GameRunner, source: ObjectId) -> usize {
    stack(r)
        .iter()
        .filter(|(kind, src, _)| *kind == Kind::Triggered && *src == source)
        .count()
}

fn assert_resolved_cleanly(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "trigger resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Cast Savior, observe the ETB trigger on the stack, answer the
/// at-resolution bounce choice with `chosen`, and drive to settlement.
/// Returns the most Savior triggers ever simultaneously observed (the
/// reach-guard each test asserts).
fn cast_select_and_settle(runner: &mut GameRunner, savior: ObjectId, chosen: ObjectId) -> usize {
    runner.cast(savior).commit();
    let mut max_triggers = 0;
    let mut answered = 0;
    for _ in 0..40 {
        max_triggers = max_triggers.max(stack_triggers_from(runner, savior));
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.pass_both_players();
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                assert_eq!(player, P0, "P0 answers the bounce choice");
                assert_eq!(count, 1, "one permanent returns");
                assert!(
                    cards.len() >= 2,
                    "several permanents compete, got {}",
                    cards.len()
                );
                assert!(
                    cards.contains(&chosen),
                    "the staged permanent is offered, got {cards:?}"
                );
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![chosen],
                    })
                    .expect("bounce choice is accepted");
                answered += 1;
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
    }
    assert_resolved_cleanly(runner);
    assert_eq!(answered, 1, "the bounce choice opens exactly once");
    max_triggers
}

fn assert_returned_to_hand(runner: &GameRunner, chosen: ObjectId, what: &str) {
    assert_eq!(
        runner.state().objects[&chosen].zone,
        Zone::Hand,
        "{what} returns to its owner's hand"
    );
    assert!(
        runner.state().players[0].hand.contains(&chosen),
        "{what} is in hand"
    );
}

fn perpetual_plus_one(mods: &[PerpetualModification]) -> bool {
    mods.iter().any(|m| {
        matches!(
            m,
            PerpetualModification::ModifyPowerToughness {
                power: QuantityExpr::Fixed { value: 1 },
                toughness: QuantityExpr::Fixed { value: 1 },
                ..
            }
        )
    })
}

/// SHAPE — the parsed Savior trigger is a battlefield-entry trigger bouncing
/// a controller permanent chosen at resolution, with the non-Angel creature
/// gate scoping the perpetual +1/+1 and the flying/Angel grant. Static parse
/// output only.
#[test]
fn skyline_savior_parses_etb_bounce_and_creature_gate() {
    let (scenario, board) = setup();
    let runner = scenario.build();
    let obj = &runner.state().objects[&board.savior];
    assert!(
        obj.keywords.contains(&Keyword::Flying),
        "Savior keeps Flying, got {:?}",
        obj.keywords
    );
    assert_eq!(
        obj.trigger_definitions.len(),
        1,
        "Savior carries one trigger"
    );
    let trigger = obj.trigger_definitions[0].definition();
    assert_eq!(trigger.mode, TriggerMode::ChangesZone);
    assert_eq!(trigger.destination, Some(Zone::Battlefield));
    let execute = trigger.execute.as_deref().expect("trigger body");

    match execute.effect.as_ref() {
        Effect::Bounce {
            target, selection, ..
        } => {
            assert_eq!(*selection, BounceSelection::AtResolution);
            match target {
                TargetFilter::Typed(typed) => {
                    assert!(
                        typed.type_filters.contains(&TypeFilter::Permanent),
                        "bounce reads permanents, got {:?}",
                        typed.type_filters
                    );
                }
                other => panic!("bounce target must be Typed, got {other:?}"),
            }
        }
        other => panic!("trigger head must be the bounce, got {other:?}"),
    }

    let buff = execute.sub_ability.as_deref().expect("perpetual branch");
    match buff.condition.as_ref() {
        Some(AbilityCondition::TargetMatchesFilter { .. }) => {}
        other => panic!("buff gate must match the bounced target, got {other:?}"),
    }
    let gate = format!("{:?}", buff.condition);
    assert!(
        gate.contains("Creature"),
        "buff gate reads Creature, got {gate}"
    );
    assert!(
        gate.contains("non-angel"),
        "buff gate excludes Angels, got {gate}"
    );
    match buff.effect.as_ref() {
        Effect::ApplyPerpetual {
            target,
            modification,
        } => {
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the buff reads the bounced card itself, got {target:?}"
            );
            assert!(
                matches!(
                    modification,
                    PerpetualModification::ModifyPowerToughness {
                        power: QuantityExpr::Fixed { value: 1 },
                        toughness: QuantityExpr::Fixed { value: 1 },
                        ..
                    }
                ),
                "perpetual +1/+1, got {modification:?}"
            );
        }
        other => panic!("buff branch must apply the perpetual, got {other:?}"),
    }

    let grant = buff.sub_ability.as_deref().expect("keyword grant");
    match grant.effect.as_ref() {
        Effect::GenericEffect {
            static_abilities, ..
        } => {
            assert_eq!(static_abilities.len(), 1);
            let granted = format!("{:?}", static_abilities[0].modifications);
            assert!(granted.contains("Flying"), "grant: {granted}");
            assert!(granted.contains("Angel"), "grant: {granted}");
            assert!(
                static_abilities[0].modifications.iter().any(|m| matches!(
                    m,
                    ContinuousModification::AddKeyword { keyword } if *keyword == Keyword::Flying
                )),
                "flying grant, got {:?}",
                static_abilities[0].modifications
            );
        }
        other => panic!("grant branch must grant keywords, got {other:?}"),
    }
}

/// A non-Angel creature returned by the trigger: the return works, but the
/// buff gate is dead (see module docs) — no perpetual mods, no flying, no
/// Angel subtype. If the gate is ever fixed, this test fails and must be
/// rewritten to assert the buff.
#[test]
fn skyline_savior_matching_bear_still_gets_no_buff() {
    let (mut scenario, board) = setup();
    let bear = stage_bear(&mut scenario);
    let _forest = stage_forest(&mut scenario);
    let mut runner = scenario.build();

    let max_triggers = cast_select_and_settle(&mut runner, board.savior, bear);
    assert!(
        max_triggers >= 1,
        "casting Savior queues its ETB trigger onto the stack"
    );

    // Return-observed before buff asserts.
    assert_returned_to_hand(&runner, bear, "the Bear");
    let state = runner.state();
    let returned = &state.objects[&bear];
    assert!(
        returned.perpetual_mods.is_empty(),
        "the dead gate records no perpetual buff, got {:?}",
        returned.perpetual_mods
    );
    assert!(
        !perpetual_plus_one(&returned.perpetual_mods),
        "no +1/+1 without the mods record"
    );
    assert!(
        returned.keywords.is_empty(),
        "no flying grant, got {:?}",
        returned.keywords
    );
    assert_eq!(
        returned.card_types.subtypes,
        vec!["Bear".to_string()],
        "no Angel subtype, got {:?}",
        returned.card_types.subtypes
    );
    assert_eq!(
        returned.copiable_base_power(Reader::Outside),
        Some(2),
        "base values untouched"
    );
}

/// An Angel returned by the trigger is not a "non-Angel creature": it returns
/// with no buff, no new keywords, and no subtype change.
#[test]
fn skyline_savior_angel_return_gets_no_buff() {
    let (mut scenario, board) = setup();
    let angel = stage_angel(&mut scenario);
    let _forest = stage_forest(&mut scenario);
    let mut runner = scenario.build();

    let max_triggers = cast_select_and_settle(&mut runner, board.savior, angel);
    assert!(
        max_triggers >= 1,
        "casting Savior queues its ETB trigger onto the stack"
    );

    assert_returned_to_hand(&runner, angel, "the Angel");
    let state = runner.state();
    let returned = &state.objects[&angel];
    assert!(
        returned.perpetual_mods.is_empty(),
        "no perpetual buff for an Angel, got {:?}",
        returned.perpetual_mods
    );
    assert!(
        returned.keywords.is_empty(),
        "no keyword grant for an Angel, got {:?}",
        returned.keywords
    );
    assert_eq!(
        returned.card_types.subtypes,
        vec!["Angel".to_string()],
        "no subtype change for an Angel"
    );
}

/// A noncreature permanent returned by the trigger is not a creature card: it
/// returns with no buff.
#[test]
fn skyline_savior_forest_return_gets_no_buff() {
    let (mut scenario, board) = setup();
    let _bear = stage_bear(&mut scenario);
    let forest = stage_forest(&mut scenario);
    let mut runner = scenario.build();

    let max_triggers = cast_select_and_settle(&mut runner, board.savior, forest);
    assert!(
        max_triggers >= 1,
        "casting Savior queues its ETB trigger onto the stack"
    );

    assert_returned_to_hand(&runner, forest, "the Forest");
    let state = runner.state();
    assert!(
        state.objects[&forest].perpetual_mods.is_empty(),
        "no perpetual buff for a noncreature"
    );
}
