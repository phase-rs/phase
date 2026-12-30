use super::*;
use crate::game::scenario::{GameRunner, GameScenario};
use crate::types::events::LifeTotalReading;
use crate::types::game_state::{
    PendingContinuation, PersistedGameState, PersistedRestoreFinalization,
};
use crate::types::mana::ManaColor;
use crate::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const PRIDEMATE: &str = "Whenever you gain life, put a +1/+1 counter on this creature.";
const ANGELS_MERCY: &str = "You gain 7 life.";
const ELESH_NORN: &str = "Vigilance\nOther creatures you control get +2/+2.\nCreatures your opponents control get -2/-2.";
const DROP_OF_HONEY: &str = "At the beginning of your upkeep, destroy the creature with the least power. It can't be regenerated. If two or more creatures are tied for least power, you choose one of them.\nWhen there are no creatures on the battlefield, sacrifice this enchantment.";

fn board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let mate = scenario
        .add_creature_from_oracle(P0, "Ajani's Pridemate", 2, 2, PRIDEMATE)
        .id();
    (scenario, mate)
}

/// A three-seat board after P0's pass, whose settle named P1.
fn witnessed_board() -> (GameRunner, ObjectId) {
    let (scenario, mate) = board();
    let mut runner = scenario.build();
    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    assert_eq!(witness(runner.state()), Some(P1));
    (runner, mate)
}

fn witness(state: &GameState) -> Option<PlayerId> {
    [P0, P1, P2]
        .into_iter()
        .find(|seat| state.settle_witness.names(*seat))
}

fn pipelines_run_by_pass(runner: &mut GameRunner) -> u64 {
    let pipelines =
        || crate::game::perf_counters::stack_bulk_snapshot().post_action_pipeline_passes;
    let before = pipelines();
    runner
        .act(GameAction::PassPriority)
        .expect("the pass applies");
    pipelines() - before
}

fn pridemate_triggers_on_stack(state: &GameState, mate: ObjectId) -> usize {
    state
        .stack
        .iter()
        .filter(|entry| entry.source_id == mate)
        .count()
}

#[test]
fn a_witnessed_hand_off_skips_the_settle_until_the_step_ends() {
    let (mut runner, _) = witnessed_board();

    assert_eq!(pipelines_run_by_pass(&mut runner), 0);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    assert_eq!(witness(runner.state()), Some(P2));

    assert!(pipelines_run_by_pass(&mut runner) >= 1);
    assert_ne!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(witness(runner.state()), None);
}

#[test]
fn a_non_pass_action_clears_the_witness() {
    let (mut scenario, _) = board();
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    let selection =
        crate::game::mana_sources::activatable_mana_source_selections(runner.state(), P1)
            .into_iter()
            .find(|selection| selection.source.object_id == forest)
            .expect("the Forest exposes its mana ability");

    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("P1 taps the Forest");

    assert_eq!(witness(runner.state()), None);
    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
}

#[test]
fn a_witness_for_another_seat_runs_the_settle() {
    let (mut runner, _) = witnessed_board();
    runner.state_mut().settle_witness = SettleWitness::of(Some(P2));

    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
}

#[test]
fn a_pending_trigger_under_a_matching_witness_runs_the_settle() {
    let (mut runner, mate) = witnessed_board();
    crate::game::triggers::collect_triggers_into_deferred(
        runner.state_mut(),
        &[GameEvent::LifeChanged {
            position: Default::default(),
            player_id: P0,
            amount: 1,
            new_total: LifeTotalReading::default(),
            damage_source: Default::default(),
        }],
    );
    assert_eq!(runner.state().deferred_triggers.len(), 1);

    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    assert_eq!(pridemate_triggers_on_stack(runner.state(), mate), 1);
    assert_eq!(witness(runner.state()), None);
}

#[test]
fn a_parked_continuation_under_a_matching_witness_runs_the_settle() {
    let (mut scenario, mate) = board();
    let mercy = scenario
        .add_spell_to_hand_from_oracle(P0, "Angel's Mercy", false, ANGELS_MERCY)
        .id();
    let mut runner = scenario.build();
    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    let gain = *runner.state().objects[&mercy].abilities[0].effect.clone();
    assert!(matches!(gain, Effect::GainLife { .. }), "{gain:?}");
    {
        let state = runner.state_mut();
        let pending = PendingContinuation::new(
            Box::new(ResolvedAbility::new(gain, Vec::new(), mercy, P0)),
            state,
        );
        state.park_ability_continuation(pending);
        assert!(state.active_ability_continuation().is_some());
        assert!(!state.resolution_stack.is_empty());
    }
    let life = runner.state().players[0].life;

    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    assert_eq!(runner.state().players[0].life, life + 7);
    assert_eq!(pridemate_triggers_on_stack(runner.state(), mate), 1);
}

/// The witnessed board with Pridemate's 2 toughness marked with 2 damage after the settle.
fn lethally_damaged() -> (GameRunner, ObjectId) {
    let (mut runner, mate) = witnessed_board();
    runner
        .state_mut()
        .objects
        .get_mut(&mate)
        .expect("Pridemate is on the battlefield")
        .set_damage_marked(2);
    (runner, mate)
}

fn moved_out((mut runner, _): (GameRunner, ObjectId)) -> GameState {
    std::mem::replace(runner.state_mut(), GameState::new_two_player(0))
}

#[test]
fn a_restored_frame_carries_no_witness() {
    let (mut direct, mate) = lethally_damaged();
    assert_eq!(pipelines_run_by_pass(&mut direct), 0);

    let json = serde_json::to_string(&PersistedGameState::capture(moved_out(lethally_damaged())))
        .expect("the state serializes");
    let persisted = serde_json::from_str::<PersistedGameState>(&json)
        .expect("the save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save prepares")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("the save restores");

    let value = serde_json::to_value(moved_out(lethally_damaged())).expect("the state serializes");
    let raw = serde_json::from_value::<GameState>(value).expect("the state decodes");

    for restored in [persisted, raw] {
        let mut runner = GameRunner::from_state(restored);
        assert_eq!(pipelines_run_by_pass(&mut runner), 1);
        // CR 704.5g: lethal damage marked on a creature puts it into its owner's graveyard.
        assert_eq!(runner.state().objects[&mate].zone, Zone::Graveyard);
    }
}

#[test]
fn a_clone_carries_no_witness() {
    let (mut runner, _) = witnessed_board();
    let copy = runner.state().clone();
    assert_eq!(witness(&copy), None);
    assert_eq!(witness(runner.state()), Some(P1));

    assert_eq!(pipelines_run_by_pass(&mut GameRunner::from_state(copy)), 1);
    assert_eq!(pipelines_run_by_pass(&mut runner), 0);
}

#[test]
fn a_debug_create_clears_the_witness() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner.state_mut().debug_mode = true;
    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    assert_eq!(witness(runner.state()), Some(P1));
    let db = crate::test_support::shared_card_db();
    let face = db
        .get_face_by_name("Elesh Norn, Grand Cenobite")
        .expect("Elesh Norn is in the card fixture");
    assert_eq!(face.oracle_text.as_deref(), Some(ELESH_NORN));

    crate::game::create_debug_cards(
        runner.state_mut(),
        crate::game::DebugCardCreateRequest {
            actor: P0,
            source: crate::game::debug_card_entry_source(db, face),
            owner: P0,
            zone: Zone::Battlefield,
            count: 1,
            attach_to: None,
            run_etb: false,
            nonlegendary: false,
            creation_kind: crate::types::actions::DebugCardCreationKind::Card,
        },
    )
    .expect("P0 creates Elesh Norn");
    assert_eq!(witness(runner.state()), None);

    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    // CR 704.5f + CR 117.5: the Bears are 0/0 when P2 would receive priority.
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

#[test]
fn a_rest_repair_clears_the_witness() {
    use crate::types::ability::{PostReplacementContinuation, QuantityExpr, TargetFilter};
    use crate::types::game_state::{
        PostReplacementDrain, PostReplacementDrainStack, ResidentDrainPolicy,
    };

    let (mut runner, mate) = lethally_damaged();
    let mut drains = PostReplacementDrainStack::default();
    assert!(drains.install(
        PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
            ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                Vec::new(),
                mate,
                P0,
            )
        ))),
        ResidentDrainPolicy::KeepResident,
    ));
    // The handle drops here, as a dispatcher's does with its call frame.
    drains
        .begin_dispatch()
        .expect("a ready resident begins dispatching");
    runner
        .state_mut()
        .resolution_stack
        .push_post_replacement(drains);

    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    assert!(runner.state().resolution_stack.is_empty());
    // CR 704.5g: lethal damage marked on a creature puts it into its owner's graveyard.
    assert_eq!(runner.state().objects[&mate].zone, Zone::Graveyard);
}

#[test]
fn a_player_loss_after_the_settle_clears_the_witness() {
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let drop = scenario
        .add_enchantment_from_oracle(P1, "Drop of Honey", DROP_OF_HONEY)
        .id();
    let mut runner = scenario.build();
    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    runner.state_mut().players[0].life = 0;

    assert_eq!(pipelines_run_by_pass(&mut runner), 0);
    // CR 704.5a + CR 800.4a: P0 loses and the Bears leave with them.
    assert_ne!(
        runner.state().objects.get(&bears).map(|bears| bears.zone),
        Some(Zone::Battlefield)
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    assert_eq!(witness(runner.state()), None);

    assert_eq!(pipelines_run_by_pass(&mut runner), 1);
    // CR 603.8: no creature is on the battlefield, so Drop of Honey triggers.
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == drop)
            .count(),
        1
    );
}
