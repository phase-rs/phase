//! Regression: GitHub issue #4825 — Feather, the Redeemed.
//!
//! Oracle:
//!   "Flying
//!    Whenever you cast an instant or sorcery spell that targets a creature you
//!    control, exile that card instead of putting it into your graveyard as it
//!    resolves. If you do, return it to your hand at the beginning of the next
//!    end step."
//!
//! Defect: targeted instants/sorceries went to the graveyard instead of being
//! exiled and returned at the next end step. Clause 1 lowered to a no-op
//! `ChangeZone { origin: Graveyard }` (the spell is on the Stack when the
//! trigger resolves, so the CR 400.7 origin guard skipped the move) and the
//! spell then took the CR 608.2n graveyard default.
//!
//! Fix (class: "exile the resolving spell instead of putting it into a
//! graveyard as it resolves", optionally with "return it at the next end
//! step"):
//!   - the parser gate for `Effect::ExileResolvingSpellInsteadOfGraveyard`
//!     accepts the "your graveyard" determiner (CR 614.1a);
//!   - the "If you do, return it …" rider folds onto the carrier as the typed
//!     `on_exile: Some(ExiledSpellRider::ReturnTo { destination: Hand, timing:
//!     AtNextPhase { End } })` rider (CR 603.7a + CR 608.2c);
//!   - the return delayed trigger is armed only when the replacement is
//!     actually APPLIED (the spell lands in exile during its own stack
//!     resolution), per CR 603.7a — so a spell countered in response never
//!     arms a return.
//!
//! Also covers the become-plotted sibling of the same class, Lilah, Undefeated
//! Slickshot ("... exile that spell instead of putting it into your graveyard
//! as it resolves. If you do, it becomes plotted."). Its "it becomes plotted"
//! continuation folds onto the same carrier as
//! `ExiledSpellRider::BecomePlotted` (CR 702.170c) and, like Feather's return,
//! is applied only when the exile-instead replacement is actually applied — so
//! a countered or fizzled Lilah spell is never plotted.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, CastingPermission, DelayedTriggerCondition, Effect, ExiledSpellRider,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{ReplacementCandidateSummary, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Lilah, Undefeated Slickshot — the become-plotted sibling of the same
/// exile-instead class. "If you do, it becomes plotted" folds onto the carrier
/// as `ExiledSpellRider::BecomePlotted` (CR 702.170c), applied only when the
/// exile replacement is actually applied.
const LILAH_TEXT: &str = "Prowess\nWhenever you cast a multicolored instant or sorcery spell from \
     your hand, exile that spell instead of putting it into your graveyard as it resolves. If you \
     do, it becomes plotted.";

/// Lilah's exile trigger in isolation (no Prowess) for runtime tests — casting
/// the multicolored spell then fires exactly ONE trigger, so the cast harness
/// never hits an `OrderTriggers` prompt. The exile-and-plot behavior under test
/// is independent of Prowess.
const LILAH_RUNTIME_TEXT: &str = "Whenever you cast a multicolored instant or sorcery spell from \
     your hand, exile that spell instead of putting it into your graveyard as it resolves. If you \
     do, it becomes plotted.";

/// A multicolored ({R}{W}) cost so the cast satisfies Lilah's "multicolored
/// instant or sorcery" trigger condition; the colors are derived from the cost.
fn multicolor_rw_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Red, ManaCostShard::White],
        generic: 0,
    }
}

/// Seed a player's pool with one red and one white mana so the {R}{W} spell
/// auto-pays through the cast harness.
fn rw_pool() -> Vec<ManaUnit> {
    vec![
        ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new()),
        ManaUnit::new(ManaType::White, ObjectId(0), false, Vec::new()),
    ]
}

/// True if `obj_id` currently carries a `Plotted` casting permission.
fn is_plotted(runner: &engine::game::scenario::GameRunner, obj_id: ObjectId) -> bool {
    runner.state().objects[&obj_id]
        .casting_permissions
        .iter()
        .any(|p| matches!(p, CastingPermission::Plotted { .. }))
}

const BUYBACK_PUMP_TEXT: &str = "Buyback {3}\nTarget creature gets +1/+0 until end of turn.";
const REST_IN_PEACE_TEXT: &str =
    "If a card or token would be put into a graveyard from anywhere, exile it instead.";

fn pass_to_replacement_choice(runner: &mut GameRunner) -> Vec<ReplacementCandidateSummary> {
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => return candidates,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority towards the stack-exit replacement choice");
            }
            other => panic!("unexpected waiting state before replacement choice: {other:?}"),
        }
    }
    panic!(
        "replacement choice not reached; waiting_for={:?}",
        runner.state().waiting_for
    );
}

fn choose_replacement_from_source(
    runner: &mut GameRunner,
    candidates: &[ReplacementCandidateSummary],
    source: ObjectId,
) {
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == source)
        .unwrap_or_else(|| {
            panic!(
                "no replacement candidate from {source:?}: {:?}",
                candidates
                    .iter()
                    .map(|candidate| (candidate.source_id, candidate.description.as_str()))
                    .collect::<Vec<_>>()
            )
        });
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose the stack-exit replacement");
}

const FEATHER_TEXT: &str = "Flying\nWhenever you cast an instant or sorcery spell that targets a \
     creature you control, exile that card instead of putting it into your graveyard as it \
     resolves. If you do, return it to your hand at the beginning of the next end step.";

/// Feather's trigger body without the second-sentence return rider — the
/// riderless form of the same class (Rod-shaped, "your graveyard" determiner).
const FEATHER_RIDERLESS_TEXT: &str = "Whenever you cast an instant or sorcery spell that targets \
     a creature you control, exile that card instead of putting it into your graveyard as it \
     resolves.";

/// Rod of Absorption's exile clause (regression guard for the pre-existing
/// riderless class — see issue_2359_rod_of_absorption.rs for its runtime tests).
const ROD_TEXT: &str = "Whenever a player casts an instant or sorcery spell, exile it instead of \
     putting it into a graveyard as it resolves.\n{X}, {T}, Sacrifice this artifact: You may cast \
     any number of spells from among cards exiled with this artifact with total mana value X or \
     less without paying their mana costs.";

/// Walk a def tree (sub/else chains AND `CreateDelayedTrigger` inner bodies)
/// checking whether any node's effect matches the predicate.
fn tree_any(def: &AbilityDefinition, pred: &dyn Fn(&Effect) -> bool) -> bool {
    if pred(&def.effect) {
        return true;
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if tree_any(effect, pred) {
            return true;
        }
    }
    def.sub_ability
        .as_deref()
        .is_some_and(|s| tree_any(s, pred))
        || def
            .else_ability
            .as_deref()
            .is_some_and(|e| tree_any(e, pred))
}

/// SHAPE: the full Feather text lowers to ONE cast trigger whose entire body is
/// the parameterized carrier — the return rider is the typed `on_exile`
/// payload, not an eagerly created `CreateDelayedTrigger` (CR 603.7a: the
/// delayed trigger must be created when the replacement is APPLIED, not when
/// Feather's trigger resolves).
#[test]
fn feather_parses_return_rider_onto_exile_flag() {
    let parsed = parse_oracle_text(
        FEATHER_TEXT,
        "Feather, the Redeemed",
        &["Flying".to_string()],
        &["Creature".to_string()],
        &["Bird".to_string(), "Soldier".to_string()],
    );

    assert_eq!(
        parsed.triggers.len(),
        1,
        "expected exactly one cast trigger, got {:?}",
        parsed.triggers
    );
    let execute = parsed.triggers[0]
        .execute
        .as_deref()
        .expect("the cast trigger must have an execute body");

    // Positive reach-guard: the body parsed to the exact carrier with the
    // rider folded in (this also proves the parse did not degrade to
    // Effect::Unimplemented, so the negative assertions below are non-vacuous).
    match &*execute.effect {
        Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile } => {
            match on_exile
                .as_ref()
                .expect("the 'If you do, return it …' rider must fold onto the carrier")
            {
                ExiledSpellRider::ReturnTo {
                    destination,
                    timing,
                } => {
                    assert_eq!(
                        *destination,
                        Zone::Hand,
                        "the rider returns the exiled card to its owner's hand"
                    );
                    assert_eq!(
                        *timing,
                        DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                        "the rider fires at the beginning of the next end step"
                    );
                }
                other => panic!("expected ReturnTo rider, got {other:?}"),
            }
        }
        other => panic!("expected ExileResolvingSpellInsteadOfGraveyard, got {other:?}"),
    }
    assert!(
        execute.sub_ability.is_none(),
        "the folded rider must leave no residual sub-ability: {:?}",
        execute.sub_ability
    );
    assert!(
        !tree_any(execute, &|e| matches!(
            e,
            Effect::CreateDelayedTrigger { .. }
        )),
        "no eager CreateDelayedTrigger may remain anywhere in the chain (CR 603.7a)"
    );
    assert!(
        !tree_any(execute, &|e| matches!(e, Effect::Unimplemented { .. })),
        "the folded chain must contain no Unimplemented node"
    );
}

/// SHAPE: the riderless clause (no second sentence) keeps the rider absent.
#[test]
fn feather_riderless_clause_parses_with_flag_off() {
    let parsed = parse_oracle_text(
        FEATHER_RIDERLESS_TEXT,
        "Riderless Feather",
        &[],
        &["Creature".to_string()],
        &[],
    );
    assert_eq!(parsed.triggers.len(), 1, "triggers: {:?}", parsed.triggers);
    let execute = parsed.triggers[0]
        .execute
        .as_deref()
        .expect("the cast trigger must have an execute body");
    match &*execute.effect {
        Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile } => assert!(
            on_exile.is_none(),
            "without the return sentence the rider must stay absent"
        ),
        other => panic!("expected ExileResolvingSpellInsteadOfGraveyard, got {other:?}"),
    }
    assert!(execute.sub_ability.is_none());
}

/// SHAPE regression: Rod of Absorption's clause (no return rider) still lowers
/// with no rider — the Feather parameterization must not disturb the
/// pre-existing riderless class.
#[test]
fn rod_of_absorption_clause_keeps_flag_off() {
    let parsed = parse_oracle_text(
        ROD_TEXT,
        "Rod of Absorption",
        &[],
        &["Artifact".to_string()],
        &[],
    );
    let execute = parsed
        .triggers
        .iter()
        .find_map(|t| t.execute.as_deref())
        .expect("Rod must have a cast trigger with an execute body");
    match &*execute.effect {
        Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile } => assert!(
            on_exile.is_none(),
            "Rod has no return rider; the rider must stay absent"
        ),
        other => panic!("expected ExileResolvingSpellInsteadOfGraveyard, got {other:?}"),
    }
}

/// SHAPE (serde compat): the unit→struct parameterization must keep old
/// card-data records deserializing (`{"type":"…"}` with no field → rider
/// `None`) and keep the riderless form's serialization byte-identical (the
/// rider is `skip_serializing_if` when `None`), so Rod of Absorption's
/// exported record does not change. Both the Feather (`ReturnTo`) and Lilah
/// (`BecomePlotted`) forms must round-trip their typed rider.
#[test]
fn exile_resolving_effect_serde_stays_compatible() {
    let old_record = r#"{"type":"ExileResolvingSpellInsteadOfGraveyard"}"#;
    let effect: Effect = serde_json::from_str(old_record).expect("old unit-variant record");
    assert!(matches!(
        effect,
        Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile: None }
    ));
    let reserialized = serde_json::to_string(&effect).expect("serialize");
    assert_eq!(
        reserialized, old_record,
        "riderless serialization must stay byte-identical to the pre-change record"
    );

    // Round-trip both rider forms: the typed rider must survive serde intact.
    for rider in [
        ExiledSpellRider::ReturnTo {
            destination: Zone::Hand,
            timing: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
        },
        ExiledSpellRider::BecomePlotted,
    ] {
        let effect = Effect::ExileResolvingSpellInsteadOfGraveyard {
            on_exile: Some(rider),
        };
        let json = serde_json::to_string(&effect).expect("serialize rider form");
        let back: Effect = serde_json::from_str(&json).expect("round-trip rider form");
        assert_eq!(back, effect, "the typed rider must round-trip losslessly");
    }
}

/// Positive runtime path: a targeted instant resolves, is exiled instead of
/// going to the graveyard (CR 614.1a), and returns to its owner's hand at the
/// beginning of the next end step (CR 603.7a), with the one-shot delayed
/// trigger consumed (CR 603.7b).
#[test]
fn feather_exiles_targeted_spell_and_returns_it_at_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _feather = scenario
        .add_creature(P0, "Feather, the Redeemed", 3, 4)
        .from_oracle_text(FEATHER_TEXT)
        .id();
    let soldier = scenario.add_creature(P0, "Loyal Soldier", 1, 1).id();
    let pump = scenario
        .add_spell_to_hand(P0, "Combat Trick", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Target creature gets +1/+0 until end of turn.")
        .id();

    let mut runner = scenario.build();

    // Cast the instant targeting P0's own creature; Feather's trigger resolves
    // above it, stamping the exile-instead + return riders; the spell then
    // resolves and is exiled instead of hitting the graveyard.
    let outcome = runner.cast(pump).target_object(soldier).resolve();
    // CR 614.1a: exiled instead of the CR 608.2n graveyard default.
    outcome.assert_zone(&[pump], Zone::Exile);

    // CR 603.7a: the return delayed trigger was armed when the replacement was
    // applied (the spell landed in exile).
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "arming must create exactly one return delayed trigger"
    );

    // CR 603.7a: "at the beginning of the next end step" — cross combat by
    // declaring no attackers (a turn-based action plain priority passes cannot
    // answer), advance to the end step, and drain the fired trigger.
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("declare no attackers to cross combat");
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&pump].zone,
        Zone::Hand,
        "the exiled spell must return to its owner's hand at the next end step (CR 603.7a)"
    );
    // CR 603.7b: one-shot — the delayed trigger is gone after firing.
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "the one-shot return trigger must be consumed"
    );
}

/// Counter-negative: if the targeted spell is countered after Feather's
/// trigger resolves, the spell goes to the graveyard (CR 701.6a) and NO return
/// is armed — per CR 603.7a the return delayed trigger only exists once the
/// exile-instead replacement is actually applied, which never happens for a
/// countered spell.
#[test]
fn countered_spell_goes_to_graveyard_and_never_returns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _feather = scenario
        .add_creature(P0, "Feather, the Redeemed", 3, 4)
        .from_oracle_text(FEATHER_TEXT)
        .id();
    let soldier = scenario.add_creature(P0, "Loyal Soldier", 1, 1).id();
    let pump = scenario
        .add_spell_to_hand(P0, "Combat Trick", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Target creature gets +1/+0 until end of turn.")
        .id();
    let counter = scenario
        .add_spell_to_hand(P1, "Cancel It", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Counter target spell.")
        .id();

    let mut runner = scenario.build();

    // Commit the pump spell to the stack (Feather's trigger goes on top of it).
    let _ = runner.cast(pump).target_object(soldier).commit();

    // CR 603.3b + CR 608.2: both players pass once — the TOP entry (Feather's
    // trigger) resolves, stamping the riders on the still-on-stack spell.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");

    // Positive reach-guard: the trigger really stamped the return marker on
    // the spell — the negative assertions below are about the COUNTER path,
    // not about the marker never being set.
    assert!(
        runner.state().objects[&pump]
            .exile_from_stack_rider
            .is_some(),
        "Feather's resolved trigger must stamp the return rider on the spell"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only the pump spell remains on the stack after the trigger resolves"
    );

    // Give P1 priority, then counter the pump spell.
    for _ in 0..4 {
        if runner.state().priority_player == P1 {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    let outcome = runner.cast(counter).target_object(pump).resolve();

    // CR 701.6a: the countered spell is put into its owner's graveyard — the
    // replacement never applied, so no exile and no return.
    outcome.assert_zone(&[pump], Zone::Graveyard);
    // CR 400.7: the stack exit cleared the transient rider (zones.rs) — this
    // makes the zone-exit clear non-vacuous, not just the absence of arming.
    assert!(
        runner.state().objects[&pump]
            .exile_from_stack_rider
            .is_none(),
        "the zone-exit cleanup must clear the return rider on the countered spell"
    );
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "a countered spell must never arm the return delayed trigger (CR 603.7a)"
    );

    // Advance to end step (crossing combat with no attackers) and drain — the
    // spell must stay in the graveyard.
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("declare no attackers to cross combat");
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&pump].zone,
        Zone::Graveyard,
        "no return may fire for a countered spell"
    );
}

/// Fizzle-negative: if the targeted spell's SOLE target becomes illegal after
/// Feather's trigger resolves (the creature is destroyed in response), the
/// spell doesn't resolve (CR 608.2b) and is put into its owner's graveyard —
/// NOT exiled — and no return is armed: per CR 603.7a the return delayed
/// trigger only exists once the exile-instead replacement is actually applied,
/// and a fizzled spell never reaches the exile-instead move. This exercises
/// the fizzle early-return path in `stack.rs`, distinct from the counter path.
#[test]
fn fizzled_spell_goes_to_graveyard_and_never_returns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _feather = scenario
        .add_creature(P0, "Feather, the Redeemed", 3, 4)
        .from_oracle_text(FEATHER_TEXT)
        .id();
    let soldier = scenario.add_creature(P0, "Loyal Soldier", 1, 1).id();
    let pump = scenario
        .add_spell_to_hand(P0, "Combat Trick", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Target creature gets +1/+0 until end of turn.")
        .id();
    let removal = scenario
        .add_spell_to_hand(P1, "Sudden Demise", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Destroy target creature.")
        .id();

    let mut runner = scenario.build();

    // Commit the pump spell to the stack (Feather's trigger goes on top of it).
    let _ = runner.cast(pump).target_object(soldier).commit();

    // CR 603.3b + CR 608.2: both players pass once — the TOP entry (Feather's
    // trigger) resolves, stamping the riders on the still-on-stack spell.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");

    // Positive reach-guard: the trigger really stamped the return rider on the
    // spell — the negative assertions below are about the FIZZLE path, not
    // about the rider never being set.
    assert!(
        runner.state().objects[&pump]
            .exile_from_stack_rider
            .is_some(),
        "Feather's resolved trigger must stamp the return rider on the spell"
    );

    // Give P1 priority, then destroy the pump spell's sole target in response.
    for _ in 0..4 {
        if runner.state().priority_player == P1 {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    let _ = runner.cast(removal).target_object(soldier).resolve();
    assert_eq!(
        runner.state().objects[&soldier].zone,
        Zone::Graveyard,
        "the pump spell's sole target must be gone before it tries to resolve"
    );

    // CR 608.2b: all targets illegal — the spell doesn't resolve; it's removed
    // from the stack and put into its owner's graveyard.
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&pump].zone,
        Zone::Graveyard,
        "a fizzled spell takes the CR 608.2b graveyard put, never the exile replacement"
    );
    // CR 400.7: the stack exit cleared the transient rider (zones.rs).
    assert!(
        runner.state().objects[&pump]
            .exile_from_stack_rider
            .is_none(),
        "the zone-exit cleanup must clear the return rider on the fizzled spell"
    );
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "a fizzled spell must never arm the return delayed trigger (CR 603.7a)"
    );

    // Advance to end step (crossing combat with no attackers) and drain — the
    // spell must stay in the graveyard.
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("declare no attackers to cross combat");
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&pump].zone,
        Zone::Graveyard,
        "no return may fire for a fizzled spell"
    );
}

/// SHAPE: Lilah, Undefeated Slickshot's full text lowers to a cast trigger whose
/// body is the parameterized carrier with `on_exile: Some(BecomePlotted)` — the
/// "it becomes plotted" continuation is folded onto the typed rider, NOT left as
/// an eagerly resolved `GrantCastingPermission { Plotted }` sub-ability
/// (CR 702.170c: the card must be in exile to become plotted, so the grant must
/// wait for the replacement to apply, not run when the trigger resolves).
#[test]
fn lilah_parses_plotted_rider_onto_carrier() {
    let parsed = parse_oracle_text(
        LILAH_TEXT,
        "Lilah, Undefeated Slickshot",
        &["Prowess".to_string()],
        &["Creature".to_string()],
        &["Human".to_string(), "Rogue".to_string()],
    );

    let execute = parsed
        .triggers
        .iter()
        .find_map(|t| t.execute.as_deref())
        .expect("Lilah must have a cast trigger with an execute body");

    match &*execute.effect {
        Effect::ExileResolvingSpellInsteadOfGraveyard { on_exile } => {
            assert_eq!(
                on_exile.as_ref(),
                Some(&ExiledSpellRider::BecomePlotted),
                "the 'If you do, it becomes plotted' rider must fold onto the carrier"
            );
        }
        other => panic!("expected ExileResolvingSpellInsteadOfGraveyard, got {other:?}"),
    }
    assert!(
        execute.sub_ability.is_none(),
        "the folded plotted rider must leave no residual sub-ability: {:?}",
        execute.sub_ability
    );
    // CR 702.170c: no eager plotted grant may remain — the fold must have
    // consumed it into the rider (else the grant would run on the stack object).
    assert!(
        !tree_any(execute, &|e| matches!(
            e,
            Effect::GrantCastingPermission {
                permission: CastingPermission::Plotted { .. },
                ..
            }
        )),
        "no eager GrantCastingPermission {{ Plotted }} may remain in the chain (CR 702.170c)"
    );
    assert!(
        !tree_any(execute, &|e| matches!(e, Effect::Unimplemented { .. })),
        "the folded chain must contain no Unimplemented node"
    );
}

/// Positive runtime path: a multicolored instant cast from hand resolves, is
/// exiled instead of going to the graveyard (CR 614.1a), and becomes plotted
/// (CR 702.170c) — the exiled card gains the `Plotted` casting permission bound
/// to its owner. No delayed trigger is armed (plot is immediate, unlike
/// Feather's return).
#[test]
fn lilah_exiles_multicolored_spell_and_plots_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let lilah = scenario
        .add_creature(P0, "Lilah, Undefeated Slickshot", 2, 2)
        .from_oracle_text(LILAH_RUNTIME_TEXT)
        .id();
    let bolt = scenario
        .add_spell_to_hand(P0, "Boros Charm Bolt", true)
        .with_mana_cost(multicolor_rw_cost())
        .from_oracle_text("Target creature gets +1/+0 until end of turn.")
        .id();
    scenario.with_mana_pool(P0, rw_pool());

    let mut runner = scenario.build();

    // Cast the multicolored instant targeting Lilah; Lilah's exile trigger
    // resolves above it, stamping the exile-instead + plotted riders; the spell
    // then resolves and is exiled instead of hitting the graveyard.
    let outcome = runner.cast(bolt).target_object(lilah).resolve();
    // CR 614.1a: exiled instead of the CR 608.2n graveyard default.
    outcome.assert_zone(&[bolt], Zone::Exile);

    // CR 702.170c: the exiled card became plotted — the grant was applied when
    // the replacement was applied (the spell landed in exile), bound to its
    // owner (CR 702.170d).
    assert!(
        is_plotted(&runner, bolt),
        "the exiled spell must gain the Plotted casting permission (CR 702.170c): {:?}",
        runner.state().objects[&bolt].casting_permissions
    );
    // Plot is immediate — no delayed trigger is armed (distinguishes it from
    // Feather's return rider).
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "becoming plotted must not arm a delayed trigger"
    );
    // CR 400.7: the transient rider was cleared when the spell left the stack.
    assert!(
        runner.state().objects[&bolt]
            .exile_from_stack_rider
            .is_none(),
        "the exile-instead rider must clear on the stack→exile move"
    );
}

/// Counter-negative: if the multicolored spell is countered after Lilah's
/// trigger resolves, the spell goes to the graveyard (CR 701.6a) and is NOT
/// plotted — per CR 702.170c a card becomes plotted only while in exile, and
/// the exile-instead replacement never applies to a countered spell. This is
/// the regression the review flagged: the plot grant must never touch a spell
/// that leaves the stack any way other than the exile-instead move.
#[test]
fn countered_lilah_spell_goes_to_graveyard_and_is_not_plotted() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let lilah = scenario
        .add_creature(P0, "Lilah, Undefeated Slickshot", 2, 2)
        .from_oracle_text(LILAH_RUNTIME_TEXT)
        .id();
    let bolt = scenario
        .add_spell_to_hand(P0, "Boros Charm Bolt", true)
        .with_mana_cost(multicolor_rw_cost())
        .from_oracle_text("Target creature gets +1/+0 until end of turn.")
        .id();
    scenario.with_mana_pool(P0, rw_pool());
    let counter = scenario
        .add_spell_to_hand(P1, "Cancel It", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text("Counter target spell.")
        .id();

    let mut runner = scenario.build();

    // Commit the multicolored spell (Lilah's triggers stack on top of it).
    let _ = runner.cast(bolt).target_object(lilah).commit();

    // Pass priority until only the spell remains on the stack — Lilah's
    // triggers (Prowess + the exile-instead trigger) have all resolved,
    // stamping the become-plotted rider on the still-on-stack spell.
    for _ in 0..12 {
        if runner.state().stack.len() == 1 {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve Lilah's triggers");
    }

    // Positive reach-guard: the trigger really stamped the become-plotted rider
    // — the negative assertions below are about the COUNTER path, not about the
    // marker never being set.
    assert_eq!(
        runner.state().objects[&bolt].exile_from_stack_rider,
        Some(ExiledSpellRider::BecomePlotted),
        "Lilah's resolved trigger must stamp the become-plotted rider on the spell"
    );

    // Give P1 priority, then counter the spell.
    for _ in 0..4 {
        if runner.state().priority_player == P1 {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    let outcome = runner.cast(counter).target_object(bolt).resolve();

    // CR 701.6a: the countered spell is put into its owner's graveyard — the
    // exile-instead replacement never applied, so no plot.
    outcome.assert_zone(&[bolt], Zone::Graveyard);
    // CR 702.170c: a spell that never reached exile must NOT be plotted.
    assert!(
        !is_plotted(&runner, bolt),
        "a countered spell must never become plotted (CR 702.170c): {:?}",
        runner.state().objects[&bolt].casting_permissions
    );
    // CR 400.7: the stack exit cleared the transient rider (zones.rs) — makes
    // the zone-exit clear non-vacuous, not just the absence of the grant.
    assert!(
        runner.state().objects[&bolt]
            .exile_from_stack_rider
            .is_none(),
        "the zone-exit cleanup must clear the rider on the countered spell"
    );
}

fn pass_to_end_step_and_drain(runner: &mut GameRunner) {
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("declare no attackers");
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
}

/// CR 603.7a + 616.1: Feather's armed return must survive a parked CR 616.1
/// stack-exit choice (Feather's exile vs paid Buyback's Hand return). Choosing
/// Feather's own exile replacement arms the delayed trigger, which later
/// returns the card from exile.
#[test]
fn feather_buyback_exile_choice_arms_and_resolves_return() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let feather = scenario
        .add_creature(P0, "Feather, the Redeemed", 3, 4)
        .from_oracle_text(FEATHER_TEXT)
        .id();
    let soldier = scenario.add_creature(P0, "Loyal Soldier", 1, 1).id();
    let pump = scenario
        .add_spell_to_hand(P0, "Bought Back Trick", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text(BUYBACK_PUMP_TEXT)
        .id();
    scenario.with_mana_pool(
        P0,
        (0..6)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, Vec::new()))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .cast(pump)
        .target_object(soldier)
        .accept_optional()
        .commit();
    let candidates = pass_to_replacement_choice(&mut runner);
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == feather));
    choose_replacement_from_source(&mut runner, &candidates, feather);

    assert_eq!(runner.state().objects[&pump].zone, Zone::Exile);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "choosing Feather's exile replacement must arm the return delayed trigger"
    );
    pass_to_end_step_and_drain(&mut runner);
    assert_eq!(
        runner.state().objects[&pump].zone,
        Zone::Hand,
        "the armed delayed trigger must return the exiled spell at the next end step"
    );
    assert!(runner.state().delayed_triggers.is_empty());
}

/// CR 603.7a + 616.1: Lilah's become-plotted consequence must survive the same
/// parked stack-exit choice (Lilah exile vs paid Buyback Hand), so choosing
/// Lilah's replacement still plots the exiled spell.
#[test]
fn lilah_buyback_exile_choice_plots_the_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lilah = scenario
        .add_creature(P0, "Lilah, Undefeated Slickshot", 2, 2)
        .from_oracle_text(LILAH_RUNTIME_TEXT)
        .id();
    let bolt = scenario
        .add_spell_to_hand(P0, "Bought Back Boros Charm", true)
        .with_mana_cost(multicolor_rw_cost())
        .from_oracle_text(BUYBACK_PUMP_TEXT)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new()),
            ManaUnit::new(ManaType::White, ObjectId(0), false, Vec::new()),
        ]
        .into_iter()
        .chain((0..3).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, Vec::new())))
        .collect(),
    );
    let mut runner = scenario.build();
    runner
        .cast(bolt)
        .target_object(lilah)
        .accept_optional()
        .commit();
    let candidates = pass_to_replacement_choice(&mut runner);
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == lilah));
    choose_replacement_from_source(&mut runner, &candidates, lilah);

    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(
        is_plotted(&runner, bolt),
        "choosing Lilah's exile replacement must still arm become-plotted"
    );
    assert!(runner.state().delayed_triggers.is_empty());
}

/// CR 614.1a + 607.2b + 603.7a: choosing Rest in Peace's plain exile
/// replacement instead of Feather's linked exile leaves the spell in exile
/// without arming Feather; choosing Feather's own replacement still arms it.
#[test]
fn feather_and_rest_in_peace_distinguish_the_selected_exile_replacement() {
    for choose_feather in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let feather = scenario
            .add_creature(P0, "Feather, the Redeemed", 3, 4)
            .from_oracle_text(FEATHER_TEXT)
            .id();
        let soldier = scenario.add_creature(P0, "Loyal Soldier", 1, 1).id();
        let rip = scenario
            .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE_TEXT)
            .id();
        let pump = scenario
            .add_spell_to_hand(P0, "Combat Trick", true)
            .with_mana_cost(ManaCost::zero())
            .from_oracle_text("Target creature gets +1/+0 until end of turn.")
            .id();
        let mut runner = scenario.build();
        runner.cast(pump).target_object(soldier).commit();
        let candidates = pass_to_replacement_choice(&mut runner);
        assert_eq!(candidates.len(), 2, "{candidates:?}");
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == feather));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == rip));
        choose_replacement_from_source(
            &mut runner,
            &candidates,
            if choose_feather { feather } else { rip },
        );
        assert_eq!(runner.state().objects[&pump].zone, Zone::Exile);
        assert_eq!(
            runner.state().delayed_triggers.len(),
            usize::from(choose_feather),
            "only choosing Feather's own replacement may arm its return trigger"
        );
    }
}
