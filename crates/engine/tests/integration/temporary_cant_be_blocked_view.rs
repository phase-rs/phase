//! CR 509.1b + CR 611.2c + CR 613.1f: client projection for temporary
//! `CantBeBlocked` grants, sourced only from current Layer 6 attribution.

use crate::support::{restore, save, shared_card_db};
use engine::game::derived_views::ClientGameStateRef;
use engine::game::filter_state_for_viewer;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, Duration, TargetRef};
use engine::types::actions::GameAction;
use engine::types::attribution::EffectRef;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::layers::Layer;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;
use serde_json::{json, Value};

const PASSAGE: &str = "Rogue's Passage";

struct PassageScenario {
    runner: GameRunner,
    passage: ObjectId,
    target: ObjectId,
    non_target: ObjectId,
    response: Option<ObjectId>,
}

fn passage_scenario(response: Option<&str>) -> PassageScenario {
    let mut scenario = GameScenario::new();
    let (passage, target, non_target) = place_passage_and_creatures(&mut scenario);
    let db = shared_card_db().expect("printed card fixture");
    let response = response.map(|name| scenario.add_real_card(P1, name, Zone::Hand, db));
    PassageScenario {
        runner: scenario.build(),
        passage,
        target,
        non_target,
        response,
    }
}

fn place_passage_and_creatures(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().expect("printed card fixture");
    scenario.at_phase(Phase::PreCombatMain);
    let passage = scenario.add_real_card(P0, PASSAGE, Zone::Battlefield, db);
    let target = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let non_target = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.with_mana_pool(
        P1,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_real_card(P1, "Island", Zone::Library, db);
    (passage, target, non_target)
}

/// CR 602.2a + CR 602.2b: leave the chosen, paid ability on the stack so an
/// instant can respond before it resolves.
fn activate_passage(runner: &mut GameRunner, passage: ObjectId, target: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: passage,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the passage's second ability");
    let choice = TargetRef::Object(target);
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Rogue's Passage must offer its creature target");
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(target_slots[0].legal_targets.contains(&choice));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(choice),
        })
        .expect("commit the activation");
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("pay four mana from the pool");
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, passage);
    assert!(runner.state().objects[&passage].tapped);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

// Follow the actual Layer 6 attribution, then inspect the name recorded by
// resolution, independently of whether the view can read or serialize it.
fn assert_source_capture(state: &GameState, source: ObjectId, target: ObjectId, name: &str) {
    let effects = state.attribution[&target]
        .by_layer
        .get(&Layer::Ability)
        .expect("the target has a live Layer 6 grant");
    let grant = effects
        .iter()
        .find_map(|effect_ref| {
            let EffectRef::Transient { id, mod_index } = effect_ref else {
                return None;
            };
            state.transient_continuous_effects.iter().find(|effect| {
                effect.id == *id
                    && effect.source_id == source
                    && effect.duration == Duration::UntilEndOfTurn
                    && matches!(
                        effect.modifications.get(*mod_index),
                        Some(ContinuousModification::AddStaticMode {
                            mode: StaticMode::CantBeBlocked
                        })
                    )
            })
        })
        .expect("the resolved activation supplies the target's this-turn grant");
    assert_eq!(grant.public_source_name.get().as_deref(), Some(name));
}

fn assert_wire_status(
    state: &GameState,
    target: ObjectId,
    non_target: ObjectId,
    expected: Option<&Value>,
) {
    // The Full server filters for the seat (u8::MAX for spectators), then
    // projects with no decision viewer for that spectator.
    for viewer in [Some(P0), Some(P1), None] {
        let filtered = filter_state_for_viewer(state, viewer.unwrap_or(PlayerId(u8::MAX)));
        let json =
            serde_json::to_value(ClientGameStateRef::wrap_filtered(state, &filtered, viewer))
                .expect("serialize the viewer-filtered wire view");
        let statuses = &json["derived"]["battlefield_statuses"];
        assert_eq!(
            statuses.get(target.0.to_string()),
            expected,
            "target status on the wire for {viewer:?}",
        );
        assert!(
            statuses.get(non_target.0.to_string()).is_none(),
            "untargeted creature has no status on the wire for {viewer:?}",
        );
    }
}

fn assert_named_grant(scenario: &PassageScenario) {
    let state = scenario.runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_source_capture(state, scenario.passage, scenario.target, PASSAGE);
    assert_wire_status(
        state,
        scenario.target,
        scenario.non_target,
        Some(&json!([{ "kind": "cant_be_blocked", "source_name": PASSAGE }])),
    );
}

// CR 514.2: play through cleanup, then check the same wire rows for all viewers.
fn assert_grant_expires_in_cleanup(scenario: &mut PassageScenario) {
    let runner = &mut scenario.runner;
    let start_turn = runner.state().turn_number;
    for _ in 0..400 {
        if runner.state().turn_number > start_turn {
            break;
        }
        let actions = engine::ai_support::legal_actions(runner.state());
        let progress = actions
            .iter()
            .find(|action| matches!(action, GameAction::PassPriority))
            .or_else(|| {
                actions.iter().find(|action| {
                    matches!(
                        action,
                        GameAction::DeclareAttackers { .. } | GameAction::DeclareBlockers { .. }
                    )
                })
            })
            .cloned()
            .expect("the board offers a way to pass through the turn");
        runner.act(progress).expect("advance toward cleanup");
    }
    assert!(
        runner.state().turn_number > start_turn,
        "the turn containing the grant must have ended; parked at {:?}",
        runner.state().waiting_for,
    );
    assert_eq!(
        runner.state().objects[&scenario.target].zone,
        Zone::Battlefield
    );
    assert_wire_status(runner.state(), scenario.target, scenario.non_target, None);
}

#[test]
fn rogues_passage_activation_projects_only_its_target_until_cleanup() {
    let mut scenario = passage_scenario(None);
    activate_passage(&mut scenario.runner, scenario.passage, scenario.target);
    scenario.runner.resolve_top();
    assert_named_grant(&scenario);
    assert_grant_expires_in_cleanup(&mut scenario);
}

/// CR 113.7a + CR 611.2a: the activation can resolve independently of
/// the bounced or phased-out Passage, and its grant lasts for the turn.
fn check_response_timing(
    spell: &str,
    before_resolution: bool,
    check_source: impl Fn(&GameState, ObjectId),
) {
    let mut scenario = passage_scenario(Some(spell));
    let passage = scenario.passage;
    let runner = &mut scenario.runner;
    activate_passage(runner, passage, scenario.target);
    if !before_resolution {
        runner.resolve_top();
        assert!(runner.state().stack.is_empty());
        assert_source_capture(runner.state(), passage, scenario.target, PASSAGE);
    }

    let response = scenario.response.expect("opponent has the response spell");
    resolve_opponent_response(runner, response, passage);
    check_source(runner.state(), passage);
    if before_resolution {
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, passage);
        runner.resolve_top();
    }

    assert_named_grant(&scenario);
    assert_grant_expires_in_cleanup(&mut scenario);
}

fn resolve_opponent_response(runner: &mut GameRunner, response: ObjectId, passage: ObjectId) {
    let pending = runner.state().stack.len();
    // CR 117.4: let the opponent act without passing the activation off
    // the stack, then resolve only their response.
    runner
        .act(GameAction::PassPriority)
        .expect("pass to the opponent");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(response).target_object(passage).commit();
    assert_eq!(runner.state().stack.len(), pending + 1);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&response].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), pending);
}

fn check_bounced(state: &GameState, passage: ObjectId) {
    assert_eq!(state.objects[&passage].zone, Zone::Hand);
}

fn check_phased_out(state: &GameState, passage: ObjectId) {
    // CR 702.26d: Reality Ripple phases it out without moving it to a new zone.
    assert_eq!(state.objects[&passage].zone, Zone::Battlefield);
    assert!(state.objects[&passage].is_phased_out());
}

#[test]
fn rogues_passage_name_survives_bounce_before_resolution() {
    check_response_timing("Boomerang", true, check_bounced);
}

#[test]
fn rogues_passage_name_survives_bounce_after_resolution() {
    check_response_timing("Boomerang", false, check_bounced);
}

#[test]
fn rogues_passage_name_survives_phasing_before_resolution() {
    check_response_timing("Reality Ripple", true, check_phased_out);
}

#[test]
fn rogues_passage_name_survives_phasing_after_resolution() {
    check_response_timing("Reality Ripple", false, check_phased_out);
}

#[test]
fn first_departed_grant_keeps_its_name_instead_of_using_a_later_source() {
    let mut scenario = GameScenario::new();
    let (passage, target, non_target) = place_passage_and_creatures(&mut scenario);
    let db = shared_card_db().expect("printed card fixture");
    let bounce = scenario.add_real_card(P1, "Boomerang", Zone::Hand, db);
    let tunnel = scenario.add_real_card(P0, "Escape Tunnel", Zone::Battlefield, db);
    let mut runner = scenario.build();

    activate_passage(&mut runner, passage, target);
    runner.resolve_top();
    resolve_opponent_response(&mut runner, bounce, passage);
    check_bounced(runner.state(), passage);
    runner.activate(tunnel, 1).target_object(target).resolve();

    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.objects[&tunnel].zone, Zone::Graveyard);
    assert_source_capture(state, passage, target, PASSAGE);
    assert_source_capture(state, tunnel, target, "Escape Tunnel");
    assert_wire_status(
        state,
        target,
        non_target,
        Some(&json!([{ "kind": "cant_be_blocked", "source_name": PASSAGE }])),
    );
}

/// CR 509.1b: a permanent's own restriction displays without a grant source.
#[test]
fn intrinsic_cant_be_blocked_has_no_temporary_source_name() {
    let mut scenario = GameScenario::new();
    let db = shared_card_db().expect("printed card fixture");
    let stalker = scenario.add_real_card(P0, "Invisible Stalker", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let runner = scenario.build();

    assert_wire_status(
        runner.state(),
        stalker,
        bears,
        Some(&json!([{ "kind": "cant_be_blocked" }])),
    );
}

#[test]
fn legacy_save_names_only_a_source_still_in_plain_sight() {
    // The Passage stays in play, returns to its owner's hand, or phases out.
    for (response, named) in [
        (None, true),
        (Some("Boomerang"), false),
        (Some("Reality Ripple"), false),
    ] {
        let mut scenario = passage_scenario(response);
        activate_passage(&mut scenario.runner, scenario.passage, scenario.target);
        scenario.runner.resolve_top();
        if let Some(spell) = scenario.response {
            resolve_opponent_response(&mut scenario.runner, spell, scenario.passage);
        }
        assert_named_grant(&scenario);
        assert_older_save_row(&scenario, named);
    }
}

/// The source is still on the battlefield, but as a face-down creature.
#[test]
fn legacy_save_does_not_name_a_source_that_was_turned_face_down() {
    let mut setup = GameScenario::new();
    let (passage, target, non_target) = place_passage_and_creatures(&mut setup);
    let db = shared_card_db().expect("printed card fixture");
    let [uprising, cyber] = ["Elemental Uprising", "Cyber Conversion"]
        .map(|name| setup.add_real_card(P0, name, Zone::Hand, db));
    let mut scenario = PassageScenario {
        runner: setup.build(),
        passage,
        target,
        non_target,
        response: None,
    };
    let runner = &mut scenario.runner;
    activate_passage(runner, passage, target);
    runner.resolve_top();
    for (spell, mana) in [
        (uprising, [ManaType::Green, ManaType::Colorless]),
        (cyber, [ManaType::Blue, ManaType::Blue]),
    ] {
        for kind in mana {
            let unit = ManaUnit::new(kind, ObjectId(0), false, vec![]);
            runner.state_mut().players[0].mana_pool.add(unit);
        }
        let outcome = runner.cast(spell).target_object(passage).resolve();
        outcome.assert_zone(&[spell], Zone::Graveyard);
    }
    let source = &runner.state().objects[&passage];
    assert_eq!((source.zone, source.face_down), (Zone::Battlefield, true));
    assert_older_save_row(&scenario, false);
}

/// Drops the display field that the older save writer did not have, not the grant
/// that the production resolver made, and reads the pill after a restore.
fn assert_older_save_row(scenario: &PassageScenario, named: bool) {
    let mut legacy = save(&scenario.runner);
    let grant = legacy["state"]["transient_continuous_effects"][0]
        .as_object_mut()
        .expect("saved grant");
    assert_eq!(grant.remove("public_source_name"), Some(json!(PASSAGE)));
    let restored = restore(&legacy).expect("restore the older save");
    let mut row = json!({ "kind": "cant_be_blocked" });
    if named {
        row["source_name"] = json!(PASSAGE);
    }
    assert_wire_status(
        &restored,
        scenario.target,
        scenario.non_target,
        Some(&json!([row])),
    );
}
