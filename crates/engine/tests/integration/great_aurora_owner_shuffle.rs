//! The Great Aurora's owner-routed shuffle and per-player draw counts.

use engine::game::game_object::PhaseOutCause;
use engine::game::merge::MergeSide;
use engine::game::phasing::phase_out_object;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::EffectKind;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn real_card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("integration card fixture"),
    )
}

fn aurora(scenario: &mut GameScenario, extra_mana: &[ManaType]) -> ObjectId {
    scenario.at_phase(Phase::PreCombatMain);
    let spell = real_card(scenario, P0, "The Great Aurora", Zone::Hand);
    scenario.with_mana_pool(
        P0,
        [ManaType::Green; 9]
            .into_iter()
            .chain(extra_mana.iter().copied())
            .map(|color| ManaUnit::new(color, spell, false, vec![]))
            .collect(),
    );
    spell
}

fn assert_finished(state: &GameState) {
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

fn assert_draws(state: &GameState, p0: u32, p1: u32) {
    assert_eq!(state.players[P0.0 as usize].cards_drawn_this_turn, p0);
    assert_eq!(state.players[P1.0 as usize].cards_drawn_this_turn, p1);
}

fn assert_shuffle_before_draw(events: &[GameEvent]) {
    let last_shuffle = events
        .iter()
        .rposition(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
        })
        .expect("shuffle action");
    let first_draw = events
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .expect("card draw");
    assert!(last_shuffle < first_draw);
}

/// CR 608.2e: both hands and all five permanents move before either draw round.
#[test]
fn great_aurora_shuffles_hands_and_permanents_before_drawing() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[]);
    scenario.with_cards_in_hand(P0, &["H0"]);
    scenario.with_cards_in_hand(P1, &["H1", "H2"]);
    for (player, count) in [(P0, 2), (P1, 3)] {
        for _ in 0..count {
            real_card(&mut scenario, player, "Grizzly Bears", Zone::Battlefield);
        }
        scenario.with_library_top(player, &["A", "B", "C", "D", "E"]);
    }

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    outcome.assert_zone(&[spell], Zone::Exile);
    assert!(outcome.state().battlefield.is_empty());
    assert_draws(outcome.state(), 3, 5);
    assert_shuffle_before_draw(outcome.events());
}

/// CR 400.3: Control Magic and the enchanted bear go to different libraries.
#[test]
fn great_aurora_shuffles_stolen_permanents_for_their_owners() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[ManaType::Blue; 4]);
    let magic = real_card(&mut scenario, P0, "Control Magic", Zone::Hand);
    let bear = real_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    runner.cast(magic).target_object(bear).resolve();
    assert_eq!(runner.state().objects[&bear].controller, P0);

    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    for (card, owner) in [(magic, P0), (bear, P1)] {
        assert!(
            outcome.events().iter().any(|event| matches!(event,
                GameEvent::ZoneChanged {
                    object_id, from: Some(Zone::Battlefield), to: Zone::Library, record,
                } if *object_id == card && record.arrival.owner == owner
            )),
            "{card:?} must move to {owner:?}'s library"
        );
    }
    assert_draws(outcome.state(), 1, 1);
}

fn raise_soldiers(runner: &mut GameRunner, raise: ObjectId) -> Vec<ObjectId> {
    let outcome = runner.cast(raise).resolve();
    assert_finished(outcome.state());
    let tokens: Vec<_> = outcome
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &outcome.state().objects[id];
            object.owner == P0 && object.is_token
        })
        .collect();
    assert_eq!(tokens.len(), 2);
    tokens
}

/// CR 108.2b + CR 121.1 + CR 704.5d: both tokens count toward the five draws.
#[test]
fn great_aurora_draws_all_five_real_cards_past_soldier_tokens() {
    for seed in 0..8 {
        let mut scenario = GameScenario::new_n_player(2, seed);
        let spell = aurora(&mut scenario, &[ManaType::White; 2]);
        let raise = real_card(&mut scenario, P0, "Raise the Alarm", Zone::Hand);
        scenario.with_cards_in_hand(P0, &["H1", "H2", "H3"]);
        scenario.with_library_top(P0, &["A", "B"]);
        let mut runner = scenario.build();
        let tokens = raise_soldiers(&mut runner, raise);

        let outcome = runner.cast(spell).decline_optional().resolve();
        assert_finished(outcome.state());
        assert_draws(outcome.state(), 5, 0);
        assert!(tokens
            .iter()
            .all(|id| !outcome.state().objects.contains_key(id)));
        assert!(outcome.state().library_of(P0).is_empty());
    }
}

/// CR 608.2e: Notion Thief leaves before it can replace the first draw.
#[test]
fn great_aurora_shuffles_notion_thief_before_any_draw() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[]);
    real_card(&mut scenario, P1, "Notion Thief", Zone::Battlefield);
    scenario.with_cards_in_hand(P0, &["H1", "H2", "H3"]);
    scenario.with_library_top(P1, &["A", "B", "C", "D"]);
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    assert_draws(outcome.state(), 3, 1);
}

fn commander_choice(state: &GameState, commander: ObjectId) -> bool {
    matches!(
        &state.waiting_for,
        WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::OptionalBranch,
            candidates,
            ..
        } if candidates.iter().any(|candidate| candidate.source_id == commander)
    )
}

/// CR 903.9b + CR 608.2i: the battlefield commander still counts after the
/// choice, as does the other permanent if it is a token.
fn aurora_with_commander(accept: bool, with_token: bool) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    let spell = aurora(&mut scenario, &[]);
    let commander = scenario
        .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .commander()
        .id();
    let token = with_token.then(|| scenario.add_creature(P0, "Soldier", 1, 1).id());
    scenario.with_library_top(P0, &["A", "B", "C"]);
    let mut runner = scenario.build();
    if let Some(token) = token {
        runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;
    }

    let paused = runner.cast(spell).resolve();
    assert!(
        commander_choice(paused.state(), commander),
        "commander shuffle choice"
    );
    assert_draws(paused.state(), 0, 0);
    let mut events = paused.events().to_vec();
    events.extend(
        runner
            .act(GameAction::ChooseReplacement {
                index: usize::from(!accept),
            })
            .unwrap()
            .events,
    );
    while commander_choice(runner.state(), commander) {
        assert_eq!(runner.state().objects[&commander].zone, Zone::Library);
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 1 })
                .unwrap()
                .events,
        );
    }
    while matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        events.extend(
            runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .unwrap()
                .events,
        );
    }

    assert_finished(runner.state());
    assert_eq!(
        runner.state().objects[&commander].zone == Zone::Command,
        accept
    );
    assert_draws(runner.state(), 1 + u32::from(with_token), 0);
    assert_shuffle_before_draw(&events);
    if let Some(token) = token {
        assert!(!runner.state().objects.contains_key(&token));
    }
}

#[test]
fn great_aurora_counts_a_battlefield_commander_redirected_to_command() {
    aurora_with_commander(true, false);
}

#[test]
fn great_aurora_counts_a_battlefield_commander_shuffled_into_the_library() {
    aurora_with_commander(false, false);
}

#[test]
fn great_aurora_counts_a_token_in_a_paused_commander_batch() {
    aurora_with_commander(true, true);
}

/// CR 701.24d: a player with no qualifying objects still shuffles.
#[test]
fn great_aurora_shuffles_for_a_player_with_nothing_to_move() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[]);
    real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    scenario.with_library_top(P1, &["A", "B"]);
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    outcome.assert_zone(&[spell], Zone::Exile);
    assert_eq!(
        outcome.state().players[P1.0 as usize].cards_drawn_this_turn,
        0
    );
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::PlayerPerformedAction {
            player_id: P1,
            action: PlayerActionKind::ShuffledLibrary,
            ..
        }
    )));
}

/// CR 603.10a + CR 603.3: Dour Port-Mage sees the other bear leave and the
/// triggered ability is put on the stack after Aurora resolves.
#[test]
fn great_aurora_triggers_the_departing_port_mage_once() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[]);
    let mage = real_card(&mut scenario, P0, "Dour Port-Mage", Zone::Battlefield);
    real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    scenario.with_library_top(P0, &["A", "B", "C"]);
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    let resolved = outcome.events().iter().position(|event|
        matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell))
        .expect("Aurora resolved");
    let mage_draws: Vec<_> = outcome
        .events()
        .iter()
        .enumerate()
        .filter_map(|(i, event)| {
            matches!(event, GameEvent::EffectResolved {
                kind: EffectKind::Draw, source_id, ..
            } if *source_id == mage)
            .then_some(i)
        })
        .collect();
    assert_eq!(mage_draws.len(), 1);
    assert!(resolved < mage_draws[0]);
    assert_draws(outcome.state(), 3, 0);
}

/// CR 702.26b: the phased-out bear stays and contributes no draw.
#[test]
fn great_aurora_leaves_phased_out_permanents_on_the_battlefield() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[]);
    let hidden = real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let visible = real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    assert_eq!(
        phase_out_object(
            runner.state_mut(),
            hidden,
            PhaseOutCause::Directly,
            &mut vec![]
        ),
        [hidden]
    );
    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    outcome.assert_zone(&[hidden], Zone::Battlefield);
    outcome.assert_zone(&[visible], Zone::Hand);
    assert_draws(outcome.state(), 1, 0);
}

/// CR 702.84a + CR 608.2i: the unearthed creature goes to exile and counts.
#[test]
fn great_aurora_counts_an_unearthed_permanent_sent_to_exile() {
    let mut scenario = GameScenario::new();
    let spell = aurora(&mut scenario, &[ManaType::Red; 2]);
    let hellspark = real_card(&mut scenario, P0, "Hellspark Elemental", Zone::Graveyard);
    scenario.with_library_top(P0, &["A"]);
    let mut runner = scenario.build();
    runner
        .activate(hellspark, 0)
        .resolve()
        .assert_zone(&[hellspark], Zone::Battlefield);

    let outcome = runner.cast(spell).decline_optional().resolve();
    assert_finished(outcome.state());
    outcome.assert_zone(&[hellspark], Zone::Exile);
    assert_draws(outcome.state(), 1, 0);
}

/// CR 108.2b + CR 121.1 + CR 704.5b: Oblation draws two cards past a token,
/// and an opponent with only one card draws it and then loses.
#[test]
fn oblation_draws_past_a_token_and_loses_on_an_empty_draw() {
    for seed in 0..8 {
        for library in [&["A", "B"][..], &["A"][..]] {
            let mut scenario = GameScenario::new_n_player(2, seed);
            scenario.at_phase(Phase::PreCombatMain);
            let spell = real_card(&mut scenario, P0, "Oblation", Zone::Hand);
            let token = scenario.add_creature(P1, "Soldier", 1, 1).id();
            scenario.with_library_top(P1, library);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::White, spell, false, vec![]); 3],
            );
            let mut runner = scenario.build();
            runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;

            let outcome = runner.cast(spell).target_object(token).resolve();
            assert!(outcome.events().iter().any(|event| matches!(event,
                GameEvent::ZoneChanged { object_id, to: Zone::Library, .. } if *object_id == token
            )));
            assert_draws(outcome.state(), 0, library.len() as u32);
            if library.len() == 1 {
                assert!(matches!(
                    outcome.final_waiting_for(),
                    WaitingFor::GameOver { winner: Some(P0) }
                ));
            } else {
                assert_finished(outcome.state());
            }
        }
    }
}

/// CR 903.9b + CR 608.2i: Glimpse counts both the redirected commander and
/// Omniscience, which granted the alternative cost for the cast.
#[test]
fn glimpse_of_tomorrow_reveals_for_a_redirected_commander() {
    assert_glimpse_counts_redirected_commander(P0, 2);
}

/// CR 903.9b + CR 608.2i: Glimpse counts its only departing permanent even
/// when it goes to the command zone. Omniscience belongs to the opponent.
#[test]
fn glimpse_of_tomorrow_counts_its_only_permanent_after_a_commander_redirect() {
    assert_glimpse_counts_redirected_commander(P1, 1);
}

fn assert_glimpse_counts_redirected_commander(omniscience_owner: PlayerId, expected: usize) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_spell_to_hand_from_oracle(
        P0, "Glimpse of Tomorrow", false,
        "Suspend 3—{R}{R}\nShuffle all permanents you own into your library, then reveal that many cards from the top of your library. Put all non-Aura permanent cards revealed this way onto the battlefield, then do the same for Aura cards, then put the rest on the bottom of your library in a random order.",
    ).with_mana_cost(ManaCost::NoCost).id();
    let omniscience = real_card(&mut scenario, P0, "Omniscience", Zone::Battlefield);
    let commander = scenario
        .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .commander()
        .id();
    scenario.with_library_top(P0, &["A", "B", "C"]);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&omniscience)
        .unwrap()
        .owner = omniscience_owner;

    let paused = runner.cast(spell).free_cast().resolve();
    assert!(commander_choice(paused.state(), commander));
    assert!(!paused
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
    let choice = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    let revealed = choice.events.iter().find_map(|event| match event {
        GameEvent::CardsRevealed {
            player: P0,
            card_ids,
            ..
        } => Some(card_ids.len()),
        _ => None,
    });
    assert_eq!(revealed, Some(expected));
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    runner.advance_until_stack_empty();
    assert_finished(runner.state());
}

/// CR 702.52a + CR 702.52b: a token cannot satisfy the dredge threshold or
/// take a real card's place among the five milled cards.
#[test]
fn great_aurora_dredges_only_real_cards() {
    for library in [
        &["A", "B", "C", "D", "E", "F"][..],
        &["A", "B", "C", "D"][..],
    ] {
        let mut scenario = GameScenario::new();
        let spell = aurora(&mut scenario, &[ManaType::White; 2]);
        let raise = real_card(&mut scenario, P0, "Raise the Alarm", Zone::Hand);
        let imp = real_card(&mut scenario, P0, "Stinkweed Imp", Zone::Graveyard);
        scenario.with_library_top(P0, library);
        let mut runner = scenario.build();
        let tokens = raise_soldiers(&mut runner, raise);

        let outcome = runner.cast(spell).decline_optional().resolve();
        if library.len() == 4 {
            assert_finished(outcome.state());
            outcome.assert_zone(&[imp], Zone::Graveyard);
            assert_draws(outcome.state(), 2, 0);
            continue;
        }
        assert!(
            matches!(outcome.final_waiting_for(),
                WaitingFor::ReplacementChoice { player: P0, candidates, .. }
                    if candidates.iter().any(|candidate| candidate.source_id == imp)
            ),
            "the shuffled Soldiers count toward Aurora's draw, offering dredge"
        );
        let pile = runner.state_mut().library_of_mut(P0);
        for token in tokens {
            let position = pile
                .iter()
                .position(|card| *card == token)
                .expect("shuffled token");
            pile.remove(position);
            pile.push_front(token);
        }
        let result = runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap();
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(event, GameEvent::Milled { player_id: P0, .. }))
                .count(),
            5
        );
        assert_eq!(runner.state().objects[&imp].zone, Zone::Hand);
        assert_draws(runner.state(), 1, 0);
        while matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .unwrap();
        }
        assert_finished(runner.state());
    }
}

/// CR 707.2 + CR 121.1: a token with Gandalf's copiable values gives its
/// owner three draws even though the shuffled token cannot be drawn.
#[test]
fn gandalf_token_shuffles_without_blocking_the_three_draws() {
    for seed in 0..8 {
        let mut scenario = GameScenario::new_n_player(2, seed);
        scenario.at_phase(Phase::PreCombatMain);
        let gandalf = real_card(
            &mut scenario,
            P0,
            "Gandalf, Wandering Wizard",
            Zone::Battlefield,
        );
        scenario.with_library_top(P0, &["A", "B", "C"]);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, gandalf, false, vec![]); 6],
        );
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&gandalf)
            .unwrap()
            .is_token = true;
        let index = runner.state().objects[&gandalf]
            .abilities
            .iter()
            .position(|ability| ability.cost.is_some())
            .expect("Gandalf's activation");

        let outcome = runner.activate(gandalf, index).resolve();
        assert_finished(outcome.state());
        assert!(outcome.events().iter().any(|event| matches!(event,
            GameEvent::ZoneChanged { object_id, to: Zone::Library, .. } if *object_id == gandalf
        )));
        assert_draws(outcome.state(), 3, 0);
    }
}

/// CR 702.140c + CR 731.3: two cards merge into one creature, so Mass
/// Polymorph exiles both components and finds one replacement creature.
#[test]
fn mass_polymorph_counts_a_mutated_creature_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = real_card(&mut scenario, P0, "Mass Polymorph", Zone::Hand);
    let gemrazer = real_card(&mut scenario, P0, "Gemrazer", Zone::Hand);
    let bear = real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let bottom = scenario
        .add_creature_to_library_top(P0, "Bottom Bear", 2, 2)
        .id();
    let top = scenario
        .add_creature_to_library_top(P0, "Top Bear", 2, 2)
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::Green; 3]
            .into_iter()
            .chain([ManaType::Blue; 6])
            .map(|color| ManaUnit::new(color, spell, false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    let outcome = runner
        .cast(gemrazer)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(bear)
        .resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::MutateMergeChoice { .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_finished(runner.state());
    assert_eq!(
        runner
            .state()
            .battlefield
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [bear]
    );

    let outcome = runner.cast(spell).resolve();
    assert_finished(outcome.state());
    outcome.assert_zone(&[bear, gemrazer], Zone::Exile);
    outcome.assert_zone(&[top], Zone::Battlefield);
    outcome.assert_zone(&[bottom], Zone::Library);
}

/// CR 608.2e: every player shuffles before anyone draws.
#[test]
fn three_players_draw_their_local_zero_two_four_moved_counts() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let great_aurora = scenario.add_real_card(
        P0,
        "The Great Aurora",
        Zone::Hand,
        shared_card_db().expect("integration card fixture"),
    );
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 9],
    );
    for (player, hand_count) in [(P0, 0), (P1, 2), (P2, 4)] {
        for card in 0..hand_count {
            scenario.add_card_to_hand(player, &format!("P{} hand {card}", player.0));
        }
        for card in 0..10 {
            scenario.add_card_to_library_top(player, &format!("P{} library {card}", player.0));
        }
    }

    let mut runner = scenario.build();
    let outcome = runner.cast(great_aurora).decline_optional().resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
    outcome.assert_zone(&[great_aurora], Zone::Exile);

    for (player, expected_draws) in [(P0, 0), (P1, 2), (P2, 4)] {
        assert_eq!(
            outcome.state().players[player.0 as usize].cards_drawn_this_turn,
            expected_draws,
            "P{} must draw exactly the number of cards they moved",
            player.0
        );
        assert!(
            outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } if *player_id == player
            )),
            "P{} must shuffle their own library",
            player.0
        );
    }

    let last_shuffle = outcome
        .events()
        .iter()
        .rposition(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
        })
        .expect("the local shuffle chain emitted shuffle actions");
    let first_draw = outcome
        .events()
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .expect("the local draw emitted card-draw events");
    assert!(
        last_shuffle < first_draw,
        "the last shuffle must precede the first draw"
    );
}
