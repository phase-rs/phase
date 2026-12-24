//! Issue #9126: Goblin Sharpshooter's `{T}` ping under Ojer Axonil, Deepest Might.
//!
//! Ojer Axonil: "If a red source you control would deal an amount of noncombat
//! damage less than Ojer Axonil's power to an opponent, that source deals damage
//! equal to Ojer Axonil's power instead." (CR 614.1a + CR 120.3)
//!
//! Driven through the real activation pipeline with verbatim Oracle text.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::AbilityCost;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::TargetRef;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const GOBLIN_SHARPSHOOTER: &str = "This creature doesn't untap during your untap step.\n\
                                   Whenever a creature dies, untap this creature.\n\
                                   {T}: This creature deals 1 damage to any target.";
const OJER_AXONIL: &str = "Trample\n\
    If a red source you control would deal an amount of noncombat damage less than Ojer Axonil's power to an opponent, that source deals damage equal to Ojer Axonil's power instead.\n\
    When Ojer Axonil dies, return it to the battlefield tapped and transformed under its owner's control.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";

fn ping_life_lost(with_ojer: bool) -> i32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sharpshooter = scenario
        .add_creature_from_oracle(P0, "Goblin Sharpshooter", 1, 1, GOBLIN_SHARPSHOOTER)
        .with_color(vec![ManaColor::Red])
        .id();
    if with_ojer {
        scenario
            .add_creature_from_oracle(P0, "Ojer Axonil, Deepest Might", 4, 4, OJER_AXONIL)
            .with_color(vec![ManaColor::Red]);
    }
    let mut runner = scenario.build();
    let before = runner.state().players[1].life;
    let index = runner.state().objects[&sharpshooter]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Tap)))
        .expect("Sharpshooter {T} ability");
    runner
        .activate(sharpshooter, index)
        .target_player(P1)
        .resolve();
    runner.advance_until_stack_empty();
    before - runner.state().players[1].life
}

#[test]
fn sharpshooter_ping_without_ojer_deals_one() {
    assert_eq!(ping_life_lost(false), 1);
}

#[test]
fn sharpshooter_ping_with_ojer_deals_ojer_power() {
    assert_eq!(ping_life_lost(true), 4);
}

/// CR 614.1a: Ojer Axonil only modifies damage "to an opponent" (a player), not
/// to a permanent, so a ping at an opponent's creature stays at 1 damage.
#[test]
fn sharpshooter_ping_at_creature_with_ojer_stays_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sharpshooter = scenario
        .add_creature_from_oracle(P0, "Goblin Sharpshooter", 1, 1, GOBLIN_SHARPSHOOTER)
        .with_color(vec![ManaColor::Red])
        .id();
    scenario
        .add_creature_from_oracle(P0, "Ojer Axonil, Deepest Might", 4, 4, OJER_AXONIL)
        .with_color(vec![ManaColor::Red]);
    let victim = scenario.add_creature(P1, "Victim", 1, 5).id();
    let mut runner = scenario.build();
    let index = runner.state().objects[&sharpshooter]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Tap)))
        .expect("Sharpshooter {T} ability");
    runner
        .activate(sharpshooter, index)
        .target_object(victim)
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        1
    );
}

/// Announce Goblin Sharpshooter's `{T}` ping and leave it on the stack without
/// resolving, so a spell can be cast in response (CR 602.2a + CR 117.3c: the
/// ability is on the stack at the post-announcement priority window).
fn arm_ping(runner: &mut GameRunner, sharpshooter: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: sharpshooter,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Sharpshooter {T} activation announces");
    // CR 602.2b + CR 601.2c: P0 announces the ping's target from the legal set.
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the ping must prompt for its target: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(
        matches!(target_slots.as_slice(), [slot] if slot.legal_targets.contains(&TargetRef::Player(P1))),
        "one target slot offering P1: {target_slots:?}"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("ChooseTarget names the ping's recipient");
    // CR 602.2a + CR 117.3c: P0 receives priority with the ping, aimed at P1, on the stack.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 holds priority after activating: {:?}",
        runner.state().waiting_for
    );
    let stack = &runner.state().stack;
    assert!(
        stack.len() == 1
            && matches!(
                &stack[0].kind,
                StackEntryKind::ActivatedAbility { source_id, ability }
                    if *source_id == sharpshooter && ability.targets == [TargetRef::Player(P1)]
            ),
        "only the ping, targeting P1, is on the stack: {stack:?}"
    );
}

/// CR 614.1a with the "when the damage would be dealt" ruling: Ojer Axonil's
/// power is read at resolution, not snapshotted at activation. Pumping Ojer from
/// 4 to 7 with Giant Growth after the ping is on the stack makes the opponent
/// lose 7 — a fixed `amount.max(4)` or an activation-time snapshot stays at 4.
#[test]
fn sharpshooter_ping_reads_live_ojer_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sharpshooter = scenario
        .add_creature_from_oracle(P0, "Goblin Sharpshooter", 1, 1, GOBLIN_SHARPSHOOTER)
        .with_color(vec![ManaColor::Red])
        .id();
    let ojer = scenario
        .add_creature_from_oracle(P0, "Ojer Axonil, Deepest Might", 4, 4, OJER_AXONIL)
        .with_color(vec![ManaColor::Red])
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let index = runner.state().objects[&sharpshooter]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Tap)))
        .expect("Sharpshooter {T} ability");
    let before = runner.state().players[1].life;
    arm_ping(&mut runner, sharpshooter, index);
    runner.cast(growth).target_object(ojer).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(before - runner.state().players[1].life, 7);
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution completes: {:?}",
        runner.state().waiting_for
    );
}
