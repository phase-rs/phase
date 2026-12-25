//! Discriminating end-to-end integration tests for `Extrapolate the Impossible`
//! and constrained / opponent-chosen outside-game searches (CR 400.11, CR 400.11a-b,
//! CR 201.2b, CR 608.2d-e, CR 701.20a-b, CR 101.3, CR 702.139a/c, CR 406.3).
//!
//! Covers Verification Matrix rows VM-1 through VM-10 through the real
//! `GameScenario` + `GameRunner::cast().resolve()` + `GameAction` pipeline using
//! verbatim Oracle text from MTGJSON.

use std::sync::Arc;

use engine::ai_support;
use engine::database::ComboTable;
use engine::game::deck_loading::{resolve_player_deck_list, DeckEntry, PlayerDeckList};
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_state_for_unseated_viewer, filter_state_for_viewer, HIDDEN_CARD_NAME,
};
use engine::types::ability::{Chooser, EffectKind, TargetRef};
use engine::types::actions::{GameAction, OutsideGameSelection};
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::custom_format::{test_rules_with_legacy, LegacyRuleSet, WishOutsideGameScope};
use engine::types::display_only::DisplayOnly;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, OutsideGameChoiceSource, OutsideGameChoiceStage, OutsideGameSelectionMode,
    PlayerDeckPool, WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::interaction::{
    InteractionAvailability, InteractionOpportunityResponse, InteractionSessionId,
};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{CompanionInfo, PlayerId};
use engine::types::zones::Zone;

const EXTRAPOLATE_ORACLE: &str = "You may reveal exactly two cards you own with different names from outside the game. An opponent chooses one of them. You put that card into your hand.";
const BURNING_WISH_ORACLE: &str = "You may reveal a sorcery card you own from outside the game and put it into your hand. Exile Burning Wish.";

fn card_face(name: &str, core_type: CoreType) -> CardFace {
    CardFace {
        name: name.to_string(),
        card_type: CardType {
            core_types: vec![core_type],
            ..Default::default()
        },
        ..Default::default()
    }
}

fn sb_entry(name: &str, core_type: CoreType, count: u32) -> DeckEntry {
    DeckEntry {
        card: card_face(name, core_type),
        count,
    }
}

fn add_mana_for_extrapolate(runner: &mut GameRunner, player: PlayerId) {
    let idx = player.0 as usize;
    runner.state_mut().players[idx].mana_pool.add(ManaUnit::new(
        ManaType::Black,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.state_mut().players[idx].mana_pool.add(ManaUnit::new(
        ManaType::Colorless,
        ObjectId(0),
        false,
        vec![],
    ));
}

fn add_mana_for_burning_wish(runner: &mut GameRunner, player: PlayerId) {
    let idx = player.0 as usize;
    runner.state_mut().players[idx].mana_pool.add(ManaUnit::new(
        ManaType::Red,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.state_mut().players[idx].mana_pool.add(ManaUnit::new(
        ManaType::Colorless,
        ObjectId(0),
        false,
        vec![],
    ));
}

fn extrapolate_mana_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 1,
    }
}

fn burning_wish_mana_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 1,
    }
}

fn setup_extrapolate_2p(sideboard: Vec<DeckEntry>) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(sideboard),
        ..Default::default()
    }];
    add_mana_for_extrapolate(&mut runner, P0);
    (runner, spell)
}

fn hand_names(runner: &GameRunner, player: PlayerId) -> Vec<String> {
    runner.state().players[player.0 as usize]
        .hand
        .iter()
        .filter_map(|id| runner.state().objects.get(id).map(|o| o.name.clone()))
        .collect()
}

fn cast_and_accept_extrapolate(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).commit().stop_at_optional().resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "expected OptionalEffectChoice for P0 before Stage 1, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting optional Extrapolate must open Stage 1");
}

/// VM-1: 2-player happy path + unchosen revealed card stays outside the game
/// (CR 400.11, CR 400.11b, CR 608.2d, CR 701.20a/b, Ruling 2026-08-21).
#[test]
fn vm1_two_player_happy_path_unchosen_stays_outside_game() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![
            sb_entry("Doom Blade", CoreType::Instant, 1),
            sb_entry("Dark Ritual", CoreType::Instant, 1),
            sb_entry("Swamp", CoreType::Land, 1),
        ]),
        ..Default::default()
    }];
    add_mana_for_extrapolate(&mut runner, P0);

    // Cast and accept optional -> Stage 1 prompt for P0.
    cast_and_accept_extrapolate(&mut runner, first);
    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice {
            player,
            count,
            up_to,
            reveal,
            stage,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*count, 2);
            assert!(!*up_to);
            assert!(*reveal);
            assert_eq!(
                *stage,
                OutsideGameChoiceStage::RevealForSubsetChoice {
                    chooser: Chooser::Opponent,
                    choose_count: 1,
                }
            );
        }
        other => panic!("expected Stage 1 OutsideGameChoice, got {other:?}"),
    }

    // Stage 1: P0 reveals Doom Blade (0) and Dark Ritual (1).
    let stage1_result = runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("Stage 1 distinct reveal should succeed");

    // CR 701.20a/b + CR 400.11b: CardsRevealed emitted, ZERO cards brought in yet.
    assert!(
        stage1_result.events.iter().any(|ev| matches!(
            ev,
            GameEvent::CardsRevealed { player, card_ids, card_names, .. }
                if *player == P0
                    && card_ids.is_empty()
                    && card_names == &["Doom Blade".to_string(), "Dark Ritual".to_string()]
        )),
        "expected CardsRevealed for Stage 1 outside-game reveal, got {:?}",
        stage1_result.events
    );
    assert!(
        runner.state().outside_game_cards_brought_in.is_empty(),
        "CR 400.11b: neither card should be brought into the game during Stage 1 reveal"
    );

    // Stage 2: P1 chooses 1 of the 2 revealed cards.
    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice {
            player,
            choices,
            count,
            up_to,
            reveal,
            stage,
            ..
        } => {
            assert_eq!(*player, P1);
            assert_eq!(*count, 1);
            assert!(!*up_to);
            assert!(!*reveal);
            assert_eq!(
                *stage,
                OutsideGameChoiceStage::ChooseRevealedSubset { owner: P0 }
            );
            let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, vec!["Doom Blade", "Dark Ritual"]);
        }
        other => panic!("expected Stage 2 OutsideGameChoice for P1, got {other:?}"),
    }

    // Hostile checks on Stage 2: unrevealed sideboard card (Swamp=2), empty, or 2 picks all fail.
    for illegal in [
        vec![OutsideGameSelection::Sideboard { sideboard_index: 2 }],
        vec![],
        vec![
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
            OutsideGameSelection::Sideboard { sideboard_index: 1 },
        ],
    ] {
        assert!(
            runner
                .act(GameAction::ChooseOutsideGameCards {
                    selections: illegal.clone(),
                })
                .is_err(),
            "Stage 2 must reject illegal selection {illegal:?}"
        );
    }

    // Paired positive: P1 chooses Dark Ritual (1).
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
        })
        .expect("Stage 2 valid pick should succeed");

    // Settlement boundary: Priority for P0, empty stack.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert!(runner.state().stack.is_empty());

    // Dark Ritual enters P0's hand (not P1's); Doom Blade stays outside the game.
    let p0_hand = hand_names(&runner, P0);
    assert!(p0_hand.iter().any(|i| i == "Dark Ritual"));
    assert!(!p0_hand.iter().any(|i| i == "Doom Blade"));
    assert!(hand_names(&runner, P1).is_empty());
    assert_eq!(runner.state().outside_game_cards_brought_in.len(), 1);
    assert_eq!(
        runner.state().outside_game_cards_brought_in[0].sideboard_index,
        1
    );
    assert_eq!(runner.state().outside_game_cards_brought_in[0].count, 1);

    // Second Extrapolate still sees Doom Blade (unchosen card stayed outside the game) + Swamp.
    add_mana_for_extrapolate(&mut runner, P0);
    cast_and_accept_extrapolate(&mut runner, second);
    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            let offered: Vec<(&str, u32)> =
                choices.iter().map(|c| (c.name.as_str(), c.count)).collect();
            assert_eq!(offered, vec![("Doom Blade", 1), ("Swamp", 1)]);
        }
        other => panic!("expected second Extrapolate to offer Doom Blade + Swamp, got {other:?}"),
    }
}

/// VM-2: Distinct-names & exact-2 enforcement on Stage 1, plus cross-source
/// same-name rejection under pre-M10 legacy scope (CR 201.2b, CR 608.2d).
#[test]
fn vm2_distinct_names_and_exact_two_enforcement_including_cross_source() {
    let (mut runner, spell) = setup_extrapolate_2p(vec![
        sb_entry("Doom Blade", CoreType::Instant, 2),
        sb_entry("Dark Ritual", CoreType::Instant, 1),
    ]);
    cast_and_accept_extrapolate(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice { player, count: 2, up_to: false, .. } if player == P0
    ));

    // Hostile: duplicate Doom Blade, single pick, empty pick -> all rejected.
    for illegal in [
        vec![
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
        ],
        vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
        vec![],
    ] {
        assert!(
            runner
                .act(GameAction::ChooseOutsideGameCards {
                    selections: illegal.clone(),
                })
                .is_err(),
            "Stage 1 must reject {illegal:?}"
        );
    }

    // Paired positive reach-guard: distinct pair succeeds and advances to Stage 2.
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("distinct pair must be accepted");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            player,
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if player == P1 && owner == P0
    ));

    // Cross-source hostile under pre-M10 scope: Sideboard(Doom Blade) + FaceUpExile(Doom Blade).
    let (mut legacy, spell2) = setup_extrapolate_2p(vec![
        sb_entry("Doom Blade", CoreType::Instant, 1),
        sb_entry("Dark Ritual", CoreType::Instant, 1),
    ]);
    let rules = test_rules_with_legacy(LegacyRuleSet {
        wish_scope: WishOutsideGameScope::PreM10ReachesExile,
        ..LegacyRuleSet::default()
    });
    legacy.state_mut().format_config = FormatConfig::for_custom_rules(&rules);
    let exiled_doom = engine::game::zones::create_object(
        legacy.state_mut(),
        CardId(500),
        P0,
        "Doom Blade".to_string(),
        Zone::Exile,
    );
    legacy
        .state_mut()
        .objects
        .get_mut(&exiled_doom)
        .unwrap()
        .card_types = CardType {
        core_types: vec![CoreType::Instant],
        ..Default::default()
    };

    cast_and_accept_extrapolate(&mut legacy, spell2);
    // Reach-guard: FaceUpExile(exiled_doom) must actually be offered in Stage 1
    // choices so the rejection below proves a CR 201.2b same-name collision
    // rather than an absent-source rejection.
    match &legacy.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            assert!(
                choices.iter().any(|c| matches!(
                    c.source,
                    OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == exiled_doom
                )),
                "pre-M10 Stage 1 must offer FaceUpExile(exiled_doom), got {choices:?}"
            );
        }
        other => panic!("expected pre-M10 Stage 1 OutsideGameChoice, got {other:?}"),
    }
    assert!(
        legacy
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::FaceUpExile {
                        object_id: exiled_doom
                    },
                ],
            })
            .is_err(),
        "CR 201.2b: same name across Sideboard and FaceUpExile must be rejected"
    );
    // Paired cross-source positive reach-guard: FaceUpExile(Doom Blade) + Sideboard(Dark Ritual)
    // succeeds and advances to Stage 2 with both revealed names.
    legacy
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::FaceUpExile {
                    object_id: exiled_doom,
                },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("distinct names across FaceUpExile and Sideboard must succeed");
    match &legacy.state().waiting_for {
        WaitingFor::OutsideGameChoice {
            player,
            choices,
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if *player == P1 && *owner == P0 => {
            let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, vec!["Doom Blade", "Dark Ritual"]);
        }
        other => panic!("expected Stage 2 with Doom Blade + Dark Ritual, got {other:?}"),
    }
}

/// VM-3: Optional `"You may"` decline path + paired accept reach-guard (CR 608.2d).
#[test]
fn vm3_optional_you_may_decline_and_accept_pair() {
    let sideboard = || {
        vec![
            sb_entry("Doom Blade", CoreType::Instant, 1),
            sb_entry("Dark Ritual", CoreType::Instant, 1),
        ]
    };

    // Decline branch
    let (mut runner, spell) = setup_extrapolate_2p(sideboard());
    runner.cast(spell).commit().stop_at_optional().resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "expected OptionalEffectChoice for P0, got {:?}",
        runner.state().waiting_for
    );
    let decline_result = runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining optional effect should succeed");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert!(runner.state().stack.is_empty());
    assert!(
        !decline_result.events.iter().any(|ev| matches!(
            ev,
            GameEvent::CardsRevealed { .. }
                | GameEvent::EffectResolved {
                    kind: EffectKind::SearchOutsideGame,
                    ..
                }
        )),
        "declining must emit neither CardsRevealed nor EffectResolved(SearchOutsideGame), got {:?}",
        decline_result.events
    );
    assert!(hand_names(&runner, P0).is_empty());
    assert!(runner.state().outside_game_cards_brought_in.is_empty());

    // Paired positive reach-guard: identical setup accepting opens Stage 1.
    let (mut runner_accept, spell_accept) = setup_extrapolate_2p(sideboard());
    runner_accept
        .cast(spell_accept)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(matches!(
        runner_accept.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    runner_accept
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting optional effect should succeed");
    assert!(matches!(
        runner_accept.state().waiting_for,
        WaitingFor::OutsideGameChoice { player, count: 2, up_to: false, .. } if player == P0
    ));
}

/// VM-4: Infeasible pool (< 2 distinct names) auto-declines without prompting
/// or emitting `EffectResolved { kind: SearchOutsideGame }` (CR 101.3, CR 608.2d).
#[test]
fn vm4_infeasible_pool_auto_declines_without_resolving() {
    let cases = [
        ("empty sideboard", vec![]),
        (
            "single card",
            vec![sb_entry("Doom Blade", CoreType::Instant, 1)],
        ),
        (
            "four copies of one name",
            vec![sb_entry("Lightning Bolt", CoreType::Instant, 4)],
        ),
    ];

    for (label, sideboard) in cases {
        let (mut runner, spell) = setup_extrapolate_2p(sideboard);
        let outcome = runner.cast(spell).commit().stop_at_optional().resolve();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P0
            ),
            "{label}: expected auto-decline directly to Priority, got {:?}",
            runner.state().waiting_for
        );
        assert!(
            runner.state().stack.is_empty(),
            "{label}: stack must be empty"
        );
        assert!(
            !outcome.events().iter().any(|ev| matches!(
                ev,
                GameEvent::CardsRevealed { .. }
                    | GameEvent::EffectResolved { kind: EffectKind::SearchOutsideGame, .. }
            )),
            "{label}: auto-decline must emit zero CardsRevealed and zero EffectResolved(SearchOutsideGame), got {:?}",
            outcome.events()
        );
        assert!(
            hand_names(&runner, P0).is_empty(),
            "{label}: hand must stay empty"
        );
    }

    // Paired positive reach-guard: adding one Dark Ritual to [Lightning Bolt x4]
    // makes the pool feasible -> opens OptionalEffectChoice, and accepting
    // opens Stage 1 and emits EffectResolved(SearchOutsideGame).
    let (mut feasible, spell) = setup_extrapolate_2p(vec![
        sb_entry("Lightning Bolt", CoreType::Instant, 4),
        sb_entry("Dark Ritual", CoreType::Instant, 1),
    ]);
    feasible.cast(spell).commit().stop_at_optional().resolve();
    assert!(matches!(
        feasible.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    let accept_res = feasible
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting feasible optional should open Stage 1");
    assert!(matches!(
        feasible.state().waiting_for,
        WaitingFor::OutsideGameChoice { player, count: 2, .. } if player == P0
    ));
    assert!(accept_res.events.iter().any(|ev| matches!(
        ev,
        GameEvent::EffectResolved {
            kind: EffectKind::SearchOutsideGame,
            ..
        }
    )));
}

/// VM-5: 3-player multiplayer opponent election via `ChooseFromZoneOpponentChooser`
/// with `ZoneOpponentChooserPurpose::OutsideGameSubset` (CR 608.2d, CR 608.2e, CR 101.4).
#[test]
fn vm5_three_player_multiplayer_opponent_election() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![
            sb_entry("Doom Blade", CoreType::Instant, 1),
            sb_entry("Dark Ritual", CoreType::Instant, 1),
        ]),
        ..Default::default()
    }];
    add_mana_for_extrapolate(&mut runner, P0);

    cast_and_accept_extrapolate(&mut runner, spell);
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("Stage 1 reveal in 3P should succeed");

    let p2 = PlayerId(2);
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneOpponentChooser {
            player,
            candidates,
            purpose,
            outside_game_subset,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*candidates, vec![P1, p2]);
            assert_eq!(*purpose, ZoneOpponentChooserPurpose::OutsideGameSubset);
            assert!(outside_game_subset.is_some());
        }
        other => panic!("expected ChooseFromZoneOpponentChooser in 3P, got {other:?}"),
    }

    // Hostile: electing self (P0) is rejected.
    assert!(runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P0 })
        .is_err());

    // Paired positive: P0 elects P2 -> Stage 2 opens for P2.
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p2 })
        .expect("electing P2 should open Stage 2");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            player,
            count: 1,
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if player == p2 && owner == P0
    ));

    // P2 picks Doom Blade (0) -> enters P0's hand (not P2's), priority returns to P0.
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
        })
        .expect("P2 Stage 2 pick should succeed");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(hand_names(&runner, P0), vec!["Doom Blade".to_string()]);
    assert!(hand_names(&runner, p2).is_empty());
    assert_eq!(runner.state().outside_game_cards_brought_in.len(), 1);
    assert_eq!(
        runner.state().outside_game_cards_brought_in[0].sideboard_index,
        0
    );
}

/// VM-6: Revealed unused companion as one of the 2 revealed cards (CR 702.139a, CR 702.139c, CR 400.11b).
#[test]
fn vm6_revealed_companion_single_card_consumption_both_branches() {
    let setup_with_companion = || {
        let (mut runner, spell) =
            setup_extrapolate_2p(vec![sb_entry("Doom Blade", CoreType::Instant, 1)]);
        runner.state_mut().players[0].companion = Some(CompanionInfo {
            card: sb_entry("Lurrus of the Dream-Den", CoreType::Creature, 1),
            used: false,
            printing: DisplayOnly::new(None),
        });
        cast_and_accept_extrapolate(&mut runner, spell);
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Companion,
                ],
            })
            .expect("revealing sideboard card + companion must succeed");
        runner
    };

    // Branch A: Opponent chooses Doom Blade -> companion stays unused outside the game.
    let mut branch_a = setup_with_companion();
    branch_a
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
        })
        .expect("Branch A Stage 2 pick");
    assert_eq!(hand_names(&branch_a, P0), vec!["Doom Blade".to_string()]);
    assert!(
        !branch_a.state().players[0].companion.as_ref().unwrap().used,
        "CR 702.139c + CR 400.11b: unchosen companion must remain unused outside the game"
    );
    assert_eq!(branch_a.state().outside_game_cards_brought_in.len(), 1);

    // Branch B: Opponent chooses Companion -> Lurrus enters hand & marked used; sideboard untouched.
    let mut branch_b = setup_with_companion();
    branch_b
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Companion],
        })
        .expect("Branch B Stage 2 pick");
    assert_eq!(
        hand_names(&branch_b, P0),
        vec!["Lurrus of the Dream-Den".to_string()]
    );
    assert!(branch_b.state().players[0].companion.as_ref().unwrap().used);
    assert!(
        branch_b.state().outside_game_cards_brought_in.is_empty(),
        "unchosen sideboard card must not be consumed"
    );
}

/// VM-7: Modern scope vs pre-M10 legacy wish scope with face-up exile,
/// face-down exile, and opponent-owned face-up exile (CR 400.11, CR 406.3).
#[test]
fn vm7_modern_vs_legacy_wish_scope_with_face_up_exile() {
    let build_board = |scope: WishOutsideGameScope| {
        let (mut runner, spell) =
            setup_extrapolate_2p(vec![sb_entry("Doom Blade", CoreType::Instant, 1)]);
        let rules = test_rules_with_legacy(LegacyRuleSet {
            wish_scope: scope,
            ..LegacyRuleSet::default()
        });
        runner.state_mut().format_config = FormatConfig::for_custom_rules(&rules);

        let own_face_up = engine::game::zones::create_object(
            runner.state_mut(),
            CardId(601),
            P0,
            "Dark Ritual".to_string(),
            Zone::Exile,
        );
        let own_face_down = engine::game::zones::create_object(
            runner.state_mut(),
            CardId(602),
            P0,
            "Swamp".to_string(),
            Zone::Exile,
        );
        runner
            .state_mut()
            .objects
            .get_mut(&own_face_down)
            .unwrap()
            .face_down = true;
        let opp_face_up = engine::game::zones::create_object(
            runner.state_mut(),
            CardId(603),
            P1,
            "Opt".to_string(),
            Zone::Exile,
        );
        (runner, spell, own_face_up, own_face_down, opp_face_up)
    };

    // Modern scope: only 1 sideboard candidate -> infeasible auto-decline.
    let (mut modern, spell_m, _, _, _) = build_board(WishOutsideGameScope::PostM10SideboardOnly);
    let outcome_m = modern.cast(spell_m).commit().stop_at_optional().resolve();
    assert!(matches!(
        modern.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert!(!outcome_m.events().iter().any(|ev| matches!(
        ev,
        GameEvent::EffectResolved {
            kind: EffectKind::SearchOutsideGame,
            ..
        }
    )));

    // Legacy scope Branch A: opponent picks Doom Blade -> exiled Dark Ritual stays in exile.
    let (mut legacy_a, spell_a, own_up_a, own_down_a, opp_up_a) =
        build_board(WishOutsideGameScope::PreM10ReachesExile);
    cast_and_accept_extrapolate(&mut legacy_a, spell_a);
    match &legacy_a.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            assert!(choices.iter().any(|c| matches!(
                c.source,
                OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == own_up_a
            )));
            assert!(!choices.iter().any(|c| matches!(
                c.source,
                OutsideGameChoiceSource::FaceUpExile { object_id }
                    if object_id == own_down_a || object_id == opp_up_a
            )));
        }
        other => panic!("expected OutsideGameChoice under legacy scope, got {other:?}"),
    }
    legacy_a
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::FaceUpExile {
                    object_id: own_up_a,
                },
            ],
        })
        .unwrap();
    let pick_a = legacy_a
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
        })
        .unwrap();
    assert!(legacy_a.state().exile.contains(&own_up_a));
    assert!(
        !pick_a.events.iter().any(|ev| matches!(
            ev,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == own_up_a
        )),
        "unchosen exiled card must not change zones"
    );

    // Legacy scope Branch B: opponent picks exiled Dark Ritual -> moves Exile -> Hand, sideboard unused.
    let (mut legacy_b, spell_b, own_up_b, _, _) =
        build_board(WishOutsideGameScope::PreM10ReachesExile);
    cast_and_accept_extrapolate(&mut legacy_b, spell_b);
    legacy_b
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::FaceUpExile {
                    object_id: own_up_b,
                },
            ],
        })
        .unwrap();
    legacy_b
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::FaceUpExile {
                object_id: own_up_b,
            }],
        })
        .unwrap();
    assert!(!legacy_b.state().exile.contains(&own_up_b));
    assert!(legacy_b.state().players[0].hand.contains(&own_up_b));
    assert!(legacy_b.state().outside_game_cards_brought_in.is_empty());
}

/// VM-8: Visibility redaction Stage 1 (private sideboard) vs Stage 1.5 & Stage 2
/// (publicly revealed subset) across 3 viewers (CR 701.20a, CR 400.11a).
#[test]
fn vm8_visibility_redaction_stage1_private_vs_stage1_5_and_stage2_public() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![
            sb_entry("Doom Blade", CoreType::Instant, 1),
            sb_entry("Dark Ritual", CoreType::Instant, 1),
            sb_entry("Swamp", CoreType::Land, 1),
        ]),
        ..Default::default()
    }];
    // Place an unrevealed control card in P0's hand so post-Stage-2 checks prove
    // that public reveal identity applies specifically to the revealed outside-game
    // card and does NOT unhide unrelated cards in P0's hand.
    let unrevealed_hand_card = engine::game::zones::create_object(
        runner.state_mut(),
        CardId(999),
        P0,
        "Island".to_string(),
        Zone::Hand,
    );
    add_mana_for_extrapolate(&mut runner, P0);
    let p2 = PlayerId(2);

    // Stage 1: P0 sees full sideboard; P1 & P2 see redacted empty choices / count 0.
    cast_and_accept_extrapolate(&mut runner, spell);
    for viewer in [P1, p2] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        match view.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert!(
                    choices.is_empty(),
                    "Stage 1 must redact choices for {viewer:?}"
                );
                assert_eq!(count, 0, "Stage 1 must redact count for {viewer:?}");
            }
            other => panic!("expected redacted OutsideGameChoice, got {other:?}"),
        }
    }
    let p0_s1 = filter_state_for_viewer(runner.state(), P0);
    match p0_s1.waiting_for {
        WaitingFor::OutsideGameChoice { choices, count, .. } => {
            assert_eq!(count, 2);
            assert_eq!(choices.len(), 3);
        }
        other => panic!("expected unredacted Stage 1 for P0, got {other:?}"),
    }

    // Stage 1.5 (ChooseFromZoneOpponentChooser): revealed subset stays visible to all viewers.
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .unwrap();
    for viewer in [P0, P1, p2] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        match view.waiting_for {
            WaitingFor::ChooseFromZoneOpponentChooser {
                outside_game_subset,
                ..
            } => {
                let names: Vec<&str> = outside_game_subset
                    .as_ref()
                    .expect("revealed subset stays visible")
                    .choices
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect();
                assert_eq!(names, vec!["Doom Blade", "Dark Ritual"]);
            }
            other => panic!("expected ChooseFromZoneOpponentChooser for {viewer:?}, got {other:?}"),
        }
    }

    // Stage 2: P0, P1, AND P2 ALL see ONLY the 2 revealed cards and NEVER Swamp.
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p2 })
        .unwrap();
    for viewer in [P0, P1, p2] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        match view.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert_eq!(count, 1, "Stage 2 count must be public for {viewer:?}");
                let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(
                    names,
                    vec!["Doom Blade", "Dark Ritual"],
                    "Stage 2 must reveal only the 2 chosen cards to {viewer:?} and never Swamp"
                );
            }
            other => {
                panic!("expected public Stage 2 OutsideGameChoice for {viewer:?}, got {other:?}")
            }
        }
    }

    // Post-Stage-2 (CR 701.20a): P2 chooses Dark Ritual (index 1) into P0's hand.
    // No duplicate CardsRevealed event is emitted (Stage 1 already revealed it),
    // and P1, P2, AND an unseated spectator all still identify Dark Ritual in
    // P0's hand while the unrevealed control card stays hidden.
    let stage2_result = runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
        })
        .expect("Stage 2 valid pick by P2 should succeed");
    assert!(
        !stage2_result
            .events
            .iter()
            .any(|ev| matches!(ev, GameEvent::CardsRevealed { .. })),
        "Stage 2 must not emit a duplicate CardsRevealed event, got {:?}",
        stage2_result.events
    );
    let dark_ritual_id = runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|obj| obj.name == "Dark Ritual")
        })
        .expect("Dark Ritual must enter P0's hand after Stage 2");

    for (label, view) in [
        ("P1", filter_state_for_viewer(runner.state(), P1)),
        ("P2", filter_state_for_viewer(runner.state(), p2)),
        (
            "spectator",
            filter_state_for_unseated_viewer(runner.state()),
        ),
    ] {
        assert_eq!(
            view.objects
                .get(&dark_ritual_id)
                .map(|obj| obj.name.as_str()),
            Some("Dark Ritual"),
            "CR 701.20a: {label} must still identify publicly revealed Dark Ritual in P0's hand"
        );
        assert_eq!(
            view.objects
                .get(&unrevealed_hand_card)
                .map(|obj| obj.name.as_str()),
            Some(HIDDEN_CARD_NAME),
            "reach-guard: {label} must still see unrelated unrevealed card in P0's hand as hidden"
        );
    }

    // CR 701.20a + CR 800.4a (#12655): if P0 subsequently concedes while P1 and P2
    // remain in the game, Dark Ritual was already publicly known so it is NOT
    // redacted on departure, whereas the unrevealed hand card is redacted.
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concession in 3P should succeed");
    assert!(
        runner.state().exile.contains(&dark_ritual_id)
            && runner.state().exile.contains(&unrevealed_hand_card),
        "The engine stores both cards that left the game in its exile collection"
    );
    for (label, view) in [
        ("P1", filter_state_for_viewer(runner.state(), P1)),
        ("P2", filter_state_for_viewer(runner.state(), p2)),
        (
            "spectator",
            filter_state_for_unseated_viewer(runner.state()),
        ),
    ] {
        assert_eq!(
            view.objects
                .get(&dark_ritual_id)
                .map(|obj| obj.name.as_str()),
            Some("Dark Ritual"),
            "CR 701.20a + CR 800.4a: {label} must still identify Dark Ritual after P0 departs"
        );
        assert_eq!(
            view.objects
                .get(&unrevealed_hand_card)
                .map(|obj| obj.name.as_str()),
            Some(HIDDEN_CARD_NAME),
            "CR 800.4a reach-guard: {label} must still see P0's unrevealed hand card redacted after departure"
        );
    }
}

/// VM-9: AI legal action generation and legality check on Stage 1 (4x same card
/// + 1 distinct), Stage 1.5, and Stage 2.
#[test]
fn vm9_ai_legal_actions_and_legality_respect_distinct_names_constraint() {
    let (mut runner, spell) = setup_extrapolate_2p(vec![
        sb_entry("Doom Blade", CoreType::Instant, 4),
        sb_entry("Dark Ritual", CoreType::Instant, 1),
    ]);
    cast_and_accept_extrapolate(&mut runner, spell);

    let actions = ai_support::legal_actions(runner.state());
    assert!(
        !actions.is_empty(),
        "AI must enumerate legal Stage 1 actions"
    );
    for action in &actions {
        let GameAction::ChooseOutsideGameCards { selections } = action else {
            panic!("expected ChooseOutsideGameCards, got {action:?}");
        };
        assert_eq!(selections.len(), 2);
        assert_ne!(
            selections[0], selections[1],
            "AI must never generate duplicate Doom Blade selections"
        );
    }

    // Duplicate action must be absent from `validated_candidate_actions` and rejected by `apply`.
    let dup = GameAction::ChooseOutsideGameCards {
        selections: vec![
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
            OutsideGameSelection::Sideboard { sideboard_index: 0 },
        ],
    };
    let validated = ai_support::validated_candidate_actions(runner.state());
    assert!(
        !validated.iter().any(|c| c.action == dup),
        "validated_candidate_actions must exclude duplicate-name selection"
    );
    assert!(
        validated.iter().any(|c| c.action == actions[0]),
        "validated_candidate_actions must admit the distinct-name Stage 1 action"
    );
    let mut probe = runner.state().clone();
    assert!(
        engine::game::apply_as_current(&mut probe, dup).is_err(),
        "engine reducer must reject duplicate-name selection"
    );

    // Execute generated Stage 1 action and verify Stage 2 AI actions are also legal.
    runner
        .act(actions[0].clone())
        .expect("AI Stage 1 action must apply");
    let stage2_actions = ai_support::legal_actions(runner.state());
    assert_eq!(stage2_actions.len(), 2);
    runner
        .act(stage2_actions[0].clone())
        .expect("AI Stage 2 action must apply");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
}

/// VM-10: Zero regression on existing Wish cards (`Burning Wish`, verbatim Oracle text).
#[test]
fn vm10_burning_wish_legacy_single_step_and_exile_on_decline() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wish = scenario
        .add_spell_to_hand_from_oracle(P0, "Burning Wish", false, BURNING_WISH_ORACLE)
        .with_mana_cost(burning_wish_mana_cost())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![sb_entry("Pyroclasm", CoreType::Sorcery, 1)]),
        ..Default::default()
    }];
    add_mana_for_burning_wish(&mut runner, P0);

    // Even with `.stop_at_optional()`, Burning Wish opens `OutsideGameChoice { up_to: true }`
    // directly (NOT `OptionalEffectChoice`), preserving the legacy Wish contract.
    runner.cast(wish).commit().stop_at_optional().resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            player,
            count: 1,
            up_to: true,
            stage: OutsideGameChoiceStage::Direct,
            ..
        } if player == P0
    ));

    // Declining with `[]` still exiles Burning Wish (CR 608.2c).
    runner
        .act(GameAction::ChooseOutsideGameCards { selections: vec![] })
        .expect("up_to=true Burning Wish accepts empty selection");
    assert!(runner.state().exile.contains(&wish));
    assert!(hand_names(&runner, P0).is_empty());
}

fn setup_extrapolate_n_player(n: u8) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(n, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let mut runner = scenario.build();
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![
            sb_entry("Doom Blade", CoreType::Instant, 1),
            sb_entry("Dark Ritual", CoreType::Instant, 1),
        ]),
        ..Default::default()
    }];
    add_mana_for_extrapolate(&mut runner, P0);
    (runner, spell)
}

fn advance_to_stage1_5(runner: &mut GameRunner, spell: ObjectId) {
    cast_and_accept_extrapolate(runner, spell);
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("Stage 1 reveal should open Stage 1.5 in 3P/4P");
}

/// CR 800.4a + CR 800.4g: Stage 1.5 candidate departure prunes dead candidates
/// in 4P (staying open with surviving candidates) and collapses directly to
/// Stage 2 when only 1 opponent remains in 3P.
#[test]
fn multiplayer_stage1_5_candidate_departure_prunes_and_collapses_to_stage2() {
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);

    // 4-player pruning: [P1, P2, P3] -> P3 concedes -> [P1, P2] stays open and rejects P3.
    let (mut runner_4p, spell_4p) = setup_extrapolate_n_player(4);
    advance_to_stage1_5(&mut runner_4p, spell_4p);
    assert!(matches!(
        &runner_4p.state().waiting_for,
        WaitingFor::ChooseFromZoneOpponentChooser {
            player,
            candidates,
            purpose: ZoneOpponentChooserPurpose::OutsideGameSubset,
            ..
        } if *player == P0 && candidates == &[P1, p2, p3]
    ));

    runner_4p
        .act(GameAction::Concede { player_id: p3 })
        .expect("P3 concession during 4P Stage 1.5 should succeed");
    assert!(
        matches!(
            &runner_4p.state().waiting_for,
            WaitingFor::ChooseFromZoneOpponentChooser {
                player,
                candidates,
                purpose: ZoneOpponentChooserPurpose::OutsideGameSubset,
                ..
            } if *player == P0 && candidates == &[P1, p2]
        ),
        "4P Stage 1.5 must prune departed P3 and keep [P1, P2], got {:?}",
        runner_4p.state().waiting_for
    );
    assert!(
        runner_4p
            .act(GameAction::ChooseZoneOpponentChooser { opponent: p3 })
            .is_err(),
        "departed P3 must no longer be selectable"
    );

    // 3-player collapse: [P1, P2] -> P2 concedes -> collapses directly to Stage 2 for P1.
    let (mut runner_3p, spell_3p) = setup_extrapolate_n_player(3);
    advance_to_stage1_5(&mut runner_3p, spell_3p);
    runner_3p
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concession during 3P Stage 1.5 should collapse to Stage 2");
    assert!(
        matches!(
            &runner_3p.state().waiting_for,
            WaitingFor::OutsideGameChoice {
                player,
                count: 1,
                stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
                ..
            } if *player == P1 && *owner == P0
        ),
        "3P Stage 1.5 must collapse directly to Stage 2 for surviving P1, got {:?}",
        runner_3p.state().waiting_for
    );

    runner_3p
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
        })
        .expect("sole surviving opponent P1 Stage 2 pick must succeed");
    assert_eq!(hand_names(&runner_3p, P0), vec!["Dark Ritual".to_string()]);
    assert!(matches!(
        runner_3p.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
}

/// CR 800.4g: Stage 2 choosing opponent concedes while another opponent lives
/// -> re-offers Stage 2 to the surviving opponent (3P direct; 4P back to Stage 1.5).
#[test]
fn multiplayer_stage2_chooser_departure_reoffers_to_surviving_opponent() {
    let p2 = PlayerId(2);
    let (mut runner, spell) = setup_extrapolate_n_player(3);
    advance_to_stage1_5(&mut runner, spell);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p2 })
        .expect("P0 elects P2 for Stage 2");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            player,
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if player == p2 && owner == P0
    ));

    // P2 concedes while P1 is alive -> CR 800.4g re-offers Stage 2 to P1.
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concession during Stage 2 should re-offer to P1");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::OutsideGameChoice {
                player,
                count: 1,
                choices,
                stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
                ..
            } if *player == P1 && *owner == P0 && choices.len() == 2
        ),
        "CR 800.4g: Stage 2 must re-offer revealed subset to surviving P1, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
        })
        .expect("P1 Stage 2 pick after CR 800.4g re-offer should succeed");
    assert_eq!(hand_names(&runner, P0), vec!["Doom Blade".to_string()]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert!(runner.state().stack.is_empty());

    // 4-player case: P2 concedes during Stage 2 while P1 and P3 survive ->
    // CR 800.4g re-opens Stage 1.5 ChooseFromZoneOpponentChooser for P0 with [P1, P3].
    let p3 = PlayerId(3);
    let (mut runner_4p, spell_4p) = setup_extrapolate_n_player(4);
    advance_to_stage1_5(&mut runner_4p, spell_4p);
    runner_4p
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p2 })
        .expect("P0 elects P2 for Stage 2 in 4P");
    runner_4p
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concession during 4P Stage 2 should re-open Stage 1.5");
    assert!(
        matches!(
            &runner_4p.state().waiting_for,
            WaitingFor::ChooseFromZoneOpponentChooser {
                player,
                candidates,
                purpose: ZoneOpponentChooserPurpose::OutsideGameSubset,
                ..
            } if *player == P0 && candidates == &[P1, p3]
        ),
        "CR 800.4g: 4P Stage 2 chooser departure must re-open Stage 1.5 with [P1, P3], got {:?}",
        runner_4p.state().waiting_for
    );
    runner_4p
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p3 })
        .expect("P0 elects P3 after re-opened Stage 1.5");
    runner_4p
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
        })
        .expect("P3 Stage 2 pick should succeed");
    assert_eq!(hand_names(&runner_4p, P0), vec!["Dark Ritual".to_string()]);
}

/// CR 800.4a + CR 800.4d: Stage 2 spell owner concedes while choosing opponent
/// is alive -> Stage 2 tears down immediately without bringing any card into
/// P0's hand, and priority advances cleanly to a living player (zero deadlock).
#[test]
fn multiplayer_stage2_owner_departure_tears_down_without_creating_card() {
    let p2 = PlayerId(2);
    let (mut runner, spell) = setup_extrapolate_n_player(3);
    advance_to_stage1_5(&mut runner, spell);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p2 })
        .expect("P0 elects P2 for Stage 2");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            player,
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if player == p2 && owner == P0
    ));

    // P0 (spell/pool owner) concedes while P2 is deciding -> prompt must tear down.
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concession during Stage 2 should tear down cleanly");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1 || player == p2
        ),
        "CR 800.4a + CR 800.4d: Stage 2 must tear down to living Priority when owner leaves, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        hand_names(&runner, P0).is_empty(),
        "CR 800.4d: no card may be brought into departed owner's hand"
    );
    assert!(
        runner.state().outside_game_cards_brought_in.is_empty(),
        "no outside-game card may be consumed for departed owner"
    );
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolving_stack_entry.is_none());

    // Confirm living player can pass priority cleanly (no deadlock).
    runner
        .act(GameAction::PassPriority)
        .expect("living priority holder must be able to act cleanly after owner departure");
}

fn advance_to_main_phase_of(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
            && state.stack.is_empty()
        {
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            ref other => panic!("unexpected prompt while advancing turns: {other:?}"),
        };
        runner.act(action).expect("turn must advance cleanly");
    }
    panic!("never reached {player:?}'s precombat main phase");
}

/// F1 (CR 723.4 + CR 701.20a): While P1 controls P0's turn via Mindslaver,
/// P0's unrevealed Stage 1 outside-game pool is visible ONLY to P0, NOT to P1
/// — across both `filter_state_for_viewer` AND `derive_viewer_interaction`
/// (with `InputRequired` reach-guard proving `outside_selection_projection` ran
/// on the redacted state). Once Stage 1 completes, Stage 2's revealed pair
/// becomes public to both P0 and P1 while the unrevealed 3rd card stays hidden.
#[test]
fn f1_mindslaver_turn_controller_cannot_see_unrevealed_stage1_sideboard() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P1, "Mindslaver", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    for seat in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(seat, "Grizzly Bears", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::printed_cards::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![
            sb_entry("Doom Blade", CoreType::Instant, 1),
            sb_entry("Dark Ritual", CoreType::Instant, 1),
            sb_entry("Swamp", CoreType::Land, 1),
        ]),
        ..Default::default()
    }];

    // Advance to P1's main phase; P1 activates real printed Mindslaver targeting P0.
    advance_to_main_phase_of(&mut runner, P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: mindslaver,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 activates Mindslaver");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("P0 is a legal Mindslaver target");
    }

    // Advance to P0's controlled turn; verify Mindslaver turn control is active.
    advance_to_main_phase_of(&mut runner, P0);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P1),
        "reach guard: Mindslaver must make P1 control P0's turn"
    );

    // Cast P0's Extrapolate the Impossible during P0's controlled turn and accept optional.
    add_mana_for_extrapolate(&mut runner, P0);
    let spell_card_id = runner.state().objects[&spell].card_id;
    engine::game::engine::apply(
        runner.state_mut(),
        P1,
        GameAction::CastSpell {
            object_id: spell,
            card_id: spell_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("P1 casts Extrapolate the Impossible for controlled P0");
    // Pass priority for both seats until OptionalEffectChoice opens.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    engine::game::engine::apply(
        runner.state_mut(),
        P1,
        GameAction::DecideOptionalEffect { accept: true },
    )
    .expect("accepting optional opens Stage 1");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            player,
            stage: OutsideGameChoiceStage::RevealForSubsetChoice { .. },
            ..
        } if player == P0
    ));

    // Bind interaction authority and inspect Stage 1 visibility for P0 vs turn-controller P1.
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("f1-stage1".to_string()),
    )
    .expect("bind Stage 1 interaction authority");

    // Paired positive reach-guard: P0 (pool owner) sees all 3 unrevealed sideboard cards.
    let p0_s1 = filter_state_for_viewer(runner.state(), P0);
    match &p0_s1.waiting_for {
        WaitingFor::OutsideGameChoice { choices, count, .. } => {
            assert_eq!(*count, 2);
            assert_eq!(choices.len(), 3);
        }
        other => panic!("expected unredacted Stage 1 for owner P0, got {other:?}"),
    }

    // CR 723.4: Turn-controller P1 must see ZERO unrevealed sideboard identities
    // in BOTH `filter_state_for_viewer` AND `derive_viewer_interaction`.
    let p1_s1 = filter_state_for_viewer(runner.state(), P1);
    match &p1_s1.waiting_for {
        WaitingFor::OutsideGameChoice { choices, count, .. } => {
            assert!(
                choices.is_empty(),
                "CR 723.4: Stage 1 must redact unrevealed choices from Mindslaver controller P1"
            );
            assert_eq!(
                *count, 0,
                "CR 723.4: Stage 1 must redact count from Mindslaver controller P1"
            );
        }
        other => panic!("expected redacted Stage 1 OutsideGameChoice for P1, got {other:?}"),
    }
    let p1_s1_json = serde_json::to_string(&p1_s1).expect("serialize p1_s1");
    for secret in ["Doom Blade", "Dark Ritual", "Swamp"] {
        assert!(
            !p1_s1_json.contains(secret),
            "CR 723.4: filtered Stage 1 state for turn-controller P1 leaked `{secret}`"
        );
    }

    let p1_s1_interaction = derive_viewer_interaction(runner.state(), &p1_s1, P1);
    assert!(
        p1_s1_interaction.can_submit,
        "reach-guard: P1 is the authorized turn-control submitter at Stage 1"
    );
    assert_eq!(
        p1_s1_interaction.availability,
        InteractionAvailability::InputRequired,
        "reach-guard: derive_viewer_interaction must run outside_selection_projection rather than returning AuthorityUnbound"
    );
    assert_eq!(
        p1_s1_interaction.opportunities.len(),
        1,
        "reach-guard: exactly one OutsideSelection opportunity expected"
    );
    match &p1_s1_interaction.opportunities[0].response {
        InteractionOpportunityResponse::Schema { candidates, .. } => {
            assert!(
                candidates.is_empty(),
                "CR 723.4: Stage 1 interaction projection for P1 must contain zero candidate identities, got {candidates:?}"
            );
        }
        other => panic!("expected Select schema opportunity, got {other:?}"),
    }
    let p1_s1_interaction_json =
        serde_json::to_string(&p1_s1_interaction).expect("serialize p1_s1_interaction");
    for secret in ["Doom Blade", "Dark Ritual", "Swamp"] {
        assert!(
            !p1_s1_interaction_json.contains(secret),
            "CR 723.4: Stage 1 viewer interaction for P1 leaked `{secret}`"
        );
    }

    // Paired positive reach-guard: once Stage 1 completes, Stage 2's revealed pair
    // IS public to both P0 and P1 (CR 701.20a), while unrevealed Swamp stays hidden.
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("Stage 1 advances to Stage 2");
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("f1-stage2".to_string()),
    )
    .expect("bind Stage 2 interaction authority");

    for viewer in [P0, P1] {
        let s2 = filter_state_for_viewer(runner.state(), viewer);
        match &s2.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert_eq!(*count, 1);
                let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(
                    names,
                    vec!["Doom Blade", "Dark Ritual"],
                    "CR 701.20a: Stage 2 revealed pair must be public to {viewer:?} without Swamp"
                );
            }
            other => panic!("expected public Stage 2 for {viewer:?}, got {other:?}"),
        }
    }
    let p1_s2 = filter_state_for_viewer(runner.state(), P1);
    let p1_s2_interaction = derive_viewer_interaction(runner.state(), &p1_s2, P1);
    assert!(p1_s2_interaction.can_submit);
    assert_eq!(
        p1_s2_interaction.availability,
        InteractionAvailability::InputRequired
    );
    let p1_s2_interaction_json =
        serde_json::to_string(&p1_s2_interaction).expect("serialize p1_s2_interaction");
    assert!(p1_s2_interaction_json.contains("Doom Blade"));
    assert!(p1_s2_interaction_json.contains("Dark Ritual"));
    assert!(!p1_s2_interaction_json.contains("Swamp"));
}

/// F2 (CR 709.4a + CR 201.2b): A split card (`Fire // Ice`) has BOTH names off
/// the stack. Resolving `["Fire", "Ice"]` via `resolve_player_deck_list` yields
/// two entries whose `off_stack_names == ["Fire", "Ice"]`, so `[Fire, Ice]` is
/// infeasible and auto-declines directly to `Priority`. Adding `Dark Ritual`
/// opens Stage 1, rejects `[Fire, Ice]`, and accepts `[Fire, Dark Ritual]` and
/// `[Ice, Dark Ritual]`. Also verifies cross-source `FaceUpExile(Fire // Ice)`
/// + `Sideboard(Ice)` rejection under pre-M10 legacy scope.
#[test]
fn f2_split_card_fire_and_ice_cannot_satisfy_different_names() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");

    // 1. Production deck-loading pipeline with `["Fire", "Ice"]` -> 2 entries, infeasible.
    let resolved_pair = resolve_player_deck_list(
        db,
        &ComboTable::default(),
        &PlayerDeckList {
            sideboard: vec!["Fire".to_string(), "Ice".to_string()],
            ..Default::default()
        },
    );
    assert_eq!(
        resolved_pair.sideboard.len(),
        2,
        "reach-guard: resolve_player_deck_list must keep separate Fire and Ice entries"
    );
    let pair_names: Vec<&str> = resolved_pair
        .sideboard
        .iter()
        .map(|e| e.card.name.as_str())
        .collect();
    assert_eq!(pair_names, vec!["Fire", "Ice"]);

    let (mut infeasible_runner, spell_infeasible) = setup_extrapolate_2p(resolved_pair.sideboard);
    let outcome = infeasible_runner
        .cast(spell_infeasible)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(
            infeasible_runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "CR 709.4a + CR 201.2b: [Fire, Ice] cannot satisfy different names and must auto-decline, got {:?}",
        infeasible_runner.state().waiting_for
    );
    assert!(
        !outcome.events().iter().any(|ev| matches!(
            ev,
            GameEvent::EffectResolved {
                kind: EffectKind::SearchOutsideGame,
                ..
            }
        )),
        "infeasible [Fire, Ice] auto-decline must emit zero EffectResolved(SearchOutsideGame)"
    );

    // 2. Production deck-loading pipeline with `["Fire", "Ice", "Dark Ritual"]` -> 3 entries, feasible.
    let resolved_triple = resolve_player_deck_list(
        db,
        &ComboTable::default(),
        &PlayerDeckList {
            sideboard: vec![
                "Fire".to_string(),
                "Ice".to_string(),
                "Dark Ritual".to_string(),
            ],
            ..Default::default()
        },
    );
    assert_eq!(resolved_triple.sideboard.len(), 3);
    let triple_names: Vec<&str> = resolved_triple
        .sideboard
        .iter()
        .map(|e| e.card.name.as_str())
        .collect();
    assert_eq!(triple_names, vec!["Fire", "Ice", "Dark Ritual"]);

    let (mut runner, spell) = setup_extrapolate_2p(resolved_triple.sideboard.clone());
    cast_and_accept_extrapolate(&mut runner, spell);
    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice {
            choices,
            selection_mode,
            ..
        } => {
            assert_eq!(*selection_mode, OutsideGameSelectionMode::DifferentNames);
            assert_eq!(
                choices[0].conflict_keys,
                vec!["Name:fire".to_string(), "Name:ice".to_string()]
            );
            assert_eq!(
                choices[1].conflict_keys,
                vec!["Name:fire".to_string(), "Name:ice".to_string()]
            );
            assert_eq!(
                choices[2].conflict_keys,
                vec!["Name:dark ritual".to_string()]
            );
        }
        other => panic!("expected Stage 1 OutsideGameChoice, got {other:?}"),
    }

    // Hostile: [Fire, Ice] rejected.
    assert!(
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 1 },
                ],
            })
            .is_err(),
        "CR 709.4a + CR 201.2b: [Fire, Ice] must be rejected"
    );

    // Paired positive 1: [Fire, Dark Ritual] succeeds.
    let mut clone_ice_branch = runner.state().clone();
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 2 },
            ],
        })
        .expect("[Fire, Dark Ritual] must succeed");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice {
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if owner == P0
    ));

    // Paired positive 2: [Ice, Dark Ritual] also succeeds.
    engine::game::apply_as_current(
        &mut clone_ice_branch,
        GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
                OutsideGameSelection::Sideboard { sideboard_index: 2 },
            ],
        },
    )
    .expect("[Ice, Dark Ritual] must succeed");
    assert!(matches!(
        clone_ice_branch.waiting_for,
        WaitingFor::OutsideGameChoice {
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if owner == P0
    ));

    // 3. Cross-source pre-M10: FaceUpExile(Fire // Ice) + Sideboard(Ice) rejected;
    //    FaceUpExile(Fire // Ice) + Sideboard(Dark Ritual) accepted.
    let mut legacy_scenario = GameScenario::new();
    legacy_scenario.at_phase(Phase::PreCombatMain);
    let spell_legacy = legacy_scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let exiled_fire_ice = legacy_scenario.add_real_card(P0, "Fire", Zone::Exile, db);
    let mut legacy = legacy_scenario.build();
    legacy.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![
            resolved_triple.sideboard[1].clone(), // Ice (with off_stack_names ["Fire", "Ice"])
            resolved_triple.sideboard[2].clone(), // Dark Ritual
        ]),
        ..Default::default()
    }];
    add_mana_for_extrapolate(&mut legacy, P0);
    let rules = test_rules_with_legacy(LegacyRuleSet {
        wish_scope: WishOutsideGameScope::PreM10ReachesExile,
        ..LegacyRuleSet::default()
    });
    legacy.state_mut().format_config = FormatConfig::for_custom_rules(&rules);
    cast_and_accept_extrapolate(&mut legacy, spell_legacy);
    assert!(
        legacy
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::FaceUpExile {
                        object_id: exiled_fire_ice,
                    },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                ],
            })
            .is_err(),
        "CR 709.4a + CR 201.2b: FaceUpExile(Fire // Ice) + Sideboard(Ice) must be rejected"
    );
    legacy
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::FaceUpExile {
                    object_id: exiled_fire_ice,
                },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("FaceUpExile(Fire // Ice) + Sideboard(Dark Ritual) must succeed");
}

/// F3 (CR 201.2b + CR 702.139a): Engine publishes `OutsideGameSelectionMode::DifferentNames`,
/// `max_selectable: Some(1)`, and shared `conflict_keys` across Sideboard(Lurrus)
/// and Companion(Lurrus) in Vintage so the React modal renders mutual exclusion
/// without interpreting `SearchSelectionConstraint`.
#[test]
fn f3_engine_publishes_selection_mode_and_conflict_keys_for_lurrus_and_split_cards() {
    let (mut runner, spell) = setup_extrapolate_2p(vec![
        sb_entry("Lurrus of the Dream-Den", CoreType::Creature, 2),
        sb_entry("Dark Ritual", CoreType::Instant, 1),
    ]);
    runner.state_mut().players[0].companion = Some(CompanionInfo {
        card: sb_entry("Lurrus of the Dream-Den", CoreType::Creature, 1),
        used: false,
        printing: DisplayOnly::new(None),
    });

    cast_and_accept_extrapolate(&mut runner, spell);
    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice {
            choices,
            selection_mode,
            ..
        } => {
            assert_eq!(*selection_mode, OutsideGameSelectionMode::DifferentNames);
            assert_eq!(choices.len(), 3);
            for choice in choices {
                assert_eq!(choice.max_selectable, Some(1));
            }
            assert_eq!(
                choices[0].conflict_keys,
                vec!["Name:lurrus of the dream-den".to_string()]
            );
            assert_eq!(
                choices[1].conflict_keys,
                vec!["Name:dark ritual".to_string()]
            );
            assert_eq!(
                choices[2].conflict_keys,
                vec!["Name:lurrus of the dream-den".to_string()]
            );
        }
        other => panic!("expected Stage 1 OutsideGameChoice, got {other:?}"),
    }

    // Hostile: Sideboard(Lurrus) + Companion(Lurrus) rejected.
    assert!(
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Companion,
                ],
            })
            .is_err(),
        "CR 201.2b: Sideboard(Lurrus) + Companion(Lurrus) must be rejected"
    );

    // Paired positives: BOTH [Companion, Dark Ritual] and [Sideboard(Lurrus), Dark Ritual] succeed.
    let mut clone_sb = runner.state().clone();
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Companion,
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("[Companion(Lurrus), Sideboard(Dark Ritual)] must succeed");
    engine::game::apply_as_current(
        &mut clone_sb,
        GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        },
    )
    .expect("[Sideboard(Lurrus), Sideboard(Dark Ritual)] must succeed");
}
