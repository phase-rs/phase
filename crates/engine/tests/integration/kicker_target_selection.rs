//! CR 601.2c + CR 702.33g: kicker riders that share the parent instruction's
//! target must not mint an extra target slot while the spell is being cast.
//! These cast tests drive the production cast pipeline through target
//! selection for Goblin Barrage, Unstable Footing, and Urza's Rage.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AdditionalCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GOBLIN_BARRAGE: &str = "Kicker\u{2014}Sacrifice an artifact or Goblin. (You may sacrifice an artifact or Goblin in addition to any other costs as you cast this spell.)\nGoblin Barrage deals 4 damage to target creature. If this spell was kicked, it also deals 4 damage to target player or planeswalker.";
const UNSTABLE_FOOTING: &str = "Kicker {3}{R} (You may pay an additional {3}{R} as you cast this spell.)\nDamage can't be prevented this turn. If this spell was kicked, it deals 5 damage to target player or planeswalker.";
const URZAS_RAGE: &str = "Kicker {8}{R} (You may pay an additional {8}{R} as you cast this spell.)\nThis spell can't be countered.\nUrza's Rage deals 3 damage to any target. If this spell was kicked, instead it deals 10 damage to that permanent or player and the damage can't be prevented.";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

fn red_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

#[derive(Debug, Default)]
struct CastTrace {
    /// One entry per `WaitingFor::TargetSelection` prompt, holding the legal
    /// targets of each slot offered at that prompt.
    target_offers: Vec<Vec<Vec<TargetRef>>>,
    kicker_offers: usize,
}

fn announce_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is announced");
}

/// Drive the production cast pipeline from announcement to priority, answering
/// the kicker offer and any target-selection prompts along the way.
fn cast_to_priority(
    runner: &mut GameRunner,
    spell: ObjectId,
    pay_kicker: bool,
    preferred_target: Option<TargetRef>,
) -> CastTrace {
    announce_cast(runner, spell);
    let mut trace = CastTrace::default();
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalCostChoice { cost, .. } => {
                assert!(
                    matches!(cost, AdditionalCost::Kicker { .. }),
                    "unexpected optional cost while casting {spell:?}: {cost:?}"
                );
                trace.kicker_offers += 1;
                runner
                    .act(GameAction::DecideOptionalCost {
                        index: if pay_kicker { 0 } else { 1 },
                    })
                    .expect("answer the kicker offer");
            }
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                trace.target_offers.push(
                    target_slots
                        .iter()
                        .map(|slot| slot.legal_targets.clone())
                        .collect(),
                );
                let target = preferred_target
                    .clone()
                    .filter(|target| selection.current_legal_targets.contains(target))
                    .or_else(|| selection.current_legal_targets.first().cloned())
                    .filter(|_| {
                        target_slots
                            .get(selection.current_slot)
                            .is_some_and(|slot| !slot.optional)
                    });
                runner
                    .act(GameAction::ChooseTarget { target })
                    .expect("choose a legal target");
            }
            WaitingFor::Priority { .. } => {
                assert_eq!(
                    trace.kicker_offers, 1,
                    "the cast must offer its kicker exactly once before committing"
                );
                return trace;
            }
            other => panic!("unexpected declaration prompt while casting: {other:?}"),
        }
    }
    panic!(
        "cast never reached priority, got {:?}",
        runner.state().waiting_for
    );
}

fn goblin_barrage_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Give the caster an artifact so the sacrifice kicker is a live offer and
    // the unkicked cast exercises the decline branch.
    scenario.add_artifact_from_oracle(P0, "Test Relic", "");
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // A second legal creature target keeps target selection interactive
    // instead of auto-selecting the only assignment.
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand(P0, "Goblin Barrage", false)
        .with_mana_cost(cost(3, &[ManaCostShard::Red]))
        .from_oracle_text_with_keywords(&["Kicker"], GOBLIN_BARRAGE)
        .id();
    scenario.with_mana_pool(P0, red_mana(4));
    (scenario.build(), spell, bear, giant)
}

fn unstable_footing_board() -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand(P0, "Unstable Footing", true)
        .with_mana_cost(cost(0, &[ManaCostShard::Red]))
        .from_oracle_text_with_keywords(&["Kicker"], UNSTABLE_FOOTING)
        .id();
    scenario.with_mana_pool(P0, red_mana(5));
    (scenario.build(), spell)
}

fn urzas_rage_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand(P0, "Urza's Rage", true)
        .with_mana_cost(cost(2, &[ManaCostShard::Red]))
        .from_oracle_text_with_keywords(&["Kicker"], URZAS_RAGE)
        .id();
    scenario.with_mana_pool(P0, red_mana(12));
    (scenario.build(), spell, bear)
}

#[test]
fn unkicked_goblin_barrage_asks_for_one_creature_target() {
    let (mut runner, spell, bear, giant) = goblin_barrage_board();
    let trace = cast_to_priority(&mut runner, spell, false, Some(TargetRef::Object(bear)));

    assert_eq!(
        trace.target_offers.len(),
        1,
        "unkicked Goblin Barrage must present exactly one target-selection step, got {trace:?}"
    );
    assert_eq!(
        trace.target_offers[0].len(),
        1,
        "unkicked Goblin Barrage must ask for exactly one target slot, got {trace:?}"
    );
    let legal = &trace.target_offers[0][0];
    assert!(
        legal.contains(&TargetRef::Object(bear)),
        "the unkicked spell asks for its creature target, got {legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Object(giant)),
        "both creatures are legal creature targets, got {legal:?}"
    );
    assert_eq!(
        legal.len(),
        2,
        "only the two creatures (not the artifact or players) are legal targets, got {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Player(P1)),
        "the unkicked spell must not ask for the kicked player-or-planeswalker target, got {legal:?}"
    );
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Stack,
        "the spell is committed to the stack"
    );
}

#[test]
fn unkicked_unstable_footing_asks_for_no_target() {
    let (mut runner, spell) = unstable_footing_board();
    let trace = cast_to_priority(&mut runner, spell, false, None);

    assert!(
        trace.target_offers.is_empty(),
        "unkicked Unstable Footing has no target slot, got {trace:?}"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the untargeted unkicked cast commits to the stack, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Stack,
        "the spell is on the stack without asking for a target"
    );
}

#[test]
fn urzas_rage_offers_the_same_targets_kicked_and_unkicked() {
    let (mut unkicked_runner, unkicked_spell, unkicked_bear) = urzas_rage_board();
    let unkicked = cast_to_priority(
        &mut unkicked_runner,
        unkicked_spell,
        false,
        Some(TargetRef::Object(unkicked_bear)),
    );
    assert!(
        unkicked_runner.state().objects[&unkicked_spell]
            .kickers_paid
            .is_empty(),
        "the declined cast must not be kicked"
    );

    let (mut kicked_runner, kicked_spell, kicked_bear) = urzas_rage_board();
    let kicked = cast_to_priority(
        &mut kicked_runner,
        kicked_spell,
        true,
        Some(TargetRef::Object(kicked_bear)),
    );
    assert!(
        !kicked_runner.state().objects[&kicked_spell]
            .kickers_paid
            .is_empty(),
        "the accepted cast must be kicked"
    );

    assert_eq!(
        unkicked.target_offers.len(),
        1,
        "unkicked Urza's Rage must present one target-selection step, got {unkicked:?}"
    );
    assert_eq!(
        kicked.target_offers.len(),
        1,
        "kicked Urza's Rage must present one target-selection step, got {kicked:?}"
    );
    assert_eq!(
        unkicked.target_offers[0].len(),
        1,
        "unkicked Urza's Rage asks for exactly one target slot, got {unkicked:?}"
    );
    assert_eq!(
        kicked.target_offers[0].len(),
        1,
        "kicked Urza's Rage asks for exactly one target slot, got {kicked:?}"
    );

    let unkicked_targets = &unkicked.target_offers[0][0];
    let kicked_targets = &kicked.target_offers[0][0];
    assert!(
        unkicked_targets.contains(&TargetRef::Object(unkicked_bear)),
        "the base spell can target a creature, got {unkicked_targets:?}"
    );
    assert!(
        unkicked_targets.contains(&TargetRef::Player(P1)),
        "the base spell can target a player, got {unkicked_targets:?}"
    );
    assert!(
        unkicked_targets.contains(&TargetRef::Player(P0)),
        "the base spell can target any player, got {unkicked_targets:?}"
    );
    assert_eq!(
        unkicked_targets.len(),
        3,
        "the base spell offers the creature and both players, got {unkicked_targets:?}"
    );
    assert_eq!(
        kicked_targets.len(),
        unkicked_targets.len(),
        "the kicked spell must offer the same targets as the base spell: kicked={kicked_targets:?}, base={unkicked_targets:?}"
    );
    for target in unkicked_targets {
        assert!(
            kicked_targets.contains(target),
            "kicked spell is missing base target {target:?}: kicked={kicked_targets:?}, base={unkicked_targets:?}"
        );
    }
    for target in kicked_targets {
        assert!(
            unkicked_targets.contains(target),
            "base spell is missing kicked target {target:?}: kicked={kicked_targets:?}, base={unkicked_targets:?}"
        );
    }
}
