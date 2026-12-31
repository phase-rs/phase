//! Chandra's Fury determines the creature population from its one target.

use crate::support::shared_card_db;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, CastOutcome, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{DamageKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const ORACLE: &str = "Chandra's Fury deals 4 damage to target player or planeswalker and 1 damage to each creature that player or that planeswalker's controller controls.";

fn setup() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let fury = scenario
        .add_spell_to_hand_from_oracle(P0, "Chandra's Fury", true, ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{R}"))
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 5],
    );
    (scenario, fury)
}

fn assert_target(commit: &CastCommit<'_>, fury: ObjectId, target: TargetRef) {
    // CR 115.1a + CR 601.2c: the spell announces exactly one target.
    assert_eq!(commit.state().stack.len(), 1);
    let entry = &commit.state().stack[0];
    assert_eq!(entry.id, fury);
    assert_eq!(
        declared_targets_in_chain(entry.ability().expect("Fury on the stack")),
        [target]
    );
}

fn assert_finished(outcome: &CastOutcome, fury: ObjectId) {
    // CR 608.2n / CR 608.2b: the instant goes to the graveyard both after
    // resolution and if its only target became illegal.
    outcome.assert_zone(&[fury], Zone::Graveyard);
    assert_eq!(outcome.stack_size(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn player_target_sweeps_only_their_creatures_including_hexproof() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, fury) = setup();
    let [own, hit, other] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 3));
    // Troll Ascetic has hexproof; Silver Knight has protection from red.
    let hexproof = scenario.add_real_card(P1, "Troll Ascetic", Zone::Battlefield, db);
    let protected = scenario.add_real_card(P1, "Silver Knight", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let commit = runner.cast(fury).target_player(P1).commit();
    assert_target(&commit, fury, TargetRef::Player(P1));
    let outcome = commit.resolve();
    assert_finished(&outcome, fury);

    // CR 120.3a: only the targeted player takes 4.
    outcome.assert_life_delta(P1, -4);
    outcome.assert_life_delta(P0, 0);
    outcome.assert_life_delta(P2, 0);
    // CR 120.3e + CR 115.10a + CR 702.11b: each creature takes 1,
    // including the one that an opponent couldn't target.
    outcome.assert_zone(&[own, hit, other, hexproof, protected], Zone::Battlefield);
    assert_eq!(outcome.damage_marked(hit), 1);
    assert_eq!(outcome.damage_marked(hexproof), 1);
    assert_eq!(outcome.damage_marked(own), 0);
    assert_eq!(outcome.damage_marked(other), 0);
    // CR 702.16e + CR 120.4b: protection prevents the red spell's damage.
    assert_eq!(outcome.damage_marked(protected), 0);
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DamagePrevented {
            target: TargetRef::Object(id),
            amount: 1,
            hits,
            is_combat,
            ..
        } if *id == protected
            && hits.get().iter().map(|hit| (hit.source_id, hit.amount, hit.kind, hit.ended)).eq([(fury, 1, Some(DamageKind::Noncombat), Some(1))])
            && *is_combat.get() == Some(false)
    )));
}

#[test]
fn player_target_with_no_creatures_still_takes_four() {
    let (mut scenario, fury) = setup();
    let others = [P0, P2].map(|p| scenario.add_vanilla(p, 2, 3));
    let mut runner = scenario.build();
    let commit = runner.cast(fury).target_player(P1).commit();
    assert_target(&commit, fury, TargetRef::Player(P1));
    let outcome = commit.resolve();
    assert_finished(&outcome, fury);

    // CR 115.10a + CR 120.3a: the legal player target suffices even when
    // no creature qualifies for the second amount.
    outcome.assert_life_delta(P1, -4);
    outcome.assert_life_delta(P0, 0);
    outcome.assert_life_delta(P2, 0);
    outcome.assert_zone(&others, Zone::Battlefield);
    for creature in others {
        assert_eq!(outcome.damage_marked(creature), 0);
    }
}

#[test]
fn planeswalker_must_still_be_legal_and_supplies_its_current_controller() {
    let db = shared_card_db().expect("integration card fixture");
    for leaves in [false, true] {
        let (mut scenario, fury) = setup();
        let walker = scenario.add_real_card(P1, "Chandra Nalaar", Zone::Battlefield, db);
        let [own, former, current] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 3));
        // Wall of Denial has shroud.
        let shroud = scenario.add_real_card(P2, "Wall of Denial", Zone::Battlefield, db);
        let boomerang = scenario.add_real_card(P1, "Boomerang", Zone::Hand, db);
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 2],
        );
        let mut runner = scenario.build();
        let mut commit = runner.cast(fury).target_object(walker).commit();
        assert_target(&commit, fury, TargetRef::Object(walker));
        // CR 306.5b: Chandra Nalaar enters with six loyalty counters.
        let chandra = &commit.state().objects[&walker];
        assert_eq!(chandra.loyalty(Reader::Outside), Some(6));
        assert_eq!(chandra.controller, P1);
        let outcome = if leaves {
            // "Return target permanent to its owner's hand." in response.
            commit
                .act(GameAction::PassPriority)
                .expect("P0 passes so P1 can respond");
            let outcome = commit.cast(boomerang).target_object(walker).resolve();
            outcome.assert_zone(&[boomerang], Zone::Graveyard);
            outcome
        } else {
            // CR 110.2 + CR 608.2h: change control between announcement
            // and resolution without changing the owner or target.
            let chandra = commit.state_mut().objects.get_mut(&walker).unwrap();
            chandra.base_controller = Some(P2);
            chandra.controller = P2;
            commit.resolve()
        };
        assert_finished(&outcome, fury);
        outcome.assert_zone(&[own, former, current, shroud], Zone::Battlefield);
        if leaves {
            // CR 608.2b: losing the only legal target stops the whole spell.
            outcome.assert_zone(&[walker], Zone::Hand);
            assert_eq!(outcome.damage_marked(current), 0);
            assert_eq!(outcome.damage_marked(shroud), 0);
        } else {
            // CR 120.3c: the planeswalker loses four loyalty counters.
            outcome.assert_zone(&[walker], Zone::Battlefield);
            let chandra = &outcome.state().objects[&walker];
            assert_eq!(chandra.owner, P1);
            assert_eq!(chandra.controller, P2);
            assert_eq!(chandra.loyalty(Reader::Outside), Some(2));
            // CR 120.3e + CR 702.18a: shroud doesn't stop untargeted damage.
            assert_eq!(outcome.damage_marked(current), 1);
            assert_eq!(outcome.damage_marked(shroud), 1);
        }
        // CR 608.2c: neither the caster's nor the old controller's creatures
        // qualify, and no player was dealt damage.
        assert_eq!(outcome.damage_marked(own), 0);
        assert_eq!(outcome.damage_marked(former), 0);
        for player in [P0, P1, P2] {
            outcome.assert_life_delta(player, 0);
        }
    }
}
