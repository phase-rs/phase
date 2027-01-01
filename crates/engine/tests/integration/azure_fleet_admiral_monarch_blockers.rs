//! Azure Fleet Admiral: "This creature can't be blocked by creatures the monarch
//! controls."
//!
//! CR 509.1b + CR 726.1: the restriction reads the designation off each blocker's
//! controller as blockers are declared. It does not ask who controls the Admiral,
//! which player is attacked, or who owns the blocker, and CR 726.5 leaves it
//! doing nothing while no player is the monarch.
//!
//! Every "cannot block" board also has a vanilla attacker (see `attackers`).
//! CR 509.1: "First, the defending player declares blockers." The same creature
//! blocking the vanilla proves the declaration was reached and that only the
//! Admiral is protected.

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::engine::{apply, EngineError};
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, StackEntryKind, WaitingFor};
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

const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const MIRROR_STRIKE: &str = "All combat damage that would be dealt to you this turn by target unblocked creature is dealt to its controller instead.";
const TURN_AGAINST: &str = "Devoid (This card has no color.)\nGain control of target creature until end of turn. Untap that creature. It gains haste until end of turn.";
const CUSTODI_LICH: &str = "When this creature enters, you become the monarch.\nWhenever you become the monarch, target player sacrifices a creature of their choice.";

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
    pass_until(runner, "declare blockers", |state| {
        matches!(state.waiting_for, WaitingFor::DeclareBlockers { .. })
    });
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
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), before, "Throne's ability left");
    assert_eq!(runner.state().monarch, Some(player), "Throne resolved");
}

/// The Admiral's first line, through a real cast: CR 726.1.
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

/// CR 726.5 and the 2020-11-10 ruling "The game starts with no monarch": with no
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

/// Pass priority until `done`, with no other choice open on the way.
fn pass_until(runner: &mut GameRunner, what: &str, done: impl Fn(&GameState) -> bool) {
    for _ in 0..16 {
        if done(runner.state()) {
            return;
        }
        runner.pass_holding_team().expect("the holder passes");
    }
    panic!("never reached: {what}");
}

/// P0's `attacker` hits the monarch P1, who survives. Stops with the monarch's
/// combat damage trigger on the stack.
fn hit_the_monarch(runner: &mut GameRunner, attacker: ObjectId) {
    declare_attack(runner, &[attacker], AttackTarget::Player(P1));
    pass_until(runner, "the combat damage trigger", |state| {
        !state.stack.is_empty()
    });
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(runner.state().stack[0].source_id, attacker);
    assert_eq!(runner.state().monarch, Some(P1), "nothing has resolved yet");
}

/// Hand `player` the priority the active player holds.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    pass_until(runner, "that player's priority", |state| {
        state.waiting_for == (WaitingFor::Priority { player })
    });
}

/// The stack holds nothing but the monarch trigger: resolve it.
fn resolve_the_last_trigger(runner: &mut GameRunner) {
    assert_eq!(runner.state().stack.len(), 1);
    pass_until(runner, "an empty stack", |state| state.stack.is_empty());
}

/// CR 726.4, CR 800.4d and the 2020-11-10 ruling: "If combat damage dealt to the
/// monarch causes that player to lose the game, the triggered ability that causes
/// the controller of the attacking creature to become the monarch doesn't
/// resolve." The active player is the monarch by succession alone, so a third
/// player who becomes the monarch in that same step stays the monarch.
#[test]
fn the_active_player_succeeds_a_monarch_killed_by_the_admiral() {
    let mut scenario = at_main(3);
    scenario.with_life(P1, 3);
    let admiral = scenario
        .add_creature_from_oracle(P0, "Azure Fleet Admiral", 3, 3, ADMIRAL)
        .id();
    let throne = throne(&mut scenario, P2);
    let mut runner = build(scenario, Some(P1));
    declare_attack(&mut runner, &[admiral], AttackTarget::Player(P1));
    assert_eq!(runner.state().monarch, Some(P1));
    pass_until(&mut runner, "P1's loss", |state| {
        state.players[1].is_eliminated
    });
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_eq!(runner.state().monarch, Some(P0));
    assert_eq!(
        runner.state().stack.len(),
        0,
        "no trigger goes on the stack"
    );

    become_monarch_with_throne(&mut runner, P2, throne);
    runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(runner.state().monarch, Some(P2));
}

/// CR 726.2: the trigger is "controlled by the player who was the monarch at the
/// time the abilities triggered", and it still resolves after another player has
/// become the monarch in response.
#[test]
fn the_damaged_monarch_controls_the_combat_damage_trigger() {
    let mut scenario = at_main(3);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let throne = throne(&mut scenario, P2);
    let mut runner = build(scenario, Some(P1));
    hit_the_monarch(&mut runner, attacker);
    assert_eq!(runner.state().stack[0].controller, P1);

    become_monarch_with_throne(&mut runner, P2, throne);
    assert_eq!(runner.state().stack[0].controller, P1);
    resolve_the_last_trigger(&mut runner);
    assert_eq!(runner.state().monarch, Some(P0));
}

/// CR 603.3b: two creatures make two triggers, and the damaged monarch, who
/// controls both, orders them. The first one named goes on the stack first.
#[test]
fn the_damaged_monarch_orders_two_combat_damage_triggers() {
    let mut scenario = at_main(3);
    let first = scenario.add_vanilla(P0, 2, 2);
    let second = scenario.add_vanilla(P0, 3, 3);
    let mut runner = build(scenario, Some(P1));
    declare_attack(&mut runner, &[first, second], AttackTarget::Player(P1));
    pass_until(&mut runner, "the ordering prompt", |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
        panic!("unexpected prompt {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1);
    let sources: Vec<_> = triggers.iter().map(|trigger| trigger.source_id).collect();
    assert_eq!(sources, vec![first, second]);
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .expect("P1 orders the triggers");
    let stacked: Vec<_> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(stacked, vec![second, first]);
    pass_until(&mut runner, "an empty stack", |state| {
        state.stack.is_empty()
    });
    assert_eq!(runner.state().monarch, Some(P0));
}

/// CR 608.2h: "its controller" is the creature's controller as the trigger
/// resolves, so a player who takes the creature in response becomes the monarch.
#[test]
fn a_new_controller_of_the_attacker_becomes_the_monarch() {
    let mut scenario = at_main(3);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    for _ in 0..4 {
        scenario.add_basic_land(P2, ManaColor::Blue);
    }
    let ray = scenario
        .add_spell_to_hand_from_oracle(P2, "Ray of Command", true, RAY_OF_COMMAND)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let mut runner = build(scenario, Some(P1));
    hit_the_monarch(&mut runner, attacker);
    pass_priority_to(&mut runner, P2);
    runner.cast(ray).target_object(attacker).commit();
    pass_until(&mut runner, "Ray of Command's resolution", |state| {
        state.stack.len() == 1
    });
    assert_eq!(runner.state().objects[&attacker].controller, P2);
    assert_eq!(runner.state().monarch, Some(P1));
    resolve_the_last_trigger(&mut runner);
    assert_eq!(runner.state().monarch, Some(P2));
}

/// CR 726.2: "Whenever a creature deals combat damage to the monarch" includes a
/// creature the monarch controls. Mirror Strike turns P0's attacker on P0, and P1
/// takes it with Turn Against before the trigger resolves (CR 608.2h).
#[test]
fn the_monarchs_own_creature_triggers_and_its_new_controller_becomes_the_monarch() {
    let mut scenario = at_main(2);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    scenario.add_vanilla(P1, 1, 1);
    for (color, lands) in [(ManaColor::White, 4), (ManaColor::Red, 5)] {
        for _ in 0..lands {
            scenario.add_basic_land(P1, color);
        }
    }
    let mirror_strike = scenario
        .add_spell_to_hand_from_oracle(P1, "Mirror Strike", true, MIRROR_STRIKE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 3,
        })
        .id();
    let turn_against = scenario
        .add_spell_to_hand_from_oracle(P1, "Turn Against", true, TURN_AGAINST)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 4,
        })
        .id();
    let mut runner = build(scenario, Some(P0));
    let life = [runner.life(P0), runner.life(P1)];
    attack_to_blocks(&mut runner, &[attacker], AttackTarget::Player(P1));
    runner.declare_blockers(&[]).expect("P1 does not block");
    pass_priority_to(&mut runner, P1);
    runner.cast(mirror_strike).target_object(attacker).commit();
    pass_until(&mut runner, "Mirror Strike's resolution", |state| {
        state.stack.is_empty()
    });
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);

    pass_until(&mut runner, "the combat damage trigger", |state| {
        !state.stack.is_empty() || state.phase == Phase::EndCombat
    });
    assert_eq!(
        [runner.life(P0), runner.life(P1)],
        [life[0] - 2, life[1]],
        "the monarch's own creature damaged the monarch"
    );
    assert_eq!(runner.state().stack.len(), 1, "the monarch trigger");
    assert_eq!(runner.state().stack[0].source_id, attacker);
    assert_eq!(runner.state().stack[0].controller, P0);

    pass_priority_to(&mut runner, P1);
    runner.cast(turn_against).target_object(attacker).commit();
    pass_until(&mut runner, "Turn Against's resolution", |state| {
        state.stack.len() == 1
    });
    assert_eq!(runner.state().objects[&attacker].controller, P1);
    assert_eq!(runner.state().monarch, Some(P0));
    resolve_the_last_trigger(&mut runner);
    assert_eq!(runner.state().monarch, Some(P1));
}

/// P0 has just become the monarch and `lich` triggered: P0 targets P1, who
/// sacrifices `victim`.
fn resolve_the_lich_trigger(runner: &mut GameRunner, lich: ObjectId, victim: ObjectId) {
    assert_eq!(runner.state().monarch, Some(P0));
    let WaitingFor::TriggerTargetSelection { player, .. } = &runner.state().waiting_for else {
        panic!("unexpected prompt {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 targets P1");
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.source_id),
        Some(lich)
    );
    pass_until(runner, "P1's sacrifice", |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let WaitingFor::EffectZoneChoice {
        player,
        effect_kind: EffectKind::Sacrifice,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("unexpected prompt {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1);
    runner
        .act(GameAction::SelectCards {
            cards: vec![victim],
        })
        .expect("P1 sacrifices the creature");
}

/// Everything has resolved, no choice is open, and P1 sacrificed `victim` alone.
fn assert_only_sacrifice(state: &GameState, victim: ObjectId, survivor: ObjectId) {
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    let graveyard: Vec<_> = state.players[1].graveyard.iter().copied().collect();
    assert_eq!(graveyard, vec![victim]);
    assert!(state.battlefield.contains(&survivor));
    assert_eq!(state.monarch, Some(P0));
}

/// The Custodi Lich ruling of 2016-08-23: "Abilities that trigger
/// whenever you “become the monarch” trigger only if you aren't already the
/// monarch." P0 becomes the monarch as the Lich enters, and is told to again as
/// the Admiral enters.
#[test]
fn a_monarch_does_not_become_the_monarch_again_as_the_admiral_enters() {
    let mut scenario = at_main(2);
    for (color, lands) in [(ManaColor::Black, 5), (ManaColor::Blue, 4)] {
        for _ in 0..lands {
            scenario.add_basic_land(P0, color);
        }
    }
    let lich = scenario
        .add_creature_to_hand_from_oracle(P0, "Custodi Lich", 4, 2, CUSTODI_LICH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 3,
        })
        .id();
    let admiral = scenario
        .add_creature_to_hand_from_oracle(P0, "Azure Fleet Admiral", 3, 3, ADMIRAL)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let victim = scenario.add_vanilla(P1, 1, 1);
    let survivor = scenario.add_vanilla(P1, 2, 2);
    let mut runner = build(scenario, None);

    runner.cast(lich).commit();
    pass_until(&mut runner, "the Lich's second trigger", |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    resolve_the_lich_trigger(&mut runner, lich, victim);
    assert_only_sacrifice(runner.state(), victim, survivor);

    runner.cast(admiral).commit();
    pass_until(&mut runner, "the Admiral's arrival", |state| {
        state.battlefield.contains(&admiral)
    });
    assert_eq!(runner.state().stack[0].source_id, admiral);
    resolve_the_last_trigger(&mut runner);
    assert_only_sacrifice(runner.state(), victim, survivor);
}

/// CR 726.2 and the Custodi Lich ruling of 2016-08-23: two of P0's creatures hit the monarch. The first trigger to resolve
/// makes P0 the monarch, and the second finds P0 already the monarch.
#[test]
fn two_hits_on_the_monarch_make_the_attacker_the_monarch_once() {
    let mut scenario = at_main(2);
    let lich = scenario
        .add_creature_from_oracle(P0, "Custodi Lich", 4, 2, CUSTODI_LICH)
        .id();
    let first = scenario.add_vanilla(P0, 2, 2);
    let second = scenario.add_vanilla(P0, 3, 3);
    let victim = scenario.add_vanilla(P1, 1, 1);
    let survivor = scenario.add_vanilla(P1, 2, 2);
    let mut runner = build(scenario, Some(P1));
    attack_to_blocks(&mut runner, &[first, second], AttackTarget::Player(P1));
    runner.declare_blockers(&[]).expect("P1 does not block");
    pass_until(&mut runner, "the ordering prompt", |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P1 orders the triggers");
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().monarch, Some(P1));

    pass_until(&mut runner, "the Lich's trigger", |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    resolve_the_lich_trigger(&mut runner, lich, victim);
    assert_eq!(runner.state().stack[0].source_id, first);
    resolve_the_last_trigger(&mut runner);
    assert_only_sacrifice(runner.state(), victim, survivor);
}

/// CR 608.2h: a creature that has left the battlefield answers with its last known
/// controller. P0 attacked with a creature P2 owns.
#[test]
fn the_last_controller_of_a_departed_attacker_becomes_the_monarch() {
    let mut scenario = at_main(3);
    let attacker = scenario
        .add_creature(P2, "Borrowed Bear", 2, 2)
        .controlled_by(P0)
        .id();
    scenario.add_basic_land(P2, ManaColor::Blue);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P2, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = build(scenario, Some(P1));
    hit_the_monarch(&mut runner, attacker);
    pass_priority_to(&mut runner, P2);
    runner.cast(unsummon).target_object(attacker).commit();
    pass_until(&mut runner, "Unsummon's resolution", |state| {
        state.stack.len() == 1
    });
    assert!(runner.state().players[2].hand.contains(&attacker));
    assert_eq!(runner.state().monarch, Some(P1));
    resolve_the_last_trigger(&mut runner);
    assert_eq!(runner.state().monarch, Some(P0));
}

/// CR 726.4 lets only a "player still in the game" become the monarch, so the
/// trigger does nothing once the attacker's controller has left. P2 is the
/// monarch by then, so neither P0 nor the trigger's controller may be crowned.
#[test]
fn a_departed_attacking_player_does_not_become_the_monarch() {
    let mut scenario = at_main(3);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let throne = throne(&mut scenario, P2);
    let mut runner = build(scenario, Some(P1));
    hit_the_monarch(&mut runner, attacker);
    become_monarch_with_throne(&mut runner, P2, throne);
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes");
    assert!(runner.state().players[0].is_eliminated);
    resolve_the_last_trigger(&mut runner);
    assert_eq!(runner.state().monarch, Some(P2));
}

/// CR 726.2 and the 2020-11-10 ruling: "If the triggered ability that causes the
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
