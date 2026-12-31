//! Issue #11685: Stuffy Doll's tap ability "{T}: This creature deals 1 damage to
//! itself" failed to mark damage on the Doll, so the chosen player took no
//! damage. The DamageReceived trigger itself works (issue #1342); the initial
//! damage event from tapping is what failed.
//!
//! The reflexive "itself" recipient now lowers to `TargetFilter::SelfRef` with
//! no `DamageSource` (the anaphor names the object the ability is on). At
//! resolution the `None` damage-source path reads the ability source's
//! LIVE characteristics, so the Doll deals its damage with the keywords it has
//! as the ability resolves — an equipped infect grant deals -1/-1 counters
//! (CR 702.90c), not marked damage — and a permanent that phased out after the
//! activation was announced takes nothing (CR 702.26b: a phased-out permanent
//! "can't affect or be affected by anything else in the game").
//!
//! Every test drives the printed cards through the production pipeline: the
//! Doll is cast from hand, its "As this creature enters, choose a player"
//! choice is answered through the public choice action, and the tap ability is
//! activated through the public activation path.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::turns::start_next_turn;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

/// Stuffy Doll, verbatim Oracle text.
const STUFFY_DOLL: &str = "Indestructible\n\
    As this creature enters, choose a player.\n\
    Whenever this creature is dealt damage, it deals that much damage to the chosen player.\n\
    {T}: This creature deals 1 damage to itself.";

/// Grafted Exoskeleton, verbatim Oracle text.
const GRAFTED_EXOSKELETON: &str = "Equipped creature gets +2/+2 and has infect. (It deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)\nWhenever this Equipment becomes unattached from a permanent, sacrifice that permanent.\nEquip {2}";

/// Slip Out the Back, verbatim Oracle text.
const SLIP_OUT_THE_BACK: &str = "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)";

fn mana(n: usize, ty: ManaType) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ty, ObjectId(0), false, vec![]))
        .collect()
}

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn spell(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    text: &str,
    mana_cost: ManaCost,
) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(mana_cost)
        .id()
}

/// Casts Stuffy Doll from P0's hand, resolves it, and answers the entering
/// "choose a player" prompt with `chosen` through the public choice action.
/// CR 614.1c + CR 608.2c: the replacement's choice is made as the Doll enters.
fn cast_and_choose_player(chosen: PlayerId) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doll = scenario
        .add_creature_to_hand_from_oracle(P0, "Stuffy Doll", 0, 1, STUFFY_DOLL)
        .with_mana_cost(cost(&[], 5))
        .id();
    scenario.with_mana_pool(P0, mana(5, ManaType::Colorless));
    let mut runner = scenario.build();

    runner.cast(doll).commit();
    // CR 117.4: both players pass in succession, so the spell resolves.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");

    // CR 614.1c: the entering Doll's "choose a player" replacement asks now.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ),
        "the entering Doll must ask P0 to choose a player, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: chosen.0.to_string(),
        })
        .expect("choosing a legal player must succeed");

    // CR 302.6: the Doll must have been under its controller's control since
    // its most recent turn began before "{T}" may be activated — advance
    // through P1's turn back to P0's.
    let mut events = Vec::new();
    start_next_turn(runner.state_mut(), &mut events);
    start_next_turn(runner.state_mut(), &mut events);

    (runner, doll)
}

/// The reported path: the printed card, cast, its player choice answered
/// through a player action, activated and resolved from the stack. The Doll
/// deals 1 damage to itself, the DamageReceived trigger deals that much damage
/// to the chosen player (issue #1342), and play returns to priority.
#[test]
fn stuffy_doll_activation_damages_itself_and_the_chosen_player() {
    let (mut runner, doll) = cast_and_choose_player(P1);
    let life_before = runner.life(P1);

    let outcome = runner.activate(doll, 0).resolve();

    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { source_id, target, amount: 1, .. }
                if *source_id == doll && *target == engine::types::ability::TargetRef::Object(doll)
        )),
        "the Doll should deal 1 damage to itself"
    );
    // CR 702.12b: the indestructible Doll survives its marked damage, and
    // CR 120.3a: its trigger (issue #1342) deals that much damage to the
    // chosen player, who loses that much life.
    assert_eq!(
        runner.life(P1),
        life_before - 1,
        "the chosen player loses 1 life to the Doll's trigger"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "play returns to priority after the activation resolves"
    );
}

/// F1: the self-damage reads the source's live keywords. With Grafted
/// Exoskeleton equipped ("Equipped creature ... has infect"), the Doll's tap
/// ability gives it one -1/-1 counter (CR 702.90c) and marks NO damage.
#[test]
fn equipped_doll_tap_deals_infect_damage_to_itself() {
    let (mut scenario, doll) = {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let doll = scenario
            .add_creature_to_hand_from_oracle(P0, "Stuffy Doll", 0, 1, STUFFY_DOLL)
            .with_mana_cost(cost(&[], 5))
            .id();
        let exoskeleton = scenario
            .add_artifact_from_oracle(P0, "Grafted Exoskeleton", GRAFTED_EXOSKELETON)
            .with_mana_cost(cost(&[], 4))
            .with_subtypes(vec!["Equipment"])
            .id();
        (scenario, (doll, exoskeleton))
    };
    let (doll, exoskeleton) = doll;
    scenario.with_mana_pool(
        P0,
        [mana(5, ManaType::Colorless), mana(2, ManaType::Colorless)].concat(),
    );
    let mut runner = scenario.build();

    runner.cast(doll).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the entering Doll must ask for a player, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: P1.0.to_string(),
        })
        .expect("choose a player");
    // CR 702.6a: equip is an activated ability announced at priority.
    runner
        .act(GameAction::Equip {
            equipment_id: exoskeleton,
            target_id: doll,
        })
        .expect("announce equip");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        runner.state().objects[&exoskeleton].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(doll)),
        "the Exoskeleton must be attached before the activation"
    );
    let mut events = Vec::new();
    start_next_turn(runner.state_mut(), &mut events);
    start_next_turn(runner.state_mut(), &mut events);

    runner.activate(doll, 0).resolve();

    // CR 702.90c: the infect damage reaches the Doll as a -1/-1 counter, not
    // as marked damage.
    let counters = runner.state().objects[&doll]
        .counters(Reader::Outside)
        .get(&CounterType::Minus1Minus1)
        .copied()
        .unwrap_or(0);
    assert_eq!(counters, 1, "one -1/-1 counter from infect damage");
    assert_eq!(
        runner.state().objects[&doll].damage_marked(Reader::Outside),
        0,
        "infect damage is not marked on the creature"
    );
}

/// Tainted Strike, verbatim Oracle text.
const TAINTED_STRIKE: &str = "Target creature gets +1/+0 and gains infect until end of turn. (It deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)";

/// CR 608.2h: the damage uses the Doll's keywords as the ability resolves, not
/// as it was activated. The Doll has no infect at activation; Tainted Strike
/// grants it in response, so the damage is a -1/-1 counter (CR 702.90c).
#[test]
fn infect_gained_in_response_applies_to_the_self_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doll = scenario
        .add_creature_to_hand_from_oracle(P0, "Stuffy Doll", 0, 1, STUFFY_DOLL)
        .with_mana_cost(cost(&[], 5))
        .id();
    let strike = spell(
        &mut scenario,
        P1,
        "Tainted Strike",
        TAINTED_STRIKE,
        cost(&[ManaCostShard::Black], 0),
    );
    scenario.with_mana_pool(P0, mana(5, ManaType::Colorless));
    let mut runner = scenario.build();

    runner.cast(doll).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner
        .act(GameAction::ChooseOption {
            choice: P1.0.to_string(),
        })
        .expect("choose a player");
    let mut events = Vec::new();
    start_next_turn(runner.state_mut(), &mut events);
    start_next_turn(runner.state_mut(), &mut events);
    // Mana empties between turns, so P1's is added once the turns have passed.
    for unit in mana(1, ManaType::Black) {
        runner.state_mut().players[usize::from(P1.0)]
            .mana_pool
            .add(unit);
    }

    runner
        .act(GameAction::ActivateAbility {
            source_id: doll,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the tap ability");
    assert!(
        !runner.state().objects[&doll].has_keyword(&Keyword::Infect),
        "the Doll must not have infect at activation"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(strike).target_objects(&[doll]).commit();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        runner.state().objects[&doll].has_keyword(&Keyword::Infect),
        "Tainted Strike must have granted infect"
    );
    assert_eq!(runner.state().stack.len(), 1, "the activation still waits");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let resolved = runner.act(GameAction::PassPriority).expect("P1 passes");

    assert!(
        resolved.events.iter().any(|event| matches!(
            event,
            GameEvent::CounterAdded {
                object_id,
                counter_type: CounterType::Minus1Minus1,
                count: 1,
                ..
            } if *object_id == doll
        )),
        "the resolving activation must put a -1/-1 counter on the Doll, got {:?}",
        resolved.events
    );
    assert_eq!(
        runner.state().objects[&doll].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the activation resolves and play returns to priority"
    );
}

/// F2: a permanent that phased out after the activation was announced takes no
/// damage (CR 702.26b). Slip Out the Back resolves above the activation; the
/// Doll phases out; the tap ability then resolves dealing nothing, and play
/// returns to priority.
#[test]
fn phased_out_doll_takes_no_self_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doll = scenario
        .add_creature_to_hand_from_oracle(P0, "Stuffy Doll", 0, 1, STUFFY_DOLL)
        .with_mana_cost(cost(&[], 5))
        .id();
    let slip_out = spell(
        &mut scenario,
        P1,
        "Slip Out the Back",
        SLIP_OUT_THE_BACK,
        cost(&[ManaCostShard::Blue], 0),
    );
    scenario.with_mana_pool(P0, mana(5, ManaType::Colorless));
    scenario.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut runner = scenario.build();

    runner.cast(doll).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the entering Doll must ask for a player, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: P1.0.to_string(),
        })
        .expect("choose a player");
    let mut events = Vec::new();
    start_next_turn(runner.state_mut(), &mut events);
    start_next_turn(runner.state_mut(), &mut events);

    // P0 activates the tap ability; P1 responds with Slip Out the Back.
    // CR 117.3c: the announcing player receives priority again, so P0 passes
    // first to give P1 the window to respond.
    runner
        .act(GameAction::ActivateAbility {
            source_id: doll,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the tap ability");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(slip_out).target_objects(&[doll]).commit();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    // CR 702.26b: Slip Out the Back phased the Doll out before its ability resolved.
    assert!(
        runner.state().objects[&doll].is_phased_out(),
        "the Doll must be phased out before the activation resolves"
    );
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let resolved = runner.act(GameAction::PassPriority).expect("P1 passes");

    assert!(
        !resolved.events.iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { target, .. }
                if *target == engine::types::ability::TargetRef::Object(doll)
        )),
        "a phased-out permanent takes no damage from the resolving activation"
    );
    assert_eq!(
        runner.state().objects[&doll].damage_marked(Reader::Outside),
        0,
        "no damage is marked on the phased-out Doll"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "play is back at priority after the activation resolves as a no-op"
    );
}

/// Reach guard for the phased-out path: without the response the activation
/// still marks its damage (the fix did not silence the ability).
#[test]
fn unphased_doll_still_marks_its_self_damage() {
    let (mut runner, doll) = cast_and_choose_player(P1);

    runner.activate(doll, 0).resolve();

    assert_eq!(
        runner.state().objects[&doll].damage_marked(Reader::Outside),
        1,
        "the plain Doll still takes its 1 damage"
    );
}

/// Justice Strike, verbatim Oracle text.
const JUSTICE_STRIKE: &str = "Target creature deals damage to itself equal to its power.";

/// CR 608.2c: under a chosen subject "itself" is that creature, not the object
/// carrying the instruction.
#[test]
fn justice_strike_still_damages_the_chosen_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chosen = scenario.add_creature(P1, "Chosen", 2, 4).id();
    let bystander = scenario.add_creature(P1, "Bystander", 3, 3).id();
    let strike = spell(
        &mut scenario,
        P0,
        "Justice Strike",
        JUSTICE_STRIKE,
        cost(&[], 0),
    );
    let mut runner = scenario.build();

    runner.cast(strike).target_objects(&[chosen]).resolve();

    assert_eq!(
        runner.state().objects[&chosen].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(
        runner.state().objects[&bystander].damage_marked(Reader::Outside),
        0
    );
}
