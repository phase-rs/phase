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
use engine::types::game_state::{CastPaymentMode, WaitingFor};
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

/// Cast `spell` from `caster`'s hand with `mana` floating, choose `target`,
/// accept every "may" prompt, and return each player offered a library search.
fn cast_and_collect_searchers(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    target: TargetRef,
    mana: &[ManaType],
) -> Vec<PlayerId> {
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
    runner.advance_until_stack_empty();

    let mut searchers = Vec::new();
    loop {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional search");
            }
            WaitingFor::SearchChoice { player, cards, .. } => {
                searchers.push(player);
                runner
                    .act(GameAction::SelectCards {
                        cards: cards.first().copied().into_iter().collect(),
                    })
                    .expect("select the first legal card");
            }
            _ => break,
        }
        runner.advance_until_stack_empty();
    }
    assert!(
        runner.state().stack.is_empty(),
        "the spell finished resolving, found {:?}",
        runner.state().waiting_for
    );
    searchers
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

    let searchers = cast_and_collect_searchers(
        &mut runner,
        P1,
        path,
        TargetRef::Object(bears),
        &[ManaType::White],
    );

    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(searchers, [P0], "the exiled creature's controller searches");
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

    let searchers = cast_and_collect_searchers(
        &mut runner,
        P0,
        path,
        TargetRef::Object(bears),
        &[ManaType::White],
    );

    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert!(searchers.is_empty(), "nobody searched, found {searchers:?}");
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

    let searchers = cast_and_collect_searchers(
        &mut runner,
        P0,
        bribery,
        TargetRef::Player(P1),
        &[ManaType::Blue; 5],
    );

    assert_eq!(searchers, [P0], "Bribery's controller searches");
    assert_eq!(runner.state().objects[&wurm].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&wurm].controller, P0);
}

/// Control: an opponent's Demonic Tutor has its controller search their own
/// library, which is exactly what Ashiok stops.
#[test]
fn ashiok_stops_an_opponents_demonic_tutor() {
    let mut scenario = scenario();
    scenario.add_real_card(P1, "Ashiok, Dream Render", Zone::Battlefield, db());
    let tutor = scenario.add_real_card(P0, "Demonic Tutor", Zone::Hand, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let mut runner = build(scenario);

    let searchers = cast_and_collect_searchers(
        &mut runner,
        P0,
        tutor,
        TargetRef::Player(P0),
        &[ManaType::Black; 2],
    );

    assert!(searchers.is_empty(), "nobody searched, found {searchers:?}");
    assert_eq!(runner.state().objects[&bears].zone, Zone::Library);
    assert_eq!(runner.state().objects[&tutor].zone, Zone::Graveyard);
}
