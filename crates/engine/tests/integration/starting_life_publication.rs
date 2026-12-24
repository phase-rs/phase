//! The dealt share is computed at construction; the viewer projection publishes it through
//! `GameState::starting_life_total` (config/roster plus the optional dealt-remainder receipt;
//! absence means a fresh even deal or a historical floor deal) for a seat whose life is its
//! own, so a restored legacy deal is not re-derived from fresh seeds. A pooled side reads the
//! team's whole configured total instead.

use std::collections::BTreeSet;

use engine::game::derived_views::{
    derive_views, ClientGameStateRef, DerivedViews, SharedLifeView, TurnOwner,
};
use engine::game::engine::{apply, start_game};
use engine::game::players::{displayed_life_total, reported_life, team_life_total};
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{PlayerScope, QuantityExpr, QuantityRef};
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::custom_format::CustomFormatDef;
use engine::types::events::{GameEvent, LifeBarView, LifeProjection, LifeTier, ReportedLife};
use engine::types::format::{ChallengeDeck, FormatConfig, MAX_STARTING_LIFE};
use engine::types::game_state::{GameState, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn side_for(views: &DerivedViews, seat: PlayerId) -> Option<&SharedLifeView> {
    views
        .shared_life
        .iter()
        .find(|side| side.members.contains(&seat))
}

/// A high-tier projection, as the totals in these tests all are.
fn high(starting: i32, filled: i32, layer: u8, layer_filled: i32, surplus: i32) -> LifeProjection {
    LifeProjection {
        tier: LifeTier::High,
        bar: Some(LifeBarView {
            starting,
            filled,
            layer,
            layer_filled,
            surplus,
        }),
    }
}

/// The reading the seat's last `LifeChanged` carried. `ReportedLife` compares for
/// real, unlike the event around it.
fn last_reading(events: &[GameEvent], seat: PlayerId) -> Option<ReportedLife> {
    events.iter().rev().find_map(|event| match event {
        GameEvent::LifeChanged {
            player_id,
            new_total,
            ..
        } if *player_id == seat => new_total.0,
        _ => None,
    })
}

/// CR 810.9a: equality with seeded current life holds only on these untouched
/// construction states, not after play or reconstruction of historical deals.
fn assert_published_matches_seed(state: &GameState) {
    let views = derive_views(state, None);
    let mut seen = BTreeSet::new();
    for side in &views.shared_life {
        assert!(!side.members.is_empty());
        assert!(side.members.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(side.current, side.starting);
        assert_eq!(side.current, team_life_total(state, side.members[0]));
        let full = high(side.starting, side.starting, 0, 0, 0);
        for member in &side.members {
            assert_eq!(views.life_projections.get(member), Some(&full));
            assert!(seen.insert(*member));
            assert!(!views.starting_life.contains_key(member));
        }
    }
    for player in &state.players {
        if player.has_no_life_total {
            assert!(!seen.contains(&player.id));
            assert!(!views.starting_life.contains_key(&player.id));
            assert!(!views.life_projections.contains_key(&player.id));
        } else if !seen.contains(&player.id) {
            assert_eq!(views.starting_life.get(&player.id), Some(&player.life));
            assert_eq!(
                views.life_projections.get(&player.id),
                Some(&high(player.life, player.life, 0, 0, 0))
            );
            assert!(seen.insert(player.id));
        }
    }
    assert_eq!(
        seen.len(),
        state
            .players
            .iter()
            .filter(|p| !p.has_no_life_total)
            .count()
    );
}

fn checked_round_trip(state: GameState) -> GameState {
    let wire = serde_json::to_vec(&PersistedGameState::capture(state)).unwrap();
    serde_json::from_slice::<PersistedGameState>(&wire)
        .unwrap()
        .into_game_state()
        .unwrap()
}

fn quantity(state: &GameState, player: PlayerId, qty: QuantityRef) -> i32 {
    resolve_quantity(state, &QuantityExpr::Ref { qty }, player, ObjectId(0))
}

fn assert_baseline(state: &GameState, player: PlayerId, expected: i32) {
    assert_eq!(state.starting_life_total(player), expected);
    assert_eq!(
        quantity(
            state,
            player,
            QuantityRef::StartingLifeTotal {
                player: PlayerScope::Controller
            }
        ),
        expected
    );
}

fn custom_team(total: i32) -> FormatConfig {
    let mut source = FormatConfig::two_headed_giant();
    source.starting_life = total;
    let def = CustomFormatDef::from_lobby_config("House team".to_string(), &source).unwrap();
    FormatConfig::for_custom_rules(&def.rules)
}

/// CR 103.4 + CR 810.4 + CR 904.5 + CR 904.13b: individual and pooled starts.
#[test]
fn individual_shared_archenemy_and_custom_deals_publish_their_actual_baselines() {
    for (config, count, values) in [
        (FormatConfig::standard(), 2, vec![20, 20]),
        (FormatConfig::commander(), 4, vec![40; 4]),
        (FormatConfig::archenemy(), 3, vec![40, 20, 20]),
        (FormatConfig::archenemy_commander(), 3, vec![60, 60, 60]),
        (FormatConfig::two_headed_giant(), 4, vec![30; 4]),
        (FormatConfig::two_headed_giant_commander(), 4, vec![60; 4]),
        (custom_team(30), 4, vec![15; 4]),
        (custom_team(31), 4, vec![16, 15, 16, 15]),
    ] {
        config.validate_for_player_count(count).unwrap();
        let state = GameState::new(config, count, 42);
        assert_published_matches_seed(&state);
        for (index, expected) in values.into_iter().enumerate() {
            assert_baseline(&state, PlayerId(index as u8), expected);
        }
    }
    let mut odd = FormatConfig::two_headed_giant();
    odd.starting_life = 31;
    let state = GameState::new(odd, 4, 42);
    assert_eq!(
        state.players.iter().map(|p| p.life).collect::<Vec<_>>(),
        [16, 15, 16, 15]
    );
    assert_eq!(state.fixed_team_seed_remainder.unwrap().get(), 1);
    assert_published_matches_seed(&state);
    assert!(derive_views(&state, None)
        .shared_life
        .iter()
        .all(|s| s.starting == 31));
}

#[test]
fn horde_effective_totals_and_classic_dummy_are_distinct_from_public_life() {
    for (count, total) in [(2, 100), (3, 85), (4, 70)] {
        let state = GameState::new(
            FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
            count,
            7,
        );
        assert_published_matches_seed(&state);
        assert_baseline(&state, P0, 100);
        assert_eq!(quantity(&state, P0, QuantityRef::LifeAboveStarting), 0);
        assert!(state.players[0].has_no_life_total);
        assert_eq!(state.players[0].life, 100);
        let views = derive_views(&state, None);
        assert_eq!(side_for(&views, P0), None);
        assert_eq!(side_for(&views, P1).unwrap().starting, total);
        assert_baseline(&state, P1, total);
        if count == 4 {
            assert_eq!(
                (
                    state.players[1].life,
                    state.players[2].life,
                    state.players[3].life,
                ),
                (24, 23, 23)
            );
        }
    }
    let state = GameState::new(
        FormatConfig::horde(ChallengeDeck::LotrTwoTowersHorde.default_ruleset()),
        4,
        7,
    );
    assert_published_matches_seed(&state);
    for player in [P0, P1] {
        assert!(state.players[usize::from(player.0)].has_no_life_total);
        let dummy = state
            .format_config
            .horde_ruleset
            .as_ref()
            .unwrap()
            .combined_base_life;
        assert_eq!(state.players[usize::from(player.0)].life, dummy);
        assert_baseline(&state, player, dummy);
        assert_eq!(quantity(&state, player, QuantityRef::LifeAboveStarting), 0);
    }
    assert_eq!((state.players[2].life, state.players[3].life), (43, 42));
    for (count, life) in [(4, 20), (5, 30)] {
        let state = GameState::new(
            FormatConfig::horde(ChallengeDeck::TurtleTeamUpHorde.default_ruleset()),
            count,
            7,
        );
        assert_published_matches_seed(&state);
        assert!(!state.players[0].has_no_life_total);
        assert_eq!(
            derive_views(&state, None).starting_life.get(&P0),
            Some(&life)
        );
        assert_baseline(&state, P0, life);
    }
}

/// Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
/// CR 810.9a: read current pool separately from its immutable dealt baseline.
#[test]
fn odd_deals_and_reconstructed_legacy_floors_survive_public_play_and_two_checked_round_trips() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    for pooled in [true, false] {
        for legacy in [false, true] {
            let mut config = if pooled {
                FormatConfig::two_headed_giant()
            } else {
                custom_team(31)
            };
            config.starting_life = 31;
            let mut scenario = GameScenario::new_with_format(config, 4, 7);
            scenario.at_phase(Phase::PreCombatMain);
            let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Red, ObjectId(999), false, vec![])],
            );
            let mut runner = scenario.build();
            // Reconstructed historical contract, not an archived writer output.
            if legacy {
                runner.state_mut().fixed_team_seed_remainder = None;
                for player in &mut runner.state_mut().players {
                    player.life = 15;
                }
            }
            // CR 810.9a: the pool actually dealt (a floor deal is 30), and the
            // starting life total every read sees (a pooled side reads its whole
            // configured total, as every game written before the exact deal did).
            let (dealt, baseline) = if pooled {
                (if legacy { 30 } else { 31 }, 31)
            } else if legacy {
                (15, 15)
            } else {
                (16, 16)
            };
            let outcome = runner.cast(bolt).target_player(P0).resolve();
            assert!(outcome.events().iter().any(|event| matches!(event,
                GameEvent::LifeChanged { player_id, amount: -3, new_total, .. } if *player_id == P0 && new_total.total() == Some(dealt - 3))));
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            let expected = high(baseline, dealt - 3, 0, 0, 0);
            assert_eq!(
                last_reading(outcome.events(), P0),
                Some(ReportedLife {
                    total: dealt - 3,
                    projection: Some(expected),
                })
            );
            let projections = derive_views(runner.state(), None).life_projections;
            assert_eq!(projections[&P0], expected);
            if pooled {
                assert_eq!(projections[&P1], expected);
                assert_ne!(projections[&PlayerId(2)], expected, "the other side");
            }
            let mut state = runner.state().clone();
            for _ in 0..2 {
                state = checked_round_trip(state);
                assert_baseline(&state, P0, baseline);
                assert_eq!(displayed_life_total(&state, P0), Some(dealt - 3));
                let views = derive_views(&state, None);
                if pooled {
                    let side = side_for(&views, P0).unwrap();
                    assert_eq!((side.current, side.starting), (dealt - 3, baseline));
                } else {
                    for player in &state.players {
                        let expected = if legacy || player.id.0 % 2 == 1 {
                            15
                        } else {
                            16
                        };
                        assert_baseline(&state, player.id, expected);
                        assert_eq!(views.starting_life.get(&player.id), Some(&expected));
                    }
                    assert!(views.shared_life.is_empty());
                }
                assert_eq!(
                    quantity(&state, P0, QuantityRef::LifeAboveStarting),
                    dealt - 3 - baseline
                );
            }
        }
    }
}

/// Authority-level setup regression, not newly claimed Buried Ogre/Providence support.
/// Buried Ogre: "You may begin the game with Buried Ogre in your graveyard. If you do,
/// you lose 1 life." Providence: "Your life total becomes 26."
/// CR 103.4 + CR 119.5: later changes never redeal the starting baseline.
#[test]
fn setup_life_mutations_do_not_rebind_starting_life() {
    for (config, count, loss, set, starting, current) in [
        (FormatConfig::standard(), 2, 1, None, 20, 19),
        (FormatConfig::standard(), 2, 0, Some(26), 20, 26),
        (
            {
                let mut c = FormatConfig::two_headed_giant();
                c.starting_life = 31;
                c
            },
            4,
            1,
            None,
            31,
            30,
        ),
    ] {
        let mut state = GameState::new(config, count, 7);
        if loss != 0 {
            engine::game::effects::life::apply_life_loss(&mut state, P0, loss, &mut vec![])
                .unwrap();
        }
        if let Some(total) = set {
            let ability = engine::types::ability::ResolvedAbility::new(
                engine::types::ability::Effect::SetLifeTotal {
                    amount: QuantityExpr::Fixed { value: total },
                    target: engine::types::ability::TargetFilter::Controller,
                },
                vec![],
                ObjectId(0),
                P0,
            );
            engine::game::effects::life::resolve_set_life_total(&mut state, &ability, &mut vec![])
                .unwrap();
        }
        for _ in 0..2 {
            assert_baseline(&state, P0, starting);
            assert_eq!(displayed_life_total(&state, P0), Some(current));
            assert_eq!(state.turn_number, 0);
            assert!(derive_views(&state, None).turn.is_none());
            state = checked_round_trip(state);
        }
    }
}

#[test]
fn horde_effective_bounds_reject_without_clamping_at_admission_restore_and_replay() {
    use engine::game::replay::{ReplayError, ReplayPlayer};
    use engine::types::replay::{ReplayHeader, ReplayLog};
    let valid = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
    valid.validate_for_player_count(4).unwrap();
    for delta in [i32::MAX, -100] {
        let mut config = valid.clone();
        config
            .horde_ruleset
            .as_mut()
            .unwrap()
            .per_extra_survivor_life_delta = delta;
        assert!(config
            .validate_for_player_count(4)
            .unwrap_err()
            .contains("Horde starting totals"));
        let state = GameState::new(valid.clone(), 4, 7);
        let mut saved = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
        saved["state"]["format_config"]["horde_ruleset"]["per_extra_survivor_life_delta"] =
            delta.into();
        let error = serde_json::from_value::<PersistedGameState>(saved)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Horde starting totals"), "{error}");
        let log = ReplayLog::new(ReplayHeader {
            accepted_registrations: None,
            format_config: config,
            match_config: Default::default(),
            player_count: 4,
            first_player: None,
            seed: 7,
            deck_data: None,
        });
        assert!(
            matches!(ReplayPlayer::load(log, None, &Default::default()), Err(ReplayError::InvalidFormat(reason)) if reason.contains("Horde starting totals"))
        );
    }
    let mut edge = ChallengeDeck::TurtleTeamUpHorde.default_ruleset();
    edge.combined_base_life = MAX_STARTING_LIFE;
    edge.per_extra_survivor_life_delta = 0;
    edge.boss_stages.as_mut().unwrap().life_base = 1;
    FormatConfig::horde(edge.clone())
        .validate_for_player_count(4)
        .unwrap();
    edge.boss_stages.as_mut().unwrap().life_base = 0;
    assert!(FormatConfig::horde(edge)
        .validate_for_player_count(4)
        .is_err());
}

/// CR 103.1 + CR 103.8 + CR 805.4a: default active seat is not an established turn.
#[test]
fn starting_choice_publishes_only_the_established_nondefault_owner() {
    for (format, count, chosen, expected) in [
        (
            FormatConfig::two_headed_giant(),
            4,
            PlayerId(2),
            TurnOwner::Team(vec![PlayerId(2), PlayerId(3)]),
        ),
        (FormatConfig::standard(), 2, P1, TurnOwner::Individual(P1)),
        (
            FormatConfig::commander(),
            6,
            PlayerId(5),
            TurnOwner::Individual(PlayerId(5)),
        ),
    ] {
        format.validate_for_player_count(count).unwrap();
        let mut scenario = GameScenario::new_with_format(format, count, 42);
        for seat in 0..count {
            scenario.with_library_top(PlayerId(seat), &["Forest"; 10]);
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let result = start_game(state);
        let WaitingFor::ChooseStartingPlayer { player, candidates } = result.waiting_for else {
            panic!("opening choice")
        };
        assert!(candidates.contains(&chosen));
        let wire = serde_json::to_value(ClientGameStateRef::wrap(state, None)).unwrap();
        assert!(wire["derived"].get("turn").is_none());
        let result = apply(
            state,
            player,
            GameAction::ChooseStartingPlayer { player: chosen },
        )
        .unwrap();
        // CR 103.5: libraries are loaded, so the opening hands and mulligan
        // declarations come before the first turn, though the engine already
        // counts turn 1. Reach guard: the game really is in the mulligans.
        assert!(matches!(
            result.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        assert_eq!(state.turn_number, 1);
        assert!(derive_views(state, None).turn.is_none());
        let wire = serde_json::to_value(ClientGameStateRef::wrap(state, None)).unwrap();
        assert!(wire["derived"].get("turn").is_none());
        // Every pending player keeps; CR 103.8: the chosen starter then owns turn 1.
        for _ in 0..16 {
            let WaitingFor::MulliganDecision { pending, .. } = &state.waiting_for else {
                break;
            };
            let decider = pending[0].player;
            assert!(derive_views(state, None).turn.is_none());
            apply(
                state,
                decider,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            )
            .unwrap();
        }
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::MulliganDecision { .. }
        ));
        assert_eq!(
            derive_views(state, None).turn.unwrap().owner,
            Some(expected)
        );
    }
}

/// CR 800.4j + CR 805.4a: ownerless is present/null; a singleton shared turn stays Team.
#[test]
fn public_concessions_preserve_ownerless_turn_and_singleton_team_identity() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    scenario.at_phase(Phase::End);
    for seat in 0..3 {
        scenario.with_library_top(PlayerId(seat), &["Forest"; 10]);
    }
    let mut runner = scenario.build();
    let active = runner.state().active_player;
    assert_eq!(
        derive_views(runner.state(), None).turn.unwrap().owner,
        Some(TurnOwner::Individual(active))
    );
    apply(
        runner.state_mut(),
        active,
        GameAction::Concede { player_id: active },
    )
    .unwrap();
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), None)).unwrap();
    assert_eq!(
        wire["derived"]["turn"].get("owner"),
        Some(&serde_json::Value::Null)
    );
    assert!(derive_views(runner.state(), None)
        .life_projections
        .contains_key(&active));
    runner.advance_to_phase(Phase::PreCombatMain);
    assert!(
        matches!(derive_views(runner.state(), None).turn.unwrap().owner, Some(TurnOwner::Individual(p)) if p != active)
    );

    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 3, 7);
    scenario.at_phase(Phase::End);
    for seat in 0..3 {
        scenario.with_library_top(PlayerId(seat), &["Forest"; 10]);
    }
    let mut runner = scenario.build();
    let owner = |s: &GameState| derive_views(s, None).turn.unwrap().owner.unwrap();
    assert_eq!(owner(runner.state()), TurnOwner::Team(vec![P0]));
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(
        owner(runner.state()),
        TurnOwner::Team(vec![P1, PlayerId(2)])
    );
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    assert_eq!(owner(runner.state()), TurnOwner::Team(vec![PlayerId(2)]));
}

/// Torgaar: "When Torgaar enters, up to one target player's life total becomes half
/// their starting life total, rounded down." CR 119.5: the set becomes a loss.
/// Classic Horde's product rule redirects that loss to mill, preserving its dummy.
#[test]
fn classic_horde_torgaar_preserves_the_historical_dummy_and_mills_fifty() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let config = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
    let mut scenario = GameScenario::new_with_format(config, 4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..120 {
        scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    }
    let torgaar = scenario.add_real_card(P1, "Torgaar, Famine Incarnate", Zone::Hand, db);
    scenario.with_mana_pool(
        P1,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(999), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    assert_baseline(runner.state(), P0, 100);
    let before = runner.state().players[0].library.len();
    let outcome = runner.cast(torgaar).target_player(P0).resolve();
    assert_eq!(runner.state().players[0].library.len(), before - 50);
    assert_eq!(runner.state().players[0].life, 100);
    assert!(!outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::LifeChanged { player_id, .. } if *player_id == P0)));
    assert_eq!(runner.state().objects[&torgaar].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn no_life_gain_and_loss_are_isolated_from_survivor_events_and_departed_sides() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let config = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
    let mut scenario = GameScenario::new_with_format(config, 4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..20 {
        scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    }
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(999), false, vec![])],
    );
    let mut runner = scenario.build();
    let before = runner.state().players[0].library.len();
    let outcome = runner.cast(bolt).target_player(P0).resolve();
    assert_eq!(runner.state().players[0].library.len(), before - 3);
    assert!(!outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::LifeChanged { player_id, .. } if *player_id == P0)));
    let mut events = vec![];
    engine::game::effects::life::apply_life_gain(runner.state_mut(), P0, 3, &mut events).unwrap();
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::LifeChanged { .. })));
    engine::game::effects::life::apply_life_gain(runner.state_mut(), P1, 3, &mut events).unwrap();
    assert!(events.iter().any(|e| matches!(e, GameEvent::LifeChanged { player_id, new_total, .. } if *player_id == P1 && new_total.total() == Some(73))));
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
    engine::game::engine::start_game_with_starting_player(&mut state, P0);
    apply(&mut state, P0, GameAction::Concede { player_id: P0 }).unwrap();
    assert_eq!(displayed_life_total(&state, P0), Some(0));
    assert_eq!(displayed_life_total(&state, PlayerId(99)), None);
    assert_eq!(team_life_total(&state, PlayerId(2)), 30);
    // The departed side's seats show their stored 15 of 30: tiered, with no bar.
    assert_eq!((state.players[0].life, state.players[1].life), (15, 15));
    let departed = LifeProjection {
        tier: LifeTier::Mid,
        bar: None,
    };
    let living = high(30, 30, 0, 0, 0);
    assert_eq!(
        derive_views(&state, None)
            .life_projections
            .into_iter()
            .collect::<Vec<_>>(),
        [(0, departed), (1, departed), (2, living), (3, living)]
            .map(|(seat, projection)| (PlayerId(seat), projection))
    );
    assert_eq!(
        reported_life(&state, P0),
        Some(ReportedLife {
            total: 0,
            projection: None,
        })
    );
    let legacy: DerivedViews = serde_json::from_str("{}").unwrap();
    assert!(
        legacy.turn.is_none()
            && legacy.shared_life.is_empty()
            && legacy.starting_life.is_empty()
            && legacy.life_projections.is_empty()
    );
}

/// Revitalize: "You gain 3 life. Draw a card." Lightning Bolt:
/// "Lightning Bolt deals 3 damage to any target." CR 119.3: individual readback
/// stays individual, with no shared snapshot fabricated by the viewer.
#[test]
fn individual_casts_publish_their_own_total_and_complete_their_riders() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let revitalize = scenario.add_real_card(P0, "Revitalize", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let self_bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    scenario.with_library_top(P0, &["Forest"; 10]);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::White,
            ManaType::White,
            ManaType::Red,
            ManaType::Red,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(999), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    let outcome = runner.cast(revitalize).resolve();
    outcome.assert_hand_drawn(P0, 1);
    assert!(outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::LifeChanged {
        player_id, amount: 3, new_total,
        ..
    } if *player_id == P0 && new_total.total() == Some(23))));
    let gained = high(20, 20, 1, 3, 3);
    assert_eq!(
        last_reading(outcome.events(), P0).and_then(|reading| reading.projection),
        Some(gained)
    );
    let projections = derive_views(runner.state(), None).life_projections;
    assert_eq!(projections[&P0], gained);
    assert_eq!(projections[&P1], high(20, 20, 0, 0, 0));
    let outcome = runner.cast(bolt).target_player(P1).resolve();
    assert!(outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::LifeChanged {
        player_id, amount: -3, new_total,
        ..
    } if *player_id == P1 && new_total.total() == Some(17))));
    let lost = high(20, 17, 0, 0, 0);
    assert_eq!(
        last_reading(outcome.events(), P1).and_then(|reading| reading.projection),
        Some(lost)
    );
    assert_eq!(
        derive_views(runner.state(), None).life_projections[&P1],
        lost
    );
    assert_eq!(displayed_life_total(runner.state(), P0), Some(23));
    assert_eq!(displayed_life_total(runner.state(), P1), Some(17));
    assert_eq!(displayed_life_total(runner.state(), PlayerId(99)), None);
    assert!(derive_views(runner.state(), None).shared_life.is_empty());
    assert_eq!(runner.state().objects[&revitalize].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    // Back to exactly the starting total: the surplus layer is gone.
    let outcome = runner.cast(self_bolt).target_player(P0).resolve();
    let back = high(20, 20, 0, 0, 0);
    assert_eq!(
        last_reading(outcome.events(), P0),
        Some(ReportedLife {
            total: 20,
            projection: Some(back),
        })
    );
    assert_eq!(
        derive_views(runner.state(), None).life_projections[&P0],
        back
    );
    assert_eq!(runner.state().objects[&self_bolt].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
/// Mountain: "({T}: Add {R}.)"
/// CR 810.9a: a replay deals the split its writer dealt and reads the team's whole
/// configured total as the starting life total, after a real cast whose mana came
/// from a recorded land play and mana ability (a recording the production writer
/// can make; it never keeps a debug action).
#[test]
fn replay_uses_the_odd_team_total_actually_dealt_by_its_writer() {
    use engine::ai_support::legal_actions_full;
    use engine::database::card_db::CardDatabase;
    use engine::game::deck_loading::{DeckList, PlayerDeckList};
    use engine::game::players::teammates;
    use engine::game::replay::ReplayPlayer;
    use engine::types::ability::TargetRef;
    use engine::types::replay::{ReplayHeader, ReplayLog, EXACT_TEAM_DEAL_VERSION};
    use std::sync::Arc;

    fn record(state: &mut GameState, log: &mut ReplayLog, actor: PlayerId, action: GameAction) {
        apply(state, actor, action.clone()).expect("recorded public action applies");
        log.push_action(actor, action);
    }
    // CR 805.5b: a parked representative's pass does not pass for its teammate.
    fn passing_seat(state: &GameState, holder: PlayerId) -> PlayerId {
        if state.priority_passes.contains(&holder) {
            teammates(state, holder)
                .into_iter()
                .find(|seat| !state.priority_passes.contains(seat))
                .unwrap_or(holder)
        } else {
            holder
        }
    }
    /// Startup through keep-all mulligans to the first precombat main phase.
    fn start_to_main(live: &mut GameState, log: &mut ReplayLog) {
        for _ in 0..64 {
            if live.phase == Phase::PreCombatMain
                && matches!(live.waiting_for, WaitingFor::Priority { .. })
            {
                return;
            }
            let (actor, action) = match &live.waiting_for {
                WaitingFor::ChooseStartingPlayer { player, candidates } => {
                    assert!(candidates.contains(&PlayerId(2)));
                    (
                        *player,
                        GameAction::ChooseStartingPlayer {
                            player: PlayerId(2),
                        },
                    )
                }
                WaitingFor::MulliganDecision { pending, .. } => (
                    pending[0].player,
                    GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                ),
                WaitingFor::Priority { player } => {
                    (passing_seat(live, *player), GameAction::PassPriority)
                }
                other => panic!("unexpected startup prompt {other:?}"),
            };
            record(live, log, actor, action);
        }
        panic!("startup did not reach the first main phase");
    }

    let db =
        Arc::new(CardDatabase::from_integration_fixture().expect("required integration fixture"));
    let mut main_deck = vec!["Mountain".to_string(); 30];
    main_deck.extend(vec!["Lightning Bolt".to_string(); 30]);
    let deck = PlayerDeckList {
        main_deck,
        ..Default::default()
    };
    for version in 2..=EXACT_TEAM_DEAL_VERSION {
        // A seed whose first-turn seat holds both a Mountain and a Bolt.
        let mut ran = false;
        for seed in 0..64u64 {
            let mut config = FormatConfig::two_headed_giant();
            config.starting_life = 31;
            let header = ReplayHeader {
                accepted_registrations: None,
                format_config: config,
                match_config: Default::default(),
                player_count: 4,
                first_player: None,
                seed,
                deck_data: Some(DeckList {
                    player: deck.clone(),
                    opponent: deck.clone(),
                    ai_decks: vec![deck.clone(); 2],
                    ..Default::default()
                }),
            };
            let mut log = ReplayLog::new(header);
            log.format_version = Some(version);
            // The public loader reconstructs the start under this version's rules.
            let mut live = ReplayPlayer::load(log.clone(), Some(&db), &Default::default())
                .unwrap()
                .seek(0)
                .unwrap()
                .clone();
            start_to_main(&mut live, &mut log);
            let actor = live.active_player;
            let in_hand = |name: &str| {
                live.players[usize::from(actor.0)]
                    .hand
                    .iter()
                    .copied()
                    .find(|id| live.objects[id].name == name)
            };
            let (Some(mountain), Some(bolt)) = (in_hand("Mountain"), in_hand("Lightning Bolt"))
            else {
                continue;
            };
            ran = true;
            // Written by hand, not derived from the reader under test. A recording
            // before the exact deal dealt 15/15 (a pool of 30); one from the exact deal
            // on dealt 16/15 (31). Every version reads the team's whole configured total,
            // 31, as "your starting life total" (the reading Oketra's Last Mercy, "Your
            // life total becomes equal to your starting life total", made when each
            // older recording was written). After a Bolt on the actor's own side:
            let (dealt, after, rest_above, above) = if version < EXACT_TEAM_DEAL_VERSION {
                (30, 27, -1, -4)
            } else {
                (31, 28, 0, -3)
            };
            assert_eq!(team_life_total(&live, actor), dealt);
            assert_eq!(live.starting_life_total(actor), 31);

            // A recorded land play and mana ability pay for the Bolt.
            let mountain_card = live.objects[&mountain].card_id;
            record(
                &mut live,
                &mut log,
                actor,
                GameAction::PlayLand {
                    object_id: mountain,
                    card_id: mountain_card,
                },
            );
            let selection = legal_actions_full(&live)
                .2
                .get(&mountain)
                .into_iter()
                .flatten()
                .find_map(|action| match action {
                    GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
                    _ => None,
                })
                .expect("the engine authors the Mountain's mana selection");
            record(
                &mut live,
                &mut log,
                actor,
                GameAction::TapLandForMana {
                    selection,
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                },
            );
            assert_eq!(
                live.players[usize::from(actor.0)]
                    .mana_pool
                    .count_color(ManaType::Red),
                1,
                "reach guard: the recorded tap produced the Bolt's mana"
            );
            let bolt_card = live.objects[&bolt].card_id;
            record(
                &mut live,
                &mut log,
                actor,
                GameAction::CastSpell {
                    object_id: bolt,
                    card_id: bolt_card,
                    targets: vec![],
                    payment_mode: Default::default(),
                },
            );
            assert!(matches!(
                live.waiting_for,
                WaitingFor::TargetSelection { .. }
            ));
            record(
                &mut live,
                &mut log,
                actor,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(actor)),
                },
            );
            assert!(!live.stack.is_empty(), "the cast committed");
            for _ in 0..16 {
                if live.stack.is_empty() {
                    break;
                }
                let WaitingFor::Priority { player } = live.waiting_for else {
                    panic!("Bolt priority")
                };
                let passer = passing_seat(&live, player);
                record(&mut live, &mut log, passer, GameAction::PassPriority);
            }
            assert!(live.stack.is_empty());
            assert!(matches!(live.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(team_life_total(&live, actor), after);
            assert_eq!(live.objects[&bolt].zone, Zone::Graveyard);

            // Production never keeps a debug action, so the recording has none.
            assert!(log
                .actions
                .iter()
                .all(|recorded| !matches!(recorded.action, GameAction::Debug(_))));
            let end = log.actions.len() as u32;
            let mut replay = ReplayPlayer::load(log, Some(&db), &Default::default()).unwrap();
            for index in [end, 0, end] {
                let state = replay.seek(index).unwrap();
                assert_eq!(state.starting_life_total(actor), 31);
                assert_eq!(
                    quantity(
                        state,
                        actor,
                        QuantityRef::StartingLifeTotal {
                            player: PlayerScope::Controller
                        }
                    ),
                    31
                );
                assert_eq!(
                    quantity(state, actor, QuantityRef::LifeAboveStarting),
                    if index == end { above } else { rest_above }
                );
                let views = derive_views(state, None);
                let side = views
                    .shared_life
                    .iter()
                    .find(|s| s.members.contains(&actor))
                    .unwrap();
                assert_eq!(
                    (side.current, side.starting),
                    (if index == end { after } else { dealt }, 31)
                );
                assert_eq!(side.current, team_life_total(state, actor));
            }
            break;
        }
        assert!(
            ran,
            "no seed in 0..64 dealt a Mountain and a Bolt (version {version})"
        );
    }
}

/// Replay compatibility: v0.139.0 dealt three Cyberman Horde survivors a pool of
/// 70 (100, minus 15 for each extra survivor) but its cards read the starting life
/// total as 100, so Elenda, Saint of Dusk ("greater than your starting life
/// total") was 4/4 at a pool of 71 when it was recorded and would be 5/5 now.
/// A recording from before the exact deal whose reading would change is refused
/// with an error; a new game still reads 70, and a roster whose reading did not
/// change (one survivor, pool 100) still loads.
#[test]
fn old_horde_recordings_are_refused_when_their_starting_total_reading_would_change() {
    use engine::game::replay::{ReplayError, ReplayPlayer};
    use engine::types::replay::{ReplayHeader, ReplayLog, EXACT_TEAM_DEAL_VERSION};

    fn log_at(player_count: u8, version: Option<u32>) -> ReplayLog {
        let mut log = ReplayLog::new(ReplayHeader {
            accepted_registrations: None,
            format_config: FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
            match_config: Default::default(),
            player_count,
            first_player: None,
            seed: 7,
            deck_data: None,
        });
        if let Some(version) = version {
            log.format_version = Some(version);
        }
        log
    }

    for version in 2..EXACT_TEAM_DEAL_VERSION {
        match ReplayPlayer::load(log_at(4, Some(version)), None, &Default::default()) {
            Err(ReplayError::Desync { index: 0, message }) => assert!(
                message.contains("read 100 as its starting life total, now 70"),
                "version {version}: {message}"
            ),
            Err(other) => panic!("version {version}: unexpected error {other:?}"),
            Ok(_) => panic!("version {version}: the recording must be refused"),
        }
        // One survivor is dealt the whole 100 pool the old engine read.
        assert!(
            ReplayPlayer::load(log_at(2, Some(version)), None, &Default::default()).is_ok(),
            "version {version}: a roster whose reading did not change keeps loading"
        );
    }

    // A new game and a current-format recording read the pool actually dealt.
    assert!(ReplayPlayer::load(log_at(4, None), None, &Default::default()).is_ok());
    let new_game = GameState::new(
        FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
        4,
        7,
    );
    assert_eq!(new_game.starting_life_total(P1), 70);
}
