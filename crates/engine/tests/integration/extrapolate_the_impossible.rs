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
use engine::game::deck_loading::{
    load_and_hydrate_decks, resolve_accepted_limited_registration, resolve_deck_list,
    resolve_player_deck_list, AcceptedLimitedCopy, AcceptedLimitedRegistration,
    AcceptedLimitedSlot, DeckEntry, DeckList, DeckPayload, PlayerDeckList,
};
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
    HIDDEN_CARD_NAME,
};
use engine::types::ability::{BasicLandType, Chooser, EffectKind, TargetRef};
use engine::types::actions::{GameAction, MulliganChoice, OutsideGameSelection};
use engine::types::card::{CardFace, LayoutKind};
use engine::types::card_type::{CardType, CoreType};
use engine::types::custom_format::{test_rules_with_legacy, LegacyRuleSet, WishOutsideGameScope};
use engine::types::display_only::DisplayOnly;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, CastingVariantFace, GameState, OutsideGameChoiceEntry,
    OutsideGameChoiceSource, OutsideGameChoiceStage, OutsideGameSelectionMode, PlayerDeckPool,
    WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::interaction::{
    InteractionAvailability, InteractionOpportunityResponse, InteractionResponse,
    InteractionSessionId, InteractionSubmission,
};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{CompanionInfo, PlayerId};
use engine::types::zones::Zone;

const EXTRAPOLATE_ORACLE: &str = "You may reveal exactly two cards you own with different names from outside the game. An opponent chooses one of them. You put that card into your hand.";
const BURNING_WISH_ORACLE: &str = "You may reveal a sorcery card you own from outside the game and put it into your hand. Exile Burning Wish.";
const LIVING_WISH_ORACLE: &str = "You may reveal a creature or land card you own from outside the game and put it into your hand. Exile Living Wish.";
const COAX_ORACLE: &str = "You may reveal an Eldrazi card you own from outside the game or choose a face-up Eldrazi card you own in exile. Put that card into your hand.";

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

/// VM-6: A revealed, unused companion is outside the game (CR 702.139a). Extrapolate brings in only
/// the opponent's pick.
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
        "Extrapolate leaves the unchosen companion outside the game and available for its special action"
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
            "{label} retains the known identity of Dark Ritual in P0's hand"
        );
        assert_eq!(
            view.objects
                .get(&unrevealed_hand_card)
                .map(|obj| obj.name.as_str()),
            Some(HIDDEN_CARD_NAME),
            "reach-guard: {label} must still see unrelated unrevealed card in P0's hand as hidden"
        );
    }

    // CR 800.4a + CR 400.11 (#12655): P0 concedes while P1 and P2 remain in
    // the game. Both owned cards leave the game, while the departure records
    // preserve the already-known Dark Ritual identity and redact the unrevealed
    // hand card.
    let concede_result = runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concession in 3P should succeed");
    assert!(
        crate::support::left_the_game(runner.state(), dark_ritual_id)
            && crate::support::left_the_game(runner.state(), unrevealed_hand_card),
        "CR 800.4a + CR 400.11: both of P0's cards leave the game on departure"
    );
    fn departure_record_name(view: &GameState, id: ObjectId) -> Option<&str> {
        view.zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == id && record.departure.left_game())
            .map(|record| record.name.as_str())
    }
    for (label, seat, view) in [
        ("P1", Some(P1), filter_state_for_viewer(runner.state(), P1)),
        ("P2", Some(p2), filter_state_for_viewer(runner.state(), p2)),
        (
            "spectator",
            None,
            filter_state_for_unseated_viewer(runner.state()),
        ),
    ] {
        assert_eq!(
            departure_record_name(&view, dark_ritual_id),
            Some("Dark Ritual"),
            "{label} retains Dark Ritual's known identity after P0 departs"
        );
        assert_eq!(
            departure_record_name(&view, unrevealed_hand_card),
            Some(HIDDEN_CARD_NAME),
            "CR 800.4a reach-guard: {label} must still see P0's unrevealed hand card redacted after departure"
        );
        if let Some(viewer) = seat {
            let events = filter_events_for_viewer(&concede_result.events, runner.state(), viewer);
            let departure_event_name = |id: ObjectId| {
                events.iter().find_map(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id, record, ..
                    } if *object_id == id && record.departure.left_game() => {
                        Some(record.name.as_str())
                    }
                    _ => None,
                })
            };
            assert_eq!(
                departure_event_name(dark_ritual_id),
                Some("Dark Ritual"),
                "{label} is told Dark Ritual left by name"
            );
            assert_eq!(
                departure_event_name(unrevealed_hand_card),
                None,
                "CR 800.4a reach-guard: {label} must not receive a departure event for P0's unrevealed hand card"
            );
        }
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

/// F1 (CR 724.4 + CR 101.3 + Mindslaver ruling 2024-04-12): While P1 controls
/// P0's turn via Mindslaver, P0 cannot be instructed to choose any card from
/// outside the game — casting P0's `Extrapolate the Impossible` resolves
/// cleanly directly to `Priority { player: P0 }` with zero prompts, zero
/// reveals, zero cards brought in, and Extrapolate in P0's graveyard. Also
/// verifies defense-in-depth visibility/reducer rejection on a manually seeded
/// Stage 1 sideboard prompt under turn control, plus an uncontrolled paired
/// positive control that opens Stage 1 and reveals `[Doom Blade, Dark Ritual]`.
#[test]
fn f1_mindslaver_extrapolate_finishes_without_prompt_and_uncontrolled_reveals_pair() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");
    let build_scenario = || {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mindslaver = scenario.add_real_card(P1, "Mindslaver", Zone::Battlefield, db);
        for _ in 0..4 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Extrapolate the Impossible",
                false,
                EXTRAPOLATE_ORACLE,
            )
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
        (runner, mindslaver, spell)
    };

    // 1. Controlled branch: P1 activates real Mindslaver targeting P0, then casts
    //    P0's Extrapolate on P0's controlled turn -> resolves cleanly with 0 prompts.
    let (mut runner, mindslaver, spell) = build_scenario();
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

    advance_to_main_phase_of(&mut runner, P0);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P1),
        "reach guard: Mindslaver must make P1 control P0's turn"
    );

    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    add_mana_for_extrapolate(&mut runner, P0);
    let spell_card_id = runner.state().objects[&spell].card_id;
    let cast_res = engine::game::engine::apply(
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
    let mut all_events = cast_res.events;

    // Pass priority until the stack empties; verify ZERO OptionalEffectChoice or
    // OutsideGameChoice prompt ever opens.
    for _ in 0..8 {
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. } | WaitingFor::OutsideGameChoice { .. }
            ),
            "CR 724.4 + CR 101.3: controlled Extrapolate must not open an unanswerable prompt, got {:?}",
            runner.state().waiting_for
        );
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        let step = runner.act(GameAction::PassPriority).expect("pass priority");
        all_events.extend(step.events);
    }

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "CR 724.4: controlled Extrapolate must settle cleanly to Priority {{ player: P0 }}, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&spell),
        "Extrapolate the Impossible must finish resolution into P0's graveyard"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before - 1,
        "CR 724.4: zero cards may be brought into P0's hand"
    );
    assert!(runner.state().outside_game_cards_brought_in.is_empty());
    assert!(
        !all_events.iter().any(|ev| matches!(
            ev,
            GameEvent::CardsRevealed { .. }
                | GameEvent::EffectResolved {
                    kind: EffectKind::SearchOutsideGame,
                    ..
                }
        )),
        "CR 724.4: controlled Extrapolate must emit zero CardsRevealed and zero EffectResolved(SearchOutsideGame), got {all_events:?}"
    );

    // 2. Defense-in-depth: manually seed a Stage 1 sideboard prompt while P1 still
    //    controls P0's turn -> visibility + interaction conceal all sideboard names
    //    AND the reducer rejects any forged sideboard selection.
    let mut defense_state = runner.state().clone();
    defense_state.set_waiting_for(WaitingFor::OutsideGameChoice {
        player: P0,
        source_id: spell,
        choices: vec![
            OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::Sideboard {
                    sideboard_index: 0,
                    card: card_face("Doom Blade", CoreType::Instant),
                },
                count: 1,
                name: "Doom Blade".to_string(),
                max_selectable: Some(1),
                conflict_keys: vec!["Name:doom blade".to_string()],
            },
            OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::Sideboard {
                    sideboard_index: 1,
                    card: card_face("Dark Ritual", CoreType::Instant),
                },
                count: 1,
                name: "Dark Ritual".to_string(),
                max_selectable: Some(1),
                conflict_keys: vec!["Name:dark ritual".to_string()],
            },
            OutsideGameChoiceEntry {
                source: OutsideGameChoiceSource::Sideboard {
                    sideboard_index: 2,
                    card: card_face("Swamp", CoreType::Land),
                },
                count: 1,
                name: "Swamp".to_string(),
                max_selectable: Some(1),
                conflict_keys: vec!["Name:swamp".to_string()],
            },
        ],
        count: 2,
        reveal: true,
        up_to: false,
        destination: Zone::Hand,
        constraint: engine::types::ability::SearchSelectionConstraint::SharesQualities {
            qualities: vec![engine::types::ability::SharedQuality::Name],
            relation: engine::types::ability::SharedQualityRelation::DoesNotShare,
        },
        stage: OutsideGameChoiceStage::RevealForSubsetChoice {
            chooser: Chooser::Opponent,
            choose_count: 1,
        },
        selection_mode: OutsideGameSelectionMode::DifferentNames,
    });
    bind_interaction_authority(
        &mut defense_state,
        InteractionSessionId("f1-defense".to_string()),
    )
    .expect("bind defense interaction authority");
    let p1_view = filter_state_for_viewer(&defense_state, P1);
    match &p1_view.waiting_for {
        WaitingFor::OutsideGameChoice { choices, count, .. } => {
            assert!(choices.is_empty());
            assert_eq!(*count, 0);
        }
        other => panic!("expected redacted OutsideGameChoice for P1, got {other:?}"),
    }
    let p1_view_json = serde_json::to_string(&p1_view).expect("serialize p1_view");
    let p1_interaction = derive_viewer_interaction(&defense_state, &p1_view, P1);
    let p1_interaction_json =
        serde_json::to_string(&p1_interaction).expect("serialize p1_interaction");
    for secret in ["Doom Blade", "Dark Ritual", "Swamp"] {
        assert!(!p1_view_json.contains(secret));
        assert!(!p1_interaction_json.contains(secret));
    }
    assert!(
        engine::game::engine::apply(
            &mut defense_state,
            P1,
            GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 1 },
                ],
            },
        )
        .is_err(),
        "CR 724.4 defense-in-depth: reducer must reject forged Sideboard selection under turn control"
    );

    // 3. Paired positive control: uncontrolled P0 turn with the exact same
    //    3-card sideboard opens Stage 1, reveals [Doom Blade, Dark Ritual],
    //    exposes the revealed pair publicly to both P0 & P1 at Stage 2 without
    //    Swamp, and delivers P1's pick to P0's hand.
    let (mut uncontrolled, _, spell_pos) = build_scenario();
    add_mana_for_extrapolate(&mut uncontrolled, P0);
    cast_and_accept_extrapolate(&mut uncontrolled, spell_pos);
    uncontrolled
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("uncontrolled Stage 1 reveals pair");
    bind_interaction_authority(
        uncontrolled.state_mut(),
        InteractionSessionId("f1-stage2".to_string()),
    )
    .expect("bind Stage 2 interaction authority");
    for viewer in [P0, P1] {
        let s2 = filter_state_for_viewer(uncontrolled.state(), viewer);
        match &s2.waiting_for {
            WaitingFor::OutsideGameChoice { choices, count, .. } => {
                assert_eq!(*count, 1);
                let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(names, vec!["Doom Blade", "Dark Ritual"]);
            }
            other => panic!("expected public Stage 2 for {viewer:?}, got {other:?}"),
        }
    }
    uncontrolled
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
        })
        .expect("Stage 2 delivers Dark Ritual");
    assert!(hand_names(&uncontrolled, P0)
        .iter()
        .any(|name| name == "Dark Ritual"));
}

/// F2 (CR 406.3 + CR 724.4): While P1 controls P0's turn via Mindslaver and
/// casts P0's `Coax from the Blind Eternities`, P1 can see and select P0's
/// face-up exiled `Eldrazi Displacer` through `filter_state_for_viewer` +
/// `derive_viewer_interaction` + `submit_interaction`, while P0's sideboard
/// `Thought-Knot Seer` stays completely concealed and rejected if forged.
#[test]
fn f2_mindslaver_coax_selects_public_exile_eldrazi_while_concealing_sideboard() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");
    let resolved_sb = resolve_player_deck_list(
        db,
        &ComboTable::default(),
        &PlayerDeckList {
            sideboard: vec!["Thought-Knot Seer".to_string()],
            ..Default::default()
        },
    );
    assert_eq!(resolved_sb.sideboard.len(), 1);
    assert_eq!(resolved_sb.sideboard[0].card.name, "Thought-Knot Seer");

    let build_coax_board = || {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let eldrazi = scenario.add_real_card(P0, "Eldrazi Displacer", Zone::Battlefield, db);
        let swords = scenario.add_real_card(P1, "Swords to Plowshares", Zone::Hand, db);
        let mindslaver = scenario.add_real_card(P1, "Mindslaver", Zone::Battlefield, db);
        scenario.add_basic_land(P1, ManaColor::White);
        for _ in 0..4 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        let coax = scenario
            .add_spell_to_hand_from_oracle(P0, "Coax from the Blind Eternities", false, COAX_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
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
            current_sideboard: Arc::new(resolved_sb.sideboard.clone()),
            ..Default::default()
        }];
        (runner, eldrazi, swords, mindslaver, coax)
    };

    let add_coax_mana = |runner: &mut GameRunner| {
        for mt in [ManaType::Blue, ManaType::Colorless, ManaType::Colorless] {
            runner.state_mut().players[P0.0 as usize]
                .mana_pool
                .add(ManaUnit::new(mt, ObjectId(0), false, vec![]));
        }
    };

    // 1. Controlled branch: P1 exiles P0's Eldrazi Displacer with Swords to
    //    Plowshares, activates Mindslaver, then casts Coax during P0's turn.
    let (mut runner, eldrazi, swords, mindslaver, coax) = build_coax_board();
    advance_to_main_phase_of(&mut runner, P1);
    runner.cast(swords).target_object(eldrazi).resolve();
    assert!(
        runner.state().exile.contains(&eldrazi) && !runner.state().objects[&eldrazi].face_down,
        "reach-guard: Swords to Plowshares must exile Eldrazi Displacer face up"
    );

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

    advance_to_main_phase_of(&mut runner, P0);
    assert_eq!(runner.state().turn_decision_controller, Some(P1));

    add_coax_mana(&mut runner);
    let coax_card_id = runner.state().objects[&coax].card_id;
    engine::game::engine::apply(
        runner.state_mut(),
        P1,
        GameAction::CastSpell {
            object_id: coax,
            card_id: coax_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("P1 casts Coax from the Blind Eternities for controlled P0");
    for _ in 0..8 {
        match runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                engine::game::engine::apply(
                    runner.state_mut(),
                    P1,
                    GameAction::DecideOptionalEffect { accept: true },
                )
                .expect("accepting optional Coax");
            }
            WaitingFor::OutsideGameChoice { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            ref other => panic!("unexpected waiting_for while resolving Coax: {other:?}"),
        }
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OutsideGameChoice { player, .. } if player == P0
    ));

    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("f2-coax-controlled".to_string()),
    )
    .expect("bind Coax interaction authority");

    let p1_view = filter_state_for_viewer(runner.state(), P1);
    match &p1_view.waiting_for {
        WaitingFor::OutsideGameChoice { choices, count, .. } => {
            assert_eq!(*count, 1);
            assert_eq!(choices.len(), 1);
            assert!(matches!(
                choices[0].source,
                OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == eldrazi
            ));
        }
        other => panic!("expected OutsideGameChoice with FaceUpExile for P1, got {other:?}"),
    }
    let p1_view_json = serde_json::to_string(&p1_view).expect("serialize p1_view");
    assert!(
        !p1_view_json.contains("Thought-Knot Seer"),
        "CR 724.4: Mindslaver controller P1 must not see P0's sideboard Thought-Knot Seer"
    );
    assert!(
        p1_view_json.contains("Eldrazi Displacer"),
        "CR 406.3: Mindslaver controller P1 must see face-up exiled Eldrazi Displacer"
    );

    // Unrelated unseated spectator still sees redacted choices/count on Direct prompt.
    let spectator_view = filter_state_for_unseated_viewer(runner.state());
    match &spectator_view.waiting_for {
        WaitingFor::OutsideGameChoice { choices, count, .. } => {
            assert!(choices.is_empty());
            assert_eq!(*count, 0);
        }
        other => panic!("expected redacted Direct prompt for spectator, got {other:?}"),
    }

    let p1_interaction = derive_viewer_interaction(runner.state(), &p1_view, P1);
    assert_eq!(
        p1_interaction.availability,
        InteractionAvailability::InputRequired
    );
    assert!(p1_interaction.can_submit);
    assert_eq!(p1_interaction.opportunities.len(), 1);
    let p1_interaction_json =
        serde_json::to_string(&p1_interaction).expect("serialize p1_interaction");
    assert!(!p1_interaction_json.contains("Thought-Knot Seer"));

    let interaction_id = p1_interaction.opportunities[0].interaction_id.clone();
    let choice_id = match &p1_interaction.opportunities[0].response {
        InteractionOpportunityResponse::Schema { candidates, .. } => {
            assert_eq!(candidates.len(), 1);
            candidates[0].id.clone()
        }
        other => panic!("expected Select schema opportunity, got {other:?}"),
    };

    // Hostile defense-in-depth: forged Sideboard selection rejected by reducer.
    assert!(
        engine::game::engine::apply(
            runner.state_mut(),
            P1,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            },
        )
        .is_err(),
        "CR 724.4: forged Sideboard selection under Mindslaver must be rejected"
    );

    // Submit the FaceUpExile candidate through the full production `submit_interaction` path.
    submit_interaction(
        runner.state_mut(),
        P1,
        InteractionSubmission {
            interaction_id,
            response: InteractionResponse::Select {
                choice_ids: vec![choice_id],
            },
        },
    )
    .expect("P1 submits face-up exiled Eldrazi Displacer through interaction pipeline");
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&eldrazi),
        "CR 406.3: exiled Eldrazi Displacer must move into P0's hand"
    );
    assert!(!runner.state().exile.contains(&eldrazi));

    // 2. Paired positive control: uncontrolled P0 casting Coax with the exact
    //    same exile + sideboard sees BOTH Thought-Knot Seer and Eldrazi Displacer.
    let (mut uncontrolled, eldrazi_pos, swords_pos, _, coax_pos) = build_coax_board();
    advance_to_main_phase_of(&mut uncontrolled, P1);
    uncontrolled
        .cast(swords_pos)
        .target_object(eldrazi_pos)
        .resolve();
    advance_to_main_phase_of(&mut uncontrolled, P0);
    assert_eq!(uncontrolled.state().turn_decision_controller, None);
    add_coax_mana(&mut uncontrolled);
    uncontrolled.cast(coax_pos).commit().resolve();
    if matches!(
        uncontrolled.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        uncontrolled
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept uncontrolled Coax");
    }
    match &uncontrolled.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            assert!(
                choices.iter().any(|c| matches!(
                    &c.source,
                    OutsideGameChoiceSource::Sideboard { card, .. } if card.name == "Thought-Knot Seer"
                )),
                "uncontrolled Coax must offer sideboard Thought-Knot Seer, got {choices:?}"
            );
            assert!(
                choices.iter().any(|c| matches!(
                    c.source,
                    OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == eldrazi_pos
                )),
                "uncontrolled Coax must offer face-up exiled Eldrazi Displacer, got {choices:?}"
            );
        }
        other => panic!("expected OutsideGameChoice for uncontrolled Coax, got {other:?}"),
    }
}

fn inject_sorcery_into_hand_from_oracle(
    state: &mut GameState,
    player: PlayerId,
    name: &str,
    mana_cost: ManaCost,
    oracle_text: &str,
) -> ObjectId {
    let parsed =
        engine::parser::parse_oracle_text(oracle_text, name, &[], &["Sorcery".to_string()], &[]);
    let face = CardFace {
        name: name.to_string(),
        mana_cost,
        card_type: CardType {
            core_types: vec![CoreType::Sorcery],
            ..Default::default()
        },
        oracle_text: Some(oracle_text.to_string()),
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        ..Default::default()
    };
    let card_id = CardId(state.next_object_id);
    let id =
        engine::game::zones::create_object(state, card_id, player, name.to_string(), Zone::Hand);
    engine::game::printed_cards::apply_card_face_to_object(
        state.objects.get_mut(&id).unwrap(),
        &face,
    );
    id
}

fn keep_opening_hands_and_reach_p0_main(runner: &mut GameRunner) {
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == P0
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
            && state.stack.is_empty()
        {
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::MulliganDecision { .. } => GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            ref other => panic!("unexpected waiting_for while starting match: {other:?}"),
        };
        runner
            .act(action)
            .expect("match setup must advance cleanly");
    }
    panic!("never reached P0 PreCombatMain");
}

/// F3 (CR 709.3 + CR 400.11b): `put_outside_game_face_into` initializes the
/// complete printed card (`back_face` with `LayoutKind::Split`) both when
/// `state.card_db` is `None` (hydrated via `load_and_hydrate_decks(..., Some(db))`)
/// and when `state.card_db` is installed, whether registered under `"Fire"` or
/// `"Ice"`, so BOTH halves of delivered `Fire // Ice` are castable from hand.
#[test]
fn f3_extrapolate_delivers_complete_split_card_both_halves_castable() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");

    for (registered_half, expected_front, expected_back, install_db) in
        [("Fire", "Fire", "Ice", false), ("Ice", "Fire", "Ice", true)]
    {
        let main_deck: Vec<String> = (0..30)
            .map(|_| "Grizzly Bears".to_string())
            .chain((0..30).map(|_| "Swamp".to_string()))
            .collect();
        let deck_list = DeckList {
            player: PlayerDeckList {
                main_deck: main_deck.clone(),
                sideboard: vec![registered_half.to_string(), "Dark Ritual".to_string()],
                ..Default::default()
            },
            opponent: PlayerDeckList {
                main_deck,
                ..Default::default()
            },
            ..Default::default()
        };
        let payload = resolve_deck_list(db, &ComboTable::default(), &deck_list);
        let mut state = GameState::new(FormatConfig::legacy(), 2, 42);
        load_and_hydrate_decks(&mut state, &payload, Some(db));
        if install_db {
            let db_arc = Arc::new(
                engine::database::CardDatabase::from_integration_fixture_cached()
                    .expect("cached fixture DB loads"),
            );
            engine::game::install_card_db(&mut state, db_arc);
            assert!(state.card_db.is_some());
        } else {
            assert!(
                state.card_db.is_none(),
                "reach-guard: load_and_hydrate_decks path runs without state.card_db"
            );
        }
        engine::game::start_game_with_starting_player(&mut state, P0);
        let mut runner = GameRunner::from_state(state);
        keep_opening_hands_and_reach_p0_main(&mut runner);

        // Place an untapped Grizzly Bears on P1's battlefield so `Ice` has a clear tap target.
        let bears_face = db
            .get_face_by_name("Grizzly Bears")
            .expect("Grizzly Bears in fixture DB");
        let bears_card_id = CardId(runner.state().next_object_id);
        let p1_bears = engine::game::zones::create_object(
            runner.state_mut(),
            bears_card_id,
            P1,
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        engine::game::printed_cards::apply_card_face_to_object(
            runner.state_mut().objects.get_mut(&p1_bears).unwrap(),
            bears_face,
        );
        runner
            .state_mut()
            .objects
            .get_mut(&p1_bears)
            .unwrap()
            .tapped = false;

        let extrapolate = inject_sorcery_into_hand_from_oracle(
            runner.state_mut(),
            P0,
            "Extrapolate the Impossible",
            extrapolate_mana_cost(),
            EXTRAPOLATE_ORACLE,
        );
        add_mana_for_extrapolate(&mut runner, P0);
        cast_and_accept_extrapolate(&mut runner, extrapolate);

        // Stage 1: P0 reveals [Fire // Ice, Dark Ritual].
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 1 },
                ],
            })
            .expect("Stage 1 reveals split card + Dark Ritual");

        // Sibling single-face positive control: if P1 picks Dark Ritual instead,
        // it arrives in P0's hand with `back_face == None`.
        let mut single_face_probe = runner.state().clone();
        engine::game::apply_as_current(
            &mut single_face_probe,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
            },
        )
        .expect("Stage 2 Dark Ritual pick");
        let ritual_id = single_face_probe.players[P0.0 as usize]
            .hand
            .iter()
            .copied()
            .find(|id| single_face_probe.objects[id].name == "Dark Ritual")
            .expect("Dark Ritual delivered to P0 hand");
        assert!(
            single_face_probe.objects[&ritual_id].back_face.is_none(),
            "single-face Dark Ritual must keep back_face == None"
        );

        // Stage 2: P1 picks the split card (sideboard_index 0).
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            })
            .expect("Stage 2 delivers split card");

        let split_id = runner.state().players[P0.0 as usize]
            .hand
            .iter()
            .copied()
            .find(|id| runner.state().objects[id].name == expected_front)
            .expect("delivered split card must be in P0's hand");
        let delivered = &runner.state().objects[&split_id];
        let back_face = delivered
            .back_face
            .as_ref()
            .expect("CR 709.3 + CR 400.11b: delivered split card must have back_face populated");
        assert_eq!(back_face.name, expected_back);
        assert_eq!(back_face.layout_kind, Some(LayoutKind::Split));

        // Seed {1}{R}{1}{U} mana so P0 can cast either half in cloned branches.
        for mt in [
            ManaType::Red,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
        ] {
            runner.state_mut().players[P0.0 as usize]
                .mana_pool
                .add(ManaUnit::new(mt, ObjectId(0), false, vec![]));
        }

        let ice_is_back = expected_back == "Ice";
        let fire_is_back = expected_back == "Fire";

        // Branch A: Cast `Ice` (Tap target permanent. Draw a card.).
        let mut branch_ice = GameRunner::from_state(runner.state().clone());
        let hand_before_ice = branch_ice.state().players[P0.0 as usize].hand.len();
        let split_card_id = branch_ice.state().objects[&split_id].card_id;
        branch_ice
            .act(GameAction::CastSpell {
                object_id: split_id,
                card_id: split_card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("casting split card opens ModalFaceChoice");
        assert!(
            matches!(
                branch_ice.state().waiting_for,
                WaitingFor::ModalFaceChoice { .. }
            ),
            "CR 709.3: casting delivered split card ({registered_half}) must open ModalFaceChoice, got {:?}",
            branch_ice.state().waiting_for
        );
        branch_ice
            .act(GameAction::ChooseModalFace {
                back_face: ice_is_back,
            })
            .expect("choosing Ice half");
        for _ in 0..12 {
            match branch_ice.state().waiting_for {
                WaitingFor::TargetSelection { .. } => {
                    branch_ice
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(p1_bears)),
                        })
                        .expect("Ice targets P1's Grizzly Bears");
                }
                WaitingFor::Priority { .. } => {
                    if branch_ice.state().stack.is_empty() {
                        break;
                    }
                    branch_ice
                        .act(GameAction::PassPriority)
                        .expect("resolve Ice");
                }
                ref other => panic!("unexpected waiting_for while resolving Ice: {other:?}"),
            }
        }
        assert!(
            branch_ice.state().objects[&p1_bears].tapped,
            "CR 709.3 ({registered_half}): Ice half must tap P1's Grizzly Bears"
        );
        assert_eq!(
            branch_ice.state().players[P0.0 as usize].hand.len(),
            hand_before_ice,
            "CR 709.3 ({registered_half}): casting Ice (-1) and drawing a card (+1) must leave hand size unchanged"
        );

        // Branch B: Cast `Fire` (Fire deals 2 damage divided as you choose among one or two targets.).
        let mut branch_fire = GameRunner::from_state(runner.state().clone());
        let p1_life_before = branch_fire.state().players[P1.0 as usize].life;
        branch_fire
            .act(GameAction::CastSpell {
                object_id: split_id,
                card_id: split_card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("casting split card opens ModalFaceChoice");
        assert!(matches!(
            branch_fire.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ));
        branch_fire
            .act(GameAction::ChooseModalFace {
                back_face: fire_is_back,
            })
            .expect("choosing Fire half");
        for _ in 0..12 {
            match branch_fire.state().waiting_for {
                WaitingFor::TargetSelection { .. } => {
                    branch_fire
                        .act(GameAction::SelectTargets {
                            targets: vec![TargetRef::Player(P1)],
                        })
                        .expect("Fire targets P1");
                }
                WaitingFor::DistributeAmong { .. } => {
                    branch_fire
                        .act(GameAction::DistributeAmong {
                            distribution: vec![(TargetRef::Player(P1), 2)],
                        })
                        .expect("Fire assigns 2 damage to P1");
                }
                WaitingFor::Priority { .. } => {
                    if branch_fire.state().stack.is_empty() {
                        break;
                    }
                    branch_fire
                        .act(GameAction::PassPriority)
                        .expect("resolve Fire");
                }
                ref other => panic!("unexpected waiting_for while resolving Fire: {other:?}"),
            }
        }
        assert_eq!(
            branch_fire.state().players[P1.0 as usize].life,
            p1_life_before - 2,
            "CR 709.3 ({registered_half}): Fire half must deal 2 damage to P1"
        );
    }
}

/// F4 (MTR 7.2 + CR 305.6 + CR 400.11a + Extrapolate ruling 2026-08-21):
/// A real Limited match launched via `resolve_accepted_limited_registration`
/// with an empty drafted sideboard complement (`sideboard: vec![]`) offers the
/// five basic lands (`Plains`, `Island`, `Swamp`, `Mountain`, `Forest`) outside
/// the game, delivers the opponent's pick into hand playable as a land tapping
/// for mana, and excludes Limited basics in Constructed / CommanderDraft /
/// non-matching filters / same-name sideboard duplicates.
#[test]
fn f4_limited_empty_complement_extrapolate_reveals_and_delivers_playable_basic_land() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");
    let limited_format = FormatConfig::limited();

    let build_limited_seat = || {
        let mut main_deck: Vec<String> = Vec::with_capacity(40);
        let mut main_slots: Vec<AcceptedLimitedSlot> = Vec::with_capacity(40);
        for _ in 0..23 {
            main_deck.push("Grizzly Bears".to_string());
            main_slots.push(AcceptedLimitedSlot::Physical(AcceptedLimitedCopy {
                name: "Grizzly Bears".to_string(),
                printing: None,
            }));
        }
        for _ in 0..17 {
            main_deck.push("Swamp".to_string());
            main_slots.push(AcceptedLimitedSlot::Virtual);
        }
        let mut list = PlayerDeckList {
            main_deck,
            ..Default::default()
        };
        let registration = AcceptedLimitedRegistration {
            main_slots,
            sideboard: vec![],
            companion_index: None,
        };
        resolve_accepted_limited_registration(
            db,
            &ComboTable::default(),
            &mut list,
            &limited_format,
            &registration,
        )
        .expect("valid 40-card Limited registration with empty sideboard complement")
    };

    let payload = DeckPayload {
        player: build_limited_seat(),
        opponent: build_limited_seat(),
        ai_decks: vec![],
        booster_pack_pool: None,
        ai_difficulties: vec![],
    };

    let mut state = GameState::new(limited_format, 2, 42);
    load_and_hydrate_decks(&mut state, &payload, Some(db));
    engine::game::start_game_with_starting_player(&mut state, P0);
    let mut runner = GameRunner::from_state(state);
    keep_opening_hands_and_reach_p0_main(&mut runner);

    // Reach-guard: physical drafted sideboard complement is empty!
    assert!(
        runner.state().deck_pools[0].current_sideboard.is_empty(),
        "reach-guard: drafted Limited sideboard complement must be empty"
    );

    let extrapolate = inject_sorcery_into_hand_from_oracle(
        runner.state_mut(),
        P0,
        "Extrapolate the Impossible",
        extrapolate_mana_cost(),
        EXTRAPOLATE_ORACLE,
    );
    add_mana_for_extrapolate(&mut runner, P0);
    cast_and_accept_extrapolate(&mut runner, extrapolate);

    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice {
            player,
            choices,
            count,
            selection_mode,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*count, 2);
            assert_eq!(*selection_mode, OutsideGameSelectionMode::DifferentNames);
            let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(
                names,
                vec!["Plains", "Island", "Swamp", "Mountain", "Forest"],
                "MTR 7.2: the supplemental supply contains Plains, Island, Swamp, Mountain, and Forest"
            );
            for choice in choices {
                assert!(matches!(
                    choice.source,
                    OutsideGameChoiceSource::LimitedBasicLand { .. }
                ));
                assert_eq!(choice.max_selectable, Some(1));
                assert_eq!(
                    choice.conflict_keys,
                    vec![format!("Name:{}", choice.name.to_lowercase())]
                );
            }
        }
        other => panic!("expected Stage 1 OutsideGameChoice with 5 Limited basics, got {other:?}"),
    }

    // Verify AI legal actions & viewer interaction projection both handle LimitedBasicLand.
    let ai_actions = ai_support::legal_actions(runner.state());
    assert!(
        ai_actions.iter().any(|action| matches!(
            action,
            GameAction::ChooseOutsideGameCards { selections }
                if selections.len() == 2
                    && selections.iter().all(|s| matches!(s, OutsideGameSelection::LimitedBasicLand { .. }))
        )),
        "AI legal_actions must enumerate distinct LimitedBasicLand pairs"
    );
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("f4-limited-stage1".to_string()),
    )
    .expect("bind Stage 1 interaction authority");
    let p0_view = filter_state_for_viewer(runner.state(), P0);
    let p0_interaction = derive_viewer_interaction(runner.state(), &p0_view, P0);
    assert_eq!(
        p0_interaction.availability,
        InteractionAvailability::InputRequired
    );
    assert!(p0_interaction.can_submit);

    // Stage 1: P0 reveals [LimitedBasicLand(Forest), LimitedBasicLand(Swamp)].
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::LimitedBasicLand {
                    land_type: BasicLandType::Forest,
                },
                OutsideGameSelection::LimitedBasicLand {
                    land_type: BasicLandType::Swamp,
                },
            ],
        })
        .expect("Stage 1 reveals Forest and Swamp from Limited basic land supply");

    // Stage 2: P1 chooses Forest.
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::LimitedBasicLand {
                land_type: BasicLandType::Forest,
            }],
        })
        .expect("Stage 2 delivers Forest into P0's hand");
    assert!(
        runner.state().outside_game_cards_brought_in.is_empty(),
        "taking a land from the supplemental supply must leave physical sideboard tracking unchanged"
    );

    let forest_id = runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Forest")
        .expect("Forest must enter P0's hand");
    let forest_card_id = runner.state().objects[&forest_id].card_id;

    // P0 plays Forest and taps it for {G}!
    runner
        .act(GameAction::PlayLand {
            object_id: forest_id,
            card_id: forest_card_id,
        })
        .expect("P0 plays delivered Forest");
    assert!(runner.state().battlefield.contains(&forest_id));

    let (_, _, per_object_actions) = engine::ai_support::legal_actions_full(runner.state());
    let tap_forest = per_object_actions
        .get(&forest_id)
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        })
        .cloned()
        .expect("priority holder must be offered TapLandForMana for delivered Forest");
    runner
        .act(tap_forest)
        .expect("P0 taps delivered Forest for green mana");
    assert!(
        runner.state().players[P0.0 as usize]
            .mana_pool
            .count_color(ManaType::Green)
            >= 1,
        "CR 305.6: delivered Limited Forest must tap for {{G}}"
    );

    // Paired negative controls:
    // (a) CommanderDraft & Legacy with empty sideboard auto-decline Extrapolate.
    for (label, fmt) in [
        ("CommanderDraft", FormatConfig::commander_draft()),
        ("Legacy", FormatConfig::legacy()),
    ] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let sp = sc
            .add_spell_to_hand_from_oracle(
                P0,
                "Extrapolate the Impossible",
                false,
                EXTRAPOLATE_ORACLE,
            )
            .with_mana_cost(extrapolate_mana_cost())
            .id();
        let mut r = sc.build();
        r.state_mut().format_config = fmt;
        r.state_mut().deck_pools = vec![PlayerDeckPool {
            player: P0,
            current_sideboard: Arc::new(vec![]),
            ..Default::default()
        }];
        add_mana_for_extrapolate(&mut r, P0);
        r.cast(sp).commit().stop_at_optional().resolve();
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0),
            "{label}: empty sideboard must auto-decline Extrapolate without offering Limited basics"
        );
    }

    // (b) Limited Burning Wish (sorcery filter) offers 0 basics while Limited Living Wish
    //     (creature or land filter) offers all 5 basics.
    let mut bw_sc = GameScenario::new();
    bw_sc.at_phase(Phase::PreCombatMain);
    let bw = bw_sc
        .add_spell_to_hand_from_oracle(P0, "Burning Wish", false, BURNING_WISH_ORACLE)
        .with_mana_cost(burning_wish_mana_cost())
        .id();
    let mut bw_runner = bw_sc.build();
    bw_runner.state_mut().format_config = FormatConfig::limited();
    bw_runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![]),
        ..Default::default()
    }];
    add_mana_for_burning_wish(&mut bw_runner, P0);
    bw_runner.cast(bw).commit().resolve();
    assert!(
        matches!(bw_runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "Limited Burning Wish (sorcery filter) must offer 0 basic lands"
    );

    let mut lw_sc = GameScenario::new();
    lw_sc.at_phase(Phase::PreCombatMain);
    let lw = lw_sc
        .add_spell_to_hand_from_oracle(P0, "Living Wish", false, LIVING_WISH_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut lw_runner = lw_sc.build();
    lw_runner.state_mut().format_config = FormatConfig::limited();
    lw_runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![]),
        ..Default::default()
    }];
    for mt in [ManaType::Green, ManaType::Colorless] {
        lw_runner.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(ManaUnit::new(mt, ObjectId(0), false, vec![]));
    }
    lw_runner.cast(lw).commit().resolve();
    match &lw_runner.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(
                names,
                vec!["Plains", "Island", "Swamp", "Mountain", "Forest"],
                "Limited Living Wish (creature or land) must offer all 5 basic lands"
            );
        }
        other => panic!("expected OutsideGameChoice for Limited Living Wish, got {other:?}"),
    }

    // (c) Limited with physical sideboard Forest rejects [Sideboard(Forest), LimitedBasicLand(Forest)].
    let (mut dup_runner, dup_spell) =
        setup_extrapolate_2p(vec![sb_entry("Forest", CoreType::Land, 1)]);
    dup_runner.state_mut().format_config = FormatConfig::limited();
    cast_and_accept_extrapolate(&mut dup_runner, dup_spell);
    assert!(
        dup_runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::LimitedBasicLand {
                        land_type: BasicLandType::Forest,
                    },
                ],
            })
            .is_err(),
        "CR 201.2b: [Sideboard(Forest), LimitedBasicLand(Forest)] must be rejected under DifferentNames"
    );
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
    // F5 (CR 709.4a): Assert the live FaceUpExile(Fire // Ice) entry publishes BOTH
    // half names in `conflict_keys` BEFORE submitting either pair (reverts if
    // `filter.rs::object_shared_quality_values` split half-name append is removed).
    match &legacy.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            let exiled_entry = choices
                .iter()
                .find(|c| matches!(
                    c.source,
                    OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == exiled_fire_ice
                ))
                .expect("FaceUpExile(Fire // Ice) must be offered");
            assert_eq!(
                exiled_entry.conflict_keys,
                vec!["Name:fire".to_string(), "Name:ice".to_string()],
                "CR 709.4a: live exiled Fire // Ice must publish both half-name conflict keys"
            );
        }
        other => panic!("expected Stage 1 OutsideGameChoice, got {other:?}"),
    }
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

    // 4. F5 asymmetric database-backed cross-source pair: live FaceUpExile(Bind // Liberate)
    //    vs standalone printed Sideboard(Liberate) (whose `off_stack_names` is empty).
    //    Collision depends solely on `filter.rs::object_shared_quality_values` publishing
    //    both half names for the live exiled split card.
    let resolved_standalone = resolve_player_deck_list(
        db,
        &ComboTable::default(),
        &PlayerDeckList {
            sideboard: vec!["Liberate".to_string(), "Dark Ritual".to_string()],
            ..Default::default()
        },
    );
    assert_eq!(resolved_standalone.sideboard.len(), 2);
    assert_eq!(resolved_standalone.sideboard[0].card.name, "Liberate");
    assert!(
        resolved_standalone.sideboard[0]
            .card
            .metadata
            .off_stack_names
            .is_empty(),
        "reach-guard: standalone printed Liberate has empty off_stack_names"
    );

    let mut bind_scenario = GameScenario::new();
    bind_scenario.at_phase(Phase::PreCombatMain);
    let spell_bind = bind_scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let exiled_bind_liberate = bind_scenario.add_real_card(
        P0,
        "bind [ff7c12dd-1a1a-417a-b08a-d1346430858e]",
        Zone::Exile,
        db,
    );
    let mut bind_runner = bind_scenario.build();
    let exiled_obj = &bind_runner.state().objects[&exiled_bind_liberate];
    assert_eq!(exiled_obj.name, "Bind");
    assert_eq!(
        exiled_obj
            .back_face
            .as_ref()
            .map(|bf| (bf.name.as_str(), bf.layout_kind)),
        Some(("Liberate", Some(LayoutKind::Split))),
        "reach-guard: exiled Bind // Liberate must carry split back face Liberate"
    );
    bind_runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(resolved_standalone.sideboard),
        ..Default::default()
    }];
    add_mana_for_extrapolate(&mut bind_runner, P0);
    bind_runner.state_mut().format_config = FormatConfig::for_custom_rules(&rules);
    cast_and_accept_extrapolate(&mut bind_runner, spell_bind);

    match &bind_runner.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            let exiled_entry = choices
                .iter()
                .find(|c| matches!(
                    c.source,
                    OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == exiled_bind_liberate
                ))
                .expect("FaceUpExile(Bind // Liberate) must be offered");
            assert_eq!(
                exiled_entry.conflict_keys,
                vec!["Name:bind".to_string(), "Name:liberate".to_string()],
                "CR 709.4a: live exiled Bind // Liberate must publish both half names"
            );
            let sb_liberate = choices
                .iter()
                .find(|c| {
                    matches!(
                        c.source,
                        OutsideGameChoiceSource::Sideboard {
                            sideboard_index: 0,
                            ..
                        }
                    )
                })
                .expect("Sideboard(Liberate) must be offered");
            assert_eq!(sb_liberate.conflict_keys, vec!["Name:liberate".to_string()]);
        }
        other => panic!("expected Stage 1 OutsideGameChoice, got {other:?}"),
    }

    assert!(
        bind_runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::FaceUpExile {
                        object_id: exiled_bind_liberate,
                    },
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                ],
            })
            .is_err(),
        "CR 709.4a + CR 201.2b: FaceUpExile(Bind // Liberate) + standalone Sideboard(Liberate) must be rejected"
    );
    bind_runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::FaceUpExile {
                    object_id: exiled_bind_liberate,
                },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("FaceUpExile(Bind // Liberate) + Sideboard(Dark Ritual) must succeed");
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

/// F1 (CR 702.102d + CR 709.3 + CR 400.11b): A Fuse split card registered by
/// its right-half name (`"Entering"` for `Breaking // Entering`) preserves its
/// submitted registration spelling on `DeckEntry.card` while materializing in
/// canonical database face order (`Breaking` live, `Entering` in `back_face`
/// with `LayoutKind::Split`) both without and with `state.card_db`.
/// Casting it fused resolves `Breaking` (mills 8) strictly BEFORE `Entering`
/// (reanimates a creature with haste), and both halves remain castable alone.
#[test]
fn f1_extrapolate_right_half_breaking_entering_fuses_left_before_right() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");

    for install_db in [false, true] {
        let main_deck: Vec<String> = (0..30)
            .map(|_| "Grizzly Bears".to_string())
            .chain((0..30).map(|_| "Swamp".to_string()))
            .collect();
        let opponent_noncreature_deck: Vec<String> = (0..60).map(|_| "Swamp".to_string()).collect();
        let deck_list = DeckList {
            player: PlayerDeckList {
                main_deck,
                sideboard: vec!["Entering".to_string(), "Dark Ritual".to_string()],
                ..Default::default()
            },
            opponent: PlayerDeckList {
                main_deck: opponent_noncreature_deck,
                ..Default::default()
            },
            ..Default::default()
        };
        let payload = resolve_deck_list(db, &ComboTable::default(), &deck_list);
        let mut state = GameState::new(FormatConfig::legacy(), 2, 42);
        load_and_hydrate_decks(&mut state, &payload, Some(db));
        if install_db {
            let db_arc = Arc::new(
                engine::database::CardDatabase::from_integration_fixture_cached()
                    .expect("cached fixture DB loads"),
            );
            engine::game::install_card_db(&mut state, db_arc);
            assert!(
                state.card_db.is_some(),
                "reach-guard: installed-DB path has state.card_db = Some"
            );
        } else {
            assert!(
                state.card_db.is_none(),
                "reach-guard: hydrated path runs with state.card_db = None"
            );
        }

        // Preserve submitted sideboard registration spelling ("Entering").
        assert_eq!(
            state.deck_pools[0].current_sideboard[0].card.name, "Entering",
            "sideboard registration spelling must stay Entering"
        );

        engine::game::start_game_with_starting_player(&mut state, P0);
        let mut runner = GameRunner::from_state(state);
        keep_opening_hands_and_reach_p0_main(&mut runner);

        let extrapolate = inject_sorcery_into_hand_from_oracle(
            runner.state_mut(),
            P0,
            "Extrapolate the Impossible",
            extrapolate_mana_cost(),
            EXTRAPOLATE_ORACLE,
        );
        add_mana_for_extrapolate(&mut runner, P0);
        cast_and_accept_extrapolate(&mut runner, extrapolate);

        // Stage 1: P0 reveals [Breaking // Entering (slot 0), Dark Ritual (slot 1)].
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![
                    OutsideGameSelection::Sideboard { sideboard_index: 0 },
                    OutsideGameSelection::Sideboard { sideboard_index: 1 },
                ],
            })
            .expect("Stage 1 reveals Breaking // Entering + Dark Ritual");

        // Hostile sibling: Dark Ritual delivers with `back_face == None`.
        let mut dark_ritual_probe = runner.state().clone();
        engine::game::apply_as_current(
            &mut dark_ritual_probe,
            GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 1 }],
            },
        )
        .expect("Stage 2 Dark Ritual pick");
        let ritual_id = dark_ritual_probe.players[P0.0 as usize]
            .hand
            .iter()
            .copied()
            .find(|id| dark_ritual_probe.objects[id].name == "Dark Ritual")
            .expect("Dark Ritual delivered to P0 hand");
        assert!(dark_ritual_probe.objects[&ritual_id].back_face.is_none());

        // Stage 2: P1 picks slot 0 (registered as "Entering").
        runner
            .act(GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            })
            .expect("Stage 2 delivers Breaking // Entering");

        // Sideboard registration spelling remains "Entering" after delivery.
        assert_eq!(
            runner.state().deck_pools[0].current_sideboard[0].card.name,
            "Entering"
        );

        let delivered_id = runner.state().players[P0.0 as usize]
            .hand
            .iter()
            .copied()
            .find(|id| runner.state().objects[id].name == "Breaking")
            .expect(
                "CR 702.102d + CR 709.3: right-half registered Breaking // Entering must \
                 materialize with left half Breaking as the live face",
            );
        let delivered = &runner.state().objects[&delivered_id];
        let back_face = delivered
            .back_face
            .as_ref()
            .expect("delivered Breaking // Entering must carry Entering in back_face");
        assert_eq!(back_face.name, "Entering");
        assert_eq!(back_face.layout_kind, Some(LayoutKind::Split));

        // Seed a creature in P1's graveyard as an option for Entering, which chooses its
        // creature card on resolution, and record the top 8 cards of P1's library.
        let bears_face = db
            .get_face_by_name("Grizzly Bears")
            .expect("Grizzly Bears in fixture DB");
        let target_card_id = CardId(runner.state().next_object_id);
        let reanimation_target = engine::game::zones::create_object(
            runner.state_mut(),
            target_card_id,
            P1,
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        );
        engine::game::printed_cards::apply_card_face_to_object(
            runner
                .state_mut()
                .objects
                .get_mut(&reanimation_target)
                .unwrap(),
            bears_face,
        );
        let library_markers: Vec<ObjectId> = runner.state().players[P1.0 as usize]
            .library
            .iter()
            .take(8)
            .copied()
            .collect();
        assert_eq!(library_markers.len(), 8);

        let base_hand_state = runner.state().clone();

        // Branch 1: Cast fused (`CastingVariant::Fuse`) — Breaking mills 8 strictly BEFORE
        // Entering puts `reanimation_target` onto the battlefield under P0's control with haste.
        let mut fused = GameRunner::from_state(base_hand_state.clone());
        for mt in [
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ] {
            fused.state_mut().players[P0.0 as usize]
                .mana_pool
                .add(ManaUnit::new(mt, ObjectId(0), false, vec![]));
        }
        let commit = fused
            .cast(delivered_id)
            .casting_variant(CastingVariant::Fuse)
            .target_player(P1)
            .target_object(reanimation_target)
            .commit();
        let selected = commit
            .selected_casting_variant()
            .expect("CastingVariantChoice must open for delivered Fuse card");
        assert_eq!(selected.variant, CastingVariant::Fuse);
        assert_eq!(selected.face, CastingVariantFace::Left);
        assert_eq!(selected.mana_cost.mana_value(), 8);
        let outcome = commit.resolve();

        let last_mill_idx = outcome
            .events()
            .iter()
            .enumerate()
            .filter_map(|(idx, ev)| match ev {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Graveyard,
                    ..
                } if library_markers.contains(object_id) => Some(idx),
                _ => None,
            })
            .max()
            .expect("reach-guard: Breaking must emit mill ZoneChanged events");
        let mill_effect_idx = outcome
            .events()
            .iter()
            .position(|ev| {
                matches!(
                    ev,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Mill,
                        ..
                    }
                )
            })
            .expect("reach-guard: Breaking must emit EffectResolved(Mill)");
        let reanimate_idx = outcome
            .events()
            .iter()
            .position(|ev| {
                matches!(
                    ev,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Graveyard),
                        to: Zone::Battlefield,
                        ..
                    } if *object_id == reanimation_target
                )
            })
            .expect("reach-guard: Entering must emit ZoneChanged(Graveyard -> Battlefield)");

        assert!(
            last_mill_idx < reanimate_idx,
            "CR 702.102d (install_db={install_db}): Breaking's mill events (last idx {last_mill_idx}) \
             must resolve strictly before Entering's reanimation (idx {reanimate_idx})"
        );
        assert!(
            mill_effect_idx < reanimate_idx,
            "CR 702.102d (install_db={install_db}): EffectResolved(Mill) (idx {mill_effect_idx}) \
             must precede Entering's reanimation (idx {reanimate_idx})"
        );
        outcome.assert_zone(&library_markers, Zone::Graveyard);
        outcome.assert_zone(&[reanimation_target], Zone::Battlefield);
        let reanimated = &outcome.state().objects[&reanimation_target];
        assert_eq!(reanimated.controller, P0);
        assert!(
            reanimated.has_keyword(&Keyword::Haste),
            "Entering must grant haste until end of turn"
        );

        // Branch 2: Cast `Breaking` alone (`CastingVariantFace::Left`) -> mills 8, 0 reanimated.
        let mut breaking_only = GameRunner::from_state(base_hand_state.clone());
        for mt in [ManaType::Blue, ManaType::Black] {
            breaking_only.state_mut().players[P0.0 as usize]
                .mana_pool
                .add(ManaUnit::new(mt, ObjectId(0), false, vec![]));
        }
        let breaking_outcome = breaking_only
            .cast(delivered_id)
            .casting_variant_face(CastingVariant::Normal, CastingVariantFace::Left)
            .target_player(P1)
            .resolve();
        breaking_outcome.assert_zone(&library_markers, Zone::Graveyard);
        breaking_outcome.assert_zone(&[reanimation_target], Zone::Graveyard);

        // Branch 3: Cast `Entering` alone (`CastingVariantFace::Right`) -> reanimates with haste, 0 milled.
        let mut entering_only = GameRunner::from_state(base_hand_state);
        for mt in [
            ManaType::Black,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ] {
            entering_only.state_mut().players[P0.0 as usize]
                .mana_pool
                .add(ManaUnit::new(mt, ObjectId(0), false, vec![]));
        }
        let entering_outcome = entering_only
            .cast(delivered_id)
            .casting_variant_face(CastingVariant::Normal, CastingVariantFace::Right)
            .target_object(reanimation_target)
            .resolve();
        entering_outcome.assert_zone(&library_markers, Zone::Library);
        entering_outcome.assert_zone(&[reanimation_target], Zone::Battlefield);
        let reanimated_solo = &entering_outcome.state().objects[&reanimation_target];
        assert_eq!(reanimated_solo.controller, P0);
        assert!(reanimated_solo.has_keyword(&Keyword::Haste));
    }
}

/// F2 (CR 701.20a + CR 709.4a + CR 400.11b): Outside-game choice prompts and
/// reveals project full split-card identity (`"Fire // Ice"`, `"Bind // Liberate"`)
/// into Stage 1 `choices`, `CardsRevealed.card_names`, and Stage 2 opponent
/// `ChooseRevealedSubset.choices` (including viewer-filtered P1 state), while
/// keeping `OutsideGameChoiceSource::Sideboard { sideboard_index }` bound to the
/// original physical sideboard slot.
#[test]
fn f2_extrapolate_reveals_full_split_identity_and_delivers_original_slot() {
    let db = crate::support::shared_card_db().expect("integration fixture card DB must load");
    let main_deck: Vec<String> = (0..30)
        .map(|_| "Grizzly Bears".to_string())
        .chain((0..30).map(|_| "Swamp".to_string()))
        .collect();
    let deck_list = DeckList {
        player: PlayerDeckList {
            main_deck: main_deck.clone(),
            sideboard: vec!["Fire".to_string(), "Dark Ritual".to_string()],
            ..Default::default()
        },
        opponent: PlayerDeckList {
            main_deck,
            ..Default::default()
        },
        ..Default::default()
    };
    let payload = resolve_deck_list(db, &ComboTable::default(), &deck_list);
    let mut state = GameState::new(FormatConfig::legacy(), 2, 42);
    load_and_hydrate_decks(&mut state, &payload, Some(db));
    engine::game::start_game_with_starting_player(&mut state, P0);
    let mut runner = GameRunner::from_state(state);
    keep_opening_hands_and_reach_p0_main(&mut runner);

    let extrapolate = inject_sorcery_into_hand_from_oracle(
        runner.state_mut(),
        P0,
        "Extrapolate the Impossible",
        extrapolate_mana_cost(),
        EXTRAPOLATE_ORACLE,
    );
    add_mana_for_extrapolate(&mut runner, P0);
    cast_and_accept_extrapolate(&mut runner, extrapolate);

    // Stage 1: choices project "Fire // Ice" for slot 0 and exact "Dark Ritual" for slot 1.
    match &runner.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            assert_eq!(choices[0].name, "Fire // Ice");
            assert!(matches!(
                &choices[0].source,
                OutsideGameChoiceSource::Sideboard {
                    sideboard_index: 0,
                    card,
                } if card.name == "Fire"
            ));
            assert_eq!(choices[1].name, "Dark Ritual");
        }
        other => panic!("expected Stage 1 OutsideGameChoice, got {other:?}"),
    }

    // Stage 1 reveal: CardsRevealed carries ["Fire // Ice", "Dark Ritual"].
    let stage1 = runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::Sideboard { sideboard_index: 0 },
                OutsideGameSelection::Sideboard { sideboard_index: 1 },
            ],
        })
        .expect("Stage 1 reveals Fire // Ice + Dark Ritual");
    assert!(
        stage1.events.iter().any(|ev| matches!(
            ev,
            GameEvent::CardsRevealed { player, card_names, .. }
                if *player == P0
                    && card_names == &["Fire // Ice".to_string(), "Dark Ritual".to_string()]
        )),
        "CR 701.20a + CR 709.4a: Stage 1 CardsRevealed must carry full split identity, got {:?}",
        stage1.events
    );

    // Stage 2: P1's viewer-filtered prompt exposes "Fire // Ice" bound to original sideboard_index 0.
    let p1_view = filter_state_for_viewer(runner.state(), P1);
    match &p1_view.waiting_for {
        WaitingFor::OutsideGameChoice {
            player,
            choices,
            stage: OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } if *player == P1 && *owner == P0 => {
            assert_eq!(choices[0].name, "Fire // Ice");
            assert!(matches!(
                &choices[0].source,
                OutsideGameChoiceSource::Sideboard {
                    sideboard_index: 0,
                    card,
                } if card.name == "Fire"
            ));
            assert_eq!(choices[1].name, "Dark Ritual");
        }
        other => panic!("expected viewer-filtered Stage 2 OutsideGameChoice for P1, got {other:?}"),
    }

    // P1 chooses original sideboard_index 0 -> physical Fire // Ice arrives in P0's hand.
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
        })
        .expect("Stage 2 delivers Fire // Ice from sideboard_index 0");
    let fire_id = runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Fire")
        .expect("delivered Fire // Ice must be in P0 hand");
    let fire_obj = &runner.state().objects[&fire_id];
    assert_eq!(
        fire_obj
            .back_face
            .as_ref()
            .map(|b| (b.name.as_str(), b.layout_kind)),
        Some(("Ice", Some(LayoutKind::Split)))
    );
    assert_eq!(runner.state().outside_game_cards_brought_in.len(), 1);
    assert_eq!(
        runner.state().outside_game_cards_brought_in[0].sideboard_index,
        0
    );

    // Hostile sibling: FaceUpExile split card (`Bind // Liberate`) also projects
    // full split identity while single-faced exiled card keeps its single name.
    let mut exile_scenario = GameScenario::new();
    exile_scenario.at_phase(Phase::PreCombatMain);
    let spell_exile = exile_scenario
        .add_spell_to_hand_from_oracle(P0, "Extrapolate the Impossible", false, EXTRAPOLATE_ORACLE)
        .with_mana_cost(extrapolate_mana_cost())
        .id();
    let exiled_bind = exile_scenario.add_real_card(
        P0,
        "bind [ff7c12dd-1a1a-417a-b08a-d1346430858e]",
        Zone::Exile,
        db,
    );
    let exiled_ritual = exile_scenario.add_real_card(P0, "Dark Ritual", Zone::Exile, db);
    let mut exile_runner = exile_scenario.build();
    let rules = test_rules_with_legacy(LegacyRuleSet {
        wish_scope: WishOutsideGameScope::PreM10ReachesExile,
        ..LegacyRuleSet::default()
    });
    exile_runner.state_mut().format_config = FormatConfig::for_custom_rules(&rules);
    add_mana_for_extrapolate(&mut exile_runner, P0);
    cast_and_accept_extrapolate(&mut exile_runner, spell_exile);
    match &exile_runner.state().waiting_for {
        WaitingFor::OutsideGameChoice { choices, .. } => {
            let bind_entry = choices
                .iter()
                .find(|c| {
                    matches!(
                        c.source,
                        OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == exiled_bind
                    )
                })
                .expect("FaceUpExile(Bind // Liberate) offered");
            assert_eq!(bind_entry.name, "Bind // Liberate");
            let ritual_entry = choices
                .iter()
                .find(|c| {
                    matches!(
                        c.source,
                        OutsideGameChoiceSource::FaceUpExile { object_id } if object_id == exiled_ritual
                    )
                })
                .expect("FaceUpExile(Dark Ritual) offered");
            assert_eq!(ritual_entry.name, "Dark Ritual");
        }
        other => panic!("expected pre-M10 Stage 1 OutsideGameChoice, got {other:?}"),
    }
}

/// F3 (CR 305.6 + MTR 7.2): Limited game with NO `card_db` AND empty
/// `card_face_registry` brings in fallback `Forest` (synthesized via
/// `database::synthesis::synthesize_basic_land_mana`), plays it (`PlayLand`),
/// and taps it (`TapLandForMana`) for `{G}`. Paired negative control verifies
/// Commander Draft (`SideboardPolicy::Forbidden`) offers zero Limited basics.
#[test]
fn f3_limited_fallback_forest_without_db_or_registry_plays_and_taps_for_green() {
    let mut state = GameState::new(FormatConfig::limited(), 2, 42);
    state.active_player = P0;
    state.priority_player = P0;
    state.phase = Phase::PreCombatMain;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    state.deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![]),
        ..Default::default()
    }];
    let extrapolate = inject_sorcery_into_hand_from_oracle(
        &mut state,
        P0,
        "Extrapolate the Impossible",
        extrapolate_mana_cost(),
        EXTRAPOLATE_ORACLE,
    );
    let mut runner = GameRunner::from_state(state);
    add_mana_for_extrapolate(&mut runner, P0);

    // Reach-guard: neither `card_db` nor `card_face_registry` is populated.
    assert!(
        runner.state().card_db.is_none(),
        "reach-guard: fallback Limited basic test requires card_db == None"
    );
    assert!(
        runner.state().card_face_registry.is_empty(),
        "reach-guard: fallback Limited basic test requires empty card_face_registry"
    );

    cast_and_accept_extrapolate(&mut runner, extrapolate);
    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![
                OutsideGameSelection::LimitedBasicLand {
                    land_type: BasicLandType::Forest,
                },
                OutsideGameSelection::LimitedBasicLand {
                    land_type: BasicLandType::Island,
                },
            ],
        })
        .expect("Stage 1 reveals fallback Forest and Island");

    runner
        .act(GameAction::ChooseOutsideGameCards {
            selections: vec![OutsideGameSelection::LimitedBasicLand {
                land_type: BasicLandType::Forest,
            }],
        })
        .expect("Stage 2 delivers fallback Forest");

    let forest_id = runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Forest")
        .expect("fallback Forest must enter P0 hand");
    let forest_card_id = runner.state().objects[&forest_id].card_id;

    runner
        .act(GameAction::PlayLand {
            object_id: forest_id,
            card_id: forest_card_id,
        })
        .expect("P0 plays fallback Forest");
    assert!(runner.state().battlefield.contains(&forest_id));

    let (_, _, per_object_actions) = ai_support::legal_actions_full(runner.state());
    let tap_forest = per_object_actions
        .get(&forest_id)
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        })
        .cloned()
        .expect(
            "fallback Forest synthesized via synthesize_basic_land_mana must offer TapLandForMana",
        );
    runner
        .act(tap_forest)
        .expect("tapping fallback Forest for green mana");
    assert!(runner.state().objects[&forest_id].tapped);
    assert_eq!(
        runner.state().players[P0.0 as usize]
            .mana_pool
            .count_color(ManaType::Green),
        1,
        "CR 305.6: fallback Forest must produce exactly 1 {{G}}"
    );

    // Hostile negative sibling: Commander Draft (SideboardPolicy::Forbidden) with empty
    // sideboard and no DB/registry does not offer LimitedBasicLand and finishes to Priority.
    let mut cd_state = GameState::new(FormatConfig::commander_draft(), 2, 42);
    cd_state.active_player = P0;
    cd_state.priority_player = P0;
    cd_state.phase = Phase::PreCombatMain;
    cd_state.waiting_for = WaitingFor::Priority { player: P0 };
    cd_state.deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![]),
        ..Default::default()
    }];
    let cd_spell = inject_sorcery_into_hand_from_oracle(
        &mut cd_state,
        P0,
        "Extrapolate the Impossible",
        extrapolate_mana_cost(),
        EXTRAPOLATE_ORACLE,
    );
    let mut cd_runner = GameRunner::from_state(cd_state);
    add_mana_for_extrapolate(&mut cd_runner, P0);
    assert!(cd_runner.state().card_db.is_none());
    assert!(cd_runner.state().card_face_registry.is_empty());
    cd_runner
        .cast(cd_spell)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(cd_runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "Commander Draft with empty sideboard must not offer Limited basic lands"
    );
}
