//! CR 509.1b + CR 611.2c + CR 613.1f: client projection for temporary
//! `CantBeBlocked` grants, sourced only from current Layer 6 attribution.

use engine::game::derived_views::{
    derive_filtered_views, derive_views, ClientGameStateRef, DerivedViews, PermanentStatusView,
};
use engine::game::filter_state_for_viewer;
use engine::game::functioning_abilities::active_static_definitions;
use engine::game::game_object::PhaseOutCause;
use engine::game::layers::evaluate_layers;
use engine::game::phasing::phase_out_object;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::{ContinuousModification, Duration, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::attribution::EffectRef;
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::layers::Layer;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

use PermanentStatusView::CantBeBlocked;

fn grant_cant_be_blocked_until_end_of_turn(
    state: &mut GameState,
    source: engine::types::identifiers::ObjectId,
    recipient: engine::types::identifiers::ObjectId,
) {
    state.add_transient_continuous_effect(
        source,
        P0,
        Duration::UntilEndOfTurn,
        TargetFilter::SpecificObject { id: recipient },
        vec![
            ContinuousModification::AddPower { value: 1 },
            ContinuousModification::AddStaticMode {
                mode: StaticMode::CantBeBlocked,
            },
        ],
        None,
    );
}

#[test]
fn derives_only_the_live_until_end_of_turn_cant_be_blocked_attribution() {
    let mut scenario = GameScenario::new();
    let source = scenario.add_creature(P0, "Grant Source", 0, 1).id();
    let recipient = scenario.add_creature(P0, "Grant Recipient", 2, 2).id();
    let permanent_source = scenario.add_creature(P0, "Permanent Grant", 0, 1).id();
    let permanent_recipient = scenario.add_creature(P0, "Permanent Recipient", 2, 2).id();
    let mut runner = scenario.build();

    // The leading P/T modification proves the projection follows the exact
    // recorded `mod_index`, not merely the owning transient effect.
    grant_cant_be_blocked_until_end_of_turn(runner.state_mut(), source, recipient);
    runner.state_mut().add_transient_continuous_effect(
        permanent_source,
        P0,
        Duration::Permanent,
        TargetFilter::SpecificObject {
            id: permanent_recipient,
        },
        vec![ContinuousModification::AddStaticMode {
            mode: StaticMode::CantBeBlocked,
        }],
        None,
    );
    evaluate_layers(runner.state_mut());

    let state = runner.state();
    assert!(
        active_static_definitions(state, &state.objects[&recipient])
            .any(|definition| definition.mode == StaticMode::CantBeBlocked),
        "reach guard: Layer 6 applied the temporary CantBeBlocked modification"
    );
    assert!(
        active_static_definitions(state, &state.objects[&permanent_recipient])
            .any(|definition| definition.mode == StaticMode::CantBeBlocked),
        "reach guard: Layer 6 applied the permanent CantBeBlocked modification"
    );

    let views = derive_views(state, None);
    assert_eq!(
        views.battlefield_statuses[&recipient],
        [CantBeBlocked {
            source_name: Some("Grant Source".to_owned()),
        }],
        "the live until-end-of-turn grant supplies the public source name"
    );
    assert_eq!(
        views.battlefield_statuses[&permanent_recipient],
        [CantBeBlocked { source_name: None }],
        "the permanent grant still displays a status, but no temporary source label"
    );
}

#[test]
fn wrapper_round_trip_keeps_the_departed_public_source_name() {
    let mut scenario = GameScenario::new();
    let source = scenario.add_creature(P0, "Grant Source", 0, 1).id();
    let recipient = scenario.add_creature(P0, "Grant Recipient", 2, 2).id();
    let mut runner = scenario.build();
    grant_cant_be_blocked_until_end_of_turn(runner.state_mut(), source, recipient);
    evaluate_layers(runner.state_mut());

    let source_owner = runner.state().objects[&source].owner;
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), source, Zone::Graveyard, &mut events);
    assert_eq!(
        runner.state().objects[&source].owner,
        source_owner,
        "reach guard: moving the source preserves the tracked source object"
    );
    assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
    evaluate_layers(runner.state_mut());

    let expected = [CantBeBlocked {
        source_name: Some("Grant Source".to_owned()),
    }];
    let direct = derive_views(runner.state(), Some(P1));
    assert_eq!(direct.battlefield_statuses[&recipient], expected);

    let filtered = filter_state_for_viewer(runner.state(), P1);
    let filtered_views = derive_filtered_views(runner.state(), &filtered, Some(P1));
    assert_eq!(filtered_views.battlefield_statuses[&recipient], expected);

    let json = serde_json::to_string(&ClientGameStateRef::wrap_filtered(
        runner.state(),
        &filtered,
        Some(P1),
    ))
    .expect("serialize filtered client state");
    let wire: serde_json::Value = serde_json::from_str(&json).expect("inspect client wire shape");
    assert_eq!(
        wire["derived"]["battlefield_statuses"][recipient.0.to_string()],
        serde_json::json!([{ "kind": "cant_be_blocked", "source_name": "Grant Source" }]),
        "the wire keeps a departed public source's recorded name, not its object id"
    );
    // A `wrap_filtered` payload is a viewer projection, which
    // `reject_viewer_projection_as_authority` refuses at decode; this claim is about the
    // `derived` half, so decode exactly that.
    let round: DerivedViews =
        serde_json::from_value(wire["derived"].clone()).expect("deserialize derived views");
    assert_eq!(round.battlefield_statuses[&recipient], expected);

    let empty_wire = serde_json::to_value(ClientGameStateRef::wrap(
        &GameState::new_two_player(42),
        None,
    ))
    .expect("serialize empty client state");
    assert!(
        empty_wire["derived"].get("battlefield_statuses").is_none(),
        "the empty status map is omitted from the wire payload"
    );
}

#[test]
fn phased_out_source_keeps_its_recorded_public_name() {
    let mut scenario = GameScenario::new();
    let source = scenario.add_creature(P0, "Grant Source", 0, 1).id();
    let recipient = scenario.add_creature(P0, "Grant Recipient", 2, 2).id();
    let mut runner = scenario.build();
    grant_cant_be_blocked_until_end_of_turn(runner.state_mut(), source, recipient);
    evaluate_layers(runner.state_mut());

    let mut events = Vec::new();
    phase_out_object(
        runner.state_mut(),
        source,
        PhaseOutCause::Directly,
        &mut events,
    );
    evaluate_layers(runner.state_mut());

    assert!(
        runner.state().objects[&source].is_phased_out(),
        "reach guard: the source remains in the battlefield zone while phased out"
    );
    assert_eq!(
        derive_views(runner.state(), None).battlefield_statuses[&recipient],
        [CantBeBlocked {
            source_name: Some("Grant Source".to_owned()),
        }],
        "phasing out the source does not erase the name recorded when the grant began"
    );
}

#[test]
fn first_departed_grant_keeps_its_name_instead_of_using_a_later_source() {
    let mut scenario = GameScenario::new();
    let first_source = scenario.add_creature(P0, "First Grant Source", 0, 1).id();
    let later_source = scenario.add_creature(P0, "Later Grant Source", 0, 1).id();
    let recipient = scenario.add_creature(P0, "Grant Recipient", 2, 2).id();
    let mut runner = scenario.build();
    grant_cant_be_blocked_until_end_of_turn(runner.state_mut(), first_source, recipient);
    grant_cant_be_blocked_until_end_of_turn(runner.state_mut(), later_source, recipient);
    evaluate_layers(runner.state_mut());

    let mut events = Vec::new();
    move_to_zone(
        runner.state_mut(),
        first_source,
        Zone::Graveyard,
        &mut events,
    );
    evaluate_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&first_source].zone, Zone::Graveyard);

    assert!(
        runner.state().objects[&later_source].is_phased_in(),
        "reach guard: the later matching source remains public"
    );
    assert_eq!(
        derive_views(runner.state(), None).battlefield_statuses[&recipient],
        [CantBeBlocked {
            source_name: Some("First Grant Source".to_owned()),
        }],
        "the first matching grant still supplies its public name after its source leaves"
    );
}

const ROGUES_PASSAGE_ORACLE: &str =
    "{T}: Add {C}.\n{4}, {T}: Target creature can't be blocked this turn.";

/// CR 509.1b + CR 611.2c + CR 613.1f + CR 514.2: a resolved Rogues Passage
/// activation registers a target-bound, Layer 6 `CantBeBlocked` grant, which
/// remains client-visible only through this turn's cleanup.
#[test]
fn rogues_passage_activation_projects_only_its_target_until_cleanup() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let passage = scenario
        .add_land_from_oracle(P0, "Rogues Passage", ROGUES_PASSAGE_ORACLE)
        .id();
    let target = scenario.add_creature(P0, "Target Creature", 2, 2).id();
    let non_target = scenario.add_creature(P0, "Non-target Creature", 2, 2).id();
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    // The verbatim Oracle text supplies the mana ability first and the target
    // grant second; activate the latter through the production target-selection
    // and resolution pipeline rather than installing a synthetic effect.
    runner.activate(passage, 1).target_object(target).resolve();
    evaluate_layers(runner.state_mut());

    let ability_attribution = runner.state().attribution[&target]
        .by_layer
        .get(&Layer::Ability)
        .expect("the target must have a live Layer 6 attribution");
    assert!(
        ability_attribution.iter().any(|effect_ref| {
            let EffectRef::Transient { id, mod_index } = effect_ref else {
                return false;
            };
            runner
                .state()
                .transient_continuous_effects
                .iter()
                .find(|effect| effect.id == *id)
                .is_some_and(|effect| {
                    effect.source_id == passage
                        && effect.duration == Duration::UntilEndOfTurn
                        && matches!(
                            effect.modifications.get(*mod_index),
                            Some(ContinuousModification::AddStaticMode {
                                mode: StaticMode::CantBeBlocked
                            })
                        )
                })
        }),
        "the real Rogues Passage grant must be attributed as its live UET Layer 6 CantBeBlocked modification"
    );

    let views = derive_views(runner.state(), None);
    assert_eq!(
        views.battlefield_statuses[&target],
        [CantBeBlocked {
            source_name: Some("Rogues Passage".to_owned()),
        }],
        "the targeted creature's status names Rogues Passage"
    );
    assert!(
        !views.battlefield_statuses.contains_key(&non_target),
        "a creature not selected during activation must not receive the badge"
    );

    // Cross CR 514.2 through the production action pipeline. The phase helpers
    // may stop at an intermediate priority window; legal_actions also advances
    // through the empty combat declarations, and the turn counter proves cleanup
    // has actually completed.
    let start_turn = runner.state().turn_number;
    let mut crossed_turn = false;
    for _ in 0..400 {
        if runner.state().turn_number > start_turn {
            crossed_turn = true;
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
                        GameAction::DeclareAttackers { .. }
                            | GameAction::DeclareBlockers { .. }
                            | GameAction::SelectCards { .. }
                            | GameAction::ChooseTarget { .. }
                    )
                })
            })
            .cloned();
        match progress {
            Some(action) => {
                if runner.act(action).is_err() {
                    break;
                }
            }
            None => break,
        }
    }
    assert!(
        crossed_turn,
        "the game must advance past the turn containing the Rogues Passage activation; parked at turn {} phase {:?} waiting {:?}",
        runner.state().turn_number,
        runner.state().phase,
        runner.state().waiting_for,
    );
    evaluate_layers(runner.state_mut());
    assert!(
        !derive_views(runner.state(), None)
            .battlefield_statuses
            .contains_key(&target),
        "CR 514.2: the this-turn CantBeBlocked grant must disappear after cleanup"
    );
}
