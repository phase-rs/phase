//! Azure Fleet Admiral: "This creature can't be blocked by creatures the monarch
//! controls."
//!
//! CR 509.1b + CR 725.1: the restriction reads the designation off each blocker's
//! controller as blockers are declared. It does not ask who controls the Admiral,
//! which player is attacked, or who owns the blocker, and CR 725.5 leaves it
//! doing nothing while no player is the monarch.
//!
//! Every "cannot block" board also has a vanilla attacker (`Board::vanilla`).
//! CR 509.1: "First, the defending player declares blockers." The same creature
//! blocking the vanilla proves the declaration was reached and that only the
//! Admiral is protected.

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::engine::{apply, EngineError};
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const ADMIRAL: &str = "When this creature enters, you become the monarch.\nThis creature can't be blocked by creatures the monarch controls.";
const THRONE: &str = "{T}: Add {C}.\n{4}, {T}, Sacrifice this land: You become the monarch.";
const LURE: &str = "Enchant creature\nAll creatures able to block enchanted creature do so.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[\u{2212}1]: Target player draws a card.\n[\u{2212}10]: Target player mills twenty cards.";

/// Index of Throne of the High City's monarch ability; index 0 is its mana ability.
const THRONE_MONARCH: usize = 1;

fn at_main(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// P0's Admiral and a vanilla attacker beside it.
fn attackers(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let admiral = scenario
        .add_creature_from_oracle(P0, "Azure Fleet Admiral", 3, 3, ADMIRAL)
        .id();
    let vanilla = scenario.add_vanilla(P0, 2, 2);
    (admiral, vanilla)
}

/// Throne of the High City and the four lands that pay for it.
fn throne(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    for _ in 0..4 {
        scenario.add_basic_land(player, ManaColor::Blue);
    }
    scenario
        .add_land_from_oracle(player, "Throne of the High City", THRONE)
        .id()
}

fn build(scenario: GameScenario, monarch: Option<PlayerId>) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().monarch = monarch;
    runner
}

/// Declare the attack and stop in the declare attackers step.
fn declare_attack(runner: &mut GameRunner, attackers: &[ObjectId], target: AttackTarget) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers.iter().map(|&id| (id, target)).collect();
    runner
        .declare_attackers(&attacks)
        .expect("the attack is legal");
}

fn pass_to_blocks(runner: &mut GameRunner) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holder passes");
            }
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("did not reach declare blockers");
}

fn attack_to_blocks(runner: &mut GameRunner, attackers: &[ObjectId], target: AttackTarget) {
    declare_attack(runner, attackers, target);
    pass_to_blocks(runner);
}

/// Declare on a copy of the game, so one board can judge many declarations.
fn declare(
    state: &GameState,
    player: PlayerId,
    blocks: &[(ObjectId, ObjectId)],
) -> Result<GameState, EngineError> {
    let mut state = state.clone();
    apply(
        &mut state,
        player,
        GameAction::DeclareBlockers {
            assignments: blocks.to_vec(),
        },
    )?;
    Ok(state)
}

fn assert_rejected(result: Result<GameState, EngineError>, expected: &str) {
    match result {
        Err(EngineError::InvalidAction(message)) => assert_eq!(message, expected),
        Err(other) => panic!("rejected for another reason: {other:?}"),
        Ok(_) => panic!("accepted, expected: {expected}"),
    }
}

/// The attackers the open prompt offers `blocker`, in id order.
fn offered(state: &GameState, defender: PlayerId, blocker: ObjectId) -> Vec<ObjectId> {
    let WaitingFor::DeclareBlockers {
        player,
        valid_block_targets,
        ..
    } = &state.waiting_for
    else {
        panic!("expected a block declaration, got {:?}", state.waiting_for);
    };
    assert_eq!(*player, defender, "the declaring player");
    let mut targets = valid_block_targets
        .get(&blocker)
        .cloned()
        .unwrap_or_default();
    targets.sort();
    targets
}

fn assert_blocks(
    state: &GameState,
    defender: PlayerId,
    blocker: ObjectId,
    attacker: ObjectId,
) -> GameState {
    let after = declare(state, defender, &[(blocker, attacker)])
        .unwrap_or_else(|error| panic!("{blocker:?} may block {attacker:?}: {error:?}"));
    assert_eq!(
        after.combat.as_ref().unwrap().blocker_assignments[&attacker],
        vec![blocker],
        "the block is recorded"
    );
    after
}

/// `blocker` may block the Admiral as well as the vanilla.
fn assert_can_block_admiral(
    state: &GameState,
    defender: PlayerId,
    blocker: ObjectId,
    (admiral, vanilla): (ObjectId, ObjectId),
) {
    assert_eq!(offered(state, defender, blocker), vec![admiral, vanilla]);
    assert_blocks(state, defender, blocker, admiral);
}

/// `blocker` may block the vanilla and not the Admiral.
fn assert_cannot_block_admiral(
    state: &GameState,
    defender: PlayerId,
    blocker: ObjectId,
    (admiral, vanilla): (ObjectId, ObjectId),
) {
    assert_eq!(offered(state, defender, blocker), vec![vanilla]);
    assert_blocks(state, defender, blocker, vanilla);
    assert_rejected(
        declare(state, defender, &[(blocker, admiral)]),
        &format!("{blocker:?} can block only creatures matching the block restriction"),
    );
}

/// Activate Throne's monarch ability and resolve it alone, leaving anything
/// already on the stack in place.
fn become_monarch_with_throne(runner: &mut GameRunner, player: PlayerId, throne: ObjectId) {
    let before = runner.state().stack.len();
    for _ in 0..runner.state().players.len() {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
    runner
        .act(GameAction::ActivateAbility {
            source_id: throne,
            ability_index: THRONE_MONARCH,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Throne is activated");
    assert_eq!(runner.state().stack.len(), before + 1, "Throne's ability");
    for _ in 0..runner.state().players.len() {
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert_eq!(runner.state().stack.len(), before, "Throne's ability left");
    assert_eq!(runner.state().monarch, Some(player), "Throne resolved");
}

/// The Admiral's first line, through a real cast: CR 725.1.
#[test]
fn casting_the_admiral_makes_its_controller_the_monarch() {
    let mut scenario = at_main(2);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let admiral = scenario
        .add_creature_to_hand_from_oracle(P0, "Azure Fleet Admiral", 3, 3, ADMIRAL)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = build(scenario, None);
    runner.cast(admiral).resolve();
    assert!(runner.state().battlefield.contains(&admiral));
    assert_eq!(runner.state().monarch, Some(P0));
}

/// CR 725.5 and the 2020-11-10 ruling "The game starts with no monarch": with no
/// monarch nothing is restricted. The Admiral's own controller being the monarch
/// restricts only that player's creatures, which are not blocking.
#[test]
fn defender_who_is_not_the_monarch_may_block_the_admiral() {
    for monarch in [None, Some(P0)] {
        let mut scenario = at_main(2);
        let pair = attackers(&mut scenario);
        let bear = scenario.add_vanilla(P1, 2, 2);
        let mut runner = build(scenario, monarch);
        attack_to_blocks(&mut runner, &[pair.0, pair.1], AttackTarget::Player(P1));
        assert_eq!(runner.state().monarch, monarch);
        assert_can_block_admiral(runner.state(), P1, bear, pair);
    }
}

#[test]
fn monarchs_creature_cannot_block_the_admiral() {
    let mut scenario = at_main(2);
    let pair = attackers(&mut scenario);
    let bear = scenario.add_vanilla(P1, 2, 2);
    let mut runner = build(scenario, Some(P1));
    attack_to_blocks(&mut runner, &[pair.0, pair.1], AttackTarget::Player(P1));
    assert_cannot_block_admiral(runner.state(), P1, bear, pair);

    let mut declarations: Vec<_> = legal_actions(runner.state())
        .into_iter()
        .map(|action| match action {
            GameAction::DeclareBlockers { assignments } => assignments,
            other => panic!("only block declarations are legal here: {other:?}"),
        })
        .collect();
    declarations.sort();
    assert_eq!(declarations, vec![vec![], vec![(bear, pair.1)]]);
}

/// 2020-11-10 ruling: the Admiral "can't be blocked while attacking the monarch
/// or a planeswalker the monarch controls".
#[test]
fn monarchs_creature_cannot_block_the_admiral_attacking_a_planeswalker() {
    let mut scenario = at_main(2);
    let pair = attackers(&mut scenario);
    let bear = scenario.add_vanilla(P1, 2, 2);
    let jace = scenario
        .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .id();
    let mut runner = build(scenario, Some(P1));
    attack_to_blocks(
        &mut runner,
        &[pair.0, pair.1],
        AttackTarget::Planeswalker(jace),
    );
    assert_cannot_block_admiral(runner.state(), P1, bear, pair);
}

/// "The monarch" is one player, not "the defending player" or "an opponent".
#[test]
fn only_the_monarch_among_two_opponents_is_restricted() {
    for (defender, restricted) in [(P1, false), (P2, true)] {
        let mut scenario = at_main(3);
        let pair = attackers(&mut scenario);
        let bears = [(P1, 2), (P2, 2)].map(|(player, pt)| scenario.add_vanilla(player, pt, pt));
        let mut runner = build(scenario, Some(P2));
        attack_to_blocks(
            &mut runner,
            &[pair.0, pair.1],
            AttackTarget::Player(defender),
        );
        let bear = bears[usize::from(defender.0) - 1];
        if restricted {
            assert_cannot_block_admiral(runner.state(), defender, bear, pair);
        } else {
            assert_can_block_admiral(runner.state(), defender, bear, pair);
        }
    }
}

/// CR 805.10d and the 2020-11-10 ruling: "creatures controlled by the monarch's
/// teammate can block Azure Fleet Admiral, even if it's attacking the monarch."
#[test]
fn monarchs_teammate_may_block_the_admiral() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let pair = attackers(&mut scenario);
    let monarchs_bear = scenario.add_vanilla(P2, 2, 2);
    let teammates_bear = scenario.add_vanilla(P3, 2, 2);
    let mut runner = build(scenario, Some(P2));
    attack_to_blocks(&mut runner, &[pair.0, pair.1], AttackTarget::Player(P2));

    assert_cannot_block_admiral(runner.state(), P2, monarchs_bear, pair);
    let after_p2 = assert_blocks(runner.state(), P2, monarchs_bear, pair.1);
    assert_can_block_admiral(&after_p2, P3, teammates_bear, pair);
}

/// CR 509.1b: the restriction is checked as blockers are declared, so the monarch
/// at that moment is the one who counts.
#[test]
fn a_new_monarch_before_blocks_changes_who_may_block() {
    for (before, after) in [(P0, P1), (P1, P0)] {
        let mut scenario = at_main(2);
        let pair = attackers(&mut scenario);
        let bear = scenario.add_vanilla(P1, 2, 2);
        let throne = throne(&mut scenario, after);
        let mut runner = build(scenario, Some(before));
        declare_attack(&mut runner, &[pair.0, pair.1], AttackTarget::Player(P1));
        assert_eq!(runner.state().phase, Phase::DeclareAttackers);
        become_monarch_with_throne(&mut runner, after, throne);
        pass_to_blocks(&mut runner);
        if after == P1 {
            assert_cannot_block_admiral(runner.state(), P1, bear, pair);
        } else {
            assert_can_block_admiral(runner.state(), P1, bear, pair);
        }
    }
}

/// CR 509.1b: "If an attacking creature gains or loses an evasion ability after a
/// legal block has been declared, it doesn't affect that block."
#[test]
fn a_new_monarch_after_blocks_does_not_undo_the_block() {
    let mut scenario = at_main(2);
    let admiral = scenario
        .add_creature_from_oracle(P0, "Azure Fleet Admiral", 3, 3, ADMIRAL)
        .id();
    let bear = scenario.add_vanilla(P1, 2, 2);
    let throne = throne(&mut scenario, P1);
    let mut runner = build(scenario, Some(P0));
    attack_to_blocks(&mut runner, &[admiral], AttackTarget::Player(P1));
    runner
        .declare_blockers(&[(bear, admiral)])
        .expect("P1 is not the monarch yet");
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    become_monarch_with_throne(&mut runner, P1, throne);

    let outcome = runner.combat_damage();
    assert!(
        runner.state().players[1].graveyard.contains(&bear),
        "the Admiral dealt its damage to the blocker"
    );
    assert_eq!(outcome.life_delta(P1), 0);
    assert_eq!(runner.state().monarch, Some(P1));
}

/// CR 509.1c: a requirement is weighed only against declarations that disobey no
/// restriction, so the monarch's creatures have no way to obey Lure.
#[test]
fn lure_does_not_force_the_monarchs_creature_to_block() {
    for monarch in [P1, P0] {
        let mut scenario = at_main(2);
        let pair = attackers(&mut scenario);
        let bear = scenario.add_vanilla(P1, 2, 2);
        let lure = scenario
            .add_enchantment_from_oracle(P0, "Lure", LURE)
            .with_subtypes(vec!["Aura"])
            .id();
        let mut runner = build(scenario, Some(monarch));
        attach_to(runner.state_mut(), lure, pair.0);
        evaluate_layers(runner.state_mut());
        attack_to_blocks(&mut runner, &[pair.0, pair.1], AttackTarget::Player(P1));
        assert_eq!(
            runner.state().objects[&lure]
                .attached_to
                .and_then(|host| host.as_object()),
            Some(pair.0),
            "Lure is on the Admiral"
        );
        let empty = declare(runner.state(), P1, &[]);
        if monarch == P1 {
            assert_cannot_block_admiral(runner.state(), P1, bear, pair);
            let after = empty.expect("no legal block obeys Lure");
            assert!(after
                .combat
                .as_ref()
                .unwrap()
                .blocker_assignments
                .is_empty());
        } else {
            assert_can_block_admiral(runner.state(), P1, bear, pair);
            assert_rejected(
                empty,
                "Declaration obeys 0 block requirement(s) but 1 are obtainable without paying a cost (CR 509.1c)",
            );
        }
    }
}

/// CR 725.4 and the 2020-11-10 ruling: a monarch who loses to the combat damage is
/// succeeded by the active player.
#[test]
fn the_active_player_succeeds_a_monarch_killed_by_the_admiral() {
    let mut scenario = at_main(3);
    scenario.with_life(P1, 3);
    let admiral = scenario
        .add_creature_from_oracle(P0, "Azure Fleet Admiral", 3, 3, ADMIRAL)
        .id();
    let mut runner = build(scenario, Some(P1));
    declare_attack(&mut runner, &[admiral], AttackTarget::Player(P1));
    assert_eq!(runner.state().monarch, Some(P1));
    runner.combat_damage();
    assert!(runner.state().players[1].is_eliminated, "P1 has lost");
    assert_eq!(runner.state().monarch, Some(P0));
}

/// CR 725.2 and the 2020-11-10 ruling: "If the triggered ability that causes the
/// monarch to draw a card goes on the stack and a different player becomes the
/// monarch before that ability resolves, the first player will still draw the
/// card."
#[test]
fn the_former_monarch_still_draws_from_the_end_step_trigger() {
    let mut scenario = at_main(2);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Plains", "Plains", "Plains"]);
    }
    let throne = throne(&mut scenario, P1);
    let mut runner = build(scenario, Some(P0));
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().stack.len(), 1, "the monarch's draw trigger");
    let hands =
        |runner: &GameRunner| [P0, P1].map(|p| runner.state().players[usize::from(p.0)].hand.len());
    let before = hands(&runner);

    become_monarch_with_throne(&mut runner, P1, throne);
    assert_eq!(hands(&runner), before, "the trigger has not resolved");
    runner.pass_both_players();
    assert!(runner.state().stack.is_empty());
    assert_eq!(hands(&runner), [before[0] + 1, before[1]]);
}

/// "Controls", not "owns": P1 blocks with a creature P0 owns.
#[test]
fn the_blockers_controller_counts_not_its_owner() {
    for monarch in [P1, P0] {
        let mut scenario = at_main(2);
        let pair = attackers(&mut scenario);
        let borrowed = scenario
            .add_creature(P0, "Borrowed Bear", 2, 2)
            .controlled_by(P1)
            .id();
        let mut runner = build(scenario, Some(monarch));
        attack_to_blocks(&mut runner, &[pair.0, pair.1], AttackTarget::Player(P1));
        let object = &runner.state().objects[&borrowed];
        assert_eq!((object.owner, object.controller), (P0, P1));
        if monarch == P1 {
            assert_cannot_block_admiral(runner.state(), P1, borrowed, pair);
        } else {
            assert_can_block_admiral(runner.state(), P1, borrowed, pair);
        }
    }
}
