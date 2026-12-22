//! CR 800.4j + CR 805.4a: a turn whose active player leaves the game continues to its
//! completion. With no player of the active side left, nobody is granted priority in the departed
//! player's place where a pass completes the round; with a teammate left, that teammate is the
//! active player.

use engine::game::combat::AttackTarget;
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::effects::attach::attach_to_player;
use engine::game::engine::EngineError;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::trigger_index::reindex_object_triggers;
use engine::types::ability::{ChosenAttribute, Duration, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_state::{
    CombatDamageAssignmentMode, GameState, PendingCombatPhaseSkip, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::zones::Zone;
use engine::types::CounterType;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const WOUND_REFLECTION: &str = "At the beginning of each end step, each opponent loses life equal to the life they lost this turn. (Damage causes loss of life.)";
const RELENTLESS_ASSAULT: &str = "Untap all creatures that attacked this turn. After this main phase, there is an additional combat phase followed by an additional main phase.";
const MOMENT_OF_SILENCE: &str = "Target player skips their next combat phase this turn.";
const REVENANT_PATRIARCH: &str = "When this creature enters, if {W} was spent to cast it, target player skips their next combat phase.\nThis creature can't block.";
const DOOR_TO_NOTHINGNESS: &str = "This artifact enters tapped.\n{W}{W}{U}{U}{B}{B}{R}{R}{G}{G}, {T}, Sacrifice this artifact: Target player loses the game.";
const PARADOX_HAZE: &str = "Enchant player\nAt the beginning of enchanted player's first upkeep each turn, that player gets an additional upkeep step after this step.";
const TENUOUS_TRUCE: &str = "Enchant opponent\nAt the beginning of enchanted opponent's end step, you and that player each draw a card.\nWhen you attack enchanted opponent or a planeswalker they control or when they attack you or a planeswalker you control, sacrifice this Aura.";

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&t| ManaUnit::new(t, ObjectId(0), false, vec![]))
        .collect()
}

/// CR 805.5b: the holding team passes — every living member that has not yet passed (one seat in
/// an individual-turn format).
fn pass(runner: &mut GameRunner) {
    runner.pass_holding_team().expect("pass");
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    runner
        .act(GameAction::Concede { player_id: player })
        .expect("CR 104.3a: a player may concede at any time");
}

fn priority_seat(runner: &GameRunner) -> Option<PlayerId> {
    match runner.state().waiting_for {
        WaitingFor::Priority { player } => Some(player),
        _ => None,
    }
}

fn eliminated(state: &GameState, player: PlayerId) -> bool {
    state.players[player.0 as usize].is_eliminated
}

/// Four players, P0 active at its precombat main phase at 3 life.
fn free_for_all() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 3);
    for seat in 0..4u8 {
        scenario.with_library_top(PlayerId(seat), &["Filler A", "Filler B", "Filler C"]);
    }
    scenario
}

/// What passing at every priority prompt records while `keep_going` holds: each step entered,
/// in order, and the seat of each priority prompt.
struct Walk {
    steps: Vec<Phase>,
    priority_seats: Vec<PlayerId>,
}

fn walk(runner: &mut GameRunner, mut keep_going: impl FnMut(&GameState) -> bool) -> Walk {
    let mut walked = Walk {
        steps: Vec::new(),
        priority_seats: Vec::new(),
    };
    for _ in 0..300 {
        let state = runner.state();
        if !keep_going(state) {
            break;
        }
        if walked.steps.last() != Some(&state.phase) {
            walked.steps.push(state.phase);
        }
        let Some(seat) = priority_seat(runner) else {
            break;
        };
        walked.priority_seats.push(seat);
        pass(runner);
    }
    walked
}

/// CR 800.4j + CR 117.4: once the active player has left, a pass that would hand it priority
/// resolves the top object, and then ends the step.
#[test]
fn a_departed_active_players_priority_resolves_then_ends_the_step() {
    let db = shared_card_db().expect("card db");
    let mut scenario = free_for_all();
    let opt = scenario.add_real_card(P1, "Opt", Zone::Hand, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(P1, mana(&[ManaType::Blue, ManaType::Red]));
    let mut runner = scenario.build();

    pass(&mut runner);
    runner.cast(opt).commit();
    runner.cast(bolt).target_player(P0).commit();
    for _ in 0..4 {
        pass(&mut runner);
    }
    assert!(eliminated(runner.state(), P0));
    assert_eq!(priority_seat(&runner), Some(P1));
    assert_eq!(runner.stack_names(), ["Opt"]);

    for _ in 0..3 {
        pass(&mut runner);
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ScryChoice { player: P1, .. }
    ));
    let hand = runner.state().players[1].hand.len();
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("scry");
    assert_eq!(priority_seat(&runner), Some(P1));
    assert_eq!(runner.state().players[1].hand.len(), hand + 1);

    for _ in 0..3 {
        pass(&mut runner);
    }
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(priority_seat(&runner), Some(P1));
}

/// CR 800.4a + CR 117.4: a player who passed and then left is not among the players who pass
/// in succession.
#[test]
fn a_departed_players_pass_does_not_complete_the_round() {
    let mut runner = free_for_all().build();
    pass(&mut runner);
    pass(&mut runner);
    concede(&mut runner, P0);
    pass(&mut runner);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(priority_seat(&runner), Some(P3));
    pass(&mut runner);
    assert_ne!(runner.state().phase, Phase::PreCombatMain);
}

/// An Archenemy game with P1, of the archenemy's opponents' team, active at its precombat main
/// phase with priority.
fn archenemy(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.turn_number = 2;
    state.active_player = P1;
    state.phase = Phase::PreCombatMain;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    state.priority_passes.clear();
    runner
}

fn archenemy_board() -> GameScenario {
    GameScenario::new_with_format(FormatConfig::archenemy(), 4, 7)
}

/// CR 805.5b: a team's pass stays the team's when the player who made it leaves and a teammate
/// remains. The team passes only once every living member has, so each hero's pass is recorded.
#[test]
fn a_team_keeps_its_pass_when_its_representative_leaves() {
    let mut runner = archenemy(archenemy_board());
    pass(&mut runner);
    assert_eq!(priority_seat(&runner), Some(P0));
    assert_eq!(
        runner
            .state()
            .priority_passes
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [P1, P2, P3]
    );
    concede(&mut runner, P1);
    pass(&mut runner);
    assert_ne!(runner.state().phase, Phase::PreCombatMain);
}

fn passes(runner: &GameRunner) -> Vec<PlayerId> {
    runner.state().priority_passes.iter().copied().collect()
}

/// An Archenemy game where the heroes (P1, P2, P3) are the active team. The archenemy (P0)
/// has cast Lightning Bolt at `bolt_target` and passed, so the heroes hold priority (P1, their
/// representative) with the Bolt on the stack. P2 holds Counterspell with {U}{U}.
fn bolt_awaiting_the_heroes(bolt_target: PlayerId) -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().expect("card db");
    let mut scenario = archenemy_board();
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red]));
    let counterspell = scenario.add_real_card(P2, "Counterspell", Zone::Hand, db);
    scenario.with_mana_pool(P2, mana(&[ManaType::Blue, ManaType::Blue]));
    let mut runner = archenemy(scenario);

    // The heroes pass.
    pass(&mut runner);
    assert_eq!(priority_seat(&runner), Some(P0));
    // P0 casts the Bolt; CR 117.3c: the caster receives priority afterward.
    runner.cast(bolt).target_player(bolt_target).commit();
    assert_eq!(priority_seat(&runner), Some(P0));
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    // P0's whole team passes.
    pass(&mut runner);
    assert_eq!(priority_seat(&runner), Some(P1));
    assert_eq!(passes(&runner), [P0]);
    (runner, bolt, counterspell)
}

/// CR 104.3a + CR 800.4a + CR 805.5b: the representative's departure drops only its own pass
/// record. P2 stays unpassed and can still answer the Bolt after P3 passes.
#[test]
fn a_departed_heros_pass_is_not_given_to_an_unpassed_teammate() {
    let (mut runner, bolt, counterspell) = bolt_awaiting_the_heroes(P2);
    let p2_life = runner.state().players[2].life;

    // P1 passes alone.
    engine::game::engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("P1 passes alone");
    // Reach guard: a partial team pass with the Bolt still on the stack.
    assert_eq!(passes(&runner), [P0, P1]);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    concede(&mut runner, P1);

    // Revert-failing: P1's record is gone and P2 is NOT passed.
    assert_eq!(passes(&runner), [P0]);
    // The dead holder is re-seated to a surviving hero.
    assert!(
        matches!(priority_seat(&runner), Some(P2 | P3)),
        "priority must re-seat to a surviving hero, got {:?}",
        runner.state().waiting_for
    );

    // A teammate's pass is accepted on the team's window.
    engine::game::engine::apply(runner.state_mut(), P3, GameAction::PassPriority)
        .expect("P3 passes on the team's window");

    // Revert-failing: the round is NOT complete — the Bolt still waits and P2 holds.
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(passes(&runner), [P0, P3]);
    assert_eq!(priority_seat(&runner), Some(P2));

    // Positive: P2 answers with Counterspell.
    runner.cast(counterspell).target_object(bolt).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Counterspell"]);

    // Drain the stack.
    for _ in 0..6 {
        if runner.state().stack.is_empty() {
            break;
        }
        pass(&mut runner);
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[2].life, p2_life);
}

/// CR 800.4a + CR 805.5b: a non-representative teammate's departure never passes the
/// representative. P1 stays unpassed, and its own later pass completes the round.
#[test]
fn a_departed_teammates_pass_is_not_given_to_its_representative() {
    let (mut runner, _bolt, _counterspell) = bolt_awaiting_the_heroes(P3);
    let p3_life = runner.state().players[3].life;

    // A teammate passes while P1 holds.
    engine::game::engine::apply(runner.state_mut(), P2, GameAction::PassPriority)
        .expect("P2 passes while P1 holds");
    // Reach guard.
    assert_eq!(passes(&runner), [P0, P2]);
    assert_eq!(priority_seat(&runner), Some(P1));

    concede(&mut runner, P2);

    // Revert-failing: P2's record is gone and P1 is NOT passed.
    assert_eq!(passes(&runner), [P0]);
    // The holder is alive, so there is no re-seat.
    assert_eq!(priority_seat(&runner), Some(P1));

    engine::game::engine::apply(runner.state_mut(), P3, GameAction::PassPriority)
        .expect("P3 passes on the team's window");

    // Revert-failing: the Bolt still waits and P1 holds.
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(passes(&runner), [P0, P3]);
    assert_eq!(priority_seat(&runner), Some(P1));

    // Positive: P1's own pass completes the round — the Bolt resolves.
    engine::game::engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("P1 passes");
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().players[3].life, p3_life - 3);
}

/// CR 805.4a + CR 805.8: "skips their next combat phase" recorded for one member of the active
/// team (Blinding Angel's trigger) is the team's after its engine active player leaves.
#[test]
fn a_team_skips_its_combat_after_its_active_player_leaves() {
    for leaves in [false, true] {
        let mut runner = archenemy(archenemy_board());
        runner
            .state_mut()
            .pending_combat_phase_skips
            .push(PendingCombatPhaseSkip {
                player: P2,
                duration: None,
            });
        if leaves {
            concede(&mut runner, P1);
        }
        walk(&mut runner, |state| state.phase == Phase::PreCombatMain);
        assert_eq!(
            runner.state().phase,
            Phase::PostCombatMain,
            "leaves={leaves}"
        );
        assert!(runner.state().pending_combat_phase_skips.is_empty());
    }
}

/// CR 800.4j + CR 603.2b: the departed active player's turn reaches its end step, and an "at
/// the beginning of each end step" trigger (Wound Reflection) resolves in it.
#[test]
fn a_departed_active_players_turn_reaches_its_end_step() {
    let db = shared_card_db().expect("card db");
    let mut scenario = free_for_all();
    scenario.add_enchantment_from_oracle(P1, "Wound Reflection", WOUND_REFLECTION);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let second = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(P1, mana(&[ManaType::Red, ManaType::Red]));
    let mut runner = scenario.build();

    pass(&mut runner);
    runner.cast(bolt).target_player(P0).commit();
    for _ in 0..4 {
        pass(&mut runner);
    }
    assert!(eliminated(runner.state(), P0));
    runner.cast(second).target_player(P2).commit();
    for _ in 0..3 {
        pass(&mut runner);
    }
    assert_eq!(runner.state().players[2].life, 17);

    let mut at_trigger = None;
    let walked = walk(&mut runner, |state| {
        if state.phase == Phase::End && !state.stack.is_empty() {
            at_trigger.get_or_insert(state.players[2].life);
        }
        state.active_player == P0
    });
    assert_eq!(
        walked.steps,
        [
            Phase::PreCombatMain,
            Phase::BeginCombat,
            Phase::EndCombat,
            Phase::PostCombatMain,
            Phase::End
        ]
    );
    assert_eq!(at_trigger, Some(17));
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().players[2].life, 14);
    assert!(!walked.priority_seats.contains(&P0));
}

/// CR 800.4j + CR 500.8: the phases a resolved spell (Relentless Assault) added to the turn run
/// after its active player leaves.
#[test]
fn a_departed_active_players_turn_runs_its_added_phases() {
    for leaves in [false, true] {
        let mut scenario = GameScenario::new_n_player(4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for seat in 0..4u8 {
            scenario.with_library_top(PlayerId(seat), &["Filler A", "Filler B", "Filler C"]);
        }
        let assault = scenario
            .add_spell_to_hand_from_oracle(P0, "Relentless Assault", false, RELENTLESS_ASSAULT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red, ManaCostShard::Red],
                generic: 2,
            })
            .id();
        scenario.with_mana_pool(P0, mana(&[ManaType::Red; 4]));
        let mut runner = scenario.build();
        runner.cast(assault).commit();
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);
        for _ in 0..4 {
            pass(&mut runner);
        }
        if leaves {
            concede(&mut runner, P0);
        }
        let walked = walk(&mut runner, |state| state.active_player == P0);
        assert_eq!(
            walked.steps,
            [
                Phase::PreCombatMain,
                Phase::BeginCombat,
                Phase::EndCombat,
                Phase::PostCombatMain,
                Phase::BeginCombat,
                Phase::EndCombat,
                Phase::PostCombatMain,
                Phase::End
            ],
            "leaves={leaves}"
        );
        assert_eq!(
            (runner.state().active_player, runner.state().phase),
            (P1, Phase::Upkeep)
        );
    }
}

/// CR 800.4j + CR 616.1 + CR 500.8: when the active player leaves with its choice between the
/// skips of the combat phase an added phase begins with unanswered, that combat begins and the
/// added phases run in order.
#[test]
fn a_departed_active_players_unanswered_skip_choice_keeps_its_added_phases_in_order() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..4u8 {
        scenario.with_library_top(PlayerId(seat), &["Filler A", "Filler B", "Filler C"]);
    }
    let patriarch = scenario
        .add_creature_to_hand_from_oracle(P0, "Revenant Patriarch", 4, 3, REVENANT_PATRIARCH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 4,
        })
        .id();
    let moment = scenario
        .add_spell_to_hand_from_oracle(P0, "Moment of Silence", true, MOMENT_OF_SILENCE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .id();
    let assault = scenario
        .add_spell_to_hand_from_oracle(P0, "Relentless Assault", false, RELENTLESS_ASSAULT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();
    let cast = |runner: &mut GameRunner, spell: ObjectId, pool: &[ManaType]| {
        for unit in mana(pool) {
            runner.state_mut().players[0].mana_pool.add(unit);
        }
        runner.cast(spell).target_player(P0).resolve();
    };
    cast(
        &mut runner,
        patriarch,
        &[
            ManaType::White,
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
        ],
    );
    cast(&mut runner, moment, &[ManaType::White]);
    cast(&mut runner, assault, &[ManaType::Red; 4]);
    assert_eq!(runner.state().pending_combat_phase_skips.len(), 2);

    for _ in 0..4 {
        pass(&mut runner);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    let mut steps = vec![runner.state().phase];
    concede(&mut runner, P0);
    steps.extend(walk(&mut runner, |state| state.active_player == P0).steps);
    steps.dedup();
    assert_eq!(
        steps,
        [
            Phase::PreCombatMain,
            Phase::BeginCombat,
            Phase::EndCombat,
            Phase::PostCombatMain,
            Phase::BeginCombat,
            Phase::EndCombat,
            Phase::PostCombatMain,
            Phase::End
        ]
    );
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P1, Phase::Upkeep)
    );
}

/// CR 805.4a + CR 805.8 + CR 616.1: when the engine's active player leaves a shared-team turn
/// with its choice between the team's combat skips unanswered, the teammate now active makes it.
#[test]
fn a_remaining_teammate_makes_the_departed_players_skip_choice() {
    let mut runner = archenemy(archenemy_board());
    // The skips Blinding Angel's trigger and Moment of Silence record for P2.
    for duration in [None, Some(Duration::UntilEndOfTurn)] {
        runner
            .state_mut()
            .pending_combat_phase_skips
            .push(PendingCombatPhaseSkip {
                player: P2,
                duration,
            });
    }
    while priority_seat(&runner).is_some() {
        pass(&mut runner);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    concede(&mut runner, P1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P2, .. }
    ));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("CR 616.1: the affected player chooses");
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert_eq!(runner.state().pending_combat_phase_skips.len(), 1);
}

/// CR 805.4a + CR 805.9 + CR 508.1: when the engine's active player leaves a shared-team turn
/// and a teammate remains, the teammate is the active player and declares the team's attack.
#[test]
fn a_remaining_teammate_is_the_active_player() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = archenemy_board();
        let p2_bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
        let p1_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = archenemy(scenario);
        if leaves {
            concede(&mut runner, P1);
            assert!(eliminated(runner.state(), P1));
            assert_eq!(runner.state().active_player, P2);
        }
        let declarer = if leaves { P2 } else { P1 };
        for _ in 0..50 {
            if priority_seat(&runner).is_none() {
                break;
            }
            assert_eq!(runner.state().active_player, declarer);
            pass(&mut runner);
        }
        let WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("{:?}", runner.state().waiting_for);
        };
        assert_eq!(player, declarer, "leaves={leaves}");
        let mut expected = if leaves {
            vec![p2_bears]
        } else {
            vec![p2_bears, p1_bears]
        };
        let mut valid = valid_attacker_ids;
        expected.sort_unstable();
        valid.sort_unstable();
        assert_eq!(valid, expected);

        let declaration = GameAction::DeclareAttackers {
            attacks: vec![(p2_bears, AttackTarget::Player(P0))],
            bands: vec![],
        };
        if leaves {
            let mut clone = runner.state().clone();
            assert!(matches!(
                engine::game::engine::apply(&mut clone, P1, declaration.clone()),
                Err(EngineError::WrongPlayer)
            ));
        }
        engine::game::engine::apply(runner.state_mut(), declarer, declaration)
            .expect("the active player declares");
        // CR 805.10b: the declarer's share may be partial, so teammates are
        // prompted in turn — stage empty shares until the merged declaration
        // commits and combat proceeds.
        for _ in 0..16 {
            if !matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ) {
                break;
            }
            runner
                .declare_attackers(&[])
                .expect("teammate stages an empty share");
        }
        walk(&mut runner, |state| state.turn_number == 2);
        assert_eq!(runner.state().players[0].life, 38);
        assert_eq!(
            (runner.state().turn_number, runner.state().active_player),
            (3, P0)
        );
    }
}

/// CR 805.4a + CR 805.9 in a two-Horde game: when the active Horde seat leaves (Door to
/// Nothingness) and the other remains, that seat is the active player and declares the Horde's
/// attack, and the turn hands over to the survivors.
#[test]
fn the_remaining_horde_seat_is_the_active_player() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = GameScenario::new_with_format(
            FormatConfig::horde(ChallengeDeck::LotrTwoTowersHorde.default_ruleset()),
            4,
            42,
        );
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let door = scenario
            .add_artifact_from_oracle(P2, "Door to Nothingness", DOOR_TO_NOTHINGNESS)
            .id();
        use ManaType::{Black, Blue, Green, Red, White};
        scenario.with_mana_pool(
            P2,
            mana(&[
                White, White, Blue, Blue, Black, Black, Red, Red, Green, Green,
            ]),
        );
        let mut runner = scenario.build();
        assert_eq!(runner.state().horde_seats, [P0, P1]);
        {
            let state = runner.state_mut();
            state.turn_number = 3;
            state.active_player = P0;
            state.phase = Phase::PreCombatMain;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
            state.priority_passes.clear();
        }
        pass(&mut runner);
        assert_eq!(priority_seat(&runner), Some(P2));
        if leaves {
            runner.activate(door, 0).target_player(P0).resolve();
            assert_eq!(runner.state().players[2].mana_pool.total(), 0);
            assert!(!runner.state().battlefield.contains(&door));
            assert!(eliminated(runner.state(), P0));
            assert!(!eliminated(runner.state(), P1));
            assert_eq!(runner.state().active_player, P1);
        }
        let declarer = if leaves { P1 } else { P0 };
        let mut prompted = Vec::new();
        let mut declared = None;
        for _ in 0..400 {
            if runner.state().turn_number != 3 {
                break;
            }
            let waiting_for = runner.state().waiting_for.clone();
            prompted.extend(waiting_for.acting_player());
            match waiting_for {
                WaitingFor::Priority { .. } => pass(&mut runner),
                WaitingFor::DeclareAttackers {
                    player,
                    valid_attacker_ids,
                    ..
                } => {
                    // CR 805.10b: each living teammate stages a share, so the
                    // prompt visits every declarer; record only the first —
                    // whose seat declares first and what is eligible then.
                    if declared.is_none() {
                        declared = Some((player, valid_attacker_ids));
                    }
                    runner
                        .act(GameAction::DeclareAttackers {
                            attacks: vec![],
                            bands: vec![],
                        })
                        .expect("no attackers");
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(declared, Some((declarer, vec![bears])), "leaves={leaves}");
        if leaves {
            assert!(!prompted.contains(&P0));
        }
        assert_eq!(
            (runner.state().turn_number, runner.state().active_player),
            (4, P2)
        );
    }
}

fn pass_to_prompt(runner: &mut GameRunner) {
    while priority_seat(runner).is_some() {
        pass(runner);
    }
}

fn declare_attacks(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, PlayerId)],
    bands: Vec<Vec<ObjectId>>,
) {
    runner
        .act(GameAction::DeclareAttackers {
            attacks: attacks
                .iter()
                .map(|&(attacker, defender)| (attacker, AttackTarget::Player(defender)))
                .collect(),
            bands,
        })
        .expect("CR 508.1a: the active player declares attackers");
}

fn declare_blocks(runner: &mut GameRunner, assignments: Vec<(ObjectId, ObjectId)>) {
    runner
        .act(GameAction::DeclareBlockers { assignments })
        .expect("CR 509.1a: the defending player declares blockers");
}

fn assign_combat_damage(runner: &mut GameRunner, assignments: Vec<(ObjectId, u32)>) {
    runner
        .act(GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments,
            trample_damage: 0,
            controller_damage: 0,
        })
        .expect("CR 510.1c: the attacker's controller divides its damage");
}

/// CR 805.10b: when the engine's active player leaves at the team's declare-attackers prompt,
/// the teammate now active declares the team's attack.
#[test]
fn a_remaining_teammate_declares_the_attack_left_open_by_its_active_player() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = archenemy_board();
        let p2_bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
        let p1_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = archenemy(scenario);
        pass_to_prompt(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P1, .. }
        ));
        if leaves {
            concede(&mut runner, P1);
        }
        let WaitingFor::DeclareAttackers {
            player,
            mut valid_attacker_ids,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("leaves={leaves}: {:?}", runner.state().waiting_for);
        };
        assert_eq!(player, if leaves { P2 } else { P1 });
        let mut attackers = if leaves {
            vec![p2_bears]
        } else {
            vec![p2_bears, p1_bears]
        };
        valid_attacker_ids.sort_unstable();
        attackers.sort_unstable();
        assert_eq!(valid_attacker_ids, attackers);
        let attacks: Vec<_> = attackers.iter().map(|&a| (a, P0)).collect();
        declare_attacks(&mut runner, &attacks, vec![]);
        walk(&mut runner, |state| state.turn_number == 2);
        assert_eq!(runner.state().players[0].life, if leaves { 38 } else { 36 });
    }
}

/// CR 509.1 + CR 805.10d: when a defending player leaves at its declare-blockers prompt, its
/// teammate still declares its blocks.
#[test]
fn a_remaining_defender_declares_blockers_after_a_defender_leaves_at_its_prompt() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = archenemy_board();
        let at_p1 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let at_p2 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let blocker = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.turn_number = 3;
            state.active_player = P0;
            state.phase = Phase::PreCombatMain;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
            state.priority_passes.clear();
        }
        pass_to_prompt(&mut runner);
        declare_attacks(&mut runner, &[(at_p1, P1), (at_p2, P2)], vec![]);
        pass_to_prompt(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        ));
        if leaves {
            concede(&mut runner, P1);
        } else {
            declare_blocks(&mut runner, vec![]);
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { player: P2, .. }
            ),
            "leaves={leaves}: {:?}",
            runner.state().waiting_for
        );
        declare_blocks(&mut runner, vec![(blocker, at_p2)]);
        walk(&mut runner, |state| state.turn_number == 3);
        assert_eq!(runner.state().players[2].life, 20);
        assert!(!runner.state().battlefield.contains(&at_p2));
    }
}

/// CR 509.1 + CR 509.2a + CR 117.3a: when the last defending player leaves at its declare-blockers
/// prompt, the step's declaration completes: Giant Badger's ("Whenever this creature blocks, it
/// gets +2/+2 until end of turn.") block trigger goes on the stack and the active player, not the
/// next seat, receives priority.
#[test]
fn the_active_player_receives_priority_after_the_last_defender_leaves_at_its_prompt() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = free_for_all();
        let at_p1 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let at_p2 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let badger = scenario.add_real_card(P1, "Giant Badger", Zone::Battlefield, db);
        scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().turn_number = 3;
        pass_to_prompt(&mut runner);
        declare_attacks(&mut runner, &[(at_p1, P1), (at_p2, P2)], vec![]);
        pass_to_prompt(&mut runner);
        declare_blocks(&mut runner, vec![(badger, at_p1)]);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { player: P2, .. }
            ),
            "reach: P2 is the last defender to declare: {:?}",
            runner.state().waiting_for
        );
        if leaves {
            concede(&mut runner, P2);
        } else {
            declare_blocks(&mut runner, vec![]);
        }
        assert_eq!(
            (priority_seat(&runner), runner.stack_names()),
            (Some(P0), vec!["Giant Badger".to_string()]),
            "leaves={leaves}"
        );
    }
}

/// CR 510.1c + CR 510.2 + CR 805.10f: when the active player leaves while dividing its
/// attacker's combat damage, its teammate divides its own attacker's damage before any is dealt.
#[test]
fn a_remaining_teammate_assigns_combat_damage_after_its_active_player_leaves_mid_assignment() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = archenemy_board();
        let p1_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let p2_bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
        let blockers: Vec<_> = (0..4)
            .map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db))
            .collect();
        let mut runner = archenemy(scenario);
        pass_to_prompt(&mut runner);
        declare_attacks(&mut runner, &[(p1_bears, P0), (p2_bears, P0)], vec![]);
        pass_to_prompt(&mut runner);
        declare_blocks(
            &mut runner,
            vec![
                (blockers[0], p1_bears),
                (blockers[1], p1_bears),
                (blockers[2], p2_bears),
                (blockers[3], p2_bears),
            ],
        );
        pass_to_prompt(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::AssignCombatDamage { player: P1, attacker_id, .. } if attacker_id == p1_bears
        ));
        if leaves {
            concede(&mut runner, P1);
        } else {
            assign_combat_damage(&mut runner, vec![(blockers[0], 2)]);
        }
        let WaitingFor::AssignCombatDamage {
            player,
            attacker_id,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("leaves={leaves}: {:?}", runner.state().waiting_for);
        };
        assert_eq!((player, attacker_id), (P2, p2_bears));
        assign_combat_damage(&mut runner, vec![(blockers[2], 2)]);
        let battlefield = &runner.state().battlefield;
        assert!(!battlefield.contains(&blockers[2]) && battlefield.contains(&blockers[3]));
        assert!(!battlefield.contains(&p2_bears));
    }
}

/// CR 702.22k + CR 805.4a: when the active player leaves while dividing a blocker's damage
/// among a band, the teammate now active divides it.
#[test]
fn a_remaining_teammate_divides_blocker_damage_after_its_active_player_leaves_mid_division() {
    for leaves in [false, true] {
        let db = shared_card_db().expect("card db");
        let mut scenario = archenemy_board();
        let wolves = scenario.add_real_card(P2, "Timber Wolves", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
        let blocker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let mut runner = archenemy(scenario);
        pass_to_prompt(&mut runner);
        declare_attacks(
            &mut runner,
            &[(wolves, P0), (bears, P0)],
            vec![vec![wolves, bears]],
        );
        pass_to_prompt(&mut runner);
        declare_blocks(&mut runner, vec![(blocker, wolves)]);
        pass_to_prompt(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::AssignBlockerDamage { player: P1, .. }
        ));
        if leaves {
            concede(&mut runner, P1);
        }
        let WaitingFor::AssignBlockerDamage {
            player, blocker_id, ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("leaves={leaves}: {:?}", runner.state().waiting_for);
        };
        assert_eq!(
            (player, blocker_id),
            (if leaves { P2 } else { P1 }, blocker)
        );
        runner
            .act(GameAction::AssignBlockerDamage {
                assignments: vec![(wolves, 2)],
            })
            .expect("CR 702.22k: the active player divides the blocker's damage");
        let battlefield = &runner.state().battlefield;
        assert!(!battlefield.contains(&wolves) && battlefield.contains(&bears));
        assert!(!battlefield.contains(&blocker));
    }
}

/// Four players, P0 active at its precombat main phase with Legion Warboss and P2 with {R}
/// floating, held as the main phase ends on the first of `choosers`' orders of Omnath, Locus of
/// Mana and Horizon Stone, each chooser controlling both with {G}{G} floating.
fn held_on_mana_order(choosers: &[PlayerId]) -> GameRunner {
    let db = shared_card_db().expect("card db");
    let mut scenario = free_for_all();
    scenario.add_real_card(P0, "Legion Warboss", Zone::Battlefield, db);
    for &chooser in choosers {
        scenario.add_real_card(chooser, "Omnath, Locus of Mana", Zone::Battlefield, db);
        scenario.add_real_card(chooser, "Horizon Stone", Zone::Battlefield, db);
        scenario.with_mana_pool(chooser, mana(&[ManaType::Green, ManaType::Green]));
    }
    scenario.with_mana_pool(P2, mana(&[ManaType::Red]));
    let mut runner = scenario.build();
    pass_to_prompt(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player, .. } if player == choosers[0]
    ));
    runner
}

/// The step the game rests in, who holds priority there, P2's unspent mana and the stack; then
/// the Goblins P0 controls once that stack has resolved.
fn first_priority_and_goblins(
    runner: &mut GameRunner,
) -> ((Phase, Option<PlayerId>, usize, Vec<String>), usize) {
    let state = runner.state();
    let first = (
        state.phase,
        priority_seat(runner),
        state.players[2].mana_pool.total(),
        runner.stack_names(),
    );
    for _ in 0..8 {
        if runner.state().stack.is_empty() || priority_seat(runner).is_none() {
            break;
        }
        pass(runner);
    }
    let state = runner.state();
    let goblins = state
        .battlefield
        .iter()
        .filter(|id| state.objects[*id].name == "Goblin" && state.objects[*id].controller == P0)
        .count();
    (first, goblins)
}

/// CR 500.5 + CR 117.3a + CR 800.4a: when a player leaves while ordering the replacements that
/// apply to their emptying mana, the other players' mana still empties as the main phase ends,
/// and Legion Warboss's beginning-of-combat trigger is put on the stack before the active player
/// receives priority.
#[test]
fn a_departed_players_unanswered_mana_order_still_begins_combat() {
    for leaves in [false, true] {
        let mut runner = held_on_mana_order(&[P1]);
        if leaves {
            concede(&mut runner, P1);
        } else {
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("CR 616.1: the affected player chooses");
        }
        assert_eq!(
            first_priority_and_goblins(&mut runner),
            (
                (
                    Phase::BeginCombat,
                    Some(P0),
                    0,
                    vec!["Legion Warboss".to_string()]
                ),
                1
            ),
            "leaves={leaves}"
        );
    }
}

/// CR 800.4j + CR 500.5: when the active player leaves while ordering its mana replacements, the
/// other players' mana still empties, and the next player in turn order receives priority in the
/// beginning of combat step.
#[test]
fn a_departed_active_players_unanswered_mana_order_still_empties_the_other_pools() {
    let mut runner = held_on_mana_order(&[P0]);
    concede(&mut runner, P0);
    assert_eq!(
        first_priority_and_goblins(&mut runner),
        ((Phase::BeginCombat, Some(P1), 0, Vec::new()), 0)
    );
}

/// CR 500.5 + CR 616.1 + CR 800.4a: when a player leaves while ordering their mana replacements
/// and a later player in turn order has their own to order, that player orders theirs, and combat
/// then begins with Legion Warboss's trigger before the active player receives priority.
#[test]
fn a_departed_players_unanswered_mana_order_passes_to_the_next_ordering_player() {
    let mut runner = held_on_mana_order(&[P1, P3]);
    concede(&mut runner, P1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P3, .. }
    ));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("CR 616.1: the affected player chooses");
    assert_eq!(
        first_priority_and_goblins(&mut runner),
        (
            (
                Phase::BeginCombat,
                Some(P0),
                0,
                vec!["Legion Warboss".to_string()]
            ),
            1
        )
    );
}

fn counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id].counters(Reader::Outside).values().sum()
}

/// What triggers while P0's turn runs to its end, answering every prompt: the names in the first
/// `OrderTriggers` prompt, and every source put on the stack in the end step.
fn end_step_triggers(runner: &mut GameRunner) -> (Vec<String>, Vec<String>) {
    let mut ordered = Vec::new();
    let mut stacked: Vec<String> = Vec::new();
    for _ in 0..300 {
        let state = runner.state();
        if state.active_player != P0 {
            break;
        }
        if state.phase == Phase::End {
            for entry in &state.stack {
                let name = &state.objects[&entry.source_id].name;
                if !stacked.contains(name) {
                    stacked.push(name.clone());
                }
            }
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => pass(runner),
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                if ordered.is_empty() {
                    ordered = triggers.iter().map(|t| t.source_name.clone()).collect();
                }
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("CR 603.3b: order the triggers");
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .choose_first_legal_target()
                    .expect("choose a trigger target");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            // CR 101.4 + CR 701.21a: Archfiend of Depravity's keep prompt, answered
            // within the engine's published bound.
            WaitingFor::KeepExactPermanentsChoice {
                eligible,
                required_count,
                ..
            } => {
                let kept: Vec<_> = eligible.iter().take(*required_count).copied().collect();
                runner
                    .act(GameAction::ChooseKeptPermanents { kept })
                    .expect("keep within the published bound");
            }
            other => panic!("unexpected prompt in P0's turn: {other:?}"),
        }
    }
    (ordered, stacked)
}

/// CR 603.2b + CR 102.1 + CR 800.4j: a step of a player's turn ("each opponent's end step",
/// "each player's end step") does not begin in a turn without an active player; an unscoped
/// "each end step" does.
#[test]
fn a_step_scoped_to_a_players_turn_does_not_begin_without_one() {
    let db = shared_card_db().expect("card db");
    for leaves in [false, true] {
        let mut scenario = free_for_all();
        scenario.add_real_card(P1, "Archfiend of Depravity", Zone::Battlefield, db);
        let luminarch = scenario.add_real_card(P1, "Luminarch Ascension", Zone::Battlefield, db);
        let cinderhorn = scenario.add_real_card(P3, "Charging Cinderhorn", Zone::Battlefield, db);
        scenario.add_real_card(P2, "Wound Reflection", Zone::Battlefield, db);
        scenario.add_vanilla(P0, 2, 2);
        scenario.add_vanilla(P0, 2, 2);
        scenario.add_vanilla(P0, 2, 2);
        let mut runner = scenario.build();
        if leaves {
            concede(&mut runner, P0);
        }
        let (ordered, stacked) = end_step_triggers(&mut runner);
        let state = runner.state();
        if leaves {
            assert!(ordered.is_empty(), "{ordered:?}");
            assert_eq!(stacked, ["Wound Reflection"]);
            assert_eq!(counters(state, cinderhorn), 0);
            assert_eq!(counters(state, luminarch), 0);
        } else {
            assert_eq!(ordered, ["Archfiend of Depravity", "Luminarch Ascension"]);
            for name in [
                "Archfiend of Depravity",
                "Luminarch Ascension",
                "Wound Reflection",
                "Charging Cinderhorn",
            ] {
                assert!(stacked.iter().any(|s| s == name), "{name}: {stacked:?}");
            }
            assert_eq!(counters(state, cinderhorn), 1);
            assert_eq!(counters(state, luminarch), 1);
        }
    }
}

/// CR 102.3 + CR 800.4j: a turn without an active player is no player's turn, so it is not an
/// opponent's turn for a casting restriction (Siren's Call), an activation restriction (Maddening
/// Imp), or a trigger condition (Alela, Cunning Conqueror; Glen Elendra Pranksters).
#[test]
fn no_card_reads_a_turn_without_an_active_player_as_an_opponents() {
    let db = shared_card_db().expect("card db");
    for leaves in [false, true] {
        let mut scenario = free_for_all();
        let imp = scenario.add_real_card(P1, "Maddening Imp", Zone::Battlefield, db);
        let sirens = scenario.add_real_card(P1, "Siren's Call", Zone::Hand, db);
        scenario.add_real_card(P1, "Alela, Cunning Conqueror", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Glen Elendra Pranksters", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        scenario.with_mana_pool(P1, mana(&[ManaType::Blue, ManaType::Red]));
        let mut runner = scenario.build();
        if leaves {
            concede(&mut runner, P0);
        } else {
            pass(&mut runner);
        }
        assert_eq!(priority_seat(&runner), Some(P1));
        assert_eq!(runner.state().phase, Phase::PreCombatMain);

        let actions = engine::ai_support::legal_actions(runner.state());
        let sirens_legal = actions
            .iter()
            .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == sirens));
        let imp_legal = actions.iter().any(
            |a| matches!(a, GameAction::ActivateAbility { source_id, .. } if *source_id == imp),
        );
        let imp_applies = engine::game::engine::apply(
            &mut runner.state().clone(),
            P1,
            GameAction::ActivateAbility {
                source_id: imp,
                ability_index: 0,
                payment_mode: Default::default(),
            },
        )
        .is_ok();
        assert_eq!(
            (sirens_legal, imp_legal, imp_applies),
            (!leaves, !leaves, !leaves)
        );

        let card_id = runner.state().objects[&bolt].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: bolt,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .expect("CR 601.2: P1 casts Lightning Bolt");
        let mut triggered = Vec::new();
        loop {
            match &runner.state().waiting_for {
                WaitingFor::TargetSelection { .. } => {
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(P2)),
                        })
                        .expect("CR 601.2c: Lightning Bolt targets P2");
                }
                WaitingFor::ManaPayment { .. } => pass(&mut runner),
                WaitingFor::OrderTriggers { triggers, .. } => {
                    triggered = triggers.iter().map(|t| t.source_name.clone()).collect();
                    let order = (0..triggers.len()).collect();
                    runner
                        .act(GameAction::OrderTriggers { order })
                        .expect("CR 603.3b: order the triggers");
                }
                WaitingFor::TriggerTargetSelection { .. } => {
                    runner
                        .choose_first_legal_target()
                        .expect("choose a trigger target");
                }
                WaitingFor::Priority { .. } => break,
                other => panic!("unexpected prompt casting Lightning Bolt: {other:?}"),
            }
        }
        triggered.sort();
        let stack = runner.stack_names();
        assert_eq!(stack.first().map(String::as_str), Some("Lightning Bolt"));
        if leaves {
            assert!(triggered.is_empty(), "{triggered:?}");
            assert_eq!(stack, ["Lightning Bolt"]);
        } else {
            assert_eq!(
                triggered,
                ["Alela, Cunning Conqueror", "Glen Elendra Pranksters"]
            );
            assert_eq!(stack.len(), 3, "{stack:?}");
        }
    }
}

/// CR 102.3 + CR 800.4j: an upkeep without an active player is not an opponent's upkeep, so
/// Festival ("Cast this spell only during an opponent's upkeep.") cannot be cast in it.
#[test]
fn festival_is_not_cast_in_an_upkeep_without_an_active_player() {
    let db = shared_card_db().expect("card db");
    for leaves in [false, true] {
        let mut scenario = free_for_all();
        scenario.at_phase(Phase::Upkeep);
        let festival = scenario.add_real_card(P1, "Festival", Zone::Hand, db);
        scenario.with_mana_pool(P1, mana(&[ManaType::White]));
        let mut runner = scenario.build();
        if leaves {
            concede(&mut runner, P0);
        } else {
            pass(&mut runner);
        }
        assert_eq!(priority_seat(&runner), Some(P1));
        assert_eq!(runner.state().phase, Phase::Upkeep);
        let castable = engine::ai_support::legal_actions(runner.state())
            .iter()
            .any(
                |a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == festival),
            );
        let card_id = runner.state().objects[&festival].card_id;
        let applies = engine::game::engine::apply(
            &mut runner.state().clone(),
            P1,
            GameAction::CastSpell {
                object_id: festival,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            },
        )
        .is_ok();
        assert_eq!((castable, applies), (!leaves, !leaves), "leaves={leaves}");
    }
}

/// CR 102.3 + CR 800.4j: on an upkeep without an active player no directional phase-stop scope
/// fires — the turn is no one's turn — while `AllTurns` still does. P1's `OpponentsTurns` stop
/// and P0's (eliminated) `OwnTurn` stop both fire on the live control and go quiet once P0
/// leaves (the bool API fired both departed: raw `active_player` still names P0).
/// The discriminating path is the public block below: stops delivered through `SetPhaseStops`,
/// read through the viewer recommendation; the direct block above stays as secondary pins.
#[test]
fn departed_active_player_upkeep_quiets_directional_phase_stops() {
    let db = shared_card_db().expect("card db");
    for leaves in [false, true] {
        let mut scenario = free_for_all();
        scenario.at_phase(Phase::Upkeep);
        let festival = scenario.add_real_card(P1, "Festival", Zone::Hand, db);
        scenario.with_mana_pool(P1, mana(&[ManaType::White]));
        let mut runner = scenario.build();
        if leaves {
            concede(&mut runner, P0);
        } else {
            pass(&mut runner);
        }
        assert_eq!(priority_seat(&runner), Some(P1));
        assert_eq!(runner.state().phase, Phase::Upkeep);

        // Three owners × three scopes on one board, plus the departed seat's own `OwnTurn` stop.
        let stop = |scope| PhaseStop {
            phase: Phase::Upkeep,
            scope,
        };
        runner
            .state_mut()
            .phase_stops
            .insert(P1, vec![stop(PhaseStopScope::OpponentsTurns)]);
        runner
            .state_mut()
            .phase_stops
            .insert(P2, vec![stop(PhaseStopScope::OwnTurn)]);
        runner
            .state_mut()
            .phase_stops
            .insert(P3, vec![stop(PhaseStopScope::AllTurns)]);
        runner
            .state_mut()
            .phase_stops
            .insert(P0, vec![stop(PhaseStopScope::OwnTurn)]);

        let state = runner.state();
        // Machinery reach-guard: the stop map is read on this phase.
        assert!(state.phase_stop_hit(P3), "leaves={leaves}");
        // First discriminator: P1's opponents'-turns stop fires on P0's live turn and quiets once
        // the turn has no active player.
        assert_eq!(state.phase_stop_hit(P1), !leaves, "leaves={leaves}");
        // P2's own-turn stop is quiet on both (never P2's turn): the multi-authority pin against
        // cross-seat bleed.
        assert!(!state.phase_stop_hit(P2), "leaves={leaves}");
        // Second discriminator: the departed seat's own stop fires on the live control and quiets
        // departed (pre-fix raw `active_player == P0` fired it).
        assert_eq!(state.phase_stop_hit(P0), !leaves, "leaves={leaves}");

        // Independent `is_opponents_turn` oracle: Festival is castable iff the upkeep has an
        // active player.
        let castable = engine::ai_support::legal_actions(runner.state())
            .iter()
            .any(
                |a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == festival),
            );
        let card_id = runner.state().objects[&festival].card_id;
        let applies = engine::game::engine::apply(
            &mut runner.state().clone(),
            P1,
            GameAction::CastSpell {
                object_id: festival,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            },
        )
        .is_ok();
        assert_eq!((castable, applies), (!leaves, !leaves), "leaves={leaves}");

        // Discriminating path: the same verdicts through the PUBLIC seams — stops
        // delivered through `SetPhaseStops`, read through the viewer recommendation
        // — on a Festival-free board (P1 empty-handed, so the stop is the only hold
        // source). Separate fresh runners per scope: no cross-scope bleed by
        // construction.
        for scope in [PhaseStopScope::OpponentsTurns, PhaseStopScope::AllTurns] {
            let mut scenario = free_for_all();
            scenario.at_phase(Phase::Upkeep);
            let mut runner = scenario.build();
            if leaves {
                concede(&mut runner, P0);
            } else {
                pass(&mut runner);
            }
            assert_eq!(priority_seat(&runner), Some(P1), "leaves={leaves}");
            assert_eq!(runner.state().phase, Phase::Upkeep, "leaves={leaves}");
            assert!(
                runner.state().stack.is_empty(),
                "leaves={leaves}: the stop rung needs an empty stack"
            );
            assert!(
                engine::game::turn_control::is_authorized_submitter(runner.state(), P1),
                "leaves={leaves}: P1 must pass the viewer gate"
            );
            engine::game::engine::apply(
                runner.state_mut(),
                P1,
                GameAction::SetPhaseStops {
                    stops: vec![PhaseStop {
                        phase: Phase::Upkeep,
                        scope,
                    }],
                },
            )
            .expect("public stop set is accepted");
            let (actions, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P1);
            let recommended =
                engine::ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions);
            // Opp holds on the live opponent's upkeep and releases after departure
            // (CR 800.4j: the turn is no one's turn); All holds on both.
            assert_eq!(
                !recommended,
                scope == PhaseStopScope::AllTurns || !leaves,
                "leaves={leaves}, scope={scope:?}"
            );
            // Reach-guard: the public clear restores the otherwise-auto-passable
            // upkeep, so every hold above is attributable to the stop.
            engine::game::engine::apply(
                runner.state_mut(),
                P1,
                GameAction::SetPhaseStops { stops: vec![] },
            )
            .expect("public stop clear is accepted");
            let (actions, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P1);
            assert!(
                engine::ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
                "leaves={leaves}: with no stop the empty upkeep must recommend auto-pass"
            );
        }
    }
}

/// CR 102.1 + CR 102.3: "each opponent's turn" (Sentinel of the Eternal Watch) and "each other
/// player's draw step" (Well of Ideas) are steps of another player's turn, so on its controller's
/// own turn neither triggers.
#[test]
fn a_trigger_on_another_players_turn_does_not_fire_on_its_controllers() {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::Upkeep);
    let mut sentinels = Vec::new();
    let mut wells = Vec::new();
    let mut creatures = Vec::new();
    for seat in [P0, P1] {
        let sentinel =
            scenario.add_real_card(seat, "Sentinel of the Eternal Watch", Zone::Battlefield, db);
        sentinels.push(sentinel);
        wells.push(scenario.add_real_card(seat, "Well of Ideas", Zone::Battlefield, db));
        creatures.push(vec![sentinel, scenario.add_vanilla(seat, 2, 2)]);
        scenario.with_library_top(
            seat,
            &[
                "Filler A", "Filler B", "Filler C", "Filler D", "Filler E", "Filler F",
            ],
        );
    }
    let mut runner = scenario.build();
    let library = runner.state().players[0].library.len();

    let mut stacked: Vec<(Phase, ObjectId)> = Vec::new();
    for _ in 0..300 {
        let state = runner.state();
        for entry in &state.stack {
            if !stacked.contains(&(state.phase, entry.source_id)) {
                stacked.push((state.phase, entry.source_id));
            }
        }
        match &state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => break,
            WaitingFor::Priority { .. } => pass(&mut runner),
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("CR 603.3b: order the triggers");
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .choose_first_legal_target()
                    .expect("choose a trigger target");
            }
            other => panic!("unexpected prompt in P0's turn: {other:?}"),
        }
    }
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));

    let in_step = |phase: Phase| -> Vec<ObjectId> {
        stacked
            .iter()
            .filter(|(p, _)| *p == phase)
            .map(|&(_, id)| id)
            .collect()
    };
    assert!(in_step(Phase::Draw).contains(&wells[1]), "{stacked:?}");
    // Turn draw, two from P0's Well, one from P1's Well; only P1's Sentinel stacks.
    let drawn = library - state.players[0].library.len();
    assert_eq!(
        (drawn, in_step(Phase::BeginCombat)),
        (4, vec![sentinels[1]]),
        "{stacked:?}"
    );
    let tapped = |ids: &[ObjectId]| ids.iter().filter(|id| state.objects[id].tapped).count();
    assert_eq!((tapped(&creatures[0]), tapped(&creatures[1])), (1, 0));
}

/// A Two-Headed Giant game (team P0+P1, whose representative is P0, against P2+P3) at `phase` of
/// team P0+P1's turn, every seat holding eight library fillers.
fn two_headed_giant(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(phase);
    for seat in 0..4u8 {
        scenario.with_library_top(
            PlayerId(seat),
            &["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8"],
        );
    }
    scenario
}

/// One triggered ability put on the stack: its step, its source's name (`None` for a rule
/// trigger), its description, and the player of its per-player step context.
#[derive(Debug, PartialEq)]
struct Stacked {
    phase: Phase,
    source: Option<String>,
    description: Option<String>,
    player: Option<PlayerId>,
}

/// Answers every prompt while `keep_going` holds and records each triggered ability stacked.
fn answer_while(runner: &mut GameRunner, keep_going: impl Fn(&GameState) -> bool) -> Vec<Stacked> {
    let mut seen = Vec::new();
    let mut stacked = Vec::new();
    for _ in 0..400 {
        let state = runner.state();
        if !keep_going(state) {
            break;
        }
        for entry in &state.stack {
            let StackEntryKind::TriggeredAbility {
                trigger_event,
                description,
                ..
            } = &entry.kind
            else {
                continue;
            };
            if seen.contains(&entry.id) {
                continue;
            }
            seen.push(entry.id);
            stacked.push(Stacked {
                phase: state.phase,
                source: state.objects.get(&entry.source_id).map(|o| o.name.clone()),
                description: description.clone(),
                player: match trigger_event {
                    Some(GameEvent::PhaseChangedFor { player, .. }) => Some(*player),
                    _ => None,
                },
            });
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => pass(runner),
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("CR 603.3b: order the triggers");
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .choose_first_legal_target()
                    .expect("choose a trigger target");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("CR 121.2d: order the shared-team draw step");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    stacked
}

/// The players each instance of `source` stacked was for, in seat order.
fn stacked_for(stacked: &[Stacked], source: &str) -> Vec<Option<PlayerId>> {
    let mut players: Vec<Option<PlayerId>> = stacked
        .iter()
        .filter(|s| s.source.as_deref() == Some(source))
        .map(|s| s.player)
        .collect();
    players.sort();
    players
}

fn library(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].library.len()
}

/// How many cards each of `players` has drawn (or milled) since `before`.
fn drawn(runner: &GameRunner, before: &[(PlayerId, usize)]) -> Vec<usize> {
    before
        .iter()
        .map(|&(player, count)| count - library(runner, player))
        .collect()
}

fn libraries(runner: &GameRunner, players: &[PlayerId]) -> Vec<(PlayerId, usize)> {
    players.iter().map(|&p| (p, library(runner, p))).collect()
}

/// Makes P2 the active player at the current step, so passing runs into team P0+P1's turn.
fn opposing_teams_turn(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.active_player = P2;
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P2 };
}

/// CR 805.4d + CR 102.3: Well of Ideas' "each other player's draw step, that player draws an
/// additional card" triggers for the representative's teammate, and "your draw step" for its
/// controller.
#[test]
fn each_other_player_of_the_active_team_has_its_own_draw_step() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::Upkeep);
    scenario.add_real_card(P0, "Well of Ideas", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let before = libraries(&runner, &[P0, P1]);
    let stacked = answer_while(&mut runner, |s| s.phase != Phase::PreCombatMain);
    assert_eq!(drawn(&runner, &before), [3, 2]);
    assert_eq!(stacked_for(&stacked, "Well of Ideas"), [None, Some(P1)]);
}

/// CR 805.4d: Walking Archive's "each player's upkeep, that player draws a card for each +1/+1
/// counter" triggers once for each player of the active team, each instance drawing for its own.
#[test]
fn each_players_upkeep_triggers_once_for_each_player_of_the_active_team() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::End);
    let archive = scenario.add_real_card(P2, "Walking Archive", Zone::Battlefield, db);
    let mut runner = scenario.build();
    opposing_teams_turn(&mut runner);
    runner
        .state_mut()
        .objects
        .get_mut(&archive)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 1);
    let before = libraries(&runner, &[P0, P1]);
    let stacked = answer_while(&mut runner, |s| {
        !(s.active_player == P0
            && s.phase == Phase::Draw
            && !matches!(s.waiting_for, WaitingFor::ChooseDrawStepOrder { .. }))
    });
    assert_eq!(drawn(&runner, &before), [2, 2]);
    assert_eq!(
        stacked_for(&stacked, "Walking Archive"),
        [Some(P0), Some(P1)]
    );
}

fn battlefield_named(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == name)
        .count()
}

/// CR 805.4d: Verdant Kraken's "you create a 3/3 … token" and The Cobra King's "create a 1/1 …
/// token named Cobra Coil" never refer to that player, so each triggers once on the team's
/// upkeep, while Walking Archive's "that player draws" triggers for each player.
#[test]
fn each_players_upkeep_triggers_once_when_it_does_not_refer_to_that_player() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::End);
    let archive = scenario.add_real_card(P2, "Walking Archive", Zone::Battlefield, db);
    scenario.add_real_card(P2, "Verdant Kraken", Zone::Battlefield, db);
    scenario.add_real_card(P3, "The Cobra King", Zone::Battlefield, db);
    let mut runner = scenario.build();
    opposing_teams_turn(&mut runner);
    runner
        .state_mut()
        .objects
        .get_mut(&archive)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 1);
    let stacked = answer_while(&mut runner, |s| {
        !(s.active_player == P0 && s.phase == Phase::Draw)
    });
    let state = runner.state();
    assert_eq!(
        stacked_for(&stacked, "Walking Archive"),
        [Some(P0), Some(P1)]
    );
    assert_eq!(stacked_for(&stacked, "Verdant Kraken"), [None]);
    assert_eq!(stacked_for(&stacked, "The Cobra King"), [None]);
    assert_eq!(battlefield_named(state, "Forest Tentacle"), 1);
    assert_eq!(battlefield_named(state, "Cobra Coil"), 1);
}

/// CR 805.4d + CR 603.4: Obsessive Skinner's "each opponent's upkeep, if there are four or more
/// card types among cards in your graveyard, put a +1/+1 counter on target creature" reads only
/// its controller's graveyard, so it triggers once on the team's upkeep.
#[test]
fn each_opponents_upkeep_triggers_once_when_only_your_graveyard_is_read() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::End);
    scenario.add_real_card(P2, "Obsessive Skinner", Zone::Battlefield, db);
    for card in ["Grizzly Bears", "Forest", "Lightning Bolt", "Divination"] {
        scenario.add_real_card(P2, card, Zone::Graveyard, db);
    }
    let mut runner = scenario.build();
    opposing_teams_turn(&mut runner);
    let stacked = answer_while(&mut runner, |s| {
        !(s.active_player == P0 && s.phase == Phase::Draw)
    });
    let state = runner.state();
    assert_eq!(stacked_for(&stacked, "Obsessive Skinner"), [None]);
    let placed: u32 = state
        .battlefield
        .iter()
        .filter_map(|id| {
            state.objects[id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
        })
        .sum();
    assert_eq!(placed, 1);
}

/// CR 603.4 + CR 805.4d: Ghirapur Orrery's "if that player has no cards in hand" is checked for
/// each player of the active team when it triggers, whichever of them is the representative.
#[test]
fn each_players_intervening_if_is_checked_for_that_player() {
    let db = shared_card_db().expect("card db");
    for (empty_handed, holding) in [(P1, P0), (P0, P1)] {
        let mut scenario = two_headed_giant(Phase::End);
        scenario.add_real_card(P2, "Ghirapur Orrery", Zone::Battlefield, db);
        for _ in 0..3 {
            scenario.add_card_to_hand(holding, "Held");
        }
        let mut runner = scenario.build();
        opposing_teams_turn(&mut runner);
        let before = libraries(&runner, &[empty_handed, holding]);
        let stacked = answer_while(&mut runner, |s| {
            !(s.active_player == P0
                && s.phase == Phase::Draw
                && !matches!(s.waiting_for, WaitingFor::ChooseDrawStepOrder { .. }))
        });
        assert_eq!(drawn(&runner, &before), [4, 1], "{empty_handed:?}");
        assert_eq!(
            stacked_for(&stacked, "Ghirapur Orrery"),
            [Some(empty_handed)]
        );
    }
}

/// CR 805.4d: Sentinel of the Eternal Watch's "combat on each opponent's turn, tap target creature
/// that player controls" triggers for each opponent on the active team, each choosing among its
/// own player's creatures; Luminarch Ascension's "each opponent's end step", which never refers to
/// that player, triggers once.
#[test]
fn each_opponents_step_triggers_per_player_only_when_it_refers_to_that_player() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::PreCombatMain);
    let luminarch = scenario.add_real_card(P2, "Luminarch Ascension", Zone::Battlefield, db);
    scenario.add_real_card(P2, "Sentinel of the Eternal Watch", Zone::Battlefield, db);
    let bears = [
        scenario.add_vanilla(P0, 2, 2),
        scenario.add_vanilla(P1, 2, 2),
    ];
    let mut runner = scenario.build();
    let stacked = answer_while(&mut runner, |s| {
        s.active_player == P0 && s.phase != Phase::Cleanup
    });
    let state = runner.state();
    assert_eq!(
        stacked_for(&stacked, "Sentinel of the Eternal Watch"),
        [Some(P0), Some(P1)]
    );
    assert!(bears.iter().all(|bear| state.objects[bear].tapped));
    assert_eq!(stacked_for(&stacked, "Luminarch Ascension"), [None]);
    assert_eq!(counters(state, luminarch), 1);
}

/// CR 904.2 + CR 805.4d: Bow to My Command's "your opponents' end step" names no player's step,
/// so it triggers once in the heroes' shared end step, not once for each hero.
#[test]
fn your_opponents_end_step_triggers_once_on_the_heroes_shared_turn() {
    let db = shared_card_db().expect("card db");
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut scenario = GameScenario::new_with_format(format, 4, 42);
    scenario.at_phase(Phase::Draw);
    for seat in 0..4u8 {
        for i in 0..7 {
            scenario.add_card_to_library_top(PlayerId(seat), &format!("Filler {i}"));
        }
    }
    let mut runner = scenario.build();
    let bow = db
        .get_face_by_name("Bow to My Command")
        .expect("Bow to My Command")
        .clone();
    create_scheme_deck_card(runner.state_mut(), &bow, P0);
    runner.state_mut().archenemy = Some(P0);
    runner.state_mut().active_player = P0;
    runner.advance_to_phase(Phase::PreCombatMain);
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("choose the opponent");
    runner.advance_to_priority_window();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    let stacked = answer_while(&mut runner, |s| {
        s.active_player == P1 && s.phase != Phase::Cleanup
    });
    assert_eq!(stacked_for(&stacked, "Bow to My Command"), [None]);
}

/// CR 805.4d: Tenuous Truce's "enchanted opponent's end step, you and that player each draw a
/// card" triggers for the enchanted player of the active team, representative or not.
#[test]
fn an_enchanted_players_step_is_that_players_on_a_team_turn() {
    for (enchanted, other) in [(P1, P0), (P0, P1)] {
        let mut scenario = two_headed_giant(Phase::PreCombatMain);
        let truce = {
            let mut aura =
                scenario.add_creature_from_oracle(P2, "Tenuous Truce", 0, 0, TENUOUS_TRUCE);
            aura.as_enchantment();
            aura.with_subtypes(vec!["Aura"]);
            aura.id()
        };
        let mut runner = scenario.build();
        attach_to_player(runner.state_mut(), truce, enchanted);
        evaluate_layers(runner.state_mut());
        reindex_object_triggers(runner.state_mut(), truce);
        let before = libraries(&runner, &[enchanted, P2, other]);
        let stacked = answer_while(&mut runner, |s| {
            s.active_player == P0 && s.phase != Phase::Cleanup
        });
        assert_eq!(drawn(&runner, &before), [1, 1, 0], "{enchanted:?}");
        assert_eq!(stacked_for(&stacked, "Tenuous Truce"), [Some(enchanted)]);
    }
}

/// CR 728.1 + CR 805.4d: the rad-counter rule trigger of "each player's precombat main phase"
/// triggers for each player of the active team with rad counters.
#[test]
fn each_player_of_the_active_team_processes_its_rad_counters() {
    let mut runner = two_headed_giant(Phase::Draw).build();
    runner.state_mut().players[0].add_player_counters(&PlayerCounterKind::Rad, 2);
    runner.state_mut().players[1].add_player_counters(&PlayerCounterKind::Rad, 3);
    let stacked = answer_while(&mut runner, |s| {
        s.active_player == P0 && s.phase != Phase::Cleanup
    });
    let rad =
        |p: PlayerId| runner.state().players[p.0 as usize].player_counter(&PlayerCounterKind::Rad);
    assert_eq!((rad(P0), rad(P1)), (0, 0));
    let mut rad_triggers: Vec<Option<PlayerId>> = stacked
        .iter()
        .filter(|s| s.description.as_deref() == Some("Rad counters"))
        .map(|s| s.player)
        .collect();
    rad_triggers.sort();
    assert_eq!(rad_triggers, [Some(P0), Some(P1)]);
}

/// CR 805.4 + CR 805.9: Well of Ideas' "your draw step" is the draw step of its controller when a
/// teammate is the representative.
#[test]
fn your_draw_step_is_each_team_members() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::Upkeep);
    scenario.add_real_card(P1, "Well of Ideas", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let before = libraries(&runner, &[P0, P1]);
    answer_while(&mut runner, |s| s.phase != Phase::PreCombatMain);
    assert_eq!(drawn(&runner, &before), [2, 3]);
}

/// CR 725.2 + CR 805.4: "At the beginning of the monarch's end step, that player draws a card"
/// triggers in the team's end step whichever of its players is the monarch.
#[test]
fn the_monarchs_end_step_is_its_teams() {
    for monarch in [P1, P0] {
        let mut runner = two_headed_giant(Phase::Draw).build();
        runner.state_mut().monarch = Some(monarch);
        let before = libraries(&runner, &[P0, P1]);
        answer_while(&mut runner, |s| {
            s.active_player == P0 && s.phase != Phase::Cleanup
        });
        let expected = if monarch == P0 { [1, 0] } else { [0, 1] };
        assert_eq!(drawn(&runner, &before), expected, "{monarch:?}");
    }
}

/// CR 702.179d + CR 805.4 + CR 102.3: the speed holder's "whenever one or more opponents lose life
/// during your turn" holds for each player of the active team, and a teammate's life loss is not
/// an opponent's.
#[test]
fn the_speed_holders_turn_is_its_teams_and_only_opponents_raise_it() {
    let db = shared_card_db().expect("card db");
    for (engines, upkeep, speed, triggers) in [
        (P1, "Consuming Sepulcher", 2, 1),
        (P0, "Consuming Sepulcher", 2, 1),
        (P1, "Bitterblossom", 1, 0),
    ] {
        let mut scenario = two_headed_giant(Phase::Untap);
        scenario.add_real_card(engines, "Burnout Bashtronaut", Zone::Battlefield, db);
        scenario.add_real_card(P0, upkeep, Zone::Battlefield, db);
        let mut runner = scenario.build();
        let life = runner.state().players[0].life;
        let stacked = answer_while(&mut runner, |s| s.phase != Phase::Draw);
        let state = runner.state();
        let label = format!("{engines:?} {upkeep}");
        assert_eq!(
            state.players[engines.0 as usize].speed,
            Some(speed),
            "{label}"
        );
        let speed_triggers = stacked
            .iter()
            .filter(|s| s.description.as_deref() == Some("Start your engines!"))
            .count();
        assert_eq!(speed_triggers, triggers, "{label}");
        if upkeep == "Bitterblossom" {
            assert_eq!(state.players[0].life, life - 1, "{label}");
        }
    }
}

/// Gives `seat` priority at the current step.
fn priority_to(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state_mut();
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
}

/// CR 726.2 + CR 805.4: "At the beginning of the upkeep of the player who has the initiative,
/// that player ventures into Undercity" triggers in the team's upkeep whichever of its players has
/// the initiative.
#[test]
fn the_initiative_holders_upkeep_is_its_teams() {
    for holder in [P1, P0] {
        let mut runner = two_headed_giant(Phase::Untap).build();
        runner.state_mut().initiative = Some(holder);
        answer_while(&mut runner, |s| s.phase != Phase::Draw);
        let ventured: Vec<PlayerId> = runner.state().dungeon_progress.keys().copied().collect();
        assert_eq!(ventured, [holder], "{holder:?}");
    }
}

/// CR 805.4 + CR 810.8a: Pact of Negation's "At the beginning of your next upkeep, pay
/// {3}{U}{U}. If you don't, you lose the game." triggers in the team's next upkeep whichever of
/// its players cast it, and that player's team loses when it goes unpaid.
#[test]
fn your_next_upkeep_is_your_teams() {
    let db = shared_card_db().expect("card db");
    for caster in [P1, P0] {
        let mut scenario = two_headed_giant(Phase::End);
        let bolt = scenario.add_real_card(caster, "Lightning Bolt", Zone::Hand, db);
        let pact = scenario.add_real_card(caster, "Pact of Negation", Zone::Hand, db);
        scenario.with_mana_pool(caster, mana(&[ManaType::Red]));
        let mut runner = scenario.build();
        opposing_teams_turn(&mut runner);
        priority_to(&mut runner, caster);
        runner.cast(bolt).target_player(P2).commit();
        runner.cast(pact).target_object(bolt).commit();
        let stacked = answer_while(&mut runner, |s| {
            !matches!(s.waiting_for, WaitingFor::GameOver { .. })
                && !(s.active_player == P0 && s.phase == Phase::Draw)
        });
        assert_eq!(
            stacked_for(&stacked, "Pact of Negation"),
            [None],
            "{caster:?}"
        );
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
            "{caster:?}: {:?}",
            runner.state().waiting_for
        );
    }
}

/// CR 805.4 + CR 603.2: Valgavoth's "Whenever an opponent loses life for the first time during
/// each of their turns" triggers once in the team's turn for each of its players, representative
/// or not, however often that player loses life.
#[test]
fn an_opponents_first_life_loss_each_turn_is_on_its_teams_turn() {
    let db = shared_card_db().expect("card db");
    for loser in [P1, P0] {
        let mut scenario = two_headed_giant(Phase::Untap);
        let valgavoth =
            scenario.add_real_card(P2, "Valgavoth, Harrower of Souls", Zone::Battlefield, db);
        scenario.add_real_card(loser, "Bitterblossom", Zone::Battlefield, db);
        scenario.add_real_card(loser, "Bitterblossom", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let stacked = answer_while(&mut runner, |s| s.phase != Phase::Draw);
        assert_eq!(
            stacked_for(&stacked, "Bitterblossom"),
            [None, None],
            "{loser:?}"
        );
        assert_eq!(
            stacked_for(&stacked, "Valgavoth, Harrower of Souls"),
            [None],
            "{loser:?}"
        );
        assert_eq!(counters(runner.state(), valgavoth), 1, "{loser:?}");
    }
}

/// CR 505.1 + CR 805.4: Frontier Siege's "At the beginning of each of your main phases, add
/// {G}{G}" (Khans chosen) triggers in the team's main phase whichever of its players controls it.
#[test]
fn your_main_phase_is_your_teams() {
    let db = shared_card_db().expect("card db");
    for controller in [P1, P0] {
        let mut scenario = two_headed_giant(Phase::Upkeep);
        let siege = scenario.add_real_card(controller, "Frontier Siege", Zone::Battlefield, db);
        let mut runner = scenario.build();
        // The Siege's as-enters choice is abandoned during setup, handing priority to its
        // controller; on the team's turn it is the representative's.
        priority_to(&mut runner, P0);
        runner
            .state_mut()
            .objects
            .get_mut(&siege)
            .unwrap()
            .chosen_attributes
            .push(ChosenAttribute::Label("Khans".to_string()));
        let stacked = answer_while(&mut runner, |s| {
            s.phase != Phase::PreCombatMain || !s.stack.is_empty()
        });
        assert_eq!(
            stacked_for(&stacked, "Frontier Siege"),
            [None],
            "{controller:?}"
        );
        assert_eq!(
            runner.state().players[controller.0 as usize]
                .mana_pool
                .total(),
            2,
            "{controller:?}"
        );
    }
}

/// CR 102.1 + CR 805.4: Kefka's "Whenever an opponent loses life during your turn, you draw that
/// many cards" triggers in the team's turn whichever of its players controls it.
#[test]
fn during_your_turn_is_during_your_teams() {
    let db = shared_card_db().expect("card db");
    for controller in [P1, P0] {
        let mut scenario = two_headed_giant(Phase::Untap);
        scenario.add_real_card(controller, "Kefka, Ruler of Ruin", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Consuming Sepulcher", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let before = libraries(&runner, &[controller]);
        let stacked = answer_while(&mut runner, |s| {
            s.phase != Phase::Draw
                || matches!(s.waiting_for, WaitingFor::ChooseDrawStepOrder { .. })
        });
        assert_eq!(
            stacked_for(&stacked, "Kefka, Ruler of Ruin"),
            [None, None],
            "{controller:?}"
        );
        // Kefka's two draws, then the draw step's.
        assert_eq!(drawn(&runner, &before), [3], "{controller:?}");
    }
}

/// CR 102.1 + CR 805.4: The Council of Four's "Whenever a player draws their second card during
/// their turn, you draw a card" triggers for each player of the active team, its representative
/// and the other, once Well of Ideas has each of them draw an additional card.
#[test]
fn during_their_turn_is_during_each_team_members() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::Upkeep);
    scenario.add_real_card(P2, "Well of Ideas", Zone::Battlefield, db);
    scenario.add_real_card(P2, "The Council of Four", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let before = libraries(&runner, &[P0, P1, P2]);
    let stacked = answer_while(&mut runner, |s| s.phase != Phase::PreCombatMain);
    assert_eq!(drawn(&runner, &before), [2, 2, 2]);
    assert_eq!(stacked_for(&stacked, "The Council of Four"), [None, None]);
}

/// CR 504.1 + CR 805.4: Orcish Bowmasters' "whenever an opponent draws a card except the first one
/// they draw in each of their draw steps" skips the first draw of each player of the active team
/// and pings for the additional card Well of Ideas has each of them draw.
#[test]
fn each_team_members_first_draw_in_its_draw_step_is_excepted() {
    let db = shared_card_db().expect("card db");
    let mut scenario = two_headed_giant(Phase::Upkeep);
    scenario.add_real_card(P2, "Well of Ideas", Zone::Battlefield, db);
    scenario.add_real_card(P2, "Orcish Bowmasters", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let before = libraries(&runner, &[P0, P1]);
    let stacked = answer_while(&mut runner, |s| s.phase != Phase::PreCombatMain);
    assert_eq!(drawn(&runner, &before), [2, 2]);
    assert_eq!(stacked_for(&stacked, "Orcish Bowmasters"), [None, None]);
}

/// CR 500.10a + CR 805.4: Paradox Haze's "At the beginning of enchanted player's first upkeep each
/// turn, that player gets an additional upkeep step after this step" adds the step to the team's
/// turn whichever of its players is enchanted, so Bitterblossom's "your upkeep" triggers twice.
#[test]
fn an_enchanted_team_member_gets_its_additional_upkeep() {
    let db = shared_card_db().expect("card db");
    for enchanted in [P1, P0] {
        let mut scenario = two_headed_giant(Phase::Untap);
        let haze = {
            let mut aura =
                scenario.add_creature_from_oracle(P2, "Paradox Haze", 0, 0, PARADOX_HAZE);
            aura.as_enchantment();
            aura.with_subtypes(vec!["Aura"]);
            aura.id()
        };
        scenario.add_real_card(P0, "Bitterblossom", Zone::Battlefield, db);
        let mut runner = scenario.build();
        attach_to_player(runner.state_mut(), haze, enchanted);
        evaluate_layers(runner.state_mut());
        reindex_object_triggers(runner.state_mut(), haze);
        let stacked = answer_while(&mut runner, |s| s.phase != Phase::Draw);
        assert_eq!(
            stacked_for(&stacked, "Paradox Haze"),
            [Some(enchanted)],
            "{enchanted:?}"
        );
        assert_eq!(
            stacked_for(&stacked, "Bitterblossom"),
            [None, None],
            "{enchanted:?}"
        );
    }
}
