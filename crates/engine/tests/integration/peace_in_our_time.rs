//! Peace in Our Time (phase-rs/phase#11488): the player who draws can't attack this turn.
//!
//! Oracle text (MTGJSON):
//!
//! > At the beginning of combat on each player's turn, that player may draw a card. If they
//! > do, they can't attack this turn and you put a peace counter on this enchantment.
//! > At the beginning of your upkeep, if this enchantment has twelve or more peace counters on
//! > it, you win the game.
//!
//! The first ability, clause by clause:
//!
//! - CR 603.2b: it triggers as every player's beginning of combat step begins.
//! - CR 102.1: "that player" and "they" are the active player, whoever controls the
//!   enchantment.
//! - CR 603.5: the draw is optional. Declining fails "If they do", so there is no ban and no
//!   counter.
//! - CR 508.1c: a player who drew can't declare any creature they control as an attacker.
//! - CR 611.2c: the ban changes no characteristics, so it modifies the rules and also reaches
//!   a creature the player gains after it began.
//! - CR 109.5: "you put a peace counter" is the enchantment's controller, whoever drew.
//! - CR 508.1a + CR 508.8: with no creature able to attack, the empty declaration is the only
//!   legal one, so the engine submits it and combat skips to its end.
//! - CR 514.2: the ban ends at cleanup.
//!
//! Every board runs the production turn pipeline. The trigger fires on a real transition into
//! beginning of combat, the draw is answered through `DecideOptionalEffect`, spells go through
//! the cast pipeline, and combat is entered by passing priority.

use engine::game::object_reads::Reader;
use std::collections::HashMap;

use engine::game::combat::{
    creature_cant_attack, get_valid_attacker_ids, has_attackers_in_play, validate_attackers,
    AttackTarget, CombatRequirement,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::static_abilities::player_has_cant_gain_life;
use engine::types::ability::{AbilityDefinition, ContinuousModification, Effect, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

/// Verbatim Oracle text (MTGJSON). The card under test.
const PEACE_IN_OUR_TIME: &str = "At the beginning of combat on each player's turn, that player \
    may draw a card. If they do, they can't attack this turn and you put a peace counter on \
    this enchantment.\nAt the beginning of your upkeep, if this enchantment has twelve or more \
    peace counters on it, you win the game.";

/// Verbatim Oracle text (MTGJSON). Gives the drawing player a creature after the ban began.
const TEMPORARY_INSANITY: &str = "Untap target creature with power less than the number of \
    cards in your graveyard and gain control of it until end of turn. That creature gains \
    haste until end of turn.";

/// Verbatim Oracle text (MTGJSON). Removes Peace in Our Time after the ban began.
const DISENCHANT: &str = "Destroy target artifact or enchantment.";

/// Verbatim Oracle text (MTGJSON). "Players can't gain life this turn" gives each player a
/// player-bound `CantGainLife`: a player effect of another mode beside the ban.
const SKULLCRACK: &str = "Players can't gain life this turn. Damage can't be prevented this \
    turn. Skullcrack deals 3 damage to target player or planeswalker.";

/// One test board: P0 controls Peace in Our Time, and the turn is parked at `active`'s
/// precombat main phase with `active` holding priority.
struct PeaceBoard {
    runner: GameRunner,
    peace: ObjectId,
    /// `active`'s untapped 2/2.
    bear: ObjectId,
    /// The other player's untapped 2/2.
    spare_bear: ObjectId,
    /// The zero-cost instant in `active`'s hand, when the board was dealt one.
    instant: Option<ObjectId>,
}

/// Build a [`PeaceBoard`] for `active`'s turn. When `instant` names a card (its name and
/// Oracle text), it goes to `active`'s hand at zero cost, and `active`'s graveyard gets three
/// filler cards so Temporary Insanity's "power less than the number of cards in your
/// graveyard" admits a 2/2.
fn peace_board(active: PlayerId, instant: Option<(&str, &str)>) -> PeaceBoard {
    let other = if active == P0 { P1 } else { P0 };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let peace = scenario
        .add_enchantment_from_oracle(P0, "Peace in Our Time", PEACE_IN_OUR_TIME)
        .id();
    let bear = scenario.add_creature(active, "Ready Bear", 2, 2).id();
    let spare_bear = scenario.add_creature(other, "Spare Bear", 2, 2).id();
    // Filler, so no draw a test takes is from an empty library.
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Library Filler A", "Library Filler B"]);
    }
    let instant = instant.map(|(name, oracle)| {
        scenario.with_graveyard(
            active,
            &[
                "Graveyard Filler A",
                "Graveyard Filler B",
                "Graveyard Filler C",
            ],
        );
        scenario
            .add_spell_to_hand_from_oracle(active, name, true, oracle)
            .with_mana_cost(ManaCost::zero())
            .id()
    });

    let mut runner = scenario.build();
    // CR 102.1: the turn under test is `active`'s.
    let state = runner.state_mut();
    state.active_player = active;
    state.priority_player = active;
    state.waiting_for = WaitingFor::Priority { player: active };
    PeaceBoard {
        runner,
        peace,
        bear,
        spare_bear,
        instant,
    }
}

/// Advance into beginning of combat through the turn pipeline, then pass priority over the
/// trigger until it offers its draw. The prompt and its player are asserted unconditionally.
fn reach_draw_prompt(runner: &mut GameRunner, player: PlayerId) {
    runner.advance_to_phase(Phase::BeginCombat);
    assert_eq!(
        runner.state().phase,
        Phase::BeginCombat,
        "reach guard: the turn enters beginning of combat, where the trigger fires"
    );
    for _ in 0..16 {
        if let WaitingFor::OptionalEffectChoice {
            player: prompted, ..
        } = &runner.state().waiting_for
        {
            assert_eq!(
                *prompted, player,
                "CR 102.1: the draw is offered to the active player, whose turn it is"
            );
            return;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "the stack drained without offering the draw: {:?}",
            runner.state().waiting_for
        );
        runner
            .pass_holding_team()
            .expect("passing priority over the trigger succeeds");
    }
    panic!("the trigger never offered its draw");
}

/// Answer the draw through the public action, then pass priority until the rest of the
/// trigger has resolved. `active` must then hold priority on an empty stack, still in
/// beginning of combat.
fn answer_draw(runner: &mut GameRunner, active: PlayerId, accept: bool) {
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the draw prompt takes its answer");
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            break;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt while the trigger resolves: {:?}",
            runner.state().waiting_for
        );
        runner
            .pass_holding_team()
            .expect("passing priority over a live stack succeeds");
    }
    let state = runner.state();
    assert!(state.stack.is_empty(), "the trigger finished resolving");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: active },
        "CR 117.3b: the active player gets priority once the trigger resolves"
    );
    assert_eq!(state.phase, Phase::BeginCombat);
}

/// Pass the empty beginning-of-combat priority windows until the turn moves on.
fn leave_beginning_of_combat(runner: &mut GameRunner) {
    for _ in 0..8 {
        if runner.state().phase != Phase::BeginCombat {
            return;
        }
        runner
            .pass_holding_team()
            .expect("passing an empty beginning-of-combat window succeeds");
    }
    panic!("the turn never left beginning of combat");
}

/// CR 508.1a + CR 508.8 + CR 511.1: no creature could attack, so the engine submitted the
/// only legal declaration, the empty one, by itself. Combat moved on with nobody attacking,
/// and the declare-attackers prompt never surfaced.
fn assert_declaration_skipped(runner: &GameRunner, active: PlayerId) {
    let state = runner.state();
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: active },
        "CR 511.1: the active player has priority, not a declare-attackers prompt"
    );
    assert!(
        matches!(state.phase, Phase::EndCombat | Phase::PostCombatMain),
        "CR 508.8: with no attacker, combat skips to its end, got {:?}",
        state.phase
    );
    assert!(!has_attackers_in_play(state), "no creature is attacking");
}

/// The declare-attackers prompt `active` faces, asserted unconditionally. Returns the
/// creatures it offers and their display constraints, cloned so the runner can act next.
fn attack_prompt(
    runner: &GameRunner,
    active: PlayerId,
) -> (Vec<ObjectId>, HashMap<ObjectId, CombatRequirement>) {
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            attacker_constraints,
            ..
        } => {
            assert_eq!(
                *player, active,
                "CR 508.1: the active player declares attackers"
            );
            (valid_attacker_ids.clone(), attacker_constraints.clone())
        }
        other => panic!("CR 508.1: expected the declare-attackers prompt, got {other:?}"),
    }
}

/// CR 508.1a: the declare-attackers prompt offers every creature in `offered`.
fn assert_declaration_prompted(runner: &GameRunner, active: PlayerId, offered: &[ObjectId]) {
    let (valid_attacker_ids, _) = attack_prompt(runner, active);
    for creature in offered {
        assert!(
            valid_attacker_ids.contains(creature),
            "{creature:?} is offered as an attacker: {valid_attacker_ids:?}"
        );
    }
}

/// CR 508.1c: declaring `creature` alone is refused as a "can't attack" restriction.
fn assert_attack_refused(runner: &GameRunner, creature: ObjectId) {
    let refusal = validate_attackers(runner.state(), &[creature])
        .expect_err("CR 508.1c: declaring a creature under the ban is illegal");
    assert!(
        refusal.contains("can't attack"),
        "the refusal names the restriction: {refusal}"
    );
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .map(|candidate| candidate.hand.len())
        .expect("the player is in the game")
}

fn peace_counters(runner: &GameRunner, peace: ObjectId) -> u32 {
    runner.state().objects[&peace]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("peace".to_string()))
        .copied()
        .unwrap_or(0)
}

/// How many transient effects bind a `CantAttack` to `player`.
fn attack_bans_on(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .filter(|effect| {
            matches!(effect.affected, TargetFilter::SpecificPlayer { id } if id == player)
                && effect.modifications.iter().any(|modification| {
                    matches!(
                        modification,
                        ContinuousModification::AddStaticMode {
                            mode: StaticMode::CantAttack
                        }
                    )
                })
        })
        .count()
}

/// SHAPE reach guard: the trigger lowers with no unimplemented part, and "they can't attack
/// this turn" lowers to a `GenericEffect` granting `CantAttack` to `ScopedPlayer`, the phase
/// trigger's "that player". If the parse moves, this names the parser, not the engine, as
/// the cause of a runtime failure.
fn assert_ban_lowers_onto_that_player(runner: &GameRunner, peace: ObjectId) {
    let trigger = runner.state().objects[&peace]
        .trigger_definitions
        .iter_unchecked()
        .find(|entry| entry.definition.phase == Some(Phase::BeginCombat))
        .expect("the beginning-of-combat trigger is installed");
    let mut nodes: Vec<&AbilityDefinition> = Vec::new();
    let mut current = trigger.definition.execute.as_deref();
    while let Some(node) = current {
        nodes.push(node);
        current = node.sub_ability.as_deref();
    }

    assert!(
        nodes
            .iter()
            .all(|node| !matches!(node.effect.as_ref(), Effect::Unimplemented { .. })),
        "SHAPE: the trigger lowers with no unimplemented part"
    );
    assert!(
        nodes.iter().any(|node| matches!(
            node.effect.as_ref(),
            Effect::GenericEffect { static_abilities, .. }
                if static_abilities.iter().any(|definition| {
                    matches!(definition.mode, StaticMode::CantAttack)
                        && matches!(definition.affected, Some(TargetFilter::ScopedPlayer))
                        && definition.modifications.iter().any(|modification| {
                            matches!(
                                modification,
                                ContinuousModification::AddStaticMode {
                                    mode: StaticMode::CantAttack
                                }
                            )
                        })
                })
        )),
        "SHAPE: \"they can't attack this turn\" grants CantAttack to the scoped player"
    );
}

/// Drive a Skullcrack board for P0's turn to the declare-attackers prompt. A phase stop on
/// P0's declare-attackers step keeps the prompt visible even when the declaration is forced
/// empty. After answering the draw, P0 casts Skullcrack at P1, so P0 carries a player-bound
/// `CantGainLife` beside any ban.
fn skullcrack_declaration_board(accept: bool) -> PeaceBoard {
    let mut board = peace_board(P0, Some(("Skullcrack", SKULLCRACK)));
    board.runner.state_mut().phase_stops.insert(
        P0,
        vec![PhaseStop {
            phase: Phase::DeclareAttackers,
            scope: PhaseStopScope::OwnTurn,
        }],
    );
    reach_draw_prompt(&mut board.runner, P0);
    answer_draw(&mut board.runner, P0, accept);

    let skullcrack = board.instant.expect("the board holds Skullcrack");
    board.runner.cast(skullcrack).target_player(P1).resolve();
    let state = board.runner.state();
    assert!(state.stack.is_empty(), "Skullcrack resolved");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3b: the active player gets priority once Skullcrack resolves"
    );
    assert_eq!(state.phase, Phase::BeginCombat);
    assert!(
        player_has_cant_gain_life(state, P0),
        "reach guard: Skullcrack's player-bound CantGainLife is live on P0"
    );

    leave_beginning_of_combat(&mut board.runner);
    // The phase stop holds P0 at the declare-attackers prompt; assert it is there.
    attack_prompt(&board.runner, P0);
    board
}

/// P1 casts Temporary Insanity at P0's spare bear and it resolves. P1 now controls the bear
/// P0 still owns, and the turn is back at P1's beginning-of-combat priority.
fn steal_spare_bear(board: &mut PeaceBoard) {
    let spell = board.instant.expect("the board holds Temporary Insanity");
    board
        .runner
        .cast(spell)
        .target_object(board.spare_bear)
        .resolve();
    let state = board.runner.state();
    assert!(state.stack.is_empty(), "Temporary Insanity resolved");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P1 },
        "CR 117.3b: the active player gets priority once Temporary Insanity resolves"
    );
    assert_eq!(state.phase, Phase::BeginCombat);
    let stolen = &state.objects[&board.spare_bear];
    assert_eq!(
        stolen.controller, P1,
        "CR 613.1b: P1 gained control of the bear"
    );
    assert_eq!(stolen.owner, P0, "the bear's owner is unchanged");
    assert_eq!(
        state.objects[&spell].zone,
        Zone::Graveyard,
        "Temporary Insanity is in P1's graveyard"
    );
}

/// Peace in Our Time on its controller's turn. P0 draws, the enchantment gets a counter, P0's
/// creature can't attack (CR 508.1c), and the engine skips the declaration instead of
/// prompting for it (CR 508.1a, CR 508.8). Declining, on a fresh board, keeps the attack.
///
/// REVERT-FAIL: without the `ScopedPlayer` member of `bind_transient_effect`'s single-player
/// arm the ban installs nothing. Without the player-bound arm of `creature_cant_attack_gated`
/// it is installed but never read. Either way the bear stays a valid attacker and the turn
/// parks on the declare-attackers prompt, the reported symptom.
#[test]
fn drawing_on_your_own_turn_stops_your_attack_and_skips_the_declaration() {
    // CR 603.5: declining fails "If they do": no draw, no counter, and the bear can attack.
    let mut declined = peace_board(P0, None);
    let hand_before = hand_size(&declined.runner, P0);
    reach_draw_prompt(&mut declined.runner, P0);
    answer_draw(&mut declined.runner, P0, false);
    assert_eq!(
        hand_size(&declined.runner, P0),
        hand_before,
        "declining draws nothing"
    );
    assert_eq!(
        peace_counters(&declined.runner, declined.peace),
        0,
        "declining puts no peace counter on the enchantment"
    );
    assert!(
        get_valid_attacker_ids(declined.runner.state()).contains(&declined.bear),
        "reach guard: a player who declined may attack with the bear"
    );
    assert!(
        validate_attackers(declined.runner.state(), &[declined.bear]).is_ok(),
        "reach guard: declaring the bear is legal for a player who declined"
    );
    leave_beginning_of_combat(&mut declined.runner);
    assert_declaration_prompted(&declined.runner, P0, &[declined.bear]);

    let mut board = peace_board(P0, None);
    assert_ban_lowers_onto_that_player(&board.runner, board.peace);
    let hand_before = hand_size(&board.runner, P0);
    reach_draw_prompt(&mut board.runner, P0);
    answer_draw(&mut board.runner, P0, true);
    assert_eq!(
        hand_size(&board.runner, P0),
        hand_before + 1,
        "accepting draws a card"
    );
    assert_eq!(
        peace_counters(&board.runner, board.peace),
        1,
        "accepting puts a peace counter on the enchantment"
    );
    assert!(
        !get_valid_attacker_ids(board.runner.state()).contains(&board.bear),
        "CR 508.1c: the player who drew can't attack this turn"
    );
    assert_attack_refused(&board.runner, board.bear);
    leave_beginning_of_combat(&mut board.runner);
    assert_declaration_skipped(&board.runner, P0);
}

/// CR 508.1c: "If any restrictions are being disobeyed, the declaration of attackers is
/// illegal." After its controller drew, the bear is not offered, and declaring it through the
/// public `DeclareAttackers` action is refused. The same declaration is accepted on a fresh
/// board where P0 declined. Both boards give P0 Skullcrack's "Players can't gain life this
/// turn", a player-bound effect of another mode, which bans nothing.
///
/// REVERT-FAIL: reverting either unit lists the bear on the prompt and accepts its
/// declaration. A player-bound arm that ignored the mode would drop the bear from the
/// declined board's prompt, because Skullcrack gives P0 a `CantGainLife`.
#[test]
fn declaring_the_banned_creature_is_refused_through_the_action_path() {
    let mut declined = skullcrack_declaration_board(false);
    let (offered, _) = attack_prompt(&declined.runner, P0);
    assert!(
        offered.contains(&declined.bear),
        "CR 508.1c: CantGainLife is no attack restriction, so the bear is offered"
    );
    declined
        .runner
        .declare_attackers(&[(declined.bear, AttackTarget::Player(P1))])
        .expect("a player who declined may declare the bear");
    let state = declined.runner.state();
    assert!(
        state.combat.as_ref().is_some_and(|combat| combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == declined.bear)),
        "the bear is attacking"
    );
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 508.2: the active player gets priority after declaring attackers"
    );
    assert_eq!(state.phase, Phase::DeclareAttackers);

    let mut board = skullcrack_declaration_board(true);
    let (offered, _) = attack_prompt(&board.runner, P0);
    assert!(
        !offered.contains(&board.bear),
        "CR 508.1c: the prompt does not offer the banned bear"
    );
    assert!(
        board
            .runner
            .declare_attackers(&[(board.bear, AttackTarget::Player(P1))])
            .is_err(),
        "CR 508.1c: declaring the banned bear is illegal"
    );
    let (offered, _) = attack_prompt(&board.runner, P0);
    assert!(
        !offered.contains(&board.bear),
        "the refused declaration leaves the prompt in place, still without the bear"
    );
}

/// CR 508.1c: the banned bear's display constraint names Peace in Our Time as the source of
/// its restriction, on the same prompt the declaration is refused from. Skullcrack's
/// player-bound `CantGainLife` is not a "can't attack" source.
///
/// REVERT-FAIL: without the player-bound arm of `cant_attack_sources_gated`, the constraint's
/// `sources` is empty. A mirror that ignored the mode would add Skullcrack.
#[test]
fn the_banned_creatures_constraint_names_peace_in_our_time() {
    let declined = skullcrack_declaration_board(false);
    let (offered, constraints) = attack_prompt(&declined.runner, P0);
    assert!(
        offered.contains(&declined.bear),
        "reach guard: the bear of a player who declined is offered"
    );
    assert!(
        !constraints.contains_key(&declined.bear),
        "the bear of a player who declined carries no constraint"
    );

    let board = skullcrack_declaration_board(true);
    let (_, constraints) = attack_prompt(&board.runner, P0);
    assert_eq!(
        constraints.get(&board.bear),
        Some(&CombatRequirement::CantAttack {
            sources: vec![board.peace]
        }),
        "CR 508.1c: Peace in Our Time, and nothing else, is why the bear can't attack"
    );
}

/// On an opponent's turn the active player, not Peace in Our Time's controller, is offered the
/// draw, draws, and can't attack (CR 102.1). The counter still goes on P0's enchantment
/// (CR 109.5). Declining, on a fresh board, keeps the attack.
///
/// REVERT-FAIL: without the binding no ban is installed and the turn parks on the
/// declare-attackers prompt. A binding that fell back to the controller would ban P0, not
/// P1, which the transient-effect counts catch.
#[test]
fn an_opponent_who_draws_on_their_turn_cannot_attack() {
    let mut declined = peace_board(P1, None);
    let hand_before = hand_size(&declined.runner, P1);
    reach_draw_prompt(&mut declined.runner, P1);
    answer_draw(&mut declined.runner, P1, false);
    assert_eq!(
        hand_size(&declined.runner, P1),
        hand_before,
        "declining draws nothing"
    );
    assert_eq!(
        peace_counters(&declined.runner, declined.peace),
        0,
        "declining puts no peace counter on the enchantment"
    );
    leave_beginning_of_combat(&mut declined.runner);
    assert_declaration_prompted(&declined.runner, P1, &[declined.bear]);

    let mut board = peace_board(P1, None);
    let drawer_hand_before = hand_size(&board.runner, P1);
    let controller_hand_before = hand_size(&board.runner, P0);
    reach_draw_prompt(&mut board.runner, P1);
    answer_draw(&mut board.runner, P1, true);
    assert_eq!(
        hand_size(&board.runner, P1),
        drawer_hand_before + 1,
        "the active opponent draws"
    );
    assert_eq!(
        hand_size(&board.runner, P0),
        controller_hand_before,
        "the enchantment's controller does not draw"
    );
    assert_eq!(
        peace_counters(&board.runner, board.peace),
        1,
        "CR 109.5: the counter goes on the controller's enchantment"
    );
    assert_eq!(
        attack_bans_on(&board.runner, P1),
        1,
        "CR 102.1: the ban binds the active player who drew"
    );
    assert_eq!(
        attack_bans_on(&board.runner, P0),
        0,
        "the enchantment's controller is not banned"
    );
    assert!(
        !get_valid_attacker_ids(board.runner.state()).contains(&board.bear),
        "CR 508.1c: the opponent who drew can't attack this turn"
    );
    assert_attack_refused(&board.runner, board.bear);
    leave_beginning_of_combat(&mut board.runner);
    assert_declaration_skipped(&board.runner, P1);
}

/// CR 611.2c: the ban modifies the rules, so it reaches a creature P1 gains control of after
/// it began. CR 508.1a: it is read through the creature's current controller, never its
/// owner. Declining, on a fresh board, the same stolen bear can attack.
///
/// REVERT-FAIL: without the fix nothing is banned and the stolen bear can attack. A ban frozen
/// onto the creatures present at resolution, or keyed on the owner (P0), would let it attack.
/// A player-bound arm that ignored the player, or read `state.active_player`, would ban it
/// before the steal.
#[test]
fn the_ban_reaches_a_creature_gained_after_it_began() {
    let mut declined = peace_board(P1, Some(("Temporary Insanity", TEMPORARY_INSANITY)));
    reach_draw_prompt(&mut declined.runner, P1);
    answer_draw(&mut declined.runner, P1, false);
    steal_spare_bear(&mut declined);
    assert!(
        get_valid_attacker_ids(declined.runner.state()).contains(&declined.spare_bear),
        "reach guard: the steal and haste make the stolen bear a legal attacker"
    );
    leave_beginning_of_combat(&mut declined.runner);
    assert_declaration_prompted(&declined.runner, P1, &[declined.bear, declined.spare_bear]);

    let mut board = peace_board(P1, Some(("Temporary Insanity", TEMPORARY_INSANITY)));
    reach_draw_prompt(&mut board.runner, P1);
    answer_draw(&mut board.runner, P1, true);
    assert!(
        creature_cant_attack(board.runner.state(), board.bear),
        "reach guard: P1's ban is live before the steal"
    );
    assert!(
        !creature_cant_attack(board.runner.state(), board.spare_bear),
        "P0 controls the spare bear, and P0 is not banned"
    );
    steal_spare_bear(&mut board);
    assert!(
        creature_cant_attack(board.runner.state(), board.spare_bear),
        "CR 611.2c: the ban reaches the creature P1 gained after it began"
    );
    assert!(
        !get_valid_attacker_ids(board.runner.state()).contains(&board.spare_bear),
        "CR 508.1c: the stolen bear is not offered as an attacker"
    );
    assert_attack_refused(&board.runner, board.spare_bear);
    leave_beginning_of_combat(&mut board.runner);
    assert_declaration_skipped(&board.runner, P1);
}

/// CR 611.2a: the ban lasts as stated, "this turn", even after Peace in Our Time leaves the
/// battlefield.
///
/// REVERT-FAIL: without the fix the bear can attack, and the turn parks on the
/// declare-attackers prompt. A ban that ended with its source would do the same after
/// Disenchant.
#[test]
fn the_ban_outlives_peace_in_our_time_leaving_the_battlefield() {
    let mut board = peace_board(P1, Some(("Disenchant", DISENCHANT)));
    reach_draw_prompt(&mut board.runner, P1);
    answer_draw(&mut board.runner, P1, true);
    assert!(
        creature_cant_attack(board.runner.state(), board.bear),
        "reach guard: P1's ban is live before Disenchant"
    );

    let disenchant = board.instant.expect("the board holds Disenchant");
    board
        .runner
        .cast(disenchant)
        .target_object(board.peace)
        .resolve();
    let state = board.runner.state();
    assert!(state.stack.is_empty(), "Disenchant resolved");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P1 },
        "CR 117.3b: the active player gets priority once Disenchant resolves"
    );
    assert_eq!(state.phase, Phase::BeginCombat);
    assert_eq!(
        state.objects[&board.peace].zone,
        Zone::Graveyard,
        "reach guard: Disenchant destroyed Peace in Our Time"
    );
    assert!(
        !get_valid_attacker_ids(state).contains(&board.bear),
        "CR 611.2a: the ban outlives its source"
    );
    leave_beginning_of_combat(&mut board.runner);
    assert_declaration_skipped(&board.runner, P1);
}

/// CR 514.2: "this turn" effects end at cleanup, so the ban is gone on the next turn.
///
/// REVERT-FAIL: without the fix the pre-cleanup ban assertion fails. After the turn, a ban
/// installed with a longer duration would leave its transient effect in place and the bear
/// still unable to attack.
#[test]
fn the_ban_ends_with_the_turn() {
    let mut board = peace_board(P1, None);
    reach_draw_prompt(&mut board.runner, P1);
    answer_draw(&mut board.runner, P1, true);
    leave_beginning_of_combat(&mut board.runner);
    assert_declaration_skipped(&board.runner, P1);
    assert!(
        creature_cant_attack(board.runner.state(), board.bear),
        "reach guard: the ban is live before the turn ends"
    );

    let turn_before = board.runner.state().turn_number;
    for _ in 0..32 {
        let state = board.runner.state();
        if state.turn_number > turn_before
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        board
            .runner
            .pass_holding_team()
            .expect("passing priority through the rest of the turn succeeds");
    }
    let state = board.runner.state();
    assert!(state.turn_number > turn_before, "the next turn began");
    assert_eq!(state.active_player, P0, "CR 102.1: the next turn is P0's");
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 },
        "CR 117.3a: the active player receives priority in the new turn's first step"
    );
    assert_eq!(
        attack_bans_on(&board.runner, P1),
        0,
        "CR 514.2: the ban ended at cleanup"
    );
    assert!(
        !creature_cant_attack(state, board.bear),
        "CR 514.2: the bear is no longer restricted"
    );
}
