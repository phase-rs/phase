//! GROUP A2 (S01) — resolution-time current-phase condition, driven through the
//! real parse + cast/resolve pipeline.
//!
//! Dose of Dawnglow: "Return target creature card from your graveyard to the
//! battlefield. Then if it isn't your main phase, blight 2." The "if it isn't
//! your main phase" rider is a resolution-time gate on the *current* phase
//! (CR 608.2c reads the whole text at resolution), distinct from the
//! casting-time `CastDuringPhase` snapshot. It decomposes into
//! `Not(And([CurrentPhaseIs{[PreCombatMain, PostCombatMain]}, IsYourTurn]))`:
//!   - CR 505.1 / CR 505.1a: "main phase" is BOTH the precombat and postcombat
//!     main phases.
//!   - CR 102.1: "your" phase = a phase of your turn (active player == controller).
//!   - "isn't" = `Not`.
//!
//! Before this change the rider was dropped (the blight sub-ability parsed with a
//! `null` condition — blight fired unconditionally). The runtime discriminator is
//! the negative case: cast during YOUR main phase, the gate is false and blight
//! must NOT fire. Reverting the recognizer makes the gate `null`, blight fires
//! unconditionally, an `EffectZoneChoice` surfaces, and the negative assertion
//! flips.

use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{AbilityCondition, AbilityDefinition, Effect};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;

// Verified identical to the engine's authoritative card data (MTGJSON AtomicCards,
// confirmed against data/card-data.json oracle_text).
const DOSE: &str = "Return target creature card from your graveyard to the battlefield. \
     Then if it isn't your main phase, blight 2. (Put two -1/-1 counters on a creature you control.)";

/// Depth-first walk of an ability + its `sub_ability`/`else_ability` chain,
/// returning the first node whose top-level effect discriminant matches `pred`.
fn find_node<'a>(
    def: &'a AbilityDefinition,
    pred: &dyn Fn(&Effect) -> bool,
) -> Option<&'a AbilityDefinition> {
    if pred(&def.effect) {
        return Some(def);
    }
    def.sub_ability
        .as_deref()
        .and_then(|s| find_node(s, pred))
        .or_else(|| def.else_ability.as_deref().and_then(|s| find_node(s, pred)))
}

/// The Dose-of-Dawnglow gate as it must parse and as the resolver consults it.
fn your_main_phase_gate() -> AbilityCondition {
    AbilityCondition::Not {
        condition: Box::new(AbilityCondition::And {
            conditions: vec![
                AbilityCondition::CurrentPhaseIs {
                    phases: vec![Phase::PreCombatMain, Phase::PostCombatMain],
                },
                AbilityCondition::IsYourTurn,
            ],
        }),
    }
}

// ===========================================================================
// PARSER (production `parse_oracle_text`) — structural gate. Reverting the
// recognizer drops this condition back to `None`.
// ===========================================================================

/// The blight sub-ability must be gated on `Not(And([CurrentPhaseIs{both mains},
/// IsYourTurn]))`. Before the fix this condition was `None` (blight ungated).
#[test]
fn dose_blight_sub_ability_gated_on_current_phase() {
    let p = parse_oracle_text(DOSE, "Dose of Dawnglow", &[], &["Instant".into()], &[]);
    let spell = p
        .abilities
        .first()
        .expect("Dose must parse a spell ability (the graveyard return)");
    let blight = find_node(spell, &|e| matches!(e, Effect::BlightEffect { .. }))
        .expect("Dose must chain a BlightEffect sub-ability");
    assert_eq!(
        blight.condition,
        Some(your_main_phase_gate()),
        "blight must be gated on Not(And([CurrentPhaseIs{{both mains}}, IsYourTurn])); \
         a None condition means the recognizer is reverted and blight is ungated"
    );
}

// ===========================================================================
// RUNTIME (production cast/resolve pipeline) — behavioral discriminators.
// ===========================================================================

/// Build P0's turn at `phase`: a pre-existing creature P0 controls (blight's only
/// candidate sink besides the returned card), a creature card in P0's graveyard
/// for Dose to return, and Dose in hand; cast Dose at the graveyard creature and
/// drive resolution. Returns (blight-sink id, live runner). The runner is handed
/// back live so the positive (gate-true) test can complete the `EffectZoneChoice`
/// that blight surfaces.
fn dose_scenario(phase: Phase) -> (engine::types::identifiers::ObjectId, GameRunner) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase); // P0's turn; P0 has priority (can cast the instant)
    let sink = scenario.add_creature(P0, "Blight Sink", 3, 3).id();
    let grave_bear = scenario
        .add_creature_to_graveyard(P0, "Returned Bear", 2, 2)
        .id();
    let dose = scenario
        .add_spell_to_hand_from_oracle(P0, "Dose of Dawnglow", true, DOSE)
        .id();
    let mut runner = scenario.build();
    // Cast Dose targeting the graveyard creature; the shared driver resolves the
    // spell and halts at the blight `EffectZoneChoice` if (and only if) the gate
    // is true. The post-resolution waiting_for lives on `runner.state`.
    runner.cast(dose).target_object(grave_bear).resolve();
    (sink, runner)
}

/// Negative discriminator — cast during YOUR precombat main phase. The gate is
/// false (`And` true → `Not` false), so the blight sub-ability is skipped: no
/// `EffectZoneChoice` surfaces and the sink gains no counters. Reverting the
/// recognizer makes the gate `null`; blight then fires unconditionally and the
/// pipeline halts at an `EffectZoneChoice` — the `!EffectZoneChoice` assertion
/// flips and the test fails.
#[test]
fn dose_blight_suppressed_during_your_main_phase() {
    let (sink, runner) = dose_scenario(Phase::PreCombatMain);
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "during YOUR main phase the gate is false — blight must NOT fire and must \
         not prompt a creature choice. Got: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .objects
            .get(&sink)
            .and_then(|o| o
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied())
            .unwrap_or(0),
        0,
        "blight suppressed during your main phase → no -1/-1 counters land"
    );
}

/// Positive — cast during YOUR end step. The gate is true (`CurrentPhaseIs{both
/// mains}` false → `And` false → `Not` true), so blight fires and prompts the
/// controller to choose a creature; choosing the sink places two -1/-1 counters.
/// CR 505.1a is exercised by the negative `PostCombatMain` resolver test; here the
/// non-main End step proves the gate flips the other way at runtime.
#[test]
fn dose_blight_fires_outside_your_main_phase() {
    let (sink, mut runner) = dose_scenario(Phase::End);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "outside your main phase the gate is true — blight must fire and prompt a \
         creature choice. Got: {:?}",
        runner.state().waiting_for
    );
    // Complete the blight choice through the real resolution handler.
    runner
        .act(GameAction::SelectCards { cards: vec![sink] })
        .expect("blight EffectZoneChoice must accept the chosen creature");
    assert_eq!(
        runner
            .state()
            .objects
            .get(&sink)
            .and_then(|o| o
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied())
            .unwrap_or(0),
        2,
        "blight 2 places two -1/-1 counters on the chosen creature"
    );
}

const MERCIFUL_MANDATE: &str = "Untap all creatures you control. If it's a combat phase, you may end the combat phase. (Remove all attackers and blockers from combat. Exile all spells and abilities from the stack, including this spell.)";

const FATED_INTERVENTION: &str =
    "Create two 3/3 green Centaur enchantment creature tokens. If it's your turn, scry 2.";

/// `caster` holds Merciful Mandate, two Plains and a tapped creature; P0 has an
/// attacker. Returns the runner, the attacker, the witness and the spell.
fn mandate_scenario(
    caster: engine::types::player::PlayerId,
) -> (
    GameRunner,
    engine::types::identifiers::ObjectId,
    engine::types::identifiers::ObjectId,
    engine::types::identifiers::ObjectId,
) {
    let mut scenario = GameScenario::new_n_player(3, 12742);
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let witness = scenario.add_creature(caster, "Tapped Witness", 1, 1).id();
    let mandate = scenario
        .add_spell_to_hand_from_oracle(caster, "Merciful Mandate", true, MERCIFUL_MANDATE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    for _ in 0..2 {
        scenario.add_basic_land(caster, ManaColor::White);
    }
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&witness).unwrap().tapped = true;
    (runner, attacker, witness, mandate)
}

/// CR 724.2: "a combat phase" includes another player's, so the caster is
/// offered the chance to end it.
#[test]
fn merciful_mandate_in_an_opponents_combat_may_end_it() {
    let (mut runner, attacker, witness, mandate) = mandate_scenario(P1);
    for _ in 0..20 {
        if runner.state().phase == Phase::DeclareBlockers
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![(attacker, AttackTarget::Player(P1))],
                bands: vec![],
            },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("the turn advances");
    }
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));

    let outcome = runner.cast(mandate).commit().stop_at_optional().resolve();
    assert!(!runner.state().objects[&witness].tapped);
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P1
        ),
        "got {:?}",
        outcome.final_waiting_for()
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 ends the combat phase");
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert!(runner.state().combat.is_none());
}

/// CR 608.2c: outside a combat phase nothing is offered.
#[test]
fn merciful_mandate_outside_combat_offers_nothing() {
    let (mut runner, _attacker, witness, mandate) = mandate_scenario(P0);
    let outcome = runner.cast(mandate).commit().stop_at_optional().resolve();
    assert!(!runner.state().objects[&witness].tapped);
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "got {:?}",
        outcome.final_waiting_for()
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
}

/// CR 805.4 + CR 805.4a: a shared team turn is "your turn" for the active
/// player's teammate.
#[test]
fn fated_intervention_cast_by_a_teammate_scries_on_the_team_turn() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 12742);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Filler"; 3]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, "Fated Intervention", true, FATED_INTERVENTION)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green; 3],
            generic: 2,
        })
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);

    let card_id = runner.state().objects[&spell].card_id;
    apply(
        runner.state_mut(),
        P1,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("P1 casts while the team has priority");
    runner.resolve_top();

    let tokens = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.controller == P1 && object.card_types.core_types.contains(&CoreType::Creature)
        })
        .count();
    assert_eq!(tokens, 2, "the spell resolved");
    let cards = match &runner.state().waiting_for {
        WaitingFor::ScryChoice { player, cards } if *player == P1 => cards.clone(),
        other => panic!("P1 must scry on the team's turn, got {other:?}"),
    };
    assert_eq!(cards.len(), 2);
    runner
        .act(GameAction::SelectCards { cards })
        .expect("the scry is answered");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
