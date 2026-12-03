//! The dealt baseline is computed at construction; the viewer projection publishes it
//! through `GameState::starting_life_total` (config/roster plus the optional dealt-remainder
//! receipt; absence means a fresh even deal or a historical floor deal, publishing the
//! floor value actually received), so a restored legacy deal is not re-derived from fresh seeds.

use std::collections::BTreeSet;

use engine::game::derived_views::{
    derive_views, ClientGameStateRef, DerivedViews, SharedLifeView, TurnOwner,
};
use engine::game::engine::{apply, start_game};
use engine::game::players::{displayed_life_total, team_life_total};
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{PlayerScope, QuantityExpr, QuantityRef};
use engine::types::actions::GameAction;
use engine::types::custom_format::CustomFormatDef;
use engine::types::events::GameEvent;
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
        for member in &side.members {
            assert!(seen.insert(*member));
            assert!(!views.starting_life.contains_key(member));
        }
    }
    for player in &state.players {
        if player.has_no_life_total {
            assert!(!seen.contains(&player.id));
            assert!(!views.starting_life.contains_key(&player.id));
        } else if !seen.contains(&player.id) {
            assert_eq!(views.starting_life.get(&player.id), Some(&player.life));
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
            let baseline = if pooled {
                if legacy {
                    30
                } else {
                    31
                }
            } else if legacy {
                15
            } else {
                16
            };
            let outcome = runner.cast(bolt).target_player(P0).resolve();
            assert!(outcome.events().iter().any(|event| matches!(event,
                GameEvent::LifeChanged { player_id, amount: -3, new_total } if *player_id == P0 && new_total.0 == Some(baseline - 3))));
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            let mut state = runner.state().clone();
            for _ in 0..2 {
                state = checked_round_trip(state);
                assert_baseline(&state, P0, baseline);
                assert_eq!(displayed_life_total(&state, P0), Some(baseline - 3));
                let views = derive_views(&state, None);
                if pooled {
                    let side = side_for(&views, P0).unwrap();
                    assert_eq!((side.current, side.starting), (baseline - 3, baseline));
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
                assert_eq!(quantity(&state, P0, QuantityRef::LifeAboveStarting), -3);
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
        apply(
            state,
            player,
            GameAction::ChooseStartingPlayer { player: chosen },
        )
        .unwrap();
        assert_eq!(
            derive_views(state, None).turn.unwrap().owner,
            Some(expected)
        );
        assert_eq!(state.turn_number, 1);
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
    assert!(events.iter().any(|e| matches!(e, GameEvent::LifeChanged { player_id, new_total, .. } if *player_id == P1 && new_total.0 == Some(73))));
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
    engine::game::engine::start_game_with_starting_player(&mut state, P0);
    apply(&mut state, P0, GameAction::Concede { player_id: P0 }).unwrap();
    assert_eq!(displayed_life_total(&state, P0), Some(0));
    assert_eq!(displayed_life_total(&state, PlayerId(99)), None);
    assert_eq!(team_life_total(&state, PlayerId(2)), 30);
    let legacy: DerivedViews = serde_json::from_str("{}").unwrap();
    assert!(
        legacy.turn.is_none() && legacy.shared_life.is_empty() && legacy.starting_life.is_empty()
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
    scenario.with_library_top(P0, &["Forest"; 10]);
    scenario.with_mana_pool(
        P0,
        [ManaType::White, ManaType::White, ManaType::Red]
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
    } if *player_id == P0 && new_total.0 == Some(23))));
    let outcome = runner.cast(bolt).target_player(P1).resolve();
    assert!(outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::LifeChanged {
        player_id, amount: -3, new_total,
    } if *player_id == P1 && new_total.0 == Some(17))));
    assert_eq!(displayed_life_total(runner.state(), P0), Some(23));
    assert_eq!(displayed_life_total(runner.state(), P1), Some(17));
    assert_eq!(displayed_life_total(runner.state(), PlayerId(99)), None);
    assert!(derive_views(runner.state(), None).shared_life.is_empty());
    assert_eq!(runner.state().objects[&revitalize].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
