//! Issue #11674: a counted repeat of a token instruction publishes every token
//! it created as "the tokens" the following instruction reads.
//!
//! CR 608.2c: "for each card you've discarded this turn, create a token …" is
//! one instruction, however many times it repeats. "The tokens" in a following
//! sentence names every token that instruction created, and none when it
//! repeated zero times. The following sentence is a separate instruction,
//! performed once, after the repetition. CR 603.7c: the one delayed trigger it
//! creates refers to those particular objects, never to tokens another
//! resolution created.
//!
//! CR 508.4: a copy that enters attacking asks its controller for the defender
//! as it enters, which pauses the repetition in a game with two or more
//! defenders. CR 117.2e: those answers are given while the ability resolves,
//! so no player receives priority until the repetition and its following
//! instruction are done.
//!
//! Cards (verbatim Oracle text, MTGJSON 5.3.0+20261015):
//!
//! Living Laser — "Haste\nWhenever Living Laser attacks, for each card you've
//! discarded this turn, create a token that's a copy of Living Laser, except
//! the token isn't legendary. The tokens enter tapped and attacking. Exile the
//! tokens at the beginning of the next end step."
//!
//! Furygale Flocking — "This spell costs {1} less to cast for each instant and
//! sorcery card in your graveyard.\nFor each opponent, create two 3/3 blue and
//! red Elemental creature tokens with flying that attack that opponent this
//! turn if able. They gain haste until end of turn."
//!
//! Faithless Looting — "Draw two cards, then discard two cards.\nFlashback
//! {2}{R} (You may cast this card from your graveyard for its flashback cost.
//! Then exile it.)"; Tormenting Voice — "As an additional cost to cast this
//! spell, discard a card.\nDraw two cards."; Raise the Alarm — "Create two 1/1
//! white Soldier creature tokens."; Parallel Lives — "If an effect would create
//! one or more tokens under your control, it creates twice that many of those
//! tokens instead."; Doubling Season — "If an effect would create one or more
//! tokens under your control, it creates twice that many of those tokens
//! instead.\nIf an effect would put one or more counters on a permanent you
//! control, it puts twice that many of those counters on that permanent
//! instead."

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::{Supertype, TargetRef};

use crate::support::shared_card_db;

const LIVING_LASER: &str = "Living Laser";
const SOLDIER: &str = "Soldier Token";

fn pool(scenario: &mut GameScenario, player: PlayerId, mana: ManaType, count: usize) {
    scenario.with_mana_pool(
        player,
        (0..count)
            .map(|_| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
}

/// The tokens named `name` on the battlefield, in creation order.
fn tokens_named(runner: &GameRunner, name: &str) -> Vec<ObjectId> {
    let mut tokens: Vec<ObjectId> = runner
        .state()
        .objects
        .iter()
        .filter(|(_, object)| {
            object.is_token && object.name == name && object.zone == Zone::Battlefield
        })
        .map(|(id, _)| *id)
        .collect();
    tokens.sort();
    tokens
}

fn on_battlefield(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .objects
        .get(&id)
        .is_some_and(|object| object.zone == Zone::Battlefield)
}

fn discarded_this_turn(runner: &GameRunner, player: PlayerId) -> u32 {
    runner
        .state()
        .cards_discarded_this_turn_by_player
        .get(&player)
        .copied()
        .unwrap_or_default()
}

/// A Living Laser board: P0 controls Living Laser with four Islands to draw,
/// and P1 holds Raise the Alarm with two Plains to cast it.
struct LaserBoard {
    scenario: GameScenario,
    laser: ObjectId,
    alarm: ObjectId,
}

fn laser_board(players: u8) -> LaserBoard {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(players, 11674);
    scenario.at_phase(Phase::PreCombatMain);
    let laser = scenario.add_real_card(P0, LIVING_LASER, Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    let alarm = scenario.add_real_card(P1, "Raise the Alarm", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
    }
    LaserBoard {
        scenario,
        laser,
        alarm,
    }
}

fn add_to_battlefield(board: &mut LaserBoard, name: &str) {
    let db = shared_card_db().expect("integration card fixture must load");
    board
        .scenario
        .add_real_card(P0, name, Zone::Battlefield, db);
}

/// P0 casts Faithless Looting, drawing two cards and discarding two.
fn loot(runner: &mut GameRunner, looting: ObjectId) {
    let outcome = runner.cast(looting).resolve();
    match outcome.final_waiting_for().clone() {
        WaitingFor::DiscardChoice { cards, count, .. } => {
            let chosen: Vec<ObjectId> = cards.iter().take(count).copied().collect();
            runner
                .act(GameAction::SelectCards { cards: chosen })
                .expect("P0 discards two cards");
        }
        WaitingFor::Priority { .. } => {}
        other => panic!("expected the discard prompt or settled priority, got {other:?}"),
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        discarded_this_turn(runner, P0),
        2,
        "reach guard: Faithless Looting discarded two cards this turn"
    );
}

/// P0 passes priority in its main phase and P1 casts Raise the Alarm, creating
/// two Soldiers under P1's control.
fn opponent_raises_the_alarm(runner: &mut GameRunner, alarm: ObjectId) -> Vec<ObjectId> {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 receives priority, got {:?}",
        runner.state().waiting_for
    );
    runner.cast(alarm).resolve();
    let soldiers = tokens_named(runner, SOLDIER);
    assert_eq!(soldiers.len(), 2, "reach guard: P1 created two Soldiers");
    soldiers
}

fn attack_with_laser(runner: &mut GameRunner, laser: ObjectId) {
    runner.advance_to_combat();
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    runner
        .declare_attackers(&[(laser, AttackTarget::Player(P1))])
        .expect("Living Laser attacks P1");
    assert!(
        runner.stack_names().iter().any(|name| name == LIVING_LASER),
        "reach guard: the Living Laser attack trigger is on the stack, got {:?}",
        runner.stack_names()
    );
}

/// What happened while the Living Laser attack trigger resolved.
struct TriggerResolution {
    /// One entry per CR 508.4 defender prompt: how many defenders it offered.
    defender_prompts: Vec<usize>,
    /// Times a player received priority with the stack empty while a
    /// resolution frame was still open (CR 117.2e forbids it).
    priority_mid_resolution: usize,
}

/// Resolve the attack trigger, answering every defender prompt with P1 and
/// every replacement-order prompt with the first offered replacement.
fn resolve_attack_trigger(runner: &mut GameRunner) -> TriggerResolution {
    let mut resolution = TriggerResolution {
        defender_prompts: Vec::new(),
        priority_mid_resolution: 0,
    };
    for _ in 0..64 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::EntryAttackTargetChoice { valid_targets, .. } => {
                resolution.defender_prompts.push(valid_targets.len());
                runner
                    .act(GameAction::ChooseEntryAttackTarget {
                        target: AttackTarget::Player(P1),
                    })
                    .expect("P0 chooses P1 as the copy's defender");
            }
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("P0 orders the token replacements");
            }
            WaitingFor::Priority { .. }
                if !state.stack.is_empty() || !state.resolution_stack.is_empty() =>
            {
                if state.stack.is_empty() {
                    resolution.priority_mid_resolution += 1;
                }
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::Priority { .. } => return resolution,
            other => panic!("unexpected prompt while the trigger resolves: {other:?}"),
        }
    }
    panic!("the Living Laser trigger did not finish resolving");
}

/// The Living Laser copies on the battlefield, each checked to be tapped,
/// attacking P1, not legendary, and controlled by P0.
fn laser_copies(runner: &GameRunner, expected: usize) -> Vec<ObjectId> {
    let copies = tokens_named(runner, LIVING_LASER);
    assert_eq!(copies.len(), expected, "Living Laser copies created");
    let state = runner.state();
    let combat = state.combat.as_ref().expect("combat is in progress");
    for id in &copies {
        let copy = &state.objects[id];
        // CR 508.4: the copy entered tapped and attacking the chosen defender.
        assert!(copy.tapped, "copy {id:?} entered tapped");
        assert!(
            combat
                .attackers
                .iter()
                .any(|attacker| attacker.object_id == *id
                    && attacker.attack_target == AttackTarget::Player(P1)),
            "copy {id:?} is attacking P1"
        );
        // CR 707.9b: "except the token isn't legendary".
        assert!(
            !copy.card_types.supertypes.contains(&Supertype::Legendary),
            "copy {id:?} is not legendary"
        );
        assert_eq!(copy.controller, P0, "copy {id:?} is controlled by P0");
    }
    copies
}

/// The objects the single pending delayed trigger refers to (CR 603.7c).
fn delayed_trigger_objects(runner: &GameRunner) -> Vec<ObjectId> {
    let delayed = &runner.state().delayed_triggers;
    assert_eq!(delayed.len(), 1, "one delayed exile trigger exists");
    let mut objects: Vec<ObjectId> = delayed[0]
        .ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    objects.sort();
    objects
}

/// What the end step showed.
struct EndStep {
    /// The most Living Laser delayed triggers on the stack at once.
    laser_triggers_on_stack: usize,
    /// Trigger-ordering prompts seen on the way (two simultaneous Living Laser
    /// delayed triggers raise one).
    order_trigger_prompts: usize,
}

/// Advance to the end step and let its delayed triggers resolve.
fn advance_through_end_step(runner: &mut GameRunner) -> EndStep {
    let mut end_step = EndStep {
        laser_triggers_on_stack: 0,
        order_trigger_prompts: 0,
    };
    for _ in 0..96 {
        let state = runner.state();
        if state.phase == Phase::End {
            let on_stack = runner
                .stack_names()
                .iter()
                .filter(|name| name.as_str() == LIVING_LASER)
                .count();
            end_step.laser_triggers_on_stack = end_step.laser_triggers_on_stack.max(on_stack);
            if state.stack.is_empty() && state.delayed_triggers.is_empty() {
                return end_step;
            }
        }
        if state.phase == Phase::Cleanup {
            return end_step;
        }
        let action = match &state.waiting_for {
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { .. } => {
                end_step.order_trigger_prompts += 1;
                return end_step;
            }
            other => panic!("unexpected prompt on the way to the end step: {other:?}"),
        };
        runner.act(action).expect("advance toward the end step");
    }
    panic!("the end step was not reached");
}

/// R1 (2 players). Two discards make two copies. P1 creates Soldiers after the
/// trigger resolved (a later producer). CR 608.2c + CR 603.7c: the end step
/// exiles both copies, and only them.
#[test]
fn two_discards_exile_every_copy_and_spare_later_tokens() {
    let mut board = laser_board(2);
    let db = shared_card_db().expect("integration card fixture must load");
    let looting = board
        .scenario
        .add_real_card(P0, "Faithless Looting", Zone::Hand, db);
    pool(&mut board.scenario, P0, ManaType::Red, 1);
    let LaserBoard {
        scenario,
        laser,
        alarm,
    } = board;
    let mut runner = scenario.build();
    loot(&mut runner, looting);

    attack_with_laser(&mut runner, laser);
    let resolution = resolve_attack_trigger(&mut runner);
    assert!(
        resolution.defender_prompts.is_empty(),
        "with one defender no copy asks for one"
    );
    let copies = laser_copies(&runner, 2);
    assert_eq!(delayed_trigger_objects(&runner), copies);

    // Through combat into P0's postcombat main, where P1 makes Soldiers.
    for _ in 0..32 {
        let state = runner.state();
        if state.phase == Phase::PostCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt on the way to postcombat main: {other:?}"),
        };
        runner.act(action).expect("advance to postcombat main");
    }
    let soldiers = opponent_raises_the_alarm(&mut runner, alarm);

    let end_step = advance_through_end_step(&mut runner);
    assert_eq!(end_step.laser_triggers_on_stack, 1);
    assert!(
        copies.iter().all(|id| !on_battlefield(&runner, *id)),
        "every Living Laser token left the battlefield at the end step"
    );
    assert!(
        soldiers.iter().all(|id| on_battlefield(&runner, *id)),
        "P1's later Soldiers are not the tokens"
    );
    assert!(on_battlefield(&runner, laser), "Living Laser itself stays");
}

/// R2 (2 players). No discards: the instruction repeats zero times and creates
/// nothing. CR 608.2c + CR 609.3: the delayed trigger exiles nothing, so the
/// Soldiers P1 created earlier survive.
#[test]
fn zero_discards_exile_nothing() {
    let LaserBoard {
        scenario,
        laser,
        alarm,
    } = laser_board(2);
    let mut runner = scenario.build();
    let soldiers = opponent_raises_the_alarm(&mut runner, alarm);
    assert_eq!(discarded_this_turn(&runner, P0), 0);

    attack_with_laser(&mut runner, laser);
    resolve_attack_trigger(&mut runner);
    assert!(tokens_named(&runner, LIVING_LASER).is_empty(), "no copies");
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach guard: the following instruction still created its delayed trigger"
    );

    advance_through_end_step(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "reach guard: the delayed trigger fired"
    );
    assert!(
        soldiers.iter().all(|id| on_battlefield(&runner, *id)),
        "both Soldiers on the battlefield after the end step"
    );
}

/// R3 (2 players). Doubling Season and Parallel Lives each modify every
/// repetition's token creation (CR 614.1a), so two discards make 8 copies. They
/// are all "the tokens" and all are exiled.
#[test]
fn replacement_added_copies_across_repetitions_are_all_exiled() {
    let mut board = laser_board(2);
    add_to_battlefield(&mut board, "Doubling Season");
    add_to_battlefield(&mut board, "Parallel Lives");
    let db = shared_card_db().expect("integration card fixture must load");
    let looting = board
        .scenario
        .add_real_card(P0, "Faithless Looting", Zone::Hand, db);
    pool(&mut board.scenario, P0, ManaType::Red, 1);
    board.scenario.with_life(P1, 60);
    let LaserBoard {
        scenario, laser, ..
    } = board;
    let mut runner = scenario.build();
    loot(&mut runner, looting);

    attack_with_laser(&mut runner, laser);
    resolve_attack_trigger(&mut runner);
    let copies = laser_copies(&runner, 8);
    assert_eq!(delayed_trigger_objects(&runner), copies);

    advance_through_end_step(&mut runner);
    assert!(
        tokens_named(&runner, LIVING_LASER).is_empty(),
        "no Living Laser token remains at the end step"
    );
}

/// R4 (3 players). Furygale Flocking creates two Elementals per opponent.
/// CR 608.2c: "They" names all four, so all four gain haste.
#[test]
fn every_token_of_a_per_opponent_repetition_gains_haste() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 11674);
    scenario.at_phase(Phase::PreCombatMain);
    let flocking = scenario.add_real_card(P0, "Furygale Flocking", Zone::Hand, db);
    pool(&mut scenario, P0, ManaType::Red, 10);
    let mut runner = scenario.build();

    runner.cast(flocking).resolve();
    let elementals = tokens_named(&runner, "Elemental Token");
    assert_eq!(
        elementals.len(),
        4,
        "two Elementals for each of two opponents"
    );
    for id in &elementals {
        assert!(
            runner.state().objects[id].has_keyword(&Keyword::Haste),
            "every Elemental token has Haste ({id:?})"
        );
    }
}

/// A 3-player Living Laser board after P0's discards and P1's earlier Soldiers,
/// with Living Laser attacking P1.
fn three_player_attack(doubling_season: bool) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut board = laser_board(3);
    if doubling_season {
        add_to_battlefield(&mut board, "Doubling Season");
    }
    let db = shared_card_db().expect("integration card fixture must load");
    let looting = board
        .scenario
        .add_real_card(P0, "Faithless Looting", Zone::Hand, db);
    pool(&mut board.scenario, P0, ManaType::Red, 1);
    board.scenario.with_life(P1, 80);
    let LaserBoard {
        scenario,
        laser,
        alarm,
    } = board;
    let mut runner = scenario.build();
    loot(&mut runner, looting);
    let soldiers = opponent_raises_the_alarm(&mut runner, alarm);
    attack_with_laser(&mut runner, laser);
    (runner, laser, soldiers)
}

/// The copies' defender prompts were all answered inside the trigger's
/// resolution: each offered both defenders (CR 508.4), and no player received
/// priority until the resolution ended (CR 117.2e).
fn assert_prompts_within_resolution(runner: &GameRunner, resolution: &TriggerResolution, n: usize) {
    assert_eq!(
        resolution.defender_prompts,
        vec![2; n],
        "each copy asked for its defender among P1 and P2"
    );
    assert_eq!(
        resolution.priority_mid_resolution, 0,
        "no player received priority while the trigger was resolving"
    );
    let state = runner.state();
    assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
}

fn assert_one_laser_trigger_exiles(
    runner: &mut GameRunner,
    laser: ObjectId,
    copies: &[ObjectId],
    soldiers: &[ObjectId],
) {
    let end_step = advance_through_end_step(runner);
    assert_eq!(
        end_step.order_trigger_prompts, 0,
        "no second Living Laser delayed trigger to order"
    );
    assert_eq!(
        end_step.laser_triggers_on_stack, 1,
        "exactly one Living Laser delayed trigger fires"
    );
    assert!(
        copies.iter().all(|id| !on_battlefield(runner, *id)),
        "no Living Laser token remains at the end step"
    );
    assert!(
        soldiers.iter().all(|id| on_battlefield(runner, *id)),
        "P1's earlier Soldiers are not the tokens"
    );
    assert!(on_battlefield(runner, laser), "Living Laser itself stays");
}

/// R5 (3 players). Each of the two copies pauses the repetition for its
/// defender (CR 508.4). CR 608.2c + CR 603.7c: both answers come within the
/// resolution, one delayed trigger refers to both copies, and at the end step
/// it exiles both and nothing of P1's.
#[test]
fn paused_repetitions_create_one_delayed_trigger_for_every_copy() {
    let (mut runner, laser, soldiers) = three_player_attack(false);
    let resolution = resolve_attack_trigger(&mut runner);
    assert_prompts_within_resolution(&runner, &resolution, 2);
    let copies = laser_copies(&runner, 2);
    assert_eq!(
        delayed_trigger_objects(&runner),
        copies,
        "the single delayed trigger refers to both copies"
    );

    assert_one_laser_trigger_exiles(&mut runner, laser, &copies, &soldiers);
}

/// R6 (3 players). As R5 with Doubling Season: each repetition creates two
/// copies (CR 614.1a), every copy asks for its defender, and the one delayed
/// trigger refers to all four.
#[test]
fn paused_repetitions_with_doubled_copies_exile_all_of_them() {
    let (mut runner, laser, soldiers) = three_player_attack(true);
    let resolution = resolve_attack_trigger(&mut runner);
    assert_prompts_within_resolution(&runner, &resolution, 4);
    let copies = laser_copies(&runner, 4);
    assert_eq!(
        delayed_trigger_objects(&runner),
        copies,
        "the single delayed trigger refers to all four copies"
    );

    assert_one_laser_trigger_exiles(&mut runner, laser, &copies, &soldiers);
}

/// R7 (3 players, preservation). Tormenting Voice's additional cost discards
/// the one other card in hand (CR 601.2h), so the instruction repeats once and
/// its only repetition pauses for the copy's defender. The following
/// instruction still runs once, after it: one delayed trigger, which exiles the
/// copy and nothing of P1's.
#[test]
fn a_single_paused_repetition_still_creates_its_delayed_trigger() {
    let mut board = laser_board(3);
    let db = shared_card_db().expect("integration card fixture must load");
    let voice = board
        .scenario
        .add_real_card(P0, "Tormenting Voice", Zone::Hand, db);
    let discarded = board.scenario.add_real_card(P0, "Island", Zone::Hand, db);
    pool(&mut board.scenario, P0, ManaType::Red, 2);
    board.scenario.with_life(P1, 80);
    let LaserBoard {
        scenario,
        laser,
        alarm,
    } = board;
    let mut runner = scenario.build();

    runner.cast(voice).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        discarded_this_turn(&runner, P0),
        1,
        "reach guard: the additional cost discarded one card"
    );
    assert!(runner.state().players[P0.0 as usize]
        .graveyard
        .contains(&discarded));

    let soldiers = opponent_raises_the_alarm(&mut runner, alarm);
    attack_with_laser(&mut runner, laser);
    let resolution = resolve_attack_trigger(&mut runner);
    assert_prompts_within_resolution(&runner, &resolution, 1);
    let copies = laser_copies(&runner, 1);
    assert_eq!(
        delayed_trigger_objects(&runner),
        copies,
        "the delayed trigger exists after the resolution and refers to the copy"
    );

    assert_one_laser_trigger_exiles(&mut runner, laser, &copies, &soldiers);
}
