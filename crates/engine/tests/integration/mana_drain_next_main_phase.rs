//! "At the beginning of your next main phase" delayed triggers (Mana Drain class).
//!
//! CR 505.1 + CR 505.1a: both the precombat and the postcombat main phases are
//! main phases, so the trigger fires at whichever begins next. CR 603.7d/e: "your"
//! is fixed when the delayed trigger is created. CR 608.2h + CR 202.3e: "that
//! spell's mana value" of a countered spell or copy includes its chosen X.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{DelayedTriggerCondition, DelayedTriggerLifetime};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const DRAIN: &str = "Counter target spell. At the beginning of your next main phase, add an amount of {C} equal to that spell's mana value.";
const SCULPT: &str = "Counter target spell. If you control a Wizard, add an amount of {C} equal to the amount of mana spent to cast that spell at the beginning of your next main phase.";
const STROKE: &str = "Counter target spell. Clash with an opponent. If you win, at the beginning of your next main phase, you may add an amount of {C} equal to that spell's mana value. (Each clashing player reveals the top card of their library, then puts that card on their choice of the top or bottom. A player wins if their card had a greater mana value.)";
const CONDUIT: &str = "Whenever this creature attacks, add {R} at the beginning of your next main phase this turn.\n{3}{R}{R}: Transform this creature.";
const INSPIRATION: &str = "Target player draws two cards.";
const BANEFIRE: &str = "Banefire deals X damage to any target.\nIf X is 5 or more, this spell can't be countered and the damage can't be prevented.";
const REVERBERATE: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const VERDICT: &str = "This spell can't be countered.\nDestroy all creatures.";
const SPHERE: &str = "Spells cost {1} more to cast.";
const DIVINATION: &str = "Draw two cards.";
const CANCEL: &str = "Counter target spell.";
const RAY: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn drain_cost() -> ManaCost {
    cost(0, &[ManaCostShard::Blue, ManaCostShard::Blue])
}

fn inspiration_cost() -> ManaCost {
    cost(3, &[ManaCostShard::Blue])
}

fn scenario_at(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    for player in [P0, P1] {
        for i in 0..6 {
            scenario.add_card_to_library_top(player, &format!("Filler {i}"));
        }
    }
    scenario
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    text: &str,
    mana_cost: ManaCost,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(mana_cost)
        .id()
}

/// Float exactly `units` in `player`'s pool, just before a cast.
fn fund(runner: &mut GameRunner, player: PlayerId, units: &[(ManaType, usize)]) {
    let pool = &mut runner.state_mut().players[usize::from(player.0)].mana_pool;
    for &(color, count) in units {
        for _ in 0..count {
            pool.add(ManaUnit::new(color, ObjectId(9_999), false, vec![]));
        }
    }
}

fn pool(runner: &GameRunner, player: PlayerId, color: ManaType) -> usize {
    runner.state().players[usize::from(player.0)]
        .mana_pool
        .count_color(color)
}

/// Pass priority (declaring no attacks or blocks) until `phase` begins. Only
/// passes, so the current phase's beginning is never re-run.
fn advance(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..80 {
        if runner.state().phase == phase {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("priority passes");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            ref other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("never reached {phase:?}");
}

/// The delayed trigger is the only object on the stack; resolving it adds
/// exactly `amount` and consumes it.
fn assert_refund(runner: &mut GameRunner, player: PlayerId, color: ManaType, amount: usize) {
    assert_eq!(runner.state().stack.len(), 1, "the delayed trigger fired");
    runner.resolve_top();
    assert_eq!(pool(runner, player, color), amount);
    assert!(runner.state().delayed_triggers.is_empty());
}

fn assert_armed(runner: &GameRunner, victim: ObjectId) {
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    assert_eq!(pool(runner, P0, ManaType::Colorless), 0);
}

/// P0 casts Inspiration and counters it with their own Mana Drain.
fn drain_own_inspiration(phase: Phase) -> GameRunner {
    let mut scenario = scenario_at(phase);
    let victim = spell(
        &mut scenario,
        P0,
        "Inspiration",
        true,
        INSPIRATION,
        inspiration_cost(),
    );
    let drain = spell(&mut scenario, P0, "Mana Drain", true, DRAIN, drain_cost());
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Blue, 6)]);
    let mut commit = runner.cast(victim).target_player(P0).commit();
    commit.cast(drain).target_object(victim).resolve();
    assert_armed(&runner, victim);
    runner
}

#[test]
fn precombat_cast_refunds_at_postcombat_main() {
    let mut runner = drain_own_inspiration(Phase::PreCombatMain);
    let turn = runner.state().turn_number;
    advance(&mut runner, Phase::PostCombatMain);
    assert_eq!(runner.state().turn_number, turn);
    assert_refund(&mut runner, P0, ManaType::Colorless, 4);
}

#[test]
fn combat_cast_refunds_at_postcombat_main() {
    let mut runner = drain_own_inspiration(Phase::BeginCombat);
    let turn = runner.state().turn_number;
    advance(&mut runner, Phase::PostCombatMain);
    assert_eq!(runner.state().turn_number, turn);
    assert_refund(&mut runner, P0, ManaType::Colorless, 4);
}

#[test]
fn postcombat_cast_waits_for_own_next_precombat_main() {
    let mut runner = drain_own_inspiration(Phase::PostCombatMain);
    let turn = runner.state().turn_number;
    for phase in [Phase::PreCombatMain, Phase::PostCombatMain] {
        advance(&mut runner, phase);
        assert_eq!(runner.state().turn_number, turn + 1);
        assert_eq!(runner.state().active_player, P1);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().delayed_triggers.len(), 1);
    }
    advance(&mut runner, Phase::PreCombatMain);
    assert_eq!(runner.state().turn_number, turn + 2);
    assert_refund(&mut runner, P0, ManaType::Colorless, 4);
}

#[test]
fn your_is_the_caster_of_the_drain() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let victim = spell(
        &mut scenario,
        P0,
        "Divination",
        false,
        DIVINATION,
        cost(2, &[ManaCostShard::Blue]),
    );
    let drain = spell(&mut scenario, P1, "Mana Drain", true, DRAIN, drain_cost());
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Blue, 3)]);
    fund(&mut runner, P1, &[(ManaType::Blue, 2)]);
    let mut commit = runner.cast(victim).commit();
    commit.act(GameAction::PassPriority).expect("P0 passes");
    commit.cast(drain).target_object(victim).resolve();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    advance(&mut runner, Phase::PostCombatMain);
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().stack.is_empty());
    assert_eq!(pool(&runner, P1, ManaType::Colorless), 0);

    advance(&mut runner, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_refund(&mut runner, P1, ManaType::Colorless, 3);
    assert_eq!(pool(&runner, P0, ManaType::Colorless), 0);
}

#[test]
fn countered_x_spell_refunds_its_chosen_x() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let banefire = spell(
        &mut scenario,
        P0,
        "Banefire",
        false,
        BANEFIRE,
        cost(0, &[ManaCostShard::X, ManaCostShard::Red]),
    );
    let drain = spell(&mut scenario, P0, "Mana Drain", true, DRAIN, drain_cost());
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Red, 4), (ManaType::Blue, 2)]);
    let life = runner.life(P1);
    let mut commit = runner.cast(banefire).x(3).target_player(P1).commit();
    commit.cast(drain).target_object(banefire).resolve();
    assert_armed(&runner, banefire);
    assert_eq!(runner.life(P1), life, "Banefire was countered");
    advance(&mut runner, Phase::PostCombatMain);
    assert_refund(&mut runner, P0, ManaType::Colorless, 4);
}

/// CR 707.10: a copy of a spell copies the choices made for it, X included.
#[test]
fn countered_x_spell_copy_refunds_its_copied_x() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let banefire = spell(
        &mut scenario,
        P0,
        "Banefire",
        false,
        BANEFIRE,
        cost(0, &[ManaCostShard::X, ManaCostShard::Red]),
    );
    let reverberate = spell(
        &mut scenario,
        P0,
        "Reverberate",
        true,
        REVERBERATE,
        cost(0, &[ManaCostShard::Red, ManaCostShard::Red]),
    );
    let drain = spell(&mut scenario, P0, "Mana Drain", true, DRAIN, drain_cost());
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Red, 6), (ManaType::Blue, 2)]);
    let life = runner.life(P1);
    let mut commit = runner.cast(banefire).x(3).target_player(P1).commit();
    commit.cast(reverberate).target_object(banefire).commit();
    runner.pass_both_players();
    if matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        runner
            .act(GameAction::KeepAllCopyTargets)
            .expect("keep the copy's target");
    }
    assert_eq!(runner.state().stack.len(), 2, "Banefire and its copy");
    let copy = runner.state().stack.back().expect("copy").id;
    assert_ne!(copy, banefire);
    runner.cast(drain).target_object(copy).resolve();

    assert_eq!(runner.life(P1), life - 3, "only the original resolved");
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    assert_eq!(pool(&runner, P0, ManaType::Colorless), 0);
    advance(&mut runner, Phase::PostCombatMain);
    assert_refund(&mut runner, P0, ManaType::Colorless, 4);
}

/// Mana Drain ruling: a legal target that can't be countered still yields mana.
#[test]
fn uncounterable_spell_still_refunds() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let wizard = scenario.add_creature(P0, "Fugitive Wizard", 1, 1).id();
    let verdict = spell(
        &mut scenario,
        P0,
        "Supreme Verdict",
        false,
        VERDICT,
        cost(
            1,
            &[
                ManaCostShard::White,
                ManaCostShard::White,
                ManaCostShard::Blue,
            ],
        ),
    );
    let drain = spell(&mut scenario, P0, "Mana Drain", true, DRAIN, drain_cost());
    let mut runner = scenario.build();
    fund(
        &mut runner,
        P0,
        &[(ManaType::White, 2), (ManaType::Blue, 4)],
    );
    let mut commit = runner.cast(verdict).commit();
    commit.cast(drain).target_object(verdict).resolve();
    assert_eq!(runner.state().objects[&wizard].zone, Zone::Graveyard);
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    advance(&mut runner, Phase::PostCombatMain);
    assert_refund(&mut runner, P0, ManaType::Colorless, 4);
}

fn sculpt_under_sphere(with_wizard: bool) -> (GameRunner, ObjectId) {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(P0, "Sphere of Resistance", SPHERE);
    if with_wizard {
        scenario
            .add_creature(P0, "Fugitive Wizard", 1, 1)
            .with_subtypes(vec!["Human", "Wizard"]);
    }
    let victim = spell(
        &mut scenario,
        P0,
        "Inspiration",
        true,
        INSPIRATION,
        inspiration_cost(),
    );
    let sculpt = spell(
        &mut scenario,
        P0,
        "Mana Sculpt",
        true,
        SCULPT,
        cost(1, &[ManaCostShard::Blue, ManaCostShard::Blue]),
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Blue, 9)]);
    let mut commit = runner.cast(victim).target_player(P0).commit();
    commit.cast(sculpt).target_object(victim).resolve();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    (runner, victim)
}

#[test]
fn mana_sculpt_refunds_the_mana_spent() {
    let (mut runner, victim) = sculpt_under_sphere(true);
    assert_armed(&runner, victim);
    advance(&mut runner, Phase::PostCombatMain);
    assert_refund(&mut runner, P0, ManaType::Colorless, 5);
}

#[test]
fn mana_sculpt_without_a_wizard_sets_nothing_up() {
    let (runner, _) = sculpt_under_sphere(false);
    assert!(runner.state().delayed_triggers.is_empty());
}

/// P0 counters their own Inspiration with Scattering Stroke and clashes.
fn stroke_inspiration(mine: u32, theirs: u32) -> (GameRunner, ObjectId) {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    for (player, value) in [(P0, mine), (P1, theirs)] {
        scenario
            .add_spell_to_library_top(player, "Clash Card", false)
            .with_mana_cost(cost(value, &[]));
    }
    let victim = spell(
        &mut scenario,
        P0,
        "Inspiration",
        true,
        INSPIRATION,
        inspiration_cost(),
    );
    let stroke = spell(
        &mut scenario,
        P0,
        "Scattering Stroke",
        true,
        STROKE,
        cost(2, &[ManaCostShard::Blue, ManaCostShard::Blue]),
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Blue, 8)]);
    let mut commit = runner.cast(victim).target_player(P0).commit();
    commit.cast(stroke).target_object(victim).resolve();
    let mut placements = 0;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ClashCardPlacement { .. }
    ) {
        runner
            .act(GameAction::ChooseTopOrBottom { top: true })
            .expect("clash placement");
        placements += 1;
    }
    assert_eq!(placements, 2, "both players clashed");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    (runner, victim)
}

#[test]
fn scattering_stroke_offers_the_refund_as_the_trigger_resolves() {
    for (accept, expected) in [(true, 4), (false, 0)] {
        let (mut runner, victim) = stroke_inspiration(6, 1);
        assert_armed(&runner, victim);
        advance(&mut runner, Phase::PostCombatMain);
        assert_eq!(runner.state().stack.len(), 1);
        runner.resolve_top();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .expect("decide");
        assert_eq!(pool(&runner, P0, ManaType::Colorless), expected);
        assert!(runner.state().delayed_triggers.is_empty());
    }
}

#[test]
fn scattering_stroke_lost_clash_sets_nothing_up() {
    let (runner, _) = stroke_inspiration(1, 6);
    assert!(runner.state().delayed_triggers.is_empty());
}

/// Conduit of Storms attacks and its trigger resolves, arming the delayed trigger.
fn attack_with_conduit(
    extra: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let conduit = scenario
        .add_creature_from_oracle(P0, "Conduit of Storms", 2, 3, CONDUIT)
        .id();
    let other = extra(&mut scenario);
    let mut runner = scenario.build();
    advance(&mut runner, Phase::DeclareAttackers);
    runner
        .declare_attackers(&[(conduit, AttackTarget::Player(P1))])
        .expect("attack");
    assert_eq!(runner.state().stack.len(), 1, "attack trigger");
    runner.resolve_top();
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    assert!(matches!(
        runner.state().delayed_triggers[0].condition,
        DelayedTriggerCondition::WhenNextEvent {
            lifetime: DelayedTriggerLifetime::ThisTurn,
            ..
        }
    ));
    (runner, conduit, other)
}

#[test]
fn conduit_of_storms_adds_mana_at_postcombat_main() {
    let (mut runner, _, _) = attack_with_conduit(|_| ObjectId(0));
    advance(&mut runner, Phase::PostCombatMain);
    assert_refund(&mut runner, P0, ManaType::Red, 1);
}

#[test]
fn conduit_mana_does_not_need_the_conduit() {
    let (mut runner, conduit, bolt) = attack_with_conduit(|scenario| {
        spell(
            scenario,
            P0,
            "Lightning Bolt",
            true,
            BOLT,
            cost(0, &[ManaCostShard::Red]),
        )
    });
    fund(&mut runner, P0, &[(ManaType::Red, 1)]);
    runner.cast(bolt).target_object(conduit).resolve();
    assert_eq!(runner.state().objects[&conduit].zone, Zone::Graveyard);
    advance(&mut runner, Phase::PostCombatMain);
    assert_refund(&mut runner, P0, ManaType::Red, 1);
}

/// CR 603.7e: a later control change does not move "your".
#[test]
fn conduit_mana_stays_with_its_triggers_controller() {
    let (mut runner, conduit, ray) = attack_with_conduit(|scenario| {
        spell(
            scenario,
            P1,
            "Ray of Command",
            true,
            RAY,
            cost(3, &[ManaCostShard::Blue]),
        )
    });
    fund(&mut runner, P1, &[(ManaType::Blue, 4)]);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(ray).target_object(conduit).resolve();
    advance(&mut runner, Phase::PostCombatMain);
    assert_eq!(runner.state().objects[&conduit].controller, P1);
    assert_refund(&mut runner, P0, ManaType::Red, 1);
    assert_eq!(pool(&runner, P1, ManaType::Red), 0);
}

/// CR 701.6a: a countered Mana Drain never resolves, so nothing is set up.
#[test]
fn countered_drain_sets_nothing_up() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let victim = spell(
        &mut scenario,
        P0,
        "Inspiration",
        true,
        INSPIRATION,
        inspiration_cost(),
    );
    let drain = spell(&mut scenario, P0, "Mana Drain", true, DRAIN, drain_cost());
    let cancel = spell(
        &mut scenario,
        P0,
        "Cancel",
        true,
        CANCEL,
        cost(1, &[ManaCostShard::Blue, ManaCostShard::Blue]),
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[(ManaType::Blue, 9)]);
    runner.cast(victim).target_player(P0).commit();
    runner.cast(drain).target_object(victim).commit();
    runner.cast(cancel).target_object(drain).resolve();
    assert_eq!(runner.state().objects[&drain].zone, Zone::Graveyard);
    assert!(runner.state().delayed_triggers.is_empty());
    advance(&mut runner, Phase::PostCombatMain);
    assert!(runner.state().stack.is_empty());
    assert_eq!(pool(&runner, P0, ManaType::Colorless), 0);
}
