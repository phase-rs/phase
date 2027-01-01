//! Single-card reveal outcomes through printed abilities and public choices.
use crate::support::shared_card_db;
use engine::game::casting::can_activate_ability_now;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, PlanarDieFace};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameRng, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn pass_to_choice(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    panic!("priority did not settle");
}

fn decide(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    actor: PlayerId,
    source: ObjectId,
    accept: bool,
) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player, source_id, .. } if player == actor && source_id == source),
        "{:?}",
        runner.state().waiting_for
    );
    events.extend(
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .unwrap()
            .events,
    );
    pass_to_choice(runner, events);
}

// CR 701.20a + CR 701.20e: only the public disclosure counts.
fn settled(
    runner: &GameRunner,
    events: &[GameEvent],
    actor: PlayerId,
    disclosed: Option<ObjectId>,
) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    let reveals: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        reveals,
        disclosed
            .map(|id| (actor, vec![id]))
            .into_iter()
            .collect::<Vec<_>>()
    );
}

// CR 707.2 + CR 707.9a + CR 514.2: the copy gains flying and expires at cleanup.
#[test]
fn drifter_copies_only_an_accepted_creature() {
    let db = shared_card_db().unwrap();
    for (name, accept, copies) in [
        ("Grizzly Bears", true, true),
        ("Forest", true, false),
        ("Grizzly Bears", false, false),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_real_card(P0, "Vesuvan Drifter", Zone::Battlefield, db);
        let top = scenario.add_real_card(P0, name, Zone::Library, db);
        let mut runner = scenario.build();
        runner.advance_to_phase(Phase::BeginCombat);
        assert_eq!(runner.state().stack.len(), 1);
        let mut events = Vec::new();
        pass_to_choice(&mut runner, &mut events);
        decide(&mut runner, &mut events, P0, source, accept);
        settled(&runner, &events, P0, accept.then_some(top));
        let obj = &runner.state().objects[&source];
        assert_eq!(obj.name, if copies { name } else { "Vesuvan Drifter" });
        assert!(has_keyword(obj, &Keyword::Flying));
        assert_eq!(runner.state().library_of(P0).front(), Some(&top));
        if copies {
            assert_eq!(obj.power(Reader::Outside), Some(2));
            runner.declare_attackers(&[]).unwrap();
            runner.advance_to_phase(Phase::Upkeep);
            assert_eq!(runner.state().active_player, P1);
            assert_eq!(runner.state().objects[&source].name, "Vesuvan Drifter");
        }
    }
}

fn tower_scenario(name: &str, lands: usize) -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tower = scenario.add_real_card(P0, "Isolated Watchtower", Zone::Battlefield, db);
    let top = scenario.add_real_card(P0, name, Zone::Library, db);
    for _ in 0..lands {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 2],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, tower, top)
}

fn activate_tower(source_id: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index: 1,
        payment_mode: CastPaymentMode::Auto,
    }
}

// CR 205.4c + CR 701.22a: having basic land types does not make a land basic.
#[test]
fn watchtower_moves_only_a_revealed_basic_land() {
    for (name, accept, enters) in [
        ("Forest", true, true),
        ("Breeding Pool", true, false),
        ("Grizzly Bears", true, false),
        ("Forest", false, false),
    ] {
        let (mut runner, tower, top) = tower_scenario(name, 3);
        assert!(can_activate_ability_now(runner.state(), P0, tower, 1));
        let mut events = runner.act(activate_tower(tower)).unwrap().events;
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ) {
            events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        assert!(runner.state().objects[&tower].tapped);
        assert!(runner.state().players[0].mana_pool.is_empty());
        pass_to_choice(&mut runner, &mut events);
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::ScryChoice { player: P0, cards } if cards == &[top]),
            "{:?}",
            runner.state().waiting_for
        );
        events.extend(
            runner
                .act(GameAction::SelectCards { cards: vec![top] })
                .unwrap()
                .events,
        );
        decide(&mut runner, &mut events, P0, tower, accept);
        settled(&runner, &events, P0, accept.then_some(top));
        let card = &runner.state().objects[&top];
        if enters {
            assert_eq!(card.zone, Zone::Battlefield);
            assert!(card.tapped);
        } else {
            assert_eq!(card.zone, Zone::Library, "{name}");
            assert_eq!(runner.state().library_of(P0).front(), Some(&top));
        }
    }
}

#[test]
fn watchtower_requires_a_two_land_deficit() {
    let (mut runner, tower, _) = tower_scenario("Forest", 2);
    assert!(!can_activate_ability_now(runner.state(), P0, tower, 1));
    assert!(runner.act(activate_tower(tower)).is_err());
    assert!(!runner.state().objects[&tower].tapped);
}

// CR 608.2c + CR 121.1: draw the looked-at card even when no Fish is made.
#[test]
fn fisher_requires_disclosure_and_always_draws() {
    let db = shared_card_db().unwrap();
    for (name, offer) in [
        ("Forest", Some(true)),
        ("Forest", Some(false)),
        ("Grizzly Bears", None),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_real_card(P1, "Fisher's Talent", Zone::Battlefield, db);
        let top = scenario.add_real_card(P1, name, Zone::Library, db);
        let mut runner = scenario.build();
        runner.advance_to_phase(Phase::Upkeep);
        assert_eq!(runner.state().active_player, P1);
        assert_eq!(runner.state().stack.len(), 1);
        let mut events = Vec::new();
        pass_to_choice(&mut runner, &mut events);
        if let Some(accept) = offer {
            assert_eq!(runner.state().private_look_player, Some(P1));
            assert_eq!(runner.state().private_look_ids, [top]);
            decide(&mut runner, &mut events, P1, source, accept);
        }
        let accepted = offer == Some(true);
        settled(&runner, &events, P1, accepted.then_some(top));
        let draws: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CardDrawn {
                    player_id,
                    object_id,
                    ..
                } => Some((*player_id, *object_id)),
                _ => None,
            })
            .collect();
        assert_eq!(draws, [(P1, top)], "{name} {offer:?}");
        assert_eq!(runner.state().objects[&top].zone, Zone::Hand);
        let tokens: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .map(|id| &runner.state().objects[id])
            .filter(|o| o.is_token)
            .collect();
        assert_eq!(tokens.len(), usize::from(accepted), "{name} {offer:?}");
        if let Some(fish) = tokens.first() {
            assert_eq!(fish.controller, P1);
            assert_eq!(fish.name, "Fish Token");
            assert_eq!(fish.effective_colors(), [ManaColor::Blue]);
            assert_eq!(fish.power(Reader::Outside), Some(1));
            assert_eq!(fish.toughness(Reader::Outside), Some(1));
        }
    }
}

// CR 901.9c + CR 701.31d: resolve the planeswalking ability through priority.
fn roll_planeswalk(runner: &GameRunner) -> (GameRunner, Vec<GameEvent>) {
    (0..100)
        .find_map(|seed| {
            let mut probe = GameRunner::from_state(runner.state().clone());
            probe.state_mut().rng = GameRng::seed_from_u64(seed);
            let events = probe.act(GameAction::RollPlanarDie).unwrap().events;
            events
                .iter()
                .any(|e| {
                    matches!(
                        e,
                        GameEvent::PlanarDieRolled {
                            face: PlanarDieFace::Planeswalk,
                            ..
                        }
                    )
                })
                .then_some((probe, events))
        })
        .expect("a planeswalk roll")
}

#[test]
fn maelstrom_offers_placement_only_for_a_revealed_permanent() {
    let db = shared_card_db().unwrap();
    for actor in [P0, P1] {
        for (name, reveal, placement) in [
            ("Grizzly Bears", false, None),
            ("Shock", true, None),
            ("Grizzly Bears", true, Some(true)),
            ("Grizzly Bears", true, Some(false)),
        ] {
            let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
            scenario.at_phase(Phase::PostCombatMain);
            let start = if actor == P0 { "Naya" } else { "The Maelstrom" };
            let departure = scenario.add_real_card(P0, start, Zone::Command, db);
            let top = scenario.add_real_card(actor, name, Zone::Library, db);
            let mut runner = scenario.build();
            runner.state_mut().planar_controller = Some(P0);
            let mut events = Vec::new();
            let plane = if actor == P0 {
                let next = create_planar_deck_card(
                    runner.state_mut(),
                    db.get_face_by_name("The Maelstrom").unwrap(),
                    P0,
                );
                assert_eq!(active_plane(runner.state()), Some(departure));
                assert_eq!(runner.state().planar_deck.front(), Some(&next));
                assert!(runner.state().objects[&next].face_down);
                (runner, events) = roll_planeswalk(&runner);
                next
            } else {
                runner.advance_to_phase(Phase::Upkeep);
                assert_eq!(runner.state().active_player, P1);
                departure
            };
            assert_eq!(runner.state().stack.len(), 1, "{events:?}");
            pass_to_choice(&mut runner, &mut events);
            if actor == P0 {
                // CR 701.31d: the newly face-up plane is the arrival.
                assert_ne!(departure, plane);
                assert!(
                    events.iter().any(|e| matches!(e,
                        GameEvent::Planeswalked { player_id: P0, from: Some(from), to: Some(to) }
                            if *from == departure && *to == plane
                    )),
                    "{events:?}"
                );
                assert_eq!(active_plane(runner.state()), Some(plane));
                assert!(!runner.state().objects[&plane].face_down);
                assert!(runner.state().objects[&departure].face_down);
            }
            decide(&mut runner, &mut events, actor, plane, reveal);
            if let Some(put) = placement {
                decide(&mut runner, &mut events, actor, plane, put);
            }
            settled(&runner, &events, actor, reveal.then_some(top));
            // The separate bottom-of-library rider remains in the census.
            let entered = events.iter().any(|e| {
                matches!(e, GameEvent::ZoneChanged {
                object_id, from: Some(Zone::Library), to: Zone::Battlefield, ..
            } if *object_id == top)
            });
            assert_eq!(
                entered,
                placement == Some(true),
                "{actor:?} {name} {placement:?}"
            );
            if !entered {
                assert_eq!(runner.state().objects[&top].zone, Zone::Library);
            }
        }
    }
}
