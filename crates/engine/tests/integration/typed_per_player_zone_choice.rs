//! Typed resolution of a public, chooser-local instruction (CR 101.4, 608.2d).

use engine::game::effects::resolve_ability_chain;
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, CardSelectionMode, ContinuousModification,
    ControllerRef, DistributedZoneChoice, Duration, Effect, EffectError, EffectKind, FilterProp,
    PerPlayerScope, QuantityExpr, SubAbilityLink, TargetFilter, TargetRef, TypedFilter,
    ZoneChoiceCandidateSource, ZoneChoiceChooser, ZoneOwner,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::{Phase, TurnDirection};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn choice(scope: PerPlayerScope, zone: Zone, up_to: bool) -> Effect {
    Effect::ChooseFromZone {
        chooser: ZoneChoiceChooser::Each(DistributedZoneChoice::Scope(scope)),
        zone_owner: ZoneOwner::Each(scope),
        zone,
        count: 1,
        up_to,
        selection: CardSelectionMode::Chosen,
        filter: Some(TargetFilter::Typed(TypedFilter::creature())),
        candidate_source: ZoneChoiceCandidateSource::Direct,
        additional_zones: vec![],
        reciprocal_role: None,
        gather_role: None,
        constraint: None,
    }
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(4, 11682);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn grave(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_creature_to_graveyard(player, name, 1, 1).id()
}

fn ability_source(scenario: &mut GameScenario, effects: Vec<Effect>) -> ObjectId {
    ordered_ability_source(scenario, P0, effects, None)
}

fn ordered_ability_source(
    scenario: &mut GameScenario,
    controller: PlayerId,
    effects: Vec<Effect>,
    starting_with: Option<ControllerRef>,
) -> ObjectId {
    let tail = AbilityDefinition::new(
        AbilityKind::Database,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    );
    let mut ability = effects.into_iter().rev().fold(tail, |mut tail, effect| {
        tail.sub_link = SubAbilityLink::SequentialSibling;
        let mut head = AbilityDefinition::new(AbilityKind::Database, effect);
        head.sub_ability = Some(Box::new(tail));
        head
    });
    ability.kind = AbilityKind::Activated;
    ability.starting_with = starting_with.map(Into::into);
    scenario
        .add_artifact_from_oracle(controller, "Choice source", "")
        .with_ability_definition(ability.cost(AbilityCost::Tap))
        .id()
}

fn activate(runner: &mut GameRunner, source: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
}

fn prompt(state: &GameState, actor: PlayerId, mut expected: Vec<ObjectId>) {
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &state.waiting_for else {
        panic!("expected a zone choice, got {:?}", state.waiting_for);
    };
    assert_eq!(*player, actor);
    let mut offered = cards.clone();
    offered.sort();
    expected.sort();
    assert_eq!(offered, expected);
    let frame = state.active_per_player_zone_choice().unwrap();
    assert_eq!(frame.current, Some(actor));
}

fn assert_public_history(state: &GameState, rows: &[Value]) {
    use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};

    let frame = state.active_per_player_zone_choice().unwrap();
    let expected = (!rows.is_empty()).then(|| json!(rows));
    assert_eq!(json!(frame).get("prior_choices"), expected.as_ref());
    let prompt = json!(state.waiting_for);
    assert_eq!(prompt["data"].get("prior_choices"), expected.as_ref());
    for viewer in [Some(P0), Some(P1), Some(P2), Some(P3), None] {
        let view = match viewer {
            Some(player) => filter_state_for_viewer(state, player),
            None => filter_state_for_unseated_viewer(state),
        };
        assert!(view.resolution_stack.is_empty());
        let projected = json!(view.waiting_for);
        assert_eq!(projected["data"].get("prior_choices"), expected.as_ref());
        if let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &state.waiting_for {
            if viewer == Some(*player) {
                assert_eq!(projected["data"]["cards"], json!(cards));
            } else {
                assert_eq!(
                    projected["data"]["cards"],
                    json!(vec![ObjectId(0); cards.len()])
                );
            }
        }
    }
}

fn answer(player: PlayerId, id: ObjectId, name: Option<&str>) -> Value {
    json!({"player": player, "chosen": {"id": id, "public_name": name}})
}

fn decline(player: PlayerId) -> Value {
    json!({"player":player,"chosen": null})
}

fn pick(state: &mut GameState, actor: PlayerId, cards: &[ObjectId]) {
    let result = apply(
        state,
        actor,
        GameAction::SelectCards {
            cards: cards.to_vec(),
        },
    )
    .unwrap();
    assert_eq!(result.waiting_for, state.waiting_for);
}

fn expect_complete(state: &GameState, before: i32, set: TrackedSetId, members: &[ObjectId]) {
    assert!(state.active_per_player_zone_choice().is_none());
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[0].life, before + 1);
    assert_eq!(state.tracked_object_sets[&set], members);
}

#[test]
fn required_opponents_pick_only_from_their_own_graves_and_publish_a_fresh_set() {
    let mut scene = scenario();
    let prior = scene.add_creature(P0, "Prior choice", 1, 1).id();
    let outsider = grave(&mut scene, P0, "Controller grave");
    let one = grave(&mut scene, P1, "One");
    let other_one = grave(&mut scene, P1, "Other one");
    let two = grave(&mut scene, P2, "Two");
    let other_two = grave(&mut scene, P2, "Other two");
    scene.add_land_to_graveyard(P1, "Land one");
    scene.add_land_to_graveyard(P2, "Land two");
    let source = ability_source(
        &mut scene,
        vec![
            choice(PerPlayerScope::AllPlayers, Zone::Battlefield, false),
            choice(PerPlayerScope::Opponents, Zone::Graveyard, false),
        ],
    );
    let mut runner = scene.build();
    // The ability's controller has priority on P2's turn.
    runner.state_mut().active_player = P2;
    let before = runner.life(P0);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P0, vec![prior]);
    pick(state, P0, &[prior]);
    let earlier = state.chain_tracked_set_id.unwrap();
    assert_eq!(state.tracked_object_sets[&earlier], [prior]);
    prompt(state, P2, vec![two, other_two]);
    assert_public_history(state, &[]);
    for rejected in [vec![outsider], vec![two, other_two], vec![]] {
        assert!(apply(state, P2, GameAction::SelectCards { cards: rejected }).is_err());
        prompt(state, P2, vec![two, other_two]);
        assert_eq!(state.chain_tracked_set_id, Some(earlier));
    }
    pick(state, P2, &[two]);
    let set = state.chain_tracked_set_id.unwrap();
    assert_ne!(set, earlier);
    assert_eq!(state.tracked_object_sets[&set], [two]);
    assert_eq!(state.players[0].life, before);
    prompt(state, P1, vec![one, other_one]);
    pick(state, P1, &[one]);
    expect_complete(state, before, set, &[two, one]);
    assert_eq!(state.tracked_object_sets[&earlier], [prior]);
    for id in [one, two, outsider, other_one, other_two] {
        assert_eq!(state.objects[&id].zone, Zone::Graveyard);
    }
}

#[test]
fn opponents_excludes_a_teammate_with_a_legal_card() {
    let mut scene = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 53);
    scene.at_phase(Phase::PreCombatMain);
    grave(&mut scene, P1, "Teammate grave");
    let two = grave(&mut scene, P2, "Opponent grave");
    let source = ability_source(
        &mut scene,
        vec![choice(PerPlayerScope::Opponents, Zone::Graveyard, false)],
    );
    let mut runner = scene.build();
    activate(&mut runner, source);
    prompt(runner.state(), P2, vec![two]);
    let set = TrackedSetId(runner.state().next_tracked_set_id);
    pick(runner.state_mut(), P2, &[two]);
    assert!(runner.state().active_per_player_zone_choice().is_none());
    assert_eq!(runner.state().tracked_object_sets[&set], [two]);
}

fn borrow(state: &mut GameState, id: ObjectId, controller: PlayerId) {
    state.add_transient_continuous_effect(
        id,
        controller,
        Duration::Permanent,
        TargetFilter::SpecificObject { id },
        vec![ContinuousModification::ChangeController],
        None,
    );
    engine::game::layers::mark_layers_full(state);
    engine::game::layers::evaluate_layers(state);
    assert_eq!(state.objects[&id].controller, controller);
}

fn four_graves(scene: &mut GameScenario) -> [ObjectId; 4] {
    [P0, P1, P2, P3].map(|seat| grave(scene, seat, &format!("Grave of {}", seat.0)))
}

fn start_ordered(
    mut scene: GameScenario,
    controller: PlayerId,
    active: PlayerId,
    direction: TurnDirection,
    first: Option<ControllerRef>,
) -> GameRunner {
    scene.at_phase(Phase::PreCombatMain);
    let source = ordered_ability_source(
        &mut scene,
        controller,
        vec![choice(PerPlayerScope::AllPlayers, Zone::Graveyard, false)],
        first,
    );
    let mut runner = scene.build();
    let state = runner.state_mut();
    state.active_player = active;
    state.turn_direction = direction;
    state.priority_player = controller;
    state.waiting_for = WaitingFor::Priority { player: controller };
    activate(&mut runner, source);
    runner
}

fn election(state: &GameState, elector: PlayerId, offered: &[PlayerId]) {
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
        player, candidates, purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder, ..
    } if *player == elector && candidates == offered),
        "got {:?}",
        state.waiting_for
    );
    assert_eq!(state.active_per_player_zone_choice().unwrap().current, None);
}

fn elect(state: &mut GameState, elector: PlayerId, next: PlayerId) {
    let result = apply(
        state,
        elector,
        GameAction::ChooseZoneOpponentChooser { opponent: next },
    )
    .unwrap();
    assert_eq!(result.waiting_for, state.waiting_for);
}

fn take_own(state: &mut GameState, seat: PlayerId, graves: &[ObjectId; 4]) -> ObjectId {
    let card = graves[seat.0 as usize];
    prompt(state, seat, vec![card]);
    pick(state, seat, &[card]);
    card
}

fn completed_order(
    state: &GameState,
    controller: PlayerId,
    before: i32,
    set: TrackedSetId,
    chosen: &[ObjectId],
) {
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.active_per_player_zone_choice().is_none());
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert_eq!(
        engine::game::players::team_life_total(state, controller),
        before + 1
    );
    assert_eq!(state.tracked_object_sets[&set], chosen);
}

#[test]
fn shared_team_election_validates_the_live_frame_and_survives_restore() {
    let mut scene = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 53);
    let graves = four_graves(&mut scene);
    let runner = start_ordered(scene, P0, P0, TurnDirection::Normal, None);
    election(runner.state(), P0, &[P0, P1]);
    let mut state = restored(runner.state());
    election(&state, P0, &[P0, P1]);
    let life = engine::game::players::team_life_total(&state, P0);
    let set = TrackedSetId(state.next_tracked_set_id);
    let original = state.waiting_for.clone();
    // P2 has an unfinished, legal pool throughout. Only its side is wrong.
    for (actor, pick, displayed) in [
        (P0, P2, vec![P0, P1]),
        (P0, P2, vec![P0, P1, P2]),
        (P2, P1, vec![P0, P1]),
    ] {
        let WaitingFor::ChooseFromZoneOpponentChooser {
            player, candidates, ..
        } = &mut state.waiting_for
        else {
            unreachable!()
        };
        let offered = displayed.contains(&pick);
        *player = actor;
        *candidates = displayed;
        let before = snapshot(&state);
        let error = apply(
            &mut state,
            actor,
            GameAction::ChooseZoneOpponentChooser { opponent: pick },
        )
        .unwrap_err();
        if offered {
            assert!(
                matches!(error, engine::game::engine::EngineError::InvalidAction(ref reason)
                if reason.contains("invalid election for the current choice group")),
                "{error:?}"
            );
        }
        assert_eq!(snapshot(&state), before);
    }
    state.waiting_for = original;
    election(&state, P0, &[P0, P1]);
    elect(&mut state, P0, P1);
    prompt(&state, P1, vec![graves[1]]);
    let mut state = restored(&state);
    let mut chosen = vec![
        take_own(&mut state, P1, &graves),
        take_own(&mut state, P0, &graves),
    ];
    election(&state, P2, &[P2, P3]);
    let mut rows = vec![
        answer(P1, graves[1], Some("Grave of 1")),
        answer(P0, graves[0], Some("Grave of 0")),
    ];
    assert_public_history(&state, &rows);
    let mut state = restored(&state);
    election(&state, P2, &[P2, P3]);
    assert!(apply(
        &mut state,
        P2,
        GameAction::ChooseZoneOpponentChooser { opponent: P0 }
    )
    .is_err());
    assert_public_history(&state, &rows);
    elect(&mut state, P2, P3);
    assert_public_history(&state, &rows);
    let mut state = restored(&state);
    prompt(&state, P3, vec![graves[3]]);
    assert_public_history(&state, &rows);
    chosen.push(take_own(&mut state, P3, &graves));
    rows.push(answer(P3, graves[3], Some("Grave of 3")));
    assert_public_history(&state, &rows);
    chosen.push(take_own(&mut state, P2, &graves));
    completed_order(&state, P0, life, set, &chosen);
}

#[test]
fn starting_teammate_personally_chooses_before_the_other_team_orders_its_choices() {
    let mut scene = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 53);
    let graves = four_graves(&mut scene);
    let mut runner = start_ordered(
        scene,
        P1,
        P2,
        TurnDirection::Normal,
        Some(ControllerRef::You),
    );
    let state = runner.state_mut();
    let life = engine::game::players::team_life_total(state, P1);
    let set = TrackedSetId(state.next_tracked_set_id);
    let mut chosen = vec![take_own(state, P1, &graves), take_own(state, P0, &graves)];
    election(state, P2, &[P2, P3]);
    let before = snapshot(state);
    assert!(apply(
        state,
        P2,
        GameAction::ChooseZoneOpponentChooser { opponent: P1 }
    )
    .is_err());
    assert_eq!(snapshot(state), before);
    elect(state, P2, P3);
    chosen.extend([take_own(state, P3, &graves), take_own(state, P2, &graves)]);
    completed_order(state, P1, life, set, &chosen);
}

fn heroes() -> GameScenario {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    GameScenario::new_with_format(format, 4, 11682)
}

#[test]
fn starting_hero_leaves_the_other_two_choices_to_the_heroes_representative() {
    for (first, candidates) in [(P1, [P2, P3]), (P2, [P1, P3])] {
        let mut scene = heroes();
        let graves = four_graves(&mut scene);
        let mut runner = start_ordered(
            scene,
            first,
            P0,
            TurnDirection::Normal,
            Some(ControllerRef::You),
        );
        let state = runner.state_mut();
        let life = engine::game::players::team_life_total(state, first);
        let set = TrackedSetId(state.next_tracked_set_id);
        let mut chosen = vec![take_own(state, first, &graves)];
        election(state, P1, &candidates);
        elect(state, P1, P3);
        for seat in [P3, candidates[0], P0] {
            chosen.push(take_own(state, seat, &graves));
        }
        completed_order(state, first, life, set, &chosen);
    }
}

#[test]
fn restored_heroes_election_refreshes_its_representative_and_preserves_an_elected_chooser() {
    let mut scene = heroes();
    let graves = four_graves(&mut scene);
    let runner = start_ordered(scene, P0, P1, TurnDirection::Normal, None);
    election(runner.state(), P1, &[P1, P2, P3]);
    for already_elected in [false, true] {
        let mut state = restored(runner.state());
        let life = engine::game::players::team_life_total(&state, P0);
        let set = TrackedSetId(state.next_tracked_set_id);
        election(&state, P1, &[P1, P2, P3]);
        if already_elected {
            elect(&mut state, P1, P3);
            prompt(&state, P3, vec![graves[3]]);
            state = restored(&state);
            prompt(&state, P3, vec![graves[3]]);
        }
        apply(&mut state, P1, GameAction::Concede { player_id: P1 }).unwrap();
        if !already_elected {
            election(&state, P2, &[P2, P3]);
            elect(&mut state, P2, P3);
        }
        let chosen = [P3, P2, P0].map(|seat| take_own(&mut state, seat, &graves));
        completed_order(&state, P0, life, set, &chosen);
    }
}

#[test]
fn reversed_turn_order_walks_from_the_explicit_anchor_even_when_its_pool_is_empty() {
    for (controller, first, empty, expected) in [
        (P2, ControllerRef::You, true, vec![P1, P0, P3]),
        (P2, ControllerRef::You, false, vec![P2, P1, P0, P3]),
        (
            P0,
            ControllerRef::SpecificPlayer { id: P2 },
            false,
            vec![P2, P1, P0, P3],
        ),
    ] {
        let mut scene = scenario();
        let graves = [P0, P1, P2, P3].map(|seat| {
            if empty && seat == P2 {
                scene.add_land_to_graveyard(seat, "No legal card").id()
            } else {
                grave(&mut scene, seat, "Legal creature")
            }
        });
        let mut runner = start_ordered(scene, controller, P0, TurnDirection::Reversed, Some(first));
        let state = runner.state_mut();
        let life = engine::game::players::team_life_total(state, controller);
        let set = TrackedSetId(state.next_tracked_set_id);
        let chosen: Vec<_> = expected
            .into_iter()
            .map(|seat| take_own(state, seat, &graves))
            .collect();
        completed_order(state, controller, life, set, &chosen);
    }
}

#[test]
fn single_maker_can_elect_a_pool_on_a_later_team() {
    let mut scene = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 53);
    scene.at_phase(Phase::PreCombatMain);
    let graves = four_graves(&mut scene);
    let mut head = choice(PerPlayerScope::AllPlayers, Zone::Graveyard, false);
    if let Effect::ChooseFromZone { chooser, .. } = &mut head {
        *chooser = ZoneChoiceChooser::Controller;
    }
    let source = ability_source(&mut scene, vec![head]);
    let mut runner = scene.build();
    activate(&mut runner, source);
    let state = runner.state_mut();
    let life = engine::game::players::team_life_total(state, P0);
    let set = TrackedSetId(state.next_tracked_set_id);
    let mut remaining = vec![P0, P1, P2, P3];
    let mut chosen = vec![];
    for seat in [P3, P1, P2, P0] {
        if remaining.len() > 1 {
            election(state, P0, &remaining);
            elect(state, P0, seat);
        }
        let card = graves[seat.0 as usize];
        assert!(
            matches!(&state.waiting_for,WaitingFor::ChooseFromZoneChoice {player,cards,..} if *player==P0 && cards==&[card])
        );
        assert_eq!(
            state.active_per_player_zone_choice().unwrap().current,
            Some(seat)
        );
        pick(state, P0, &[card]);
        chosen.push(card);
        remaining.retain(|&id| id != seat);
    }
    completed_order(state, P0, life, set, &chosen);
}

#[test]
fn battlefield_pools_use_control_phasing_color_and_the_ability_controller() {
    for relative in [false, true] {
        let mut scene = scenario();
        let own = scene.add_creature(P0, "Own", 1, 1).id();
        let borrowed = scene.add_creature(P0, "Borrowed", 1, 1).id();
        let colorless = scene.add_creature(P2, "Colorless", 1, 1).id();
        scene
            .add_creature(P1, "Black and red", 1, 1)
            .with_color(vec![ManaColor::Black, ManaColor::Red]);
        let phased = scene.add_creature(P1, "Phased out", 1, 1).id();
        let mut effect = choice(PerPlayerScope::AllPlayers, Zone::Battlefield, false);
        let mut typed = TypedFilter::creature().properties(vec![FilterProp::NotColor {
            color: ManaColor::Black,
        }]);
        if relative {
            typed = typed.controller(ControllerRef::Opponent);
        }
        if let Effect::ChooseFromZone { filter, .. } = &mut effect {
            *filter = Some(TargetFilter::Typed(typed));
        }
        let source = ability_source(&mut scene, vec![effect]);
        let mut runner = scene.build();
        borrow(runner.state_mut(), borrowed, P1);
        engine::game::phasing::phase_out_object(
            runner.state_mut(),
            phased,
            engine::game::game_object::PhaseOutCause::Directly,
            &mut vec![],
        );
        let before = runner.life(P0);
        let set = TrackedSetId(runner.state().next_tracked_set_id);
        activate(&mut runner, source);
        let state = runner.state_mut();
        let mut members = vec![];
        if !relative {
            prompt(state, P0, vec![own]);
            pick(state, P0, &[own]);
            members.push(own);
        }
        for (actor, card) in [(P1, borrowed), (P2, colorless)] {
            prompt(state, actor, vec![card]);
            assert_eq!(state.players[0].life, before);
            pick(state, actor, &[card]);
            members.push(card);
        }
        expect_complete(state, before, set, &members);
    }
}

#[test]
fn first_decline_and_exhaustion_publish_even_when_the_first_pick_is_empty() {
    for empty in [false, true] {
        let mut scene = scenario();
        let prior = scene.add_creature(P0, "Prior", 1, 1).id();
        let land = scene.add_land_to_graveyard(P1, "Land").id();
        let later = (!empty).then(|| {
            grave(&mut scene, P1, "May decline");
            grave(&mut scene, P2, "May accept")
        });
        let source = ability_source(
            &mut scene,
            vec![
                choice(PerPlayerScope::AllPlayers, Zone::Battlefield, false),
                choice(PerPlayerScope::Opponents, Zone::Graveyard, true),
            ],
        );
        let mut runner = scene.build();
        let before = runner.life(P0);
        activate(&mut runner, source);
        let state = runner.state_mut();
        prompt(state, P0, vec![prior]);
        let earlier = TrackedSetId(state.next_tracked_set_id);
        let result = apply(state, P0, GameAction::SelectCards { cards: vec![prior] }).unwrap();
        let fresh = TrackedSetId(earlier.0 + 1);
        if let Some(later) = later {
            let first = state
                .graveyard_of(P1)
                .iter()
                .copied()
                .find(|&id| id != land)
                .unwrap();
            prompt(state, P1, vec![first]);
            pick(state, P1, &[]);
            prompt(state, P2, vec![later]);
            assert_eq!(state.chain_tracked_set_id, Some(fresh));
            assert!(state.tracked_object_sets[&fresh].is_empty());
            assert_eq!(state.players[0].life, before);
            pick(state, P2, &[later]);
            expect_complete(state, before, fresh, &[later]);
        } else {
            let rows = result
                .events
                .iter()
                .filter(|e| {
                    matches!(e,engine::types::events::GameEvent::EffectResolved {
                kind: EffectKind::ChooseFromZone, source_id, .. } if *source_id == source)
                })
                .count();
            assert!(
                rows >= 2,
                "both the preceding choice and empty typed iteration resolved"
            );
            expect_complete(state, before, fresh, &[]);
        }
        assert_eq!(state.objects[&land].zone, Zone::Graveyard);
        assert_eq!(state.tracked_object_sets[&earlier], [prior]);
    }
}

fn persisted(state: GameState) -> PersistedGameState {
    serde_json::from_slice(&serde_json::to_vec(&PersistedGameState::capture(state)).unwrap())
        .unwrap()
}

fn restored(state: &GameState) -> GameState {
    persisted(state.clone())
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap()
}

#[test]
fn restore_rejects_a_mismatched_active_actor_and_resumes_valid_picks_or_departure() {
    let mut scene = scenario();
    let one = grave(&mut scene, P1, "One");
    let two = grave(&mut scene, P2, "Two");
    let three = grave(&mut scene, P3, "Three");
    let source = ability_source(
        &mut scene,
        vec![choice(PerPlayerScope::Opponents, Zone::Graveyard, false)],
    );
    let mut runner = scene.build();
    let before = runner.life(P0);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P1, vec![one]);
    pick(state, P1, &[one]);
    prompt(state, P2, vec![two]);
    let set = state.chain_tracked_set_id.unwrap();
    let mut broken = state.clone();
    let mut frame = broken
        .take_active_per_player_zone_choice()
        .unwrap()
        .unwrap();
    if let Effect::ChooseFromZone { chooser, .. } = &mut frame.ability.effect {
        *chooser =
            ZoneChoiceChooser::Each(DistributedZoneChoice::Scope(PerPlayerScope::AllPlayers));
    }
    broken.push_per_player_zone_choice(frame);
    assert!(
        matches!(persisted(broken).prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated),
        Err(PersistedRestoreError::InvalidPerPlayerChoice(reason)) if reason.contains("distributed"))
    );
    for concede in [false, true] {
        let mut state = restored(state);
        prompt(&state, P2, vec![two]);
        assert_eq!(state.chain_tracked_set_id, Some(set));
        assert_eq!(state.tracked_object_sets[&set], [one]);
        let expected = if concede {
            apply(&mut state, P2, GameAction::Concede { player_id: P2 }).unwrap();
            vec![one, three]
        } else {
            pick(&mut state, P2, &[two]);
            vec![one, two, three]
        };
        prompt(&state, P3, vec![three]);
        let mut rows = vec![answer(P1, one, Some("One"))];
        if !concede {
            rows.push(answer(P2, two, Some("Two")));
        }
        assert_public_history(&state, &rows);
        assert_eq!(state.players[0].life, before);
        pick(&mut state, P3, &[three]);
        expect_complete(&state, before, set, &expected);
    }
}

#[test]
fn returned_borrowed_permanent_can_be_picked_again_and_is_published_once() {
    let mut scene = scenario();
    let returned = scene.add_creature(P3, "Returned", 1, 1).id();
    let middle = scene.add_creature(P2, "Middle", 1, 1).id();
    let source = ability_source(
        &mut scene,
        vec![choice(PerPlayerScope::Opponents, Zone::Battlefield, false)],
    );
    let mut runner = scene.build();
    let before = runner.life(P0);
    borrow(runner.state_mut(), returned, P1);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P1, vec![returned]);
    pick(state, P1, &[returned]);
    let set = state.chain_tracked_set_id.unwrap();
    prompt(state, P2, vec![middle]);
    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();
    prompt(state, P2, vec![middle]);
    assert_eq!(state.objects[&returned].controller, P3);
    pick(state, P2, &[middle]);
    prompt(state, P3, vec![returned]);
    assert_eq!(state.players[0].life, before);
    pick(state, P3, &[returned]);
    expect_complete(state, before, set, &[returned, middle]);
}

#[test]
fn automatic_resume_preserves_previous_answers_and_explicit_decline_appends() {
    let mut scene = scenario();
    let graves = four_graves(&mut scene);
    let source = ability_source(
        &mut scene,
        vec![choice(PerPlayerScope::AllPlayers, Zone::Graveyard, true)],
    );
    let mut runner = scene.build();
    let before = runner.life(P0);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P0, vec![graves[0]]);
    pick(state, P0, &[graves[0]]);
    let set = state.chain_tracked_set_id.unwrap();
    let first = answer(P0, graves[0], Some("Grave of 0"));
    prompt(state, P1, vec![graves[1]]);
    assert_public_history(state, std::slice::from_ref(&first));

    // Model the priority boundary after a child exposes the parked frame.
    // Advancing it has no SelectCards response from P1.
    state.waiting_for = WaitingFor::Priority { player: P0 };
    state.priority_player = P0;
    apply(state, P0, GameAction::PassPriority).unwrap();
    prompt(state, P2, vec![graves[2]]);
    assert_public_history(state, std::slice::from_ref(&first));
    pick(state, P2, &[]);
    prompt(state, P3, vec![graves[3]]);
    assert_public_history(state, &[first, decline(P2)]);
    pick(state, P3, &[graves[3]]);
    expect_complete(state, before, set, &[graves[0], graves[3]]);
}

#[test]
fn public_answers_record_only_accepted_choices_and_skip_empty_pools() {
    let mut scene = scenario();
    let zero = grave(&mut scene, P0, "May decline");
    let two = grave(&mut scene, P2, "Accepted");
    let three = grave(&mut scene, P3, "Last");
    let stale = grave(&mut scene, P3, "Former creature");
    let source = ability_source(
        &mut scene,
        vec![choice(PerPlayerScope::AllPlayers, Zone::Graveyard, true)],
    );
    let mut runner = scene.build();
    let before = runner.life(P0);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P0, vec![zero]);
    pick(state, P0, &[]);
    let set = state.chain_tracked_set_id.unwrap();
    // P1 has no eligible object and never answered.
    prompt(state, P2, vec![two]);
    assert_public_history(state, &[decline(P0)]);
    for (actor, id) in [(P2, zero), (P1, two)] {
        assert!(apply(state, actor, GameAction::SelectCards { cards: vec![id] }).is_err());
        assert_public_history(state, &[decline(P0)]);
    }
    pick(state, P2, &[two]);
    prompt(state, P3, vec![three, stale]);
    let rows = [decline(P0), answer(P2, two, Some("Accepted"))];
    assert_public_history(state, &rows);
    assert_eq!(state.tracked_object_sets[&set], [two]);
    state
        .objects
        .get_mut(&stale)
        .unwrap()
        .card_types
        .core_types
        .clear();
    assert!(apply(state, P3, GameAction::SelectCards { cards: vec![stale] }).is_err());
    assert_public_history(state, &rows);
    pick(state, P3, &[three]);
    expect_complete(state, before, set, &[two, three]);
}

#[test]
fn legacy_accumulated_frame_keeps_only_subsequent_public_answers() {
    fn strip_history(value: &mut Value) -> usize {
        match value {
            Value::Object(fields) => {
                usize::from(fields.remove("prior_choices").is_some())
                    + usize::from(fields.remove("completed_players").is_some())
                    + fields.values_mut().map(strip_history).sum::<usize>()
            }
            Value::Array(values) => values.iter_mut().map(strip_history).sum(),
            _ => 0,
        }
    }

    let mut scene = scenario();
    let graves = four_graves(&mut scene);
    let mut runner = start_ordered(scene, P0, P0, TurnDirection::Normal, None);
    let before = runner.life(P0);
    let state = runner.state_mut();
    take_own(state, P0, &graves);
    let set = state.chain_tracked_set_id.unwrap();
    assert_eq!(state.tracked_object_sets[&set], [graves[0]]);
    assert_public_history(state, &[answer(P0, graves[0], Some("Grave of 0"))]);
    let mut save = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    // The prompt's history and the frame's two lists, each also in the journal: the prompt
    // transition that raised P1's prompt and the push that parked the cursor.
    assert_eq!(strip_history(&mut save), 6);
    let mut state = serde_json::from_value::<PersistedGameState>(save)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    prompt(&state, P1, vec![graves[1]]);
    assert_public_history(&state, &[]);
    take_own(&mut state, P1, &graves);
    prompt(&state, P2, vec![graves[2]]);
    assert_public_history(&state, &[answer(P1, graves[1], Some("Grave of 1"))]);
    take_own(&mut state, P2, &graves);
    take_own(&mut state, P3, &graves);
    expect_complete(&state, before, set, &graves);
}

#[test]
fn repeated_public_answers_keep_both_seats_after_a_control_change() {
    let mut scene = scenario();
    let zero = scene.add_creature(P0, "Last", 1, 1).id();
    let middle = scene.add_creature(P2, "Middle", 1, 1).id();
    let returned = scene.add_creature(P3, "Returned", 1, 1).id();
    let source = ordered_ability_source(
        &mut scene,
        P0,
        vec![choice(PerPlayerScope::AllPlayers, Zone::Battlefield, true)],
        Some(ControllerRef::SpecificPlayer { id: P1 }),
    );
    let mut runner = scene.build();
    let before = runner.life(P0);
    borrow(runner.state_mut(), returned, P1);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P1, vec![returned]);
    pick(state, P1, &[returned]);
    let set = state.chain_tracked_set_id.unwrap();
    prompt(state, P2, vec![middle]);
    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();
    prompt(state, P2, vec![middle]);
    let first = answer(P1, returned, Some("Returned"));
    assert_public_history(state, std::slice::from_ref(&first));
    pick(state, P2, &[]);
    prompt(state, P3, vec![returned]);
    pick(state, P3, &[returned]);
    prompt(state, P0, vec![zero]);
    assert_public_history(
        state,
        &[first, decline(P2), answer(P3, returned, Some("Returned"))],
    );
    pick(state, P0, &[]);
    expect_complete(state, before, set, &[returned]);
}

#[test]
fn public_faces_are_snapshotted_before_departure_and_concealed_even_for_the_owner() {
    let mut scene = scenario();
    let first = scene.add_creature(P1, "Departing", 1, 1).id();
    let hidden = scene.add_creature(P2, "Private face", 2, 2).id();
    let last = scene.add_creature(P3, "Last", 1, 1).id();
    let source = ability_source(
        &mut scene,
        vec![choice(PerPlayerScope::Opponents, Zone::Battlefield, false)],
    );
    let mut runner = scene.build();
    runner
        .state_mut()
        .objects
        .get_mut(&hidden)
        .unwrap()
        .face_down = true;
    let before = runner.life(P0);
    activate(&mut runner, source);
    let state = runner.state_mut();
    prompt(state, P1, vec![first]);
    pick(state, P1, &[first]);
    let set = state.chain_tracked_set_id.unwrap();
    prompt(state, P2, vec![hidden]);
    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();
    // Departure puts the owner's cards in exile. Drop the retained record
    // through the debug action to exercise a later prompt with no lookup.
    assert_eq!(state.objects[&first].zone, Zone::Exile);
    state.debug_mode = true;
    apply(
        state,
        P0,
        GameAction::Debug(engine::types::actions::DebugAction::RemoveObject { object_id: first }),
    )
    .unwrap();
    assert!(!state.objects.contains_key(&first));
    prompt(state, P2, vec![hidden]);
    assert_eq!(state.objects[&hidden].base_name, "Private face");
    assert!(state.objects[&hidden].face_down);
    pick(state, P2, &[hidden]);
    let rows = [
        answer(P1, first, Some("Departing")),
        answer(P2, hidden, None),
    ];
    assert_public_history(state, &rows);
    let mut state = restored(state);
    prompt(&state, P3, vec![last]);
    assert_public_history(&state, &rows);
    pick(&mut state, P3, &[last]);
    expect_complete(&state, before, set, &[first, hidden, last]);
}

fn snapshot(state: &GameState) -> Value {
    json!({
        "frames": state.resolution_stack, "prompt": state.waiting_for,
        "carrier": state.resolving_stack_entry, "sets": state.tracked_object_sets,
        "binding": state.chain_tracked_set_id, "next": state.next_tracked_set_id,
        "rng": state.rng.get_word_pos().to_string(), "life": state.players[0].life
    })
}

#[test]
fn invalid_actor_shapes_leave_the_chain_prompt_sets_rng_and_tail_untouched() {
    let mut scene = scenario();
    let prior = grave(&mut scene, P0, "Declared object");
    let one = grave(&mut scene, P1, "First");
    let another = grave(&mut scene, P1, "Second");
    let two = grave(&mut scene, P2, "Third");
    let head = choice(PerPlayerScope::Opponents, Zone::Graveyard, false);
    let source = ability_source(&mut scene, vec![head.clone()]);
    let mut runner = scene.build();
    let mut initial = runner.state().clone();
    activate(&mut runner, source);
    prompt(runner.state(), P1, vec![one, another]);
    initial.resolving_stack_entry = runner.state().resolving_stack_entry.clone();
    let earlier = TrackedSetId(initial.next_tracked_set_id);
    initial.tracked_object_sets.insert(earlier, vec![prior]);
    initial.next_tracked_set_id += 1;
    initial.chain_tracked_set_id = Some(earlier);
    let mut chain = runner
        .state()
        .resolving_stack_entry
        .as_ref()
        .unwrap()
        .ability()
        .unwrap()
        .clone();
    assert!(chain.sub_ability.is_some());
    chain.targets = vec![TargetRef::Object(prior)];
    let baseline = serde_json::to_value(&head).unwrap();
    for changes in [
        json!({"chooser":{"Each":"AllPlayers"}}),
        json!({"chooser":{"Each":"TargetedPlayers"},"zone_owner":{"Each":"TargetedPlayers"}}),
        json!({"chooser":{"Each":"OtherPlayers"},"zone_owner":{"Each":"OtherPlayers"}}),
        json!({"zone_owner":"AllOwners"}),
        json!({"zone_owner":"Controller"}),
        json!({"zone":"Hand"}),
        json!({"zone":"Library"}),
        json!({"zone":"Exile"}),
        json!({"additional_zones":["Battlefield"]}),
        json!({"count":0}),
        json!({"count":2}),
        json!({"candidate_source":"Legacy"}),
        json!({"candidate_source":"Tracked"}),
        json!({"candidate_source":"ParentTargets"}),
        json!({"candidate_source":"LibraryTop"}),
        json!({"candidate_source":"CostPaidObjects"}),
        json!({"random":true}),
        json!({"random":true,"zone_owner":"Controller"}),
        json!({"reciprocal_role":"Produce"}),
        json!({"reciprocal_role":"Consume"}),
        json!({"gather_role":"Joins"}),
        json!({"constraint":{"type":"DistinctCardTypes","categories":["Creature"]}}),
    ] {
        let mut encoded = baseline.clone();
        encoded
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        chain.effect = serde_json::from_value(encoded).unwrap();
        for depth in [0, 1] {
            let mut state = initial.clone();
            let before = snapshot(&state);
            let mut events = vec![];
            let result = resolve_ability_chain(&mut state, &chain, &mut events, depth);
            assert!(
                matches!(result, Err(EffectError::InvalidParam(reason)) if reason.contains("distributed")),
                "{changes} at depth {depth}"
            );
            assert_eq!(snapshot(&state), before, "{changes} at depth {depth}");
            assert!(events.is_empty(), "{changes} at depth {depth}");
        }
    }
    chain.effect = head;
    let mut state = initial.clone();
    resolve_ability_chain(&mut state, &chain, &mut vec![], 1).unwrap();
    prompt(&state, P1, vec![one, another]);
    pick(&mut state, P1, &[another]);
    let set = state.chain_tracked_set_id.unwrap();
    prompt(&state, P2, vec![two]);
    pick(&mut state, P2, &[two]);
    expect_complete(&state, initial.players[0].life, set, &[another, two]);
    assert_eq!(state.tracked_object_sets[&earlier], [prior]);

    // The existing random per-owner route consumes its random draw and
    // publishes from each nonempty pool before continuing the same chain.
    if let Effect::ChooseFromZone {
        chooser, selection, ..
    } = &mut chain.effect
    {
        *chooser = ZoneChoiceChooser::Controller;
        *selection = CardSelectionMode::Random;
    }
    let mut state = initial.clone();
    let set = TrackedSetId(state.next_tracked_set_id);
    resolve_ability_chain(&mut state, &chain, &mut vec![], 1).unwrap();
    assert_ne!(state.rng.get_word_pos(), initial.rng.get_word_pos());
    let picks = &state.tracked_object_sets[&set];
    assert_eq!(picks.len(), 2);
    assert!([one, another].contains(&picks[0]));
    assert_eq!(picks[1], two);
    assert_eq!(state.players[0].life, initial.players[0].life + 1);
}

#[test]
fn existing_single_chooser_order_and_hidden_owning_player_routes_stay_available() {
    for hidden in [false, true] {
        let mut scene = scenario();
        let (one, two, zone, role) = if hidden {
            (
                scene.add_creature_to_hand(P1, "One", 1, 1).id(),
                scene.add_creature_to_hand(P2, "Two", 1, 1).id(),
                Zone::Hand,
                ZoneChoiceChooser::OwningPlayer,
            )
        } else {
            (
                grave(&mut scene, P1, "One"),
                grave(&mut scene, P2, "Two"),
                Zone::Graveyard,
                ZoneChoiceChooser::Controller,
            )
        };
        let mut head = choice(PerPlayerScope::Opponents, zone, false);
        if let Effect::ChooseFromZone { chooser, .. } = &mut head {
            *chooser = role;
        }
        let source = ability_source(&mut scene, vec![head]);
        let mut runner = scene.build();
        let before = runner.life(P0);
        let set = TrackedSetId(runner.state().next_tracked_set_id);
        activate(&mut runner, source);
        let state = runner.state_mut();
        if hidden {
            prompt(state, P1, vec![one]);
            pick(state, P1, &[one]);
            prompt(state, P2, vec![two]);
            assert_public_history(state, &[]);
            pick(state, P2, &[two]);
            expect_complete(state, before, set, &[one, two]);
        } else {
            assert_public_history(state, &[]);
            assert!(
                matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
                player, candidates,purpose:ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,.. }
                if *player == P0 && candidates == &[P1,P2])
            );
            apply(
                state,
                P0,
                GameAction::ChooseZoneOpponentChooser { opponent: P2 },
            )
            .unwrap();
            for card in [two, one] {
                assert_public_history(state, &[]);
                assert!(
                    matches!(&state.waiting_for,WaitingFor::ChooseFromZoneChoice {player,cards,..} if *player==P0 && cards==&[card])
                );
                pick(state, P0, &[card]);
            }
            expect_complete(state, before, set, &[two, one]);
        }
    }
    let role = ZoneChoiceChooser::Each(DistributedZoneChoice::Scope(PerPlayerScope::Opponents));
    let encoded = serde_json::to_value(role).unwrap();
    assert_eq!(encoded, json!({"Each":"Opponents"}));
    assert_eq!(
        serde_json::from_value::<ZoneChoiceChooser>(encoded).unwrap(),
        role
    );
    for chooser in [None, Some("Controller"), Some("OwningPlayer")] {
        let mut encoded = json!({"type":"ChooseFromZone","zone":"Hand"});
        if let Some(value) = chooser {
            encoded["chooser"] = json!(value);
        }
        let expected = if chooser == Some("OwningPlayer") {
            ZoneChoiceChooser::OwningPlayer
        } else {
            ZoneChoiceChooser::Controller
        };
        assert!(
            matches!(serde_json::from_value::<Effect>(encoded).unwrap(), Effect::ChooseFromZone {chooser,..} if chooser==expected)
        );
    }
}

#[test]
fn an_ordinary_opponent_nomination_cannot_run_a_distributed_choice_as_one_player() {
    let mut scene = scenario();
    let card = grave(&mut scene, P0, "Owner's card");
    let mut single = choice(PerPlayerScope::Opponents, Zone::Graveyard, false);
    if let Effect::ChooseFromZone {
        chooser,
        zone_owner,
        ..
    } = &mut single
    {
        *chooser = ZoneChoiceChooser::Opponent;
        *zone_owner = ZoneOwner::Controller;
    }
    let source = ability_source(&mut scene, vec![single]);
    let mut runner = scene.build();
    activate(&mut runner, source);
    let mut malformed = runner.state().clone();
    let WaitingFor::ChooseFromZoneOpponentChooser {
        ability,
        purpose: ZoneOpponentChooserPurpose::Ordinary,
        ..
    } = &mut malformed.waiting_for
    else {
        panic!("expected the ordinary nomination");
    };
    if let Effect::ChooseFromZone { chooser, .. } = &mut ability.effect {
        *chooser = ZoneChoiceChooser::Each(DistributedZoneChoice::Scope(PerPlayerScope::Opponents));
    }
    let nominate = || GameAction::ChooseZoneOpponentChooser { opponent: P2 };
    assert!(apply(&mut malformed, P0, nominate()).is_err());
    apply(runner.state_mut(), P0, nominate()).unwrap();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseFromZoneChoice { player, cards, .. }
        if *player == P2 && cards == &[card])
    );
    let before = runner.life(P0);
    pick(runner.state_mut(), P2, &[card]);
    assert_eq!(runner.life(P0), before + 1);
}

fn begin_printed_choice(
    mut scene: GameScenario,
    controller: PlayerId,
    active: PlayerId,
    direction: TurnDirection,
    card_name: &str,
) -> GameRunner {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let face = db
        .get_face_by_name(card_name)
        .unwrap_or_else(|| panic!("{card_name} is missing from the fixture"));
    let oracle = face.oracle_text.as_deref().expect("printed Oracle text");
    scene.at_phase(Phase::PreCombatMain);
    let mut spell = scene.add_spell_to_hand_from_oracle(controller, card_name, false, oracle);
    if controller != active {
        // A casting permission lets the nonactive controller cast the printed sorcery.
        spell.flash();
    }
    let id = spell.id();
    let mut runner = scene.build();
    let state = runner.state_mut();
    state.active_player = active;
    state.turn_direction = direction;
    state.priority_player = controller;
    state.waiting_for = WaitingFor::Priority { player: controller };

    let mut cast = runner.cast(id).commit();
    for _ in 0..8 {
        if !matches!(cast.state().waiting_for, WaitingFor::Priority { .. }) {
            return runner;
        }
        assert!(
            !cast.state().stack.is_empty(),
            "spell resolved without a choice"
        );
        cast.act(GameAction::PassPriority).unwrap();
    }
    panic!("printed spell did not reach its resolution choice");
}

#[test]
fn rejoin_uses_the_anchored_shared_graveyard_and_rejects_a_forged_repeat() {
    for (direction, order) in [
        (TurnDirection::Normal, [P3, P0, P1]),
        (TurnDirection::Reversed, [P1, P0, P3]),
    ] {
        let mut scene = scenario();
        let first = grave(&mut scene, P2, "First original card");
        let second = grave(&mut scene, P2, "Second original card");
        let third = grave(&mut scene, P2, "Third original card");
        let db = crate::support::shared_card_db().expect("printed card fixture");
        let milled = scene.add_real_card(P2, "Grizzly Bears", Zone::Library, db);
        for player in [P0, P1, P3] {
            grave(&mut scene, player, "Opponent's decoy");
        }
        let runner = begin_printed_choice(scene, P2, P0, direction, "Rejoin the Fight");
        let mut state = restored(runner.state());
        let anchor = engine::types::ability::TurnOrderAnchor::NEXT_OPPONENT;
        assert_eq!(
            state
                .active_per_player_zone_choice()
                .unwrap()
                .ability
                .starting_with,
            Some(anchor)
        );
        prompt(&state, order[0], vec![first, second, third, milled]);
        pick(&mut state, order[0], &[first]);
        let mut state = restored(&state);
        prompt(&state, order[1], vec![second, third, milled]);
        assert_public_history(
            &state,
            &[answer(order[0], first, Some("First original card"))],
        );
        assert_eq!(state.objects[&first].zone, Zone::Graveyard);

        let original = state.waiting_for.clone();
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &mut state.waiting_for else {
            unreachable!()
        };
        cards.push(first);
        let error = apply(
            &mut state,
            order[1],
            GameAction::SelectCards { cards: vec![first] },
        )
        .unwrap_err();
        assert!(format!("{error:?}").contains("invalid answer for the current public choice"));
        state.waiting_for = original;

        pick(&mut state, order[1], &[milled]);
        prompt(&state, order[2], vec![second, third]);
        assert_eq!(state.objects[&milled].zone, Zone::Graveyard);
        let final_choice = apply(
            &mut state,
            order[2],
            GameAction::SelectCards {
                cards: vec![second],
            },
        )
        .unwrap();
        let batch = [first, milled, second];
        assert_batch(
            &final_choice.events,
            Zone::Graveyard,
            Zone::Battlefield,
            &batch,
        );
        for id in batch {
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
            assert_eq!(state.objects[&id].controller, P2);
        }
        assert_eq!(state.objects[&third].zone, Zone::Graveyard);
        assert!(state.active_per_player_zone_choice().is_none());
    }
}

#[test]
fn saved_explicit_anchor_keeps_the_legacy_controller_reference_wire_shape() {
    for reference in [ControllerRef::You, ControllerRef::SpecificPlayer { id: P2 }] {
        let mut scene = scenario();
        let graves = four_graves(&mut scene);
        let runner = start_ordered(
            scene,
            P0,
            P1,
            TurnDirection::Normal,
            Some(reference.clone()),
        );
        let expected_wire = json!(reference);
        let frame = runner.state().active_per_player_zone_choice().unwrap();
        assert_eq!(json!(frame.ability)["starting_with"], expected_wire);
        let mut state = restored(runner.state());
        let frame = state.active_per_player_zone_choice().unwrap();
        assert_eq!(json!(frame.ability)["starting_with"], expected_wire);
        let first = match reference {
            ControllerRef::You => P0,
            ControllerRef::SpecificPlayer { id } => id,
            _ => unreachable!("this test names the legacy explicit anchors"),
        };
        take_own(&mut state, first, &graves);
    }
}

#[test]
fn rejoin_starts_at_the_opposing_side_and_skips_exhausted_pools() {
    for (first_chooser, have_second_card) in [(P3, false), (P2, true)] {
        let mut scene = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 53);
        let first = grave(&mut scene, P1, "First candidate");
        let second = have_second_card.then(|| grave(&mut scene, P1, "Second candidate"));
        let mut runner =
            begin_printed_choice(scene, P1, P0, TurnDirection::Normal, "Rejoin the Fight");
        let state = runner.state_mut();
        let pool = std::iter::once(first).chain(second).collect();
        // CR 805.6: the opposing team picks which teammate chooses first.
        election(state, P2, &[P2, P3]);
        elect(state, P2, first_chooser);
        prompt(state, first_chooser, pool);
        pick(state, first_chooser, &[first]);
        if let Some(second) = second {
            assert_eq!(state.objects[&first].zone, Zone::Graveyard);
            prompt(state, P3, vec![second]);
            pick(state, P3, &[second]);
            assert_eq!(state.objects[&second].zone, Zone::Battlefield);
        }
        assert_eq!(state.objects[&first].zone, Zone::Battlefield);
        assert!(state.active_per_player_zone_choice().is_none());
    }
}

fn assert_batch(events: &[GameEvent], from: Zone, to: Zone, members: &[ObjectId]) {
    let mut seen = Vec::new();
    for event in events {
        let GameEvent::ZoneChanged {
            object_id,
            from: Some(origin),
            to: destination,
            record,
        } = event
        else {
            continue;
        };
        if *origin != from || *destination != to || !members.contains(object_id) {
            continue;
        }
        let observed = if to == Zone::Battlefield {
            &record.co_entered
        } else {
            &record.co_departed
        };
        let mut expected: Vec<_> = members
            .iter()
            .copied()
            .filter(|id| id != object_id)
            .collect();
        let mut observed = observed.clone();
        observed.sort();
        expected.sort();
        assert_eq!(observed, expected);
        seen.push(*object_id);
    }
    let mut members = members.to_vec();
    members.sort();
    seen.sort();
    assert_eq!(seen, members);
}

#[test]
fn sadistic_allows_repeats_and_destroys_only_after_every_player_chooses() {
    let mut scene = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 53);
    let own = scene.add_creature(P0, "Caster's own creature", 2, 2).id();
    let teammate = scene.add_creature(P1, "Teammate's creature", 2, 2).id();
    let resistant = scene
        .add_creature(P2, "Indestructible creature", 2, 2)
        .indestructible()
        .id();
    let second = scene.add_creature(P3, "Second creature", 2, 2).id();
    let db = crate::support::shared_card_db().expect("printed card fixture");
    scene.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    let mut runner =
        begin_printed_choice(scene, P0, P0, TurnDirection::Normal, "Sadistic Shell Game");
    let state = runner.state_mut();
    let pool = vec![teammate, resistant, second];

    // CR 805.6: the opposing team can elect its nonrepresentative first.
    election(state, P2, &[P2, P3]);
    elect(state, P2, P3);
    prompt(state, P3, pool.clone());
    pick(state, P3, &[teammate]);
    assert_eq!(state.objects[&teammate].zone, Zone::Battlefield);
    prompt(state, P2, pool.clone());
    assert_public_history(state, &[answer(P3, teammate, Some("Teammate's creature"))]);
    pick(state, P2, &[teammate]);
    assert_eq!(state.objects[&teammate].zone, Zone::Battlefield);
    election(state, P0, &[P0, P1]);
    elect(state, P0, P1);
    prompt(state, P1, pool.clone());
    pick(state, P1, &[resistant]);
    assert_eq!(state.objects[&teammate].zone, Zone::Battlefield);
    prompt(state, P0, pool);
    let final_choice = apply(
        state,
        P0,
        GameAction::SelectCards {
            cards: vec![second],
        },
    )
    .unwrap();
    assert_batch(
        &final_choice.events,
        Zone::Battlefield,
        Zone::Exile,
        &[teammate, second],
    );

    assert_eq!(state.objects[&teammate].zone, Zone::Exile);
    assert_eq!(state.objects[&second].zone, Zone::Exile);
    assert_eq!(state.objects[&resistant].zone, Zone::Battlefield);
    assert_eq!(state.objects[&own].zone, Zone::Battlefield);
    assert!(state.active_per_player_zone_choice().is_none());
}

#[test]
fn sadistic_recursively_replaces_a_departed_substitute() {
    let mut scene = scenario();
    let survivor = scene.add_creature(P3, "Surviving pool", 2, 2).id();
    let mut runner =
        begin_printed_choice(scene, P0, P0, TurnDirection::Normal, "Sadistic Shell Game");
    let state = runner.state_mut();
    prompt(state, P1, vec![survivor]);
    let concede = |state: &mut GameState, player| {
        apply(state, player, GameAction::Concede { player_id: player }).unwrap();
    };
    concede(state, P1);
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
        player: P0, candidates, purpose: ZoneOpponentChooserPurpose::SubstituteChooser, ..
    } if candidates == &[P2, P3])
    );
    // Forging the displayed list reaches the live election authority.
    let original = state.waiting_for.clone();
    let WaitingFor::ChooseFromZoneOpponentChooser { candidates, .. } = &mut state.waiting_for
    else {
        unreachable!()
    };
    candidates.push(P0);
    let error = apply(
        state,
        P0,
        GameAction::ChooseZoneOpponentChooser { opponent: P0 },
    )
    .unwrap_err();
    assert!(format!("{error:?}").contains("not eligible for the current substitute election"));
    state.waiting_for = original;
    elect(state, P0, P2);
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneChoice {
        player: P2, cards, ..
    } if cards == &[survivor])
    );
    concede(state, P2);
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
        player: P0, candidates, purpose: ZoneOpponentChooserPurpose::SubstituteChooser, ..
    } if candidates == &[P3])
    );
    elect(state, P0, P3);
    assert_eq!(
        state.active_per_player_zone_choice().unwrap().current,
        Some(P1)
    );
    pick(state, P3, &[survivor]);
    assert_eq!(state.objects[&survivor].zone, Zone::Battlefield);
    for actor in [P3, P0] {
        prompt(state, actor, vec![survivor]);
        pick(state, actor, &[survivor]);
    }
    assert_eq!(state.objects[&survivor].zone, Zone::Graveyard);
    assert!(state.active_per_player_zone_choice().is_none());
}

fn cast_with_commandeer(
    scene: GameScenario,
    thief: PlayerId,
    spell_name: &str,
    spell_mana: usize,
) -> (GameRunner, ObjectId) {
    let (mut runner, spell, commandeer) =
        prepare_commandeered_cast(scene, thief, spell_name, spell_mana);
    cast_prepared_commandeered_spell(&mut runner, thief, spell, commandeer);
    (runner, spell)
}

fn prepare_commandeered_cast(
    mut scene: GameScenario,
    thief: PlayerId,
    spell_name: &str,
    spell_mana: usize,
) -> (GameRunner, ObjectId, ObjectId) {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    scene.at_phase(Phase::PreCombatMain);
    let spell = scene.add_real_card(P0, spell_name, Zone::Hand, db);
    let commandeer = scene.add_real_card(thief, "Commandeer", Zone::Hand, db);
    for (player, mana, count) in [
        (P0, ManaType::Black, spell_mana),
        (thief, ManaType::Blue, 7),
    ] {
        scene.with_mana_pool(
            player,
            (0..count)
                .map(|_| ManaUnit::new(mana, ObjectId(0), false, vec![]))
                .collect(),
        );
    }
    (scene.build(), spell, commandeer)
}

fn cast_prepared_commandeered_spell(
    runner: &mut GameRunner,
    thief: PlayerId,
    spell: ObjectId,
    commandeer: ObjectId,
) {
    runner.cast(spell).commit();
    for _ in 0..runner.state().players.len() {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == thief)
        {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == thief)
    );
    runner.cast(commandeer).target_object(spell).commit();
    for _ in 0..10 {
        if runner.state().objects[&commandeer].zone == Zone::Graveyard {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority).unwrap(),
            WaitingFor::OptionalEffectChoice { .. } => runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .unwrap(),
            ref other => panic!("unexpected Commandeer prompt: {other:?}"),
        };
    }
    assert_eq!(runner.state().objects[&commandeer].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&spell].controller, thief);
    for _ in 0..5 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
}

#[test]
fn sadistic_prefers_live_controllers_opponents_after_commandeer_ends() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(3, 11682);
    let own = scene.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let earlier = scene.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let final_pick = scene.add_creature(P2, "Second creature", 2, 2).id();
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Sadistic Shell Game", 5);

    let state = runner.state_mut();
    for actor in [P2, P0] {
        prompt(state, actor, vec![own, earlier, final_pick]);
        pick(state, actor, &[earlier]);
    }
    prompt(state, P1, vec![own, earlier, final_pick]);
    assert_eq!(
        state
            .active_per_player_zone_choice()
            .unwrap()
            .ability
            .controller,
        P1
    );
    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    // CR 800.4a + CR 800.4g: the spell returns to P0, so P0 elects another
    // opponent to make P1's pending choice.
    assert_eq!(state.objects[&spell].controller, P0);
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
        player: P0, candidates, purpose: ZoneOpponentChooserPurpose::SubstituteChooser, ..
    } if candidates == &[P2])
    );
    elect(state, P0, P2);
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &state.waiting_for else {
        panic!(
            "expected the substitute's choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, P2);
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = [earlier, final_pick];
    expected.sort();
    assert_eq!(offered, expected);
    assert_eq!(
        state.active_per_player_zone_choice().unwrap().current,
        Some(P1)
    );
    assert_public_history(
        state,
        &[
            answer(P2, earlier, Some("Grizzly Bears")),
            answer(P0, earlier, Some("Grizzly Bears")),
        ],
    );

    let mut forged = state.clone();
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &mut forged.waiting_for else {
        unreachable!()
    };
    cards.push(own);
    let error = apply(
        &mut forged,
        P2,
        GameAction::SelectCards { cards: vec![own] },
    )
    .unwrap_err();
    assert!(format!("{error:?}").contains("invalid answer for the current public choice"));

    let result = apply(
        state,
        P2,
        GameAction::SelectCards {
            cards: vec![final_pick],
        },
    )
    .unwrap();
    assert_batch(
        &result.events,
        Zone::Battlefield,
        Zone::Graveyard,
        &[earlier, final_pick],
    );
    assert_eq!(state.objects[&own].zone, Zone::Battlefield);
    assert_eq!(state.objects[&earlier].zone, Zone::Graveyard);
    assert_eq!(state.objects[&final_pick].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.active_per_player_zone_choice().is_none());
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn sadistic_uses_the_next_elector_when_the_controller_leaves_at_their_pick() {
    let mut scene = scenario();
    let survivor = scene.add_creature(P3, "Surviving creature", 2, 2).id();
    let mut runner =
        begin_printed_choice(scene, P0, P0, TurnDirection::Normal, "Sadistic Shell Game");
    let state = runner.state_mut();
    for actor in [P1, P2, P3] {
        prompt(state, actor, vec![survivor]);
        pick(state, actor, &[survivor]);
    }
    prompt(state, P0, vec![survivor]);
    apply(state, P0, GameAction::Concede { player_id: P0 }).unwrap();
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
        player: P1, candidates, purpose: ZoneOpponentChooserPurpose::SubstituteChooser, ..
    } if candidates == &[P1, P2, P3])
    );
    elect(state, P1, P2);
    assert_eq!(
        state.active_per_player_zone_choice().unwrap().current,
        Some(P0)
    );
    let final_choice = apply(
        state,
        P2,
        GameAction::SelectCards {
            cards: vec![survivor],
        },
    )
    .unwrap();
    assert_batch(
        &final_choice.events,
        Zone::Battlefield,
        Zone::Graveyard,
        &[survivor],
    );
    assert_eq!(state.objects[&survivor].zone, Zone::Graveyard);
    assert!(state.active_per_player_zone_choice().is_none());
}

#[test]
fn rejoin_returns_chosen_card_under_live_controller_after_commandeer_ends() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(3, 11682);
    let caster_bear = scene.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let unchosen_bear = scene.add_real_card(P0, "Runeclaw Bear", Zone::Graveyard, db);
    let thief_bear = scene.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let milled = ["First mill", "Second mill", "Third mill"]
        .map(|name| scene.add_card_to_library_top(P1, name));
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Rejoin the Fight", 6);

    let state = runner.state_mut();
    // CR 109.5: the stolen spell mills for P1 and offers P1's graveyard to P2.
    for id in milled {
        assert_eq!(state.objects[&id].zone, Zone::Graveyard);
    }
    prompt(state, P2, vec![thief_bear]);
    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    // CR 800.4a + CR 109.5: the spell returns to P0, so both the pool and
    // the return instruction's "under your control" refer to P0.
    assert_eq!(state.objects[&spell].controller, P0);
    prompt(state, P2, vec![caster_bear, unchosen_bear]);
    pick(state, P2, &[caster_bear]);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "P2's pick should finish resolution, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&caster_bear].zone, Zone::Battlefield);
    assert_eq!(state.objects[&caster_bear].controller, P0);
    assert_eq!(state.objects[&unchosen_bear].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());
    assert!(state.stack.is_empty());
}

fn assert_commandeered_resolution_drained(state: &GameState, spell: ObjectId) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected resolution to drain, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());
    assert!(state.stack.is_empty());
}

#[test]
fn rejoin_closes_the_returned_casters_open_opponent_pick() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(3, 11682);
    let caster_bear = scene.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let chosen = scene.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let unchosen = scene.add_real_card(P1, "Runeclaw Bear", Zone::Graveyard, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Rejoin the Fight", 6);
    let state = runner.state_mut();
    prompt(state, P2, vec![chosen, unchosen]);
    pick(state, P2, &[chosen]);
    prompt(state, P0, vec![unchosen]);
    assert_public_history(state, &[answer(P2, chosen, Some("Grizzly Bears"))]);

    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    assert_commandeered_resolution_drained(state, spell);
    assert_eq!(state.objects[&caster_bear].zone, Zone::Graveyard);
    // CR 400.3 + CR 800.4a: P1 owns the cards in P1's graveyard, so even
    // the card P2 chose has left the game before Rejoin can return it.
    assert_eq!(state.objects[&chosen].zone, Zone::Exile);
    assert_eq!(state.objects[&unchosen].zone, Zone::Exile);
}

#[test]
fn rejoin_admits_the_returned_archenemys_opponents_in_team_order() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = heroes();
    let first = scene.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let second = scene.add_real_card(P0, "Runeclaw Bear", Zone::Graveyard, db);
    let thief_bear = scene.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Rejoin the Fight", 6);
    let state = runner.state_mut();
    prompt(state, P0, vec![thief_bear]);

    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    assert_eq!(state.objects[&spell].controller, P0);
    election(state, P2, &[P2, P3]);
    elect(state, P2, P3);
    prompt(state, P3, vec![first, second]);
    pick(state, P3, &[second]);
    prompt(state, P2, vec![first]);
    pick(state, P2, &[first]);
    assert_commandeered_resolution_drained(state, spell);
    for id in [first, second] {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(state.objects[&id].controller, P0);
    }
}

#[test]
fn sadistic_keeps_the_returned_casters_open_all_players_pick() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(3, 11682);
    let caster_bear = scene.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let chosen = scene.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let next = scene.add_real_card(P2, "Runeclaw Bear", Zone::Battlefield, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Sadistic Shell Game", 5);
    let state = runner.state_mut();
    prompt(state, P2, vec![caster_bear, chosen, next]);
    pick(state, P2, &[chosen]);
    prompt(state, P0, vec![caster_bear, chosen, next]);

    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    prompt(state, P0, vec![chosen, next]);
    assert_public_history(state, &[answer(P2, chosen, Some("Grizzly Bears"))]);
    assert_eq!(state.objects[&spell].controller, P0);
    pick(state, P0, &[next]);
    assert_commandeered_resolution_drained(state, spell);
    assert_eq!(state.objects[&caster_bear].zone, Zone::Battlefield);
    assert_eq!(state.objects[&chosen].zone, Zone::Graveyard);
    assert_eq!(state.objects[&next].zone, Zone::Graveyard);
}

#[test]
fn sadistic_reorders_an_unanswered_live_prompt_after_control_returns() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(4, 11682);
    let survivor = scene.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P2, "Sadistic Shell Game", 5);
    let state = runner.state_mut();
    prompt(state, P3, vec![survivor]);
    assert_public_history(state, &[]);

    let mut broken = state.clone();
    let frame = broken
        .take_active_per_player_zone_choice()
        .unwrap()
        .unwrap();
    let mut frame = json!(frame);
    frame["completed_players"] = json!([P3]);
    broken.push_per_player_zone_choice(serde_json::from_value(frame).unwrap());
    assert!(matches!(
        persisted(broken).prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated),
        Err(PersistedRestoreError::InvalidPerPlayerChoice(reason)) if reason.contains("completed seats")
    ));
    *state = restored(state);
    prompt(state, P3, vec![survivor]);
    assert_public_history(state, &[]);

    apply(state, P2, GameAction::Concede { player_id: P2 }).unwrap();

    assert_eq!(state.objects[&spell].controller, P0);
    let mut history = Vec::new();
    for actor in [P1, P3, P0] {
        prompt(state, actor, vec![survivor]);
        assert_public_history(state, &history);
        pick(state, actor, &[survivor]);
        history.push(answer(actor, survivor, Some("Grizzly Bears")));
    }
    assert_commandeered_resolution_drained(state, spell);
    assert_eq!(state.objects[&survivor].zone, Zone::Graveyard);
}

#[test]
fn sadistic_keeps_a_substitutes_own_slot_after_control_returns() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(4, 11682);
    let first = scene.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db);
    let second = scene.add_real_card(P3, "Runeclaw Bear", Zone::Battlefield, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Sadistic Shell Game", 5);
    let state = runner.state_mut();
    prompt(state, P2, vec![first, second]);
    apply(state, P2, GameAction::Concede { player_id: P2 }).unwrap();
    elect(state, P1, P0);
    assert_eq!(
        state.active_per_player_zone_choice().unwrap().current,
        Some(P2)
    );
    pick(state, P0, &[first]);
    prompt(state, P3, vec![first, second]);

    let mut state = restored(state);
    apply(&mut state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    prompt(&state, P3, vec![first, second]);
    pick(&mut state, P3, &[first]);
    prompt(&state, P0, vec![first, second]);
    pick(&mut state, P0, &[second]);
    assert_commandeered_resolution_drained(&state, spell);
    assert_eq!(state.objects[&first].zone, Zone::Graveyard);
    assert_eq!(state.objects[&second].zone, Zone::Graveyard);
}

fn substitute_election(state: &GameState, elector: PlayerId, offered: &[PlayerId]) {
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
            player, candidates, purpose: ZoneOpponentChooserPurpose::SubstituteChooser, ..
        } if *player == elector && candidates == offered),
        "got {:?}",
        state.waiting_for
    );
    assert_eq!(
        state.active_per_player_zone_choice().unwrap().current,
        Some(P2)
    );
}

fn substitute_prompt(state: &GameState, nominee: PlayerId, offered: &[ObjectId]) {
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &state.waiting_for else {
        panic!(
            "expected a substitute's zone choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, nominee);
    let mut cards = cards.clone();
    cards.sort();
    let mut offered = offered.to_vec();
    offered.sort();
    assert_eq!(cards, offered);
    assert_eq!(
        state.active_per_player_zone_choice().unwrap().current,
        Some(P2)
    );
}

#[test]
fn sadistic_rebuilds_an_unanswered_substitute_election_after_control_returns() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(4, 11682);
    let survivor = scene.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Sadistic Shell Game", 5);
    let state = runner.state_mut();
    prompt(state, P2, vec![survivor]);
    apply(state, P2, GameAction::Concede { player_id: P2 }).unwrap();
    substitute_election(state, P1, &[P0, P3]);

    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    assert_eq!(state.objects[&spell].controller, P0);
    for actor in [P3, P0] {
        prompt(state, actor, vec![survivor]);
        pick(state, actor, &[survivor]);
    }
    substitute_election(state, P0, &[P3]);
    elect(state, P0, P3);
    substitute_prompt(state, P3, &[survivor]);
    pick(state, P3, &[survivor]);
    assert_commandeered_resolution_drained(state, spell);
    assert_eq!(state.objects[&survivor].zone, Zone::Graveyard);
}

#[test]
fn sadistic_keeps_a_living_nominee_and_refreshes_the_pool_after_control_returns() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(4, 11682);
    let caster_bear = scene.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let survivor = scene.add_real_card(P3, "Runeclaw Bear", Zone::Battlefield, db);
    let (mut runner, spell) = cast_with_commandeer(scene, P1, "Sadistic Shell Game", 5);
    let state = runner.state_mut();
    prompt(state, P2, vec![caster_bear, survivor]);
    apply(state, P2, GameAction::Concede { player_id: P2 }).unwrap();
    substitute_election(state, P1, &[P0, P3]);
    elect(state, P1, P0);
    substitute_prompt(state, P0, &[caster_bear, survivor]);

    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();

    assert_eq!(state.objects[&spell].controller, P0);
    for actor in [P3, P0] {
        prompt(state, actor, vec![survivor]);
        pick(state, actor, &[survivor]);
    }
    substitute_prompt(state, P0, &[survivor]);
    pick(state, P0, &[survivor]);
    assert_commandeered_resolution_drained(state, spell);
    assert_eq!(state.objects[&caster_bear].zone, Zone::Battlefield);
    assert_eq!(state.objects[&survivor].zone, Zone::Graveyard);
}

#[test]
fn sadistic_reorders_a_departed_seat_and_preserves_its_nominee() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    let mut scene = GameScenario::new_n_player(4, 11682);
    let instigator = scene.add_real_card(P3, "Goblin Instigator", Zone::Hand, db);
    scene.with_mana_pool(
        P3,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 2],
    );
    let (mut runner, spell, commandeer) =
        prepare_commandeered_cast(scene, P1, "Sadistic Shell Game", 5);

    // Set up P3's preceding main phase, then begin the witness on P0's turn.
    {
        let state = runner.state_mut();
        state.active_player = P3;
        state.priority_player = P3;
        state.waiting_for = WaitingFor::Priority { player: P3 };
    }
    runner.cast(instigator).resolve();
    assert!(runner.state().stack.is_empty());
    let state = runner.state_mut();
    assert_eq!(state.objects[&instigator].zone, Zone::Battlefield);
    let mut tokens = state.objects.values().filter(|object| {
        object.is_token
            && object.zone == Zone::Battlefield
            && object.controller == P3
            && object.name == "Goblin"
    });
    let token = tokens.next().expect("Goblin Instigator's token").id;
    assert!(tokens.next().is_none());
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    cast_prepared_commandeered_spell(&mut runner, P1, spell, commandeer);

    let state = runner.state_mut();
    let pool = [instigator, token];
    prompt(state, P2, pool.to_vec());
    assert_public_history(state, &[]);
    apply(state, P2, GameAction::Concede { player_id: P2 }).unwrap();
    substitute_election(state, P1, &[P0, P3]);
    assert_public_history(state, &[]);
    elect(state, P1, P0);
    substitute_prompt(state, P0, &pool);
    assert_public_history(state, &[]);

    apply(state, P1, GameAction::Concede { player_id: P1 }).unwrap();
    assert_eq!(state.objects[&spell].controller, P0);
    // CR 101.4b: P3 starts the rebuilt order with no previous creature pick.
    prompt(state, P3, pool.to_vec());
    assert_public_history(state, &[]);
    let mut broken = state.clone();
    let frame = broken
        .take_active_per_player_zone_choice()
        .unwrap()
        .unwrap();
    let mut wire = json!(frame);
    wire["deferred_substitutes"] =
        serde_json::to_value(std::collections::BTreeMap::from([(P3, Some(P0))])).unwrap();
    broken.push_per_player_zone_choice(serde_json::from_value(wire).unwrap());
    assert!(matches!(
        persisted(broken).prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated),
        Err(PersistedRestoreError::InvalidPerPlayerChoice(reason)) if reason.contains("deferred substitutes")
    ));
    *state = restored(state);
    prompt(state, P3, pool.to_vec());
    assert_public_history(state, &[]);
    pick(state, P3, &[instigator]);

    prompt(state, P0, pool.to_vec());
    let mut history = vec![answer(P3, instigator, Some("Goblin Instigator"))];
    assert_public_history(state, &history);
    pick(state, P0, &[instigator]);
    history.push(answer(P0, instigator, Some("Goblin Instigator")));

    // CR 800.4g: P0's earlier designation applies to P2's slot.
    substitute_prompt(state, P0, &pool);
    assert_public_history(state, &history);
    assert_eq!(state.objects[&instigator].zone, Zone::Battlefield);
    assert_eq!(state.objects[&token].zone, Zone::Battlefield);
    let result = apply(state, P0, GameAction::SelectCards { cards: vec![token] }).unwrap();

    assert_commandeered_resolution_drained(state, spell);
    assert_batch(&result.events, Zone::Battlefield, Zone::Graveyard, &pool);
    // CR 701.8a + CR 111.7: destruction sends both creatures to the
    // graveyard, where the token ceases to exist.
    assert_eq!(state.objects[&instigator].zone, Zone::Graveyard);
    assert!(!state.objects.contains_key(&token));
}
