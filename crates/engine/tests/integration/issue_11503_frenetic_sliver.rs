//! Frenetic Sliver (#11503) and Goblin Archaeologist (#10346, same root cause): an inline
//! coin-flip outcome owns its whole sentence, so each resolution flips one coin and every
//! conjunct of an outcome's body happens only on that outcome (CR 705.2 + CR 608.2c).
//!
//! Frenetic Sliver also opens its granted ability with "If this permanent is on the
//! battlefield". That check reads the Sliver the ability was activated from (CR 602.2a); a
//! Sliver that left the battlefield, or left and came back, is a new object (CR 400.7), so the
//! ability does nothing. The same opening check gates Durkwood Tracker.
//!
//! Rulings that bear on these tests (verbatim):
//! - Frenetic Sliver: "For any given Sliver, this ability can be activated numerous times in
//!   response to itself, but the end result is that only one coin will be flipped for that
//!   Sliver."
//! - Durkwood Tracker: "If Durkwood Tracker has left the battlefield before the ability
//!   resolves, the ability doesn’t do anything. If the targeted creature has left the
//!   battlefield before the ability resolves, the ability doesn’t resolve."
//! - Sorcerer's Strongbox: "If you lose the flip, nothing happens." and "If you no longer
//!   control Sorcerer’s Strongbox by the time you win the flip, you won’t be able to
//!   sacrifice it. You’ll still draw three cards, though."
//!
//! Every card is built from its verbatim Oracle text (MTGJSON `AtomicCards.json`). Metallic
//! Sliver and the attacking 2/9 are textless bodies. Every test drives `apply` through the
//! public actions, pins the coin before it is flipped, and reads the flips from
//! `GameEvent::CoinFlipped`.

use engine::game::combat::AttackTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::{DebugAction, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameRng, RandomDraw, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use rand::Rng;

const FRENETIC_SLIVER: &str = "All Slivers have \"{0}: If this permanent is on the battlefield, flip a coin. If you win the flip, exile this permanent and return it to the battlefield under its owner's control at the beginning of the next end step. If you lose the flip, sacrifice it.\"";
const GOBLIN_ARCHAEOLOGIST: &str = "{R}, {T}: Flip a coin. If you win the flip, destroy target artifact and untap this creature. If you lose the flip, sacrifice this creature.";
const SORCERERS_STRONGBOX: &str =
    "{2}, {T}: Flip a coin. If you win the flip, sacrifice this artifact and draw three cards.";
const FRENETIC_EFREET: &str = "Flying\n{0}: Flip a coin. If you win the flip, this creature phases out. If you lose the flip, sacrifice this creature. (While it's phased out, it's treated as though it doesn't exist. It phases in before you untap during your next untap step.)";
const DURKWOOD_TRACKER: &str = "{1}{G}, {T}: If this creature is on the battlefield, it deals damage equal to its power to target attacking creature. That creature deals damage equal to its power to this creature.";
const MIJAE_DJINN: &str = "Whenever this creature attacks, flip a coin. If you lose the flip, remove this creature from combat and tap it.";
const ALWAYS_WATCHING: &str = "Nontoken creatures you control get +1/+1 and have vigilance.";

const W: bool = true;
const L: bool = false;

/// What happens to an ability's source while the ability waits on the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Response {
    /// The source stays the object it was when the ability was activated.
    LeaveInPlace,
    /// The source dies: the card in the graveyard is a new object (CR 400.7).
    Kill,
    /// The source is exiled and returned: a new object on the battlefield (CR 400.7).
    Blink,
    /// P1 gains control of the source; the ability keeps its controller, the player who activated it (CR 113.8).
    GiveToOpponent,
}

impl Response {
    /// The debug actions that perform this response on `source`.
    fn debug_actions(self, source: ObjectId) -> Vec<DebugAction> {
        let move_to = |to_zone| DebugAction::MoveToZone {
            object_id: source,
            to_zone,
            library_position: None,
            simulate: false,
        };
        match self {
            Response::LeaveInPlace => vec![],
            Response::Kill => vec![move_to(Zone::Graveyard)],
            Response::Blink => vec![move_to(Zone::Exile), move_to(Zone::Battlefield)],
            Response::GiveToOpponent => vec![DebugAction::SetController {
                object_id: source,
                controller: P1,
            }],
        }
    }
}

/// Pin the next `outcomes.len()` coin draws. Call after the activation is on the stack and
/// before it resolves.
fn pin_outcomes(runner: &mut GameRunner, outcomes: &[bool]) {
    let seed = (0..100_000)
        .find(|&seed| {
            let mut rng = GameRng::seed_from_u64(seed);
            outcomes
                .iter()
                .all(|&won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
        })
        .expect("bounded seed search finds the requested outcome sequence");
    let state = runner.state_mut();
    state.rng_seed = seed;
    state.rng_word_pos = 0;
    state.rng = GameRng::seed_from_u64(seed);
}

/// Every flip in `events`, in order. Each one is P0's: P0 controls every ability here.
fn coin_flips(events: &[GameEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CoinFlipped { player_id, won } => {
                assert_eq!(*player_id, P0, "the ability's controller flips");
                Some(*won)
            }
            _ => None,
        })
        .collect()
}

/// Every damage event in `events` as (source, recipient, amount), in order.
fn damage_dealt(events: &[GameEvent]) -> Vec<(ObjectId, TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

fn zone(runner: &GameRunner, object_id: ObjectId) -> Zone {
    runner.state().objects[&object_id].zone
}

fn controller(runner: &GameRunner, object_id: ObjectId) -> PlayerId {
    runner.state().objects[&object_id].controller
}

fn damage_marked(runner: &GameRunner, object_id: ObjectId) -> u32 {
    runner.state().objects[&object_id].damage_marked
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .expect("player exists")
        .hand
        .len()
}

fn in_graveyard_of(runner: &GameRunner, owner: PlayerId, object_id: ObjectId) -> bool {
    runner
        .state()
        .players
        .iter()
        .find(|candidate| candidate.id == owner)
        .expect("player exists")
        .graveyard
        .contains(&object_id)
}

fn is_attacking(runner: &GameRunner, object_id: ObjectId) -> bool {
    runner.state().combat.as_ref().is_some_and(|combat| {
        combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == object_id)
    })
}

/// CR 613.1f: apply every granted ability (a Sliver's coin, Always Watching's vigilance)
/// before a test reads or uses it.
fn relayer(runner: &mut GameRunner) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
}

/// The index of `source`'s coin-flip ability (for a Sliver, its granted ability).
fn coin_ability_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(&*ability.effect, Effect::FlipCoins { .. }))
        .expect("the source carries a coin-flip ability")
}

/// Activate `source`'s ability through `apply`, announcing `targets` slot by slot, and pay
/// it. Returns with the ability on the stack and P0 holding priority (CR 117.3c).
fn activate(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    targets: &[ObjectId],
) -> Vec<GameEvent> {
    let stack_before = runner.state().stack.len();
    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation is legal")
        .events;
    let mut targets = targets.iter();
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        let target = targets
            .next()
            .expect("the test declares a target for every announced slot");
        events.extend(
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(*target)),
                })
                .expect("announce the declared target")
                .events,
        );
    }
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pay the activation")
                .events,
        );
    }
    assert_eq!(
        runner.state().stack.len(),
        stack_before + 1,
        "the activation is on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "CR 117.3c: the activating player receives priority afterward, got {:?}",
        runner.state().waiting_for
    );
    events
}

/// Perform `response` on `source` while its ability waits on the stack.
fn respond(runner: &mut GameRunner, source: ObjectId, response: Response) {
    for action in response.debug_actions(source) {
        runner.state_mut().debug_mode = true;
        runner
            .act(GameAction::Debug(action))
            .expect("the response applies while the ability waits on the stack");
    }
}

/// Pass priority until the top stack object has resolved. Returns the events.
fn resolve_top(runner: &mut GameRunner) -> Vec<GameEvent> {
    let stack_before = runner.state().stack.len();
    assert!(stack_before > 0, "an ability waits on the stack");
    let mut events = Vec::new();
    for _ in 0..20 {
        if runner.state().stack.len() < stack_before {
            return events;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "no prompt interrupts the resolution, got {:?}",
            runner.state().waiting_for
        );
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority toward the resolution")
                .events,
        );
    }
    panic!("the top stack object did not resolve within 20 priority passes");
}

/// Resolve every stack object, then assert the resolution completed: an empty stack with a
/// player holding priority. Returns the events of the resolving priority passes.
fn resolve_stack(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    while !runner.state().stack.is_empty() {
        events.extend(resolve_top(runner));
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution completed, got {:?}",
        runner.state().waiting_for
    );
    events
}

/// Activate `source`'s coin ability, perform `response`, pin the coin, and resolve it.
/// Returns every event from the activation through the resolution.
fn activate_and_resolve(
    runner: &mut GameRunner,
    source: ObjectId,
    outcomes: &[bool],
    response: Response,
) -> Vec<GameEvent> {
    let ability_index = coin_ability_index(runner, source);
    let mut events = activate(runner, source, ability_index, &[]);
    respond(runner, source, response);
    pin_outcomes(runner, outcomes);
    events.extend(resolve_stack(runner));
    events
}

fn advance_to_end_step(runner: &mut GameRunner) {
    for _ in 0..200 {
        if runner.state().phase == Phase::End {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while advancing to the end step");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers while advancing to the end step");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers while advancing to the end step");
            }
            WaitingFor::OrderTriggers { .. } => {
                runner.advance_until_stack_empty();
            }
            other => panic!("unexpected prompt advancing to the end step: {other:?}"),
        }
    }
    panic!("failed to reach the end step");
}

/// Resolve the end step's delayed return until the stack and the delayed triggers are empty.
fn settle(runner: &mut GameRunner) {
    for _ in 0..120 {
        if runner.state().stack.is_empty()
            && runner.state().delayed_triggers.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while resolving the delayed return");
            }
            WaitingFor::OrderTriggers { .. } => {
                runner.advance_until_stack_empty();
            }
            other => panic!("unexpected prompt resolving the delayed return: {other:?}"),
        }
    }
    panic!("the delayed return did not settle");
}

fn frenetic_board() -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sliver = scenario
        .add_creature_from_oracle(P0, "Frenetic Sliver", 2, 2, FRENETIC_SLIVER)
        .with_subtypes(vec!["Sliver"])
        .id();
    let mut runner = scenario.build();
    relayer(&mut runner);
    (runner, sliver)
}

/// R1. CR 705.2 + CR 603.7a + CR 603.7c + CR 400.7j + CR 110.2a: a won flip is one coin. It
/// exiles the Sliver and creates the delayed return of that card, which brings it back at the
/// beginning of the next end step under its owner's control.
#[test]
fn frenetic_sliver_won_flip_exiles_once_and_returns_at_end_step() {
    let (mut runner, sliver) = frenetic_board();
    let incarnation_before = runner.state().objects[&sliver].incarnation;

    let events = activate_and_resolve(&mut runner, sliver, &[W], Response::LeaveInPlace);
    assert_eq!(
        coin_flips(&events),
        vec![W],
        "CR 608.2c: one coin per resolution"
    );
    assert_eq!(zone(&runner, sliver), Zone::Exile);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 603.7a: the won outcome creates the delayed return"
    );

    advance_to_end_step(&mut runner);
    settle(&mut runner);
    assert_eq!(zone(&runner, sliver), Zone::Battlefield);
    assert_eq!(
        controller(&runner, sliver),
        P0,
        "CR 110.2a: the card returns under its owner's control"
    );
    assert_ne!(
        runner.state().objects[&sliver].incarnation,
        incarnation_before,
        "CR 400.7: the returned Sliver is a new object"
    );
}

/// R2. CR 701.21a + CR 608.2c: a lost flip is one coin, and "sacrifice it" sacrifices the
/// Sliver the won outcome would have exiled.
#[test]
fn frenetic_sliver_lost_flip_sacrifices_it() {
    let (mut runner, sliver) = frenetic_board();

    let events = activate_and_resolve(&mut runner, sliver, &[L], Response::LeaveInPlace);
    assert_eq!(
        coin_flips(&events),
        vec![L],
        "CR 608.2c: one coin per resolution"
    );
    assert!(
        in_graveyard_of(&runner, P0, sliver),
        "CR 701.21a: the Sliver is sacrificed to its owner's graveyard"
    );
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "the delayed return belongs to the won outcome alone"
    );
}

/// R3. Ruling + CR 608.2c + CR 113.7a + CR 400.7: three activations stacked in response to
/// each other flip one coin. The first to resolve flips and moves the Sliver; the other two
/// find their source gone and do nothing.
#[test]
fn frenetic_sliver_stacked_activations_flip_one_coin() {
    for outcome in [W, L] {
        let (mut runner, sliver) = frenetic_board();
        let ability_index = coin_ability_index(&runner, sliver);
        let mut events = Vec::new();
        for _ in 0..3 {
            events.extend(activate(&mut runner, sliver, ability_index, &[]));
        }
        assert_eq!(
            runner.state().stack.len(),
            3,
            "reach: all three activations wait"
        );
        pin_outcomes(&mut runner, &[outcome]);
        events.extend(resolve_stack(&mut runner));

        assert_eq!(
            coin_flips(&events),
            vec![outcome],
            "ruling: only one coin will be flipped for that Sliver"
        );
        if outcome == W {
            assert_eq!(zone(&runner, sliver), Zone::Exile);
            assert_eq!(
                runner.state().delayed_triggers.len(),
                1,
                "one delayed return"
            );
            advance_to_end_step(&mut runner);
            settle(&mut runner);
            assert_eq!(zone(&runner, sliver), Zone::Battlefield);
        } else {
            assert!(in_graveyard_of(&runner, P0, sliver));
            assert!(runner.state().delayed_triggers.is_empty());
        }
    }
}

/// R4. CR 400.7 + CR 608.2c: a Sliver killed, or blinked, while its ability waits is a new
/// object, so the ability's opening battlefield check fails and no coin is flipped.
#[test]
fn frenetic_sliver_source_left_before_resolution_flips_nothing() {
    // Reach guard: the identical helper with the Sliver left in place flips the coin.
    let (mut control, control_sliver) = frenetic_board();
    let events = activate_and_resolve(&mut control, control_sliver, &[W], Response::LeaveInPlace);
    assert_eq!(coin_flips(&events), vec![W]);

    for (response, expected_zone) in [
        (Response::Kill, Zone::Graveyard),
        (Response::Blink, Zone::Battlefield),
    ] {
        let (mut runner, sliver) = frenetic_board();
        let incarnation_before = runner.state().objects[&sliver].incarnation;
        let events = activate_and_resolve(&mut runner, sliver, &[W], response);

        assert!(
            coin_flips(&events).is_empty(),
            "{response:?}: CR 400.7: the ability's source is gone, so nothing is flipped"
        );
        assert_eq!(zone(&runner, sliver), expected_zone, "{response:?}");
        assert_ne!(
            runner.state().objects[&sliver].incarnation,
            incarnation_before,
            "{response:?}: reach: the response made a new object"
        );
        assert!(
            runner.state().delayed_triggers.is_empty(),
            "{response:?}: nothing was exiled, so nothing returns"
        );
    }
}

/// R5. CR 113.7 + CR 701.21a + CR 110.2a: the granted coin acts on the Sliver whose ability
/// was activated, not the Sliver that grants it, and returns it to its owner.
#[test]
fn granted_coin_acts_on_the_activated_sliver_and_returns_it_to_its_owner() {
    for outcome in [L, W] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let frenetic = scenario
            .add_creature_from_oracle(P0, "Frenetic Sliver", 2, 2, FRENETIC_SLIVER)
            .with_subtypes(vec!["Sliver"])
            .id();
        let metallic = scenario
            .add_creature(P1, "Metallic Sliver", 1, 1)
            .as_artifact_creature()
            .with_subtypes(vec!["Sliver"])
            .controlled_by(P0)
            .id();
        let mut runner = scenario.build();
        relayer(&mut runner);

        let events =
            activate_and_resolve(&mut runner, metallic, &[outcome], Response::LeaveInPlace);
        assert_eq!(
            coin_flips(&events),
            vec![outcome],
            "one coin per resolution"
        );
        assert_eq!(
            zone(&runner, frenetic),
            Zone::Battlefield,
            "the granting Sliver is untouched"
        );
        if outcome == L {
            assert!(
                in_graveyard_of(&runner, P1, metallic),
                "CR 701.21a: the activated Sliver goes to its owner's graveyard"
            );
        } else {
            assert_eq!(zone(&runner, metallic), Zone::Exile);
            advance_to_end_step(&mut runner);
            settle(&mut runner);
            assert_eq!(zone(&runner, metallic), Zone::Battlefield);
            assert_eq!(
                controller(&runner, metallic),
                P1,
                "CR 110.2a: it returns under its owner's control"
            );
            assert_eq!(zone(&runner, frenetic), Zone::Battlefield);
        }
    }
}

/// R6. CR 603.7c: the delayed return brings the card back only if it is still in exile.
#[test]
fn frenetic_sliver_return_skips_a_card_that_left_exile() {
    for (leaves_exile, expected_zone) in [(false, Zone::Battlefield), (true, Zone::Graveyard)] {
        let (mut runner, sliver) = frenetic_board();
        let events = activate_and_resolve(&mut runner, sliver, &[W], Response::LeaveInPlace);
        assert_eq!(coin_flips(&events), vec![W], "one coin per resolution");
        assert_eq!(zone(&runner, sliver), Zone::Exile);
        if leaves_exile {
            runner.state_mut().debug_mode = true;
            runner
                .act(GameAction::Debug(DebugAction::MoveToZone {
                    object_id: sliver,
                    to_zone: Zone::Graveyard,
                    library_position: None,
                    simulate: false,
                }))
                .expect("move the exiled card to its owner's graveyard");
            assert_eq!(zone(&runner, sliver), Zone::Graveyard);
        }

        advance_to_end_step(&mut runner);
        settle(&mut runner);
        assert!(
            runner.state().delayed_triggers.is_empty(),
            "the one-shot delayed return is consumed"
        );
        assert_eq!(
            zone(&runner, sliver),
            expected_zone,
            "left exile = {leaves_exile}"
        );
        if !leaves_exile {
            assert_eq!(controller(&runner, sliver), P0);
        }
    }
}

/// R7 (#10346). CR 705.2 + CR 608.2c: Goblin Archaeologist flips one coin. The won outcome
/// destroys the announced artifact and untaps the Archaeologist; the lost outcome sacrifices
/// it.
#[test]
fn goblin_archaeologist_one_flip_decides_both_outcomes() {
    for outcome in [W, L] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let archaeologist = scenario
            .add_creature_from_oracle(P0, "Goblin Archaeologist", 1, 2, GOBLIN_ARCHAEOLOGIST)
            .with_subtypes(vec!["Goblin", "Artificer"])
            .id();
        // Metallic Sliver: printed textless "Artifact Creature — Sliver", 1/1.
        let artifact = scenario
            .add_creature(P1, "Metallic Sliver", 1, 1)
            .as_artifact_creature()
            .with_subtypes(vec!["Sliver"])
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();

        // CR 602.2b + CR 601.2c: the won outcome's target is announced on activation.
        let mut events = activate(&mut runner, archaeologist, 0, &[artifact]);
        pin_outcomes(&mut runner, &[outcome]);
        events.extend(resolve_stack(&mut runner));

        assert_eq!(coin_flips(&events), vec![outcome], "CR 608.2c: one coin");
        if outcome == W {
            assert!(
                in_graveyard_of(&runner, P1, artifact),
                "the won outcome destroys the artifact"
            );
            assert_eq!(zone(&runner, archaeologist), Zone::Battlefield);
            assert!(
                !runner.state().objects[&archaeologist].tapped,
                "the won outcome untaps the Archaeologist"
            );
        } else {
            assert!(
                in_graveyard_of(&runner, P0, archaeologist),
                "CR 701.21a: the lost outcome sacrifices the Archaeologist"
            );
            assert_eq!(zone(&runner, artifact), Zone::Battlefield);
        }
    }
}

/// R8. CR 705.2 + CR 701.21a: Sorcerer's Strongbox draws only on a won flip. A won flip after
/// P1 gained control of it cannot sacrifice it, and P0 still draws three (ruling).
#[test]
fn sorcerers_strongbox_draws_only_on_a_won_flip() {
    // (outcome, response, Strongbox zone, Strongbox controller, cards P0 draws)
    for (outcome, response, expected_zone, expected_controller, expected_drawn) in [
        (L, Response::LeaveInPlace, Zone::Battlefield, P0, 0),
        (W, Response::LeaveInPlace, Zone::Graveyard, P0, 3),
        (W, Response::GiveToOpponent, Zone::Battlefield, P1, 3),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(
            P0,
            &["Card 1", "Card 2", "Card 3", "Card 4", "Card 5", "Card 6"],
        );
        let strongbox = scenario
            .add_artifact_from_oracle(P0, "Sorcerer's Strongbox", SORCERERS_STRONGBOX)
            .id();
        scenario.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        let hand_before = hand_size(&runner, P0);

        let events = activate_and_resolve(&mut runner, strongbox, &[outcome], response);
        assert_eq!(coin_flips(&events), vec![outcome], "{response:?}: one coin");
        assert_eq!(
            hand_size(&runner, P0) - hand_before,
            expected_drawn,
            "{response:?}: the draw belongs to the won outcome"
        );
        assert_eq!(zone(&runner, strongbox), expected_zone, "{response:?}");
        assert_eq!(
            controller(&runner, strongbox),
            expected_controller,
            "{response:?}"
        );
    }
}

/// R9. CR 113.7a: an ability with no printed source check resolves even after its source is
/// gone, so Frenetic Efreet's two stacked activations flip two coins.
#[test]
fn frenetic_efreet_without_a_gate_flips_every_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let efreet = scenario
        .add_creature(P0, "Frenetic Efreet", 2, 1)
        .from_oracle_text_with_keywords(&["Flying"], FRENETIC_EFREET)
        .with_subtypes(vec!["Efreet"])
        .id();
    let mut runner = scenario.build();
    let ability_index = coin_ability_index(&runner, efreet);
    let mut events = Vec::new();
    for _ in 0..2 {
        events.extend(activate(&mut runner, efreet, ability_index, &[]));
    }
    pin_outcomes(&mut runner, &[L, L]);

    events.extend(resolve_top(&mut runner));
    assert_eq!(coin_flips(&events), vec![L]);
    assert!(
        in_graveyard_of(&runner, P0, efreet),
        "the first loss sacrifices the Efreet"
    );
    events.extend(resolve_stack(&mut runner));
    assert_eq!(
        coin_flips(&events),
        vec![L, L],
        "CR 113.7a: the second activation still resolves and flips"
    );
}

/// R13. CR 705.2 + CR 608.2c + CR 506.4: Mijae Djinn's attack trigger flips one coin, and
/// "If you lose the flip, remove this creature from combat and tap it" puts both instructions
/// in the lost outcome. Always Watching gives the Djinn vigilance, so it attacks untapped
/// (CR 702.20b). A won flip leaves it attacking and untapped; a lost flip removes it from
/// combat and taps it.
#[test]
fn mijae_djinn_lost_flip_alone_removes_it_from_combat_and_taps_it() {
    for outcome in [W, L] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let djinn = scenario
            .add_creature_from_oracle(P0, "Mijae Djinn", 6, 3, MIJAE_DJINN)
            .with_subtypes(vec!["Djinn"])
            .id();
        scenario.add_enchantment_from_oracle(P0, "Always Watching", ALWAYS_WATCHING);
        let mut runner = scenario.build();
        relayer(&mut runner);
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(djinn, AttackTarget::Player(P1))])
            .expect("declaring the attack must succeed");

        // Reach: the attack trigger waits, and the Djinn attacks untapped.
        assert_eq!(
            runner.state().stack.len(),
            1,
            "won = {outcome}: the attack trigger waits"
        );
        assert!(
            is_attacking(&runner, djinn),
            "won = {outcome}: the Djinn is attacking"
        );
        assert!(
            !runner.state().objects[&djinn].tapped,
            "won = {outcome}: CR 702.20b: attacking doesn't tap a creature with vigilance"
        );

        pin_outcomes(&mut runner, &[outcome]);
        let events = resolve_stack(&mut runner);
        assert_eq!(
            coin_flips(&events),
            vec![outcome],
            "CR 608.2c: one coin per resolution"
        );
        let tapped = runner.state().objects[&djinn].tapped;
        if outcome == W {
            assert!(
                is_attacking(&runner, djinn),
                "the won flip leaves the Djinn attacking"
            );
            assert!(!tapped, "the tap belongs to the lost outcome alone");
        } else {
            assert!(
                !is_attacking(&runner, djinn),
                "CR 506.4: the lost outcome removes the Djinn from combat"
            );
            assert!(tapped, "the lost outcome taps the Djinn");
        }
    }
}

/// The E-2.2 board: P0's Durkwood Tracker (4/3) activates on P0's own attacking 2/9 during the
/// declare-attackers step, then `response` happens to the Tracker. Returns the runner, the
/// Tracker, the attacker, and the events of the priority passes that resolve the ability.
fn durkwood_resolution(response: Response) -> (GameRunner, ObjectId, ObjectId, Vec<GameEvent>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tracker = scenario
        .add_creature_from_oracle(P0, "Durkwood Tracker", 4, 3, DURKWOOD_TRACKER)
        .with_subtypes(vec!["Giant"])
        .id();
    let attacker = scenario.add_creature(P0, "Hulking Brute", 2, 9).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declaring the attack must succeed");
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: priority in the declare-attackers step with no trigger waiting, got {:?}",
        runner.state().waiting_for
    );
    for _ in 0..2 {
        runner.state_mut().add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        );
    }

    activate(&mut runner, tracker, 0, &[attacker]);
    respond(&mut runner, tracker, response);
    let events = resolve_stack(&mut runner);
    (runner, tracker, attacker, events)
}

/// R10. Ruling + CR 608.2c + CR 400.7: a Durkwood Tracker killed or blinked before its ability
/// resolves is a new object. The opening battlefield check fails, and "this creature" no
/// longer names it, so the whole ability does nothing.
#[test]
fn durkwood_tracker_gone_before_resolution_deals_no_damage() {
    // Control: the Tracker stays, deals 4 to the attacker, and takes 2 back (CR 120.3e).
    let (runner, tracker, attacker, events) = durkwood_resolution(Response::LeaveInPlace);
    assert_eq!(
        damage_dealt(&events),
        vec![
            (tracker, TargetRef::Object(attacker), 4),
            (attacker, TargetRef::Object(tracker), 2),
        ]
    );
    assert_eq!(damage_marked(&runner, attacker), 4);
    assert_eq!(damage_marked(&runner, tracker), 2);

    // Kill: the Tracker's last known power would have dealt 4.
    let (runner, tracker, attacker, events) = durkwood_resolution(Response::Kill);
    assert_eq!(
        damage_marked(&runner, attacker),
        0,
        "ruling: the ability doesn't do anything"
    );
    assert_eq!(zone(&runner, tracker), Zone::Graveyard);
    assert!(
        damage_dealt(&events).is_empty(),
        "no damage is dealt: {events:?}"
    );

    // Blink: a new Tracker is on the battlefield to be marked if "this creature" misbound.
    let (runner, tracker, attacker, events) = durkwood_resolution(Response::Blink);
    assert_eq!(damage_marked(&runner, attacker), 0);
    assert_eq!(zone(&runner, tracker), Zone::Battlefield);
    assert_eq!(
        damage_marked(&runner, tracker),
        0,
        "CR 400.7: the returned Tracker is not the creature the ability names"
    );
    assert!(
        damage_dealt(&events).is_empty(),
        "no damage is dealt: {events:?}"
    );
}
