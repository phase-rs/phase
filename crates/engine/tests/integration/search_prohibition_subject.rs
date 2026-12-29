//! CR 701.23 + CR 101.2 + CR 609.3: a "can't search" prohibition binds either
//! the player who searches or the controller of the spell causing the search.
//!
//! Ashiok, Dream Render: "Spells and abilities your opponents control can't
//! cause their controller to search their library." Both pronouns bind to the
//! cause's controller, so it stops only an opponent's spell that has its own
//! controller search their own library.
//!
//! Stranglehold: "Your opponents can't search libraries." It binds whoever
//! searches, whatever spell caused it.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    is_incompatible_save_refusal, CastPaymentMode, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture must load")
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner
}

#[derive(Debug, Default)]
struct SearchTrace {
    optional_players: Vec<PlayerId>,
    searchers: Vec<PlayerId>,
    shufflers: Vec<PlayerId>,
}

/// Cast and resolve a spell, recording each optional prompt, search, and shuffle.
fn cast_and_trace_search(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    target: TargetRef,
    mana: &[ManaType],
) -> SearchTrace {
    {
        let state = runner.state_mut();
        for &color in mana {
            state.players[caster.0 as usize]
                .mana_pool
                .add(ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
        state.priority_player = caster;
        state.waiting_for = WaitingFor::Priority { player: caster };
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .expect("choose the target");
    }
    let mut trace = SearchTrace::default();
    for _ in 0..20 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                trace.optional_players.push(player);
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::SearchChoice { player, cards, .. } => {
                trace.searchers.push(player);
                GameAction::SelectCards {
                    cards: cards.first().copied().into_iter().collect(),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { player: P0 } => {
                assert!(
                    runner.state().resolution_stack.is_empty(),
                    "the spell must clear its resolution continuation"
                );
                return trace;
            }
            prompt => panic!("expected a search prompt or P0's priority, got {prompt:?}"),
        };
        let result = runner.act(action).expect("resolve the spell");
        trace
            .shufflers
            .extend(result.events.iter().filter_map(|event| match event {
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } => Some(*player_id),
                _ => None,
            }));
    }
    panic!(
        "spell did not finish resolving, found {:?}",
        runner.state().waiting_for
    );
}

/// An opponent's Path to Exile has the exiled creature's controller search.
/// That player is not the spell's controller, so Ashiok does not stop it.
#[test]
fn ashiok_allows_an_opponents_path_to_exile_to_let_its_target_search() {
    let mut scenario = scenario();
    scenario.add_real_card(P0, "Ashiok, Dream Render", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let plains = scenario.add_real_card(P0, "Plains", Zone::Library, db());
    let path = scenario.add_real_card(P1, "Path to Exile", Zone::Hand, db());
    let mut runner = build(scenario);

    let trace = cast_and_trace_search(
        &mut runner,
        P1,
        path,
        TargetRef::Object(bears),
        &[ManaType::White],
    );

    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(trace.optional_players, [P0]);
    assert_eq!(
        trace.searchers,
        [P0],
        "the exiled creature's controller searches"
    );
    assert_eq!(runner.state().objects[&plains].zone, Zone::Battlefield);
    assert!(runner.state().objects[&plains].tapped);
}

/// Stranglehold's controller casts Path to Exile on an opponent's creature.
/// The opponent would search, and Stranglehold stops them.
#[test]
fn stranglehold_stops_the_opponent_its_controllers_path_to_exile_would_let_search() {
    let mut scenario = scenario();
    scenario.add_real_card(P0, "Stranglehold", Zone::Battlefield, db());
    let path = scenario.add_real_card(P0, "Path to Exile", Zone::Hand, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let plains = scenario.add_real_card(P1, "Plains", Zone::Library, db());
    let mut runner = build(scenario);

    let trace = cast_and_trace_search(
        &mut runner,
        P0,
        path,
        TargetRef::Object(bears),
        &[ManaType::White],
    );

    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    // CR 101.2 + CR 608.2d: a prohibited "may search ... then shuffle"
    // offers no choice and does not run the optional shuffle.
    assert!(
        trace.optional_players.is_empty(),
        "prohibited search must not offer a choice: {trace:?}"
    );
    assert!(trace.searchers.is_empty(), "nobody searched: {trace:?}");
    assert!(
        !trace.shufflers.contains(&P1),
        "P1 must not shuffle: {trace:?}"
    );
    assert_eq!(runner.state().objects[&plains].zone, Zone::Library);
}

/// Bribery has its controller search an opponent's library. That is not
/// "their library", so the opponent's Ashiok does not stop it.
#[test]
fn ashiok_allows_an_opponents_bribery_to_search_its_controllers_library() {
    let mut scenario = scenario();
    scenario.add_real_card(P1, "Ashiok, Dream Render", Zone::Battlefield, db());
    let wurm = scenario.add_real_card(P1, "Craw Wurm", Zone::Library, db());
    let bribery = scenario.add_real_card(P0, "Bribery", Zone::Hand, db());
    let mut runner = build(scenario);

    let trace = cast_and_trace_search(
        &mut runner,
        P0,
        bribery,
        TargetRef::Player(P1),
        &[ManaType::Blue; 5],
    );

    assert!(trace.optional_players.is_empty(), "Bribery is mandatory");
    assert_eq!(trace.searchers, [P0], "Bribery's controller searches");
    assert_eq!(runner.state().objects[&wurm].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&wurm].controller, P0);
}

/// Control: an opponent's Demonic Tutor has its controller search their own
/// library, which is exactly what Ashiok stops.
#[test]
fn ashiok_stops_an_opponents_demonic_tutor() {
    assert_demonic_tutor_search(Some("Ashiok, Dream Render"), &[], Zone::Library);
    assert_demonic_tutor_search(None, &[P0], Zone::Hand);
}

fn assert_demonic_tutor_search(
    opposing_permanent: Option<&str>,
    expected_searchers: &[PlayerId],
    expected_bears_zone: Zone,
) {
    let mut scenario = scenario();
    if let Some(permanent) = opposing_permanent {
        scenario.add_real_card(P1, permanent, Zone::Battlefield, db());
    }
    let tutor = scenario.add_real_card(P0, "Demonic Tutor", Zone::Hand, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let mut runner = build(scenario);

    let trace = cast_and_trace_search(
        &mut runner,
        P0,
        tutor,
        TargetRef::Player(P0),
        &[ManaType::Black; 2],
    );

    assert!(
        trace.optional_players.is_empty(),
        "Demonic Tutor is mandatory"
    );
    assert_eq!(trace.searchers, expected_searchers);
    assert_eq!(runner.state().objects[&bears].zone, expected_bears_zone);
    assert_eq!(runner.state().objects[&tutor].zone, Zone::Graveyard);
}

/// CR 707.10 + CR 109.5: the copied trigger searches under its own controller.
#[test]
fn ashiok_blocks_the_opponents_copied_wood_elves_trigger() {
    let mut scenario = scenario();
    scenario.add_real_card(P0, "Ashiok, Dream Render", Zone::Battlefield, db());
    let elves = scenario.add_real_card(P0, "Wood Elves", Zone::Hand, db());
    let favor = scenario.add_real_card(P1, "Return the Favor", Zone::Hand, db());
    let forest = scenario.add_real_card(P1, "Forest", Zone::Library, db());
    let original_forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 3],
    );
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = build(scenario);
    {
        let mut cast = runner.cast(elves).commit();
        for _ in 0..2 {
            cast.act(GameAction::PassPriority)
                .expect("resolve Wood Elves");
        }
    }
    assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1);
    let original = &runner.state().stack[0];
    assert_eq!(original.source_id, elves);
    assert_eq!(original.controller, P0);
    let original_id = original.id;

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    {
        let mut cast = runner
            .cast(favor)
            .modes(&[0])
            .target_object(original_id)
            .commit();
        for _ in 0..2 {
            cast.act(GameAction::PassPriority)
                .expect("resolve Return the Favor");
        }
    }
    assert_eq!(runner.state().stack.len(), 2);
    let copy = runner.state().stack.back().unwrap();
    assert_eq!(copy.controller, P1);
    assert_eq!(copy.source_id, elves);
    assert_ne!(copy.id, original_id);
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("resolve the copied trigger");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the copy must skip its search, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, original_id);
    assert_eq!(runner.state().objects[&forest].zone, Zone::Library);

    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("resolve the original trigger");
    }
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::SearchChoice { player: P0, cards, .. }
            if cards.contains(&original_forest)),
        "the original must offer P0 a search, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![original_forest],
        })
        .unwrap();
    assert_eq!(
        runner.state().objects[&original_forest].zone,
        Zone::Battlefield
    );
    assert!(runner.state().resolution_stack.is_empty());
}

#[test]
fn persisted_search_prohibitions_require_an_explicit_subject() {
    use engine::types::statics::{SearchProhibitionSubject, StaticMode};

    let mut scenario = scenario();
    let ashiok = scenario.add_real_card(P0, "Ashiok, Dream Render", Zone::Battlefield, db());
    let stranglehold = scenario.add_real_card(P1, "Stranglehold", Zone::Battlefield, db());
    let runner = build(scenario);
    let current =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_value::<PersistedGameState>(current.clone())
        .unwrap()
        .into_game_state()
        .unwrap();
    for (card, subject) in [
        (ashiok, SearchProhibitionSubject::CauseController),
        (stranglehold, SearchProhibitionSubject::Searcher),
    ] {
        assert!(restored.objects[&card].base_static_definitions.iter().any(|definition| {
            matches!(definition.mode, StaticMode::CantSearchLibrary { subject: actual, .. } if actual == subject)
        }));
    }

    let mut legacy = current;
    let ashiok_key = ashiok.0.to_string();
    let mode = &mut legacy["state"]["objects"][ashiok_key.as_str()]["base_static_definitions"][0]
        ["mode"]["CantSearchLibrary"];
    assert_eq!(
        mode.as_object_mut().unwrap().remove("subject"),
        Some(serde_json::json!("CauseController"))
    );
    let error = serde_json::from_value::<PersistedGameState>(legacy)
        .expect_err("an ambiguous legacy Ashiok binding must fail to restore");
    assert!(
        error.to_string().contains(
            "Incompatible CantSearchLibrary definition: required field `subject` is missing"
        ) && is_incompatible_save_refusal(&error.to_string()),
        "{error}"
    );
}
