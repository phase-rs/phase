use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const MOG: &str = "Lifelink\nDance — At the beginning of your end step, each player may discard a card. Each player who discarded a card this way draws a card. If a creature card was discarded this way, you create a 1/2 white Moogle creature token with lifelink. Then if a noncreature card was discarded this way, put a +1/+1 counter on each Moogle you control.";
const ROOTWALLA: &str = "{1}{G}: This creature gets +2/+2 until end of turn. Activate only once each turn.\nMadness {0} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";

fn discard(
    runner: &mut GameRunner,
    player: PlayerId,
    offered: ObjectId,
    accept: bool,
) -> Vec<GameEvent> {
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::DiscardChoice {
            player: chooser, cards, count: 1, up_to: true, ..
        } if *chooser == player && cards == &[offered]),
        "expected an optional discard by {player:?}, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: accept.then_some(offered).into_iter().collect(),
        })
        .expect("answer the printed discard")
        .events
}

#[test]
fn relative_discard_this_way_drives_mog_draw_and_both_riders() {
    for (discard_land, discard_creature, duplicate) in [
        (true, true, None),
        (true, false, None),
        (false, true, None),
        (false, false, None),
        (true, true, Some(CoreType::Land)),
        (true, true, Some(CoreType::Creature)),
    ] {
        let mut scenario = GameScenario::new_n_player(4, 42);
        scenario.at_phase(Phase::PostCombatMain);
        let mog = scenario
            .add_creature(P0, "Mog, Moogle Warrior", 1, 2)
            .with_subtypes(vec!["Moogle", "Warrior"])
            .from_oracle_text_with_keywords(&["Lifelink"], MOG)
            .id();
        let land = scenario.add_land_to_hand(P0, "Forest").id();
        let rootwalla = scenario
            .add_creature_to_hand(P1, "Basking Rootwalla", 1, 1)
            .with_subtypes(vec!["Lizard"])
            .from_oracle_text_with_keywords(&["Madness"], ROOTWALLA)
            .id();
        let extra = if duplicate == Some(CoreType::Land) {
            scenario.add_land_to_hand(P2, "Swamp").id()
        } else {
            scenario
                .add_creature_to_hand(P2, "Grizzly Bears", 2, 2)
                .id()
        };
        // Draw the opposite types to the discards. A draw cannot supply either rider.
        let p0_draw = scenario
            .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
            .id();
        let p1_draw = scenario.add_land_to_library_top(P1, "Island").id();
        let p2_library = scenario.add_land_to_library_top(P2, "Plains").id();
        let p3_library = scenario.add_land_to_library_top(P3, "Mountain").id();
        let mut runner = scenario.build();

        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, mog);
        runner.resolve_top();

        let first = discard(&mut runner, P0, land, discard_land);
        assert_eq!(runner.state().objects[&land].zone, Zone::Hand);
        assert!(!first
            .iter()
            .any(|event| matches!(event, GameEvent::Discarded { .. })));
        let second = discard(&mut runner, P1, rootwalla, discard_creature);
        assert_eq!(runner.state().objects[&rootwalla].zone, Zone::Hand);
        assert!(!second
            .iter()
            .any(|event| matches!(event, GameEvent::Discarded { .. })));
        let events = discard(&mut runner, P2, extra, duplicate.is_some());

        let actual_discards: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::Discarded {
                    player_id,
                    object_id,
                    source_id: Some(source),
                } if *source == mog => Some((*player_id, *object_id)),
                _ => None,
            })
            .collect();
        let expected_discards: Vec<_> = [
            (discard_land, P0, land),
            (discard_creature, P1, rootwalla),
            (duplicate.is_some(), P2, extra),
        ]
        .into_iter()
        .filter_map(|(did_discard, player, card)| did_discard.then_some((player, card)))
        .collect();
        assert_eq!(actual_discards, expected_discards);
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::Discard,
                ..
            }
        )));
        assert!(!runner
            .state()
            .player_actions_this_turn
            .iter()
            .any(|(_, action)| { *action == PlayerActionKind::Discard }));
        for (card, zone) in [
            (
                land,
                if discard_land {
                    Zone::Graveyard
                } else {
                    Zone::Hand
                },
            ),
            (
                rootwalla,
                if discard_creature {
                    Zone::Exile
                } else {
                    Zone::Hand
                },
            ),
            (
                p0_draw,
                if discard_land {
                    Zone::Hand
                } else {
                    Zone::Library
                },
            ),
            (
                p1_draw,
                if discard_creature {
                    Zone::Hand
                } else {
                    Zone::Library
                },
            ),
            (
                extra,
                if duplicate.is_some() {
                    Zone::Graveyard
                } else {
                    Zone::Hand
                },
            ),
            (
                p2_library,
                if duplicate.is_some() {
                    Zone::Hand
                } else {
                    Zone::Library
                },
            ),
            (p3_library, Zone::Library),
        ] {
            assert_eq!(runner.state().objects[&card].zone, zone, "{card:?}");
        }

        let counter = |card: ObjectId| {
            runner.state().objects[&card]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        };
        let moogles: Vec<_> = runner
            .state()
            .objects
            .iter()
            .filter(|(_, object)| {
                object.zone == Zone::Battlefield
                    && object.is_token
                    && object.owner == P0
                    && object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Moogle")
            })
            .collect();
        assert_eq!(moogles.len(), usize::from(discard_creature));
        assert_eq!(counter(mog), u32::from(discard_land));
        for (&id, token) in moogles {
            assert!(token.keywords.contains(&Keyword::Lifelink));
            assert_eq!(counter(id), u32::from(discard_land));
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        // The independent Madness trigger may now be on the stack. Mog has finished.
        assert!(runner
            .state()
            .stack
            .iter()
            .all(|entry| entry.source_id == rootwalla));
    }
}

/// Altar of the Brood: "Whenever another permanent you control enters, each
/// opponent mills a card." CR 101.4: each player chooses before any chosen card
/// is discarded, so the last answer finishes the discard batch. CR 608.2c: Mog's
/// later instructions run after it, so the Moogle token is created by that
/// answer's continuation. CR 111.1 + CR 603.6a: the token entering is a
/// permanent entering; P0's Altar triggers for it exactly once (CR 603.2c), and
/// P1's Altar does not (the Moogle is not a permanent P1 controls).
#[test]
fn relative_discard_this_way_mog_moogle_from_the_last_answer_triggers_altar_once() {
    let db = crate::support::shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let mog = scenario
        .add_creature(P0, "Mog, Moogle Warrior", 1, 2)
        .with_subtypes(vec!["Moogle", "Warrior"])
        .from_oracle_text_with_keywords(&["Lifelink"], MOG)
        .id();
    let p0_altar = scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db);
    let p1_altar = scenario.add_real_card(P1, "Altar of the Brood", Zone::Battlefield, db);
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let forest = scenario.add_land_to_hand(P1, "Forest").id();
    scenario.add_land_to_library_top(P0, "Plains");
    for _ in 0..3 {
        scenario.add_land_to_library_top(P1, "Island");
    }
    let mut runner = scenario.build();

    runner.advance_to_end_step();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, mog);
    runner.resolve_top();

    discard(&mut runner, P0, bears, true);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    // The last scoped answer: P1 declines, and the batch completes.
    discard(&mut runner, P1, forest, false);

    let state = runner.state();
    assert_eq!(
        state.objects[&bears].zone,
        Zone::Graveyard,
        "reach: the creature card was discarded"
    );
    let moogles: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token
                && object.controller == P0
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Moogle")
        })
        .collect();
    assert_eq!(moogles.len(), 1, "reach: the Moogle was created");
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    let triggers_from = |source: ObjectId| {
        state
            .stack
            .iter()
            .filter(|entry| entry.source_id == source)
            .count()
    };
    // The discriminating assertion.
    assert_eq!(
        triggers_from(p0_altar),
        1,
        "CR 603.6a + CR 603.2c: the Moogle's entry triggers P0's Altar once; stack = {:?}",
        state.stack
    );
    assert_eq!(triggers_from(p1_altar), 0, "the Moogle is not P1's");
    assert_eq!(state.stack.len(), 1, "Mog has finished; only Altar waits");

    let p1_library = |runner: &GameRunner| {
        runner
            .state()
            .players
            .iter()
            .find(|player| player.id == P1)
            .expect("P1 exists")
            .library
            .len()
    };
    let before = p1_library(&runner);
    runner.resolve_top();
    assert_eq!(p1_library(&runner), before - 1, "P1 milled a card");
    assert!(runner.state().stack.is_empty());
}

#[test]
fn relative_discard_this_way_mog_counts_hidden_redirect_without_a_type_rider() {
    mog_with_library_of_leng(false);
}

#[test]
fn relative_discard_this_way_mog_counts_courser_revealed_redirect_as_creature() {
    mog_with_library_of_leng(true);
}

fn mog_with_library_of_leng(with_courser: bool) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PostCombatMain);
    let mog = scenario
        .add_creature(P0, "Mog, Moogle Warrior", 1, 2)
        .with_subtypes(vec!["Moogle", "Warrior"])
        .from_oracle_text_with_keywords(&["Lifelink"], MOG)
        .id();
    scenario.add_artifact_from_oracle(
        P0,
        "Library of Leng",
        "You have no maximum hand size.\nIf an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.",
    );
    if with_courser {
        let db = crate::support::shared_card_db().expect("integration card database");
        scenario.add_real_card(P0, "Courser of Kruphix", Zone::Battlefield, db);
    }
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_end_step();
    assert_eq!(runner.state().stack[0].source_id, mog);
    runner.resolve_top();
    discard(&mut runner, P0, bears, true);

    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Library of Leng to offer the hidden redirect, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let index = candidates
        .iter()
        .position(|candidate| candidate.description != "Decline")
        .unwrap();
    let result = runner.act(GameAction::ChooseReplacement { index }).unwrap();
    assert!(!result.events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Hand),
            to: Zone::Graveyard,
            ..
        } if *object_id == bears
    )));
    assert!(result.events.iter().any(|event| matches!(
        event, GameEvent::CardDrawn { player_id: P0, object_id, .. } if *object_id == bears
    )));
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    // CR 701.9c + CR 401.5: Courser reveals the discarded creature at placement.
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.is_token && object.zone == Zone::Battlefield)
            .count(),
        usize::from(with_courser),
    );
    assert!(runner.state().objects[&mog]
        .counters(Reader::Outside)
        .is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn relative_discard_this_way_mog_keeps_its_receipt_across_chains_discard_choice() {
    let db = crate::support::shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let mog = scenario
        .add_creature(P0, "Mog, Moogle Warrior", 1, 2)
        .with_subtypes(vec!["Moogle", "Warrior"])
        .from_oracle_text_with_keywords(&["Lifelink"], MOG)
        .id();
    let chains = scenario.add_real_card(P0, "Chains of Mephistopheles", Zone::Battlefield, db);
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let island = scenario.add_land_to_hand(P0, "Island").id();
    let drawn = scenario.add_land_to_library_top(P0, "Plains").id();

    let mut runner = scenario.build();
    runner.advance_to_end_step();
    assert_eq!(runner.state().stack[0].source_id, mog);
    runner.resolve_top();

    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::DiscardChoice { player: P0, cards, count: 1, up_to: true, .. }
            if cards.len() == 3 && cards.contains(&bears)
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .unwrap();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Library);
    // CR 121.6b + CR 614.6: Chains replaces Mog's draw and asks for its own discard.
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DiscardChoice { player: P0, cards, count: 1, up_to: false, .. }
                if cards.len() == 2 && cards.contains(&forest) && cards.contains(&island)
        ),
        "expected Chains' discard, got {:?}",
        runner.state().waiting_for
    );

    // The parent receipt must survive an authoritative save during the child prompt.
    let saved = serde_json::to_string(runner.state()).unwrap();
    *runner.state_mut() = serde_json::from_str(&saved).unwrap();
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .unwrap();
    assert!(result.events.iter().any(|event| matches!(
        event, GameEvent::Discarded { object_id, source_id: Some(source), .. }
            if *object_id == forest && *source == chains
    )));
    assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    // CR 608.2c: Mog's riders refer to Mog's discard, whose only card was a creature.
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| {
                object.is_token
                    && object.zone == Zone::Battlefield
                    && object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Moogle")
            })
            .count(),
        1
    );
    assert!(runner.state().objects[&mog]
        .counters(Reader::Outside)
        .is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn relative_discard_this_way_mog_keeps_its_receipt_across_words_of_waste() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let mog = scenario
        .add_creature(P0, "Mog, Moogle Warrior", 1, 2)
        .with_subtypes(vec!["Moogle", "Warrior"])
        .from_oracle_text_with_keywords(&["Lifelink"], MOG)
        .id();
    let words = scenario.add_enchantment_from_oracle(
        P0,
        "Words of Waste",
        "{1}: The next time you would draw a card this turn, each opponent discards a card instead.",
    ).id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let forest = scenario.add_land_to_hand(P1, "Forest").id();
    let island = scenario.add_land_to_hand(P1, "Island").id();
    let top = scenario.add_land_to_library_top(P0, "Plains").id();
    let mut runner = scenario.build();
    let index = engine::game::casting::activated_ability_definitions(runner.state(), words)
        .into_iter()
        .next()
        .unwrap()
        .0;
    runner.activate(words, index).resolve();
    runner.advance_to_end_step();
    assert_eq!(runner.state().stack[0].source_id, mog);
    runner.resolve_top();

    discard(&mut runner, P0, bears, true);
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::DiscardChoice { player: P1, up_to: true, source_id, .. }
            if *source_id == mog
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .unwrap();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    // CR 121.6b + CR 614.6: the replacement owns a separate discard instruction.
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DiscardChoice {
                player: P1, count: 1, up_to: false, source_id, cards, ..
            } if *source_id == words && cards.len() == 2 && cards.contains(&forest) && cards.contains(&island)
        ),
        "expected Words of Waste's discard, got {:?}",
        runner.state().waiting_for
    );

    let saved = serde_json::to_string(runner.state()).unwrap();
    *runner.state_mut() = serde_json::from_str(&saved).unwrap();
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&top].zone, Zone::Library);
    // CR 608.2c: Mog sees Grizzly Bears, and neither rider reads the Forest.
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| {
                object.is_token
                    && object.zone == Zone::Battlefield
                    && object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Moogle")
            })
            .count(),
        1
    );
    assert!(runner.state().objects[&mog]
        .counters(Reader::Outside)
        .is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
