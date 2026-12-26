//! TARDIS Bay: "The first spell you cast during each of your turns with mana value 2 or
//! greater has cascade." The mana value is printed after the timing phrase. It limits both
//! the spell that gains cascade and the spells the ordinal counts, so an earlier spell with
//! a lower mana value doesn't use up the grant.
//!
//! Every row casts through the full pipeline and reads the cascade trigger from the stack
//! (CR 702.85a). The libraries hold only lands, so a resolving cascade finds nothing.

use engine::database::card_db::CardDatabase;
use engine::game::planechase::{active_plane, planeswalk, set_planar_controller};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

/// P0's precombat main phase of a Planechase game, with TARDIS Bay in the command zone.
fn planechase_board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..12 {
            scenario.add_real_card(player, "Island", Zone::Library, db());
        }
    }
    let plane = scenario.add_real_card(P0, "TARDIS Bay", Zone::Command, db());
    (scenario, plane)
}

fn build(scenario: GameScenario, plane: ObjectId) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().planar_controller = Some(P0);
    assert_eq!(active_plane(runner.state()), Some(plane));
    runner
}

fn hand(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Hand, db())
}

fn float_red(runner: &mut GameRunner, player: PlayerId, amount: usize) {
    for _ in 0..amount {
        runner.state_mut().players[usize::from(player.0)]
            .mana_pool
            .add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    }
}

/// Cast `spell` at the caster's opponent for `mana` red mana, and answer whether it put its
/// own cascade trigger on the stack. Resolves everything before returning.
fn cascades(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    mana: usize,
    x: Option<u32>,
) -> bool {
    float_red(runner, caster, mana);
    let target = if caster == P0 { P1 } else { P0 };
    let mut cast = runner.cast(spell).target_player(target);
    if let Some(x) = x {
        cast = cast.x(x);
    }
    let committed = cast.commit();
    let state = committed.state();
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
    assert_eq!(
        state.players[usize::from(caster.0)].mana_pool.total(),
        0,
        "the spell cost all of the {mana} mana"
    );
    let triggers = state
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, ability, .. }
                    if *source_id == spell && matches!(ability.effect, Effect::Cascade)
            )
        })
        .count();
    assert!(triggers <= 1, "one grant gives one cascade");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "{:?}",
        runner.state().waiting_for
    );
    triggers == 1
}

/// Pass priority until `player` has it in the precombat main phase of their own turn.
fn advance_to_turn(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player)
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("no prompt but priority before the next main phase");
    }
    panic!("{player:?}'s turn never came");
}

/// Conduit of Ruin's ruling, applied to mana value: the first spell that qualifies
/// doesn't have to be the first spell cast.
#[test]
fn only_the_first_spell_with_the_printed_mana_value_cascades() {
    let (mut scenario, plane) = planechase_board();
    let shock = hand(&mut scenario, P0, "Shock");
    let first = hand(&mut scenario, P0, "Lightning Strike");
    let second = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = build(scenario, plane);

    assert!(!cascades(&mut runner, P0, shock, 1, None), "mana value 1");
    assert!(cascades(&mut runner, P0, first, 2, None), "the first");
    assert!(!cascades(&mut runner, P0, second, 2, None), "the second");
}

/// CR 202.3: a cost reduction doesn't change the mana value.
#[test]
fn a_reduced_cost_keeps_the_mana_value() {
    let (mut scenario, plane) = planechase_board();
    scenario.add_real_card(P0, "Baral, Chief of Compliance", Zone::Battlefield, db());
    let strike = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = build(scenario, plane);

    assert!(cascades(&mut runner, P0, strike, 1, None));
}

/// CR 202.3e: the announced X counts, so Blaze with X=0 has mana value 1. It neither gains
/// cascade nor uses up the first slot.
#[test]
fn an_announced_x_counts_toward_the_mana_value() {
    let (mut scenario, plane) = planechase_board();
    let zero = hand(&mut scenario, P0, "Blaze");
    let one = hand(&mut scenario, P0, "Blaze");
    let mut runner = build(scenario, plane);

    assert!(!cascades(&mut runner, P0, zero, 1, Some(0)), "X = 0");
    assert!(cascades(&mut runner, P0, one, 2, Some(1)), "X = 1");
}

/// CR 109.5 + CR 311.5: "you" is the plane's controller, so an opponent's spell on that
/// player's turn gains nothing and isn't counted.
#[test]
fn an_opponents_spell_does_not_cascade() {
    let (mut scenario, plane) = planechase_board();
    let theirs = hand(&mut scenario, P1, "Lightning Strike");
    let ours = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = build(scenario, plane);

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert!(!cascades(&mut runner, P1, theirs, 2, None));
    assert!(cascades(&mut runner, P0, ours, 2, None));
}

/// CR 109.5: "during each of your turns" is the turn of the plane's controller.
///
/// This state is artificial: normally the active player is the planar controller (CR 901.6),
/// so the plane is handed back to P0 after P1's turn begins. Without that, P0 wouldn't
/// control the plane and the test would pass for the wrong reason.
#[test]
fn nothing_cascades_on_another_players_turn() {
    let (mut scenario, plane) = planechase_board();
    let on_own_turn = hand(&mut scenario, P0, "Lightning Strike");
    let on_their_turn = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = build(scenario, plane);
    assert!(cascades(&mut runner, P0, on_own_turn, 2, None));

    advance_to_turn(&mut runner, P1);
    set_planar_controller(runner.state_mut(), P0, &mut Vec::new());
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to P0");
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().objects[&plane].controller, P0);

    assert!(!cascades(&mut runner, P0, on_their_turn, 2, None));
}

/// Maelstrom Nexus's ruling: the grant takes into account spells cast earlier in the turn,
/// before its source arrived.
#[test]
fn spells_cast_before_the_plane_was_active_are_counted() {
    let (mut scenario, plane) = planechase_board();
    let before = hand(&mut scenario, P0, "Lightning Strike");
    let after = hand(&mut scenario, P0, "Lightning Strike");
    let next_turn = hand(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.planar_controller = Some(P0);
    // allow-raw-zone: the plane starts face down on the planar deck, still in Command (CR 901.4).
    state.command_zone.retain(|id| *id != plane);
    state.planar_deck.push_back(plane);
    state.objects.get_mut(&plane).unwrap().face_down = true;

    assert!(!cascades(&mut runner, P0, before, 2, None));
    planeswalk(runner.state_mut(), P0, &mut Vec::new());
    assert_eq!(active_plane(runner.state()), Some(plane));
    assert!(!cascades(&mut runner, P0, after, 2, None));

    advance_to_turn(&mut runner, P1);
    advance_to_turn(&mut runner, P0);
    assert!(cascades(&mut runner, P0, next_turn, 2, None));
}
