//! Colfenor's Urn's printed triggers through the production stack and zone pipelines.

use std::path::Path;
use std::sync::OnceLock;

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{ReplacementChoiceKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{restore, save, shared_card_db};

const URN: &str = "Colfenor's Urn";

fn oracle_fixture() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json");
        CardDatabase::from_mtgjson(&path).expect("printed Urn fixture parses")
    })
}

#[derive(Clone, Copy)]
struct Death {
    creature: ObjectId,
    murder: ObjectId,
}

struct Board {
    runner: GameRunner,
    urn: ObjectId,
    second_urn: ObjectId,
    deaths: [Death; 4],
    unrelated_death: Death,
    pull: ObjectId,
    cremate: ObjectId,
    steal: ObjectId,
    rest_in_peace: ObjectId,
    leyline: ObjectId,
}

fn board() -> Board {
    let fixture = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let urn = scenario.add_real_card(P0, URN, Zone::Battlefield, oracle_fixture());
    let second_urn = scenario.add_real_card(P1, URN, Zone::Battlefield, oracle_fixture());
    let mut death = |owner| Death {
        creature: scenario.add_real_card(owner, "Craw Wurm", Zone::Battlefield, fixture),
        murder: scenario.add_real_card(P0, "Murder", Zone::Hand, fixture),
    };
    let deaths = std::array::from_fn(|_| death(P0));
    let unrelated_death = death(P1);
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, fixture);
    let cremate = scenario.add_real_card(P0, "Cremate", Zone::Hand, fixture);
    let steal = scenario.add_real_card(P1, "Word of Seizing", Zone::Hand, fixture);
    let rest_in_peace = scenario.add_real_card(P1, "Rest in Peace", Zone::Hand, fixture);
    let leyline = scenario.add_real_card(P1, "Leyline of the Void", Zone::Hand, fixture);
    for (player, land, count) in [
        (P0, "Swamp", 13),
        (P0, "Plains", 1),
        (P1, "Swamp", 4),
        (P1, "Mountain", 2),
        (P1, "Plains", 2),
    ] {
        for _ in 0..count {
            scenario.add_real_card(player, land, Zone::Battlefield, fixture);
        }
    }
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Swamp", Zone::Library, fixture);
        }
    }
    Board {
        runner: scenario.build(),
        urn,
        second_urn,
        deaths,
        unrelated_death,
        pull,
        cremate,
        steal,
        rest_in_peace,
        leyline,
    }
}

fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone) {
    assert_eq!(runner.state().objects[&id].zone, zone, "object {id:?}");
}

fn assert_idle(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to caster");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    );
}

fn cast_target(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let caster = runner.state().objects[&spell].controller;
    give_priority(runner, caster);
    let previous_depth = runner.state().stack.len();
    drop(runner.cast(spell).target_object(target).commit());
    assert_eq!(runner.state().stack.len(), previous_depth + 1);
    runner
        .act(GameAction::PassPriority)
        .expect("first spell pass");
    runner
        .act(GameAction::PassPriority)
        .expect("second spell pass");
    assert_ne!(runner.state().objects[&spell].zone, Zone::Stack);
}

fn assert_urn_trigger(runner: &GameRunner, urn: ObjectId, controller: PlayerId) {
    let entry = runner
        .state()
        .stack
        .back()
        .expect("Urn trigger is on the stack");
    assert!(matches!(
        &entry.kind,
        StackEntryKind::TriggeredAbility { source_id, ability, .. }
            if *source_id == urn && ability.controller == controller
    ));
}

fn kill_and_link(runner: &mut GameRunner, death: Death, urn: ObjectId, owner: PlayerId) {
    let previous_depth = runner.state().stack.len();
    cast_target(runner, death.murder, death.creature);
    assert_zone(runner, death.creature, Zone::Graveyard);
    assert_urn_trigger(runner, urn, owner);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, source_id, .. }
            if player == owner && source_id == urn
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the printed graveyard exile");
    assert_zone(runner, death.creature, Zone::Exile);
    assert_eq!(runner.state().stack.len(), previous_depth);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

impl Board {
    fn link(&mut self, range: std::ops::Range<usize>) {
        for death in &self.deaths[range] {
            kill_and_link(&mut self.runner, *death, self.urn, P0);
        }
    }

    fn end_step(&mut self) {
        self.runner.advance_to_end_step();
        if matches!(
            self.runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            self.runner.declare_attackers(&[]).expect("skip attacking");
            self.runner.advance_to_end_step();
        }
        assert_eq!(self.runner.state().phase, Phase::End);
    }

    fn next_main(&mut self) {
        let turn = self.runner.state().turn_number;
        self.runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(self.runner.state().phase, Phase::PreCombatMain);
        assert_eq!(self.runner.state().turn_number, turn + 1);
    }

    fn assert_creatures(&self, range: std::ops::Range<usize>, zone: Zone) {
        for death in &self.deaths[range] {
            assert_zone(&self.runner, death.creature, zone);
            if zone == Zone::Battlefield {
                assert_eq!(self.runner.state().objects[&death.creature].controller, P0);
            }
        }
    }
}

#[test]
fn two_linked_cards_do_not_stack_the_end_trigger() {
    let mut b = board();
    b.link(0..2);
    b.end_step();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Battlefield);
    b.assert_creatures(0..2, Zone::Exile);
}

// CR 603.4: the intervening-if is checked again on resolution.
#[test]
fn losing_one_of_three_linked_cards_fails_the_recheck() {
    let mut b = board();
    b.link(0..3);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P0);
    cast_target(&mut b.runner, b.pull, b.deaths[2].creature);
    assert_zone(&b.runner, b.deaths[2].creature, Zone::Graveyard);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Battlefield);
    b.assert_creatures(0..2, Zone::Exile);
}

// CR 113.8 + CR 701.21a: the old controller's stack ability cannot pay the sacrifice.
#[test]
fn stealing_urn_after_triggering_prevents_payment_and_return() {
    let mut b = board();
    b.link(0..3);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P0);
    cast_target(&mut b.runner, b.steal, b.urn);
    assert_eq!(b.runner.state().objects[&b.urn].controller, P1);
    assert_urn_trigger(&b.runner, b.urn, P0);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Battlefield);
    assert_eq!(b.runner.state().objects[&b.urn].controller, P1);
    b.assert_creatures(0..3, Zone::Exile);
}

// CR 110.2a: a different controller pays, then the linked cards enter under their owners.
#[test]
fn stealing_urn_before_triggering_still_returns_cards_under_their_owners() {
    let mut b = board();
    b.link(0..3);
    cast_target(&mut b.runner, b.steal, b.urn);
    assert_eq!(b.runner.state().objects[&b.urn].controller, P1);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P1);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Graveyard);
    b.assert_creatures(0..3, Zone::Battlefield);
}

// CR 607.2a: each Urn returns only its own linked pile.
#[test]
fn cards_linked_to_another_urn_stay_in_exile() {
    let mut b = board();
    b.link(0..3);
    kill_and_link(&mut b.runner, b.unrelated_death, b.second_urn, P1);
    b.end_step();
    assert_eq!(b.runner.state().stack.len(), 1);
    assert_urn_trigger(&b.runner, b.urn, P0);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Graveyard);
    b.assert_creatures(0..3, Zone::Battlefield);
    assert_zone(&b.runner, b.unrelated_death.creature, Zone::Exile);
    assert_zone(&b.runner, b.second_urn, Zone::Battlefield);
}

// CR 400.7 + CR 607.2a: re-exiling a linked card does not re-establish the link.
#[test]
fn reexiled_card_is_excluded_even_when_three_links_remain() {
    let mut b = board();
    b.link(0..4);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P0);
    let moved = b.deaths[3].creature;
    cast_target(&mut b.runner, b.pull, moved);
    assert_zone(&b.runner, moved, Zone::Graveyard);
    cast_target(&mut b.runner, b.cremate, moved);
    assert_zone(&b.runner, moved, Zone::Exile);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Graveyard);
    b.assert_creatures(0..3, Zone::Battlefield);
    assert_zone(&b.runner, moved, Zone::Exile);
}

#[test]
fn a_link_added_in_response_is_returned_with_the_rest() {
    let mut b = board();
    b.link(0..3);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P0);
    b.link(3..4);
    assert_urn_trigger(&b.runner, b.urn, P0);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Graveyard);
    b.assert_creatures(0..4, Zone::Battlefield);
}

// CR 118.11 + CR 118.12 + CR 614.1: replacing the sacrifice's move still pays the cost.
#[test]
fn replacement_order_pause_still_completes_the_sacrifice_gate() {
    let mut b = board();
    b.link(0..2);
    b.end_step();
    assert_idle(&b.runner);
    b.next_main();
    assert_eq!(b.runner.state().active_player, P1);
    b.link(2..3);
    give_priority(&mut b.runner, P1);
    b.runner.cast(b.leyline).resolve();
    assert_idle(&b.runner);
    b.runner.cast(b.rest_in_peace).resolve();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.leyline, Zone::Battlefield);
    assert_zone(&b.runner, b.rest_in_peace, Zone::Battlefield);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P0);
    b.runner.resolve_top();
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind,
        ..
    } = &b.runner.state().waiting_for
    else {
        panic!("the Urn's sacrifice must ask which replacement to apply");
    };
    assert_eq!(*player, P0);
    assert_eq!(*kind, ReplacementChoiceKind::Order);
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|c| c.source_id == b.leyline));
    let rest_index = candidates
        .iter()
        .position(|c| c.source_id == b.rest_in_peace)
        .expect("Rest in Peace also applies to this sacrifice");
    // A mandatory sacrifice already has the released shape: neither writer
    // records an unless answer. Its completion must still release the rider.
    let saved = save(&b.runner);
    let frame = saved["state"]["resolution_frames"]["frames"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(frame["type"], "AbilityContinuation");
    assert!(frame["data"]["pending"]
        .get("unless_payment_choice")
        .is_none());
    let finish = |b: &mut Board| {
        b.runner
            .act(GameAction::ChooseReplacement { index: rest_index })
            .expect("choose the offered replacement");
        assert_idle(&b.runner);
        assert_zone(&b.runner, b.urn, Zone::Exile);
        b.assert_creatures(0..3, Zone::Battlefield);
    };
    finish(&mut b);
    b.runner = GameRunner::from_state(restore(&saved).unwrap());
    finish(&mut b);
}

#[test]
fn links_accumulate_across_three_turns() {
    let mut b = board();
    for index in 0..2 {
        b.link(index..index + 1);
        b.end_step();
        assert_idle(&b.runner);
        b.next_main();
    }
    b.link(2..3);
    b.end_step();
    assert_urn_trigger(&b.runner, b.urn, P0);
    b.runner.resolve_top();
    assert_idle(&b.runner);
    assert_zone(&b.runner, b.urn, Zone::Graveyard);
    b.assert_creatures(0..3, Zone::Battlefield);
}
