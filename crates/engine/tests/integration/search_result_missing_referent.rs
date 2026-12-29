use engine::game::effects::search_library::is_zone_choice;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::game::zones::create_object;
use engine::types::ability::{EffectKind, SearchSelectionConstraint, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId, TrackedSetId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const INVENTOR: &str = "Vigilance\nWhen this creature enters, you may search your library for an artifact card, reveal it, then shuffle. Put that card into your hand if you control an Assassin. Otherwise, put that card on top of your library.";
const VERDANT: &str = "Search your library for a basic land card and put it onto the battlefield tapped. Search your library and graveyard for a card named Nissa, Nature's Artisan, reveal it, put it into your hand, then shuffle.";
const BRIBERY: &str = "Search target opponent's library for a creature card and put that card onto the battlefield under your control. Then that player shuffles.";
const ORESKOS: &str = "When this creature enters, search your library for up to X Plains cards, where X is the number of players who control more lands than you. Reveal those cards, put them into your hand, then shuffle.";
const PRISMATIC: &str = "Vivid — When this enchantment enters, search your library for up to X basic land cards, where X is the number of colors among permanents you control. Reveal those cards, put them into your hand, then shuffle.\nYou may play an additional land on each of your turns.";
const HELLKITE: &str = "Flying\nWhen this creature enters, destroy target nonbasic land an opponent controls. Its controller searches their library for a basic land card, puts it onto the battlefield tapped with a stun counter on it, then shuffles. (If a permanent with a stun counter would become untapped, remove one from it instead.)";
const ANNEX: &str = "Enchant land (Target a land as you cast this. This card enters attached to that land.)\nYou control enchanted land.";
const P2: PlayerId = PlayerId(2);

fn add_hellkite(scenario: &mut GameScenario) -> ObjectId {
    // A forced target would bypass TriggerTargetSelection.
    scenario.add_land(P1, "Terramorphic Expanse");
    scenario
        .add_creature_to_hand_from_oracle(P0, "Magmatic Hellkite", 4, 4, HELLKITE)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn attach_annex(runner: &mut GameRunner, aura: ObjectId, land: ObjectId) {
    let state = runner.state_mut();
    state.objects.get_mut(&aura).unwrap().attached_to = Some(AttachTarget::Object(land));
    state.objects.get_mut(&land).unwrap().attachments.push(aura);
    state.layers_dirty.mark_full();
    engine::game::layers::flush_layers(state);
}

fn announce_hellkite_target(runner: &mut GameRunner, source: ObjectId, land: ObjectId) {
    runner.cast(source).commit();
    pass_hellkite_priority(runner);
    assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Hellkite needs an announced target: {:?}",
            runner.state().waiting_for
        );
    };
    let [slot] = target_slots.as_slice() else {
        panic!("Hellkite announces exactly one target");
    };
    let target = TargetRef::Object(land);
    assert!(slot.legal_targets.contains(&target));
    assert!(slot.legal_targets.len() > 1);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target.clone()),
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    let ability = runner
        .state()
        .stack
        .last()
        .and_then(|entry| entry.ability())
        .unwrap();
    assert_eq!(ability.targets.as_slice(), [target]);
}

fn pass_hellkite_priority(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..runner.state().players.len() {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    events
}

fn assert_hellkite_search(runner: &GameRunner, candidate: ObjectId) {
    let WaitingFor::SearchChoice {
        player: P2,
        library_owner: Some(P2),
        cards,
        count: 1,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the land's controller searches their library: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.as_slice(), [candidate]);
}

fn hellkite_library_actions(events: &[GameEvent]) -> Vec<(usize, PlayerId, PlayerActionKind)> {
    events.iter().enumerate().filter_map(|(index, event)| match event {
        GameEvent::PlayerPerformedAction {
            player_id,
            action: action @ (PlayerActionKind::SearchedLibrary | PlayerActionKind::ShuffledLibrary),
            ..
        } => Some((index, *player_id, *action)),
        _ => None,
    }).collect()
}

#[test]
fn hellkite_delivers_the_land_controllers_find_once_and_shuffles_after_delivery() {
    for choose in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 241);
        scenario.at_phase(Phase::PreCombatMain);
        let source = add_hellkite(&mut scenario);
        let victim = scenario
            .add_land_from_oracle(P1, "Darksteel Citadel", "Indestructible\n{T}: Add {C}.")
            .id();
        let annex = scenario
            .add_enchantment_from_oracle(P2, "Annex", ANNEX)
            .with_subtypes(vec!["Aura"])
            .id();
        let found = scenario.add_basic_land(P2, ManaColor::Green);
        let other = scenario.add_basic_land(P1, ManaColor::Blue);
        let mut runner = scenario.build();
        move_test_basics_to_library(&mut runner, &[found, other]);
        attach_annex(&mut runner, annex, victim);
        assert_eq!(runner.state().objects[&victim].owner, P1);
        assert_eq!(runner.state().objects[&victim].controller, P2);
        announce_hellkite_target(&mut runner, source, victim);
        let mut events = pass_hellkite_priority(&mut runner);
        assert_hellkite_search(&runner, found);
        let choice_start = events.len();
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: if choose { vec![found] } else { vec![] },
                })
                .unwrap()
                .events,
        );
        assert_complete(&runner);
        assert!(runner.state().pending_library_search_delivery.is_none());
        assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
        let actions = hellkite_library_actions(&events);
        let [(_, P2, PlayerActionKind::SearchedLibrary), (shuffle, P2, PlayerActionKind::ShuffledLibrary)] =
            actions.as_slice()
        else {
            panic!("only P2 searches and then shuffles: {actions:?}");
        };
        let deliveries: Vec<_> = events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Battlefield,
                    ..
                } => Some((index, *object_id)),
                _ => None,
            })
            .collect();
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
        if choose {
            let [(arrival, delivered)] = deliveries.as_slice() else {
                panic!("expected exactly one delivery: {deliveries:?}");
            };
            assert_eq!(*delivered, found);
            assert!(*arrival < *shuffle);
            let card = &runner.state().objects[&found];
            // CR 110.2a: The player instructed to put the land onto the battlefield controls it.
            assert_eq!(card.controller, P2);
            assert_eq!(
                (
                    card.tapped,
                    card.counters(Reader::Outside)
                        .get(&CounterType::Stun)
                        .copied()
                ),
                (true, Some(1)),
                "tapped entry and exactly one stun counter",
            );
            assert_eq!(events[choice_start..*shuffle].iter().filter(|event| matches!(
                event,
                GameEvent::EffectResolved { kind: EffectKind::ChangeZone, source_id, .. } if *source_id == source
            )).count(), 1);
        } else {
            assert!(deliveries.is_empty());
            assert_eq!(runner.state().objects[&found].zone, Zone::Library);
        }
    }
}

#[test]
fn hellkite_shuffles_the_land_controllers_library_after_empty_or_prohibited_search() {
    for prohibited in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 242);
        scenario.at_phase(Phase::PreCombatMain);
        let source = add_hellkite(&mut scenario);
        let victim = scenario
            .add_land_from_oracle(P2, "Darksteel Citadel", "Indestructible\n{T}: Add {C}.")
            .id();
        let other = scenario.add_basic_land(P1, ManaColor::Blue);
        let mut p2_library = vec![
            scenario.add_land_to_library_top(P2, "Evolving Wilds").id(),
            scenario
                .add_land_to_library_top(P2, "Terramorphic Expanse")
                .id(),
        ];
        let candidate = prohibited.then(|| {
            scenario.add_artifact_from_oracle(
                P0,
                "Mindlock Orb",
                "Players can't search libraries.",
            );
            scenario.add_basic_land(P2, ManaColor::Green)
        });
        let mut runner = scenario.build();
        move_test_basics_to_library(&mut runner, &[other]);
        if let Some(candidate) = candidate {
            move_test_basics_to_library(&mut runner, &[candidate]);
            p2_library.push(candidate);
        }
        announce_hellkite_target(&mut runner, source, victim);
        let events = pass_hellkite_priority(&mut runner);
        assert_complete(&runner);
        assert!(runner.state().pending_library_search_delivery.is_none());
        assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
        assert!(p2_library
            .iter()
            .all(|card| runner.state().library_of(P2).contains(card)));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                from: Some(Zone::Library),
                ..
            }
        )));
        assert!(events.iter().any(|event| matches!(event,
            GameEvent::EffectResolved { kind: EffectKind::SearchLibrary, source_id, .. } if *source_id == source
        )));
        let actions: Vec<_> = hellkite_library_actions(&events)
            .into_iter()
            .map(|(_, player, action)| (player, action))
            .collect();
        let mut expected = Vec::new();
        if !prohibited {
            expected.push((P2, PlayerActionKind::SearchedLibrary));
        }
        expected.push((P2, PlayerActionKind::ShuffledLibrary));
        assert_eq!(actions, expected);
    }
}

#[test]
fn hellkite_uses_the_destroyed_lands_controller_and_skips_an_illegal_target() {
    for illegal in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 243);
        scenario.at_phase(Phase::PreCombatMain);
        let source = add_hellkite(&mut scenario);
        let victim = scenario.add_land_from_oracle(P1, "Evolving Wilds", "{T}, Sacrifice this land: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.").id();
        let annex = scenario
            .add_enchantment_from_oracle(P2, "Annex", ANNEX)
            .with_subtypes(vec!["Aura"])
            .id();
        let response = illegal.then(|| {
            scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Boomerang",
                    true,
                    "Return target permanent to its owner's hand.",
                )
                .with_mana_cost(ManaCost::zero())
                .id()
        });
        let mut runner = scenario.build();
        attach_annex(&mut runner, annex, victim);
        assert_eq!(runner.state().objects[&victim].controller, P2);
        announce_hellkite_target(&mut runner, source, victim);
        if let Some(response) = response {
            runner.cast(response).target_object(victim).commit();
            assert_eq!(runner.state().stack.len(), 2);
            pass_hellkite_priority(&mut runner);
            assert_eq!(runner.state().objects[&victim].zone, Zone::Hand);
            assert_eq!(runner.state().stack.len(), 1);
        }
        let events = pass_hellkite_priority(&mut runner);
        assert_complete(&runner);
        let actions = hellkite_library_actions(&events);
        if illegal {
            assert!(actions.is_empty());
            assert!(!events.iter().any(|event| matches!(event,
                GameEvent::EffectResolved { kind: EffectKind::SearchLibrary | EffectKind::ChangeZone, source_id, .. } if *source_id == source
            )));
        } else {
            assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
            assert!(runner.state().graveyard_of(P1).contains(&victim));
            let departure = events.iter().position(|event| matches!(event,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Graveyard, .. } if *object_id == victim
            )).expect("targeted land was destroyed");
            let [(search, P2, PlayerActionKind::SearchedLibrary), (shuffle, P2, PlayerActionKind::ShuffledLibrary)] =
                actions.as_slice()
            else {
                panic!("the departed land's controller searches and shuffles: {actions:?}");
            };
            assert!(departure < *search && search < shuffle);
        }
    }
}

#[test]
fn hellkite_empty_search_does_not_deliver_the_colossus_that_replaced_its_destruction() {
    let mut scenario = GameScenario::new_n_player(3, 244);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let source = add_hellkite(&mut scenario);
    scenario.add_creature_from_oracle(P2, "Ashaya, Soul of the Wild", 0, 0,
        "Ashaya's power and toughness are each equal to the number of lands you control.\nNontoken creatures you control are Forest lands in addition to their other types. (They're still affected by summoning sickness.)");
    let colossus = scenario.add_creature(P2, "Darksteel Colossus", 11, 11)
        .from_oracle_text_with_keywords(&["Trample", "Indestructible"],
        "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)\nIndestructible (Damage and effects that say \"destroy\" don't destroy this creature.)\nIf Darksteel Colossus would be put into a graveyard from anywhere, reveal Darksteel Colossus and shuffle it into its owner's library instead.").id();
    let spear = scenario.add_artifact_from_oracle(P0, "Shadowspear",
        "Equipped creature gets +1/+1 and has trample and lifelink.\n{1}: Permanents your opponents control lose hexproof and indestructible until end of turn.\nEquip {2}").id();
    let mut runner = scenario.build();
    assert!(runner.state().objects[&colossus].has_keyword(&Keyword::Indestructible));
    runner.activate(spear, 0).resolve();
    assert_complete(&runner);
    assert!(!runner.state().objects[&colossus].has_keyword(&Keyword::Indestructible));
    assert!(runner.state().objects[&colossus]
        .card_types
        .core_types
        .contains(&CoreType::Land));
    announce_hellkite_target(&mut runner, source, colossus);
    let events = pass_hellkite_priority(&mut runner);
    assert_complete(&runner);
    let replacement = events.iter().position(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Library, .. } if *object_id == colossus
    )).expect("Colossus replaces its destruction by moving to its owner's library");
    let actions = hellkite_library_actions(&events);
    let search = actions
        .iter()
        .position(|&(_, player, action)| {
            player == P2 && action == PlayerActionKind::SearchedLibrary
        })
        .expect("P2 searches after Colossus enters the library");
    let (search_event, _, _) = actions[search];
    assert!(replacement < search_event);
    assert!(
        runner.state().library_of(P2).contains(&colossus),
        "the empty search must leave the unselected Colossus in P2's library",
    );
    assert!(matches!(
        &actions[search + 1..],
        [(_, P2, PlayerActionKind::ShuffledLibrary)]
    ));
    assert!(!events.iter().any(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Battlefield, .. } if *object_id == colossus
    )));
}

#[test]
fn oreskos_explorer_delivers_selected_plains_once() {
    for (response, cap, pick) in [(true, 2, 2), (false, 1, 0), (false, 0, 0)] {
        let mut scenario = GameScenario::new_n_player(4, 217);
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_creature_to_hand_from_oracle(P0, "Oreskos Explorer", 2, 2, ORESKOS)
            .with_mana_cost(ManaCost::zero())
            .id();
        let opposing_land = (cap != 0).then(|| scenario.add_basic_land(P1, ManaColor::Blue));
        let response = response.then(|| {
            for (player, lands) in [(PlayerId(2), 2), (PlayerId(3), 3)] {
                for _ in 0..lands {
                    scenario.add_basic_land(player, ManaColor::Blue);
                }
            }
            let spell = scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Boomerang",
                    true,
                    "Return target permanent to its owner's hand.",
                )
                .with_mana_cost(ManaCost::zero())
                .id();
            (
                spell,
                opposing_land.expect("Boomerang has an opposing land"),
            )
        });
        let nonbasic = scenario
            .add_land_to_library_top(P0, "Nonbasic Plains")
            .with_subtypes(vec!["Plains", "Island"])
            .id();
        let cover = scenario
            .add_land_to_library_top(P0, "Island cover")
            .with_subtypes(vec!["Island"])
            .id();
        let plains = [
            scenario.add_basic_land(P0, ManaColor::White),
            scenario.add_basic_land(P0, ManaColor::White),
        ];
        let mut runner = scenario.build();
        move_test_basics_to_library(&mut runner, &plains);
        let candidates = [nonbasic, plains[0], plains[1]];
        let events = finish_plural_search(&mut runner, source, response, cap, &candidates, pick);
        assert_selected_delivery(&runner, source, &events, &candidates[..pick]);
        for card in &candidates[pick..] {
            assert_eq!(runner.state().objects[card].zone, Zone::Library);
        }
        assert_eq!(runner.state().objects[&cover].zone, Zone::Library);
    }
}

#[test]
fn prismatic_undercurrents_delivers_selected_basics_once() {
    for (respond, have_basics, pick) in [(true, true, 2), (false, true, 0), (false, false, 0)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_enchantment_to_hand_from_oracle(P0, "Prismatic Undercurrents", PRISMATIC)
            .with_mana_cost(ManaCost::zero())
            .with_color(vec![ManaColor::Green])
            .id();
        scenario
            .add_creature(P0, "White and blue permanent", 1, 1)
            .with_color(vec![ManaColor::White, ManaColor::Blue]);
        scenario
            .add_creature(P0, "Second blue permanent", 1, 1)
            .with_color(vec![ManaColor::Blue]);
        scenario.add_basic_land(P0, ManaColor::Red);
        let response = respond.then(|| {
            let red = scenario
                .add_creature(P0, "Unique red permanent", 1, 1)
                .with_color(vec![ManaColor::Red])
                .id();
            let unsummon = scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Unsummon",
                    true,
                    "Return target creature to its owner's hand.",
                )
                .with_mana_cost(ManaCost::zero())
                .id();
            (unsummon, red)
        });
        let nonbasic = scenario
            .add_land_to_library_top(P0, "Nonbasic Plains")
            .with_subtypes(vec!["Plains", "Island"])
            .id();
        let basics = if have_basics {
            [
                ManaColor::White,
                ManaColor::Blue,
                ManaColor::Red,
                ManaColor::Green,
            ]
            .map(|color| scenario.add_basic_land(P0, color))
            .to_vec()
        } else {
            Vec::new()
        };
        let mut runner = scenario.build();
        move_test_basics_to_library(&mut runner, &basics);
        let events = finish_plural_search(&mut runner, source, response, 3, &basics, pick);
        assert_selected_delivery(&runner, source, &events, &basics[..pick]);
        for card in &basics[pick..] {
            assert_eq!(runner.state().objects[card].zone, Zone::Library);
        }
        assert_eq!(runner.state().objects[&nonbasic].zone, Zone::Library);
    }
}

fn move_test_basics_to_library(runner: &mut GameRunner, cards: &[ObjectId]) {
    for card in cards {
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::pregame(*card, Zone::Library),
            &mut Vec::new(),
        ));
    }
}

fn finish_plural_search(
    runner: &mut GameRunner,
    source: ObjectId,
    response: Option<(ObjectId, ObjectId)>,
    cap: usize,
    candidates: &[ObjectId],
    pick: usize,
) -> Vec<GameEvent> {
    runner.cast(source).commit();
    let player_count = runner.state().players.len();
    for _ in 0..player_count {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1, "the ETB is on the stack");
    if let Some((spell, target)) = response {
        runner.cast(spell).target_object(target).commit();
        assert_eq!(runner.state().stack.len(), 2);
        for _ in 0..player_count {
            runner.act(GameAction::PassPriority).unwrap();
        }
        assert_eq!(runner.state().objects[&target].zone, Zone::Hand);
        assert_eq!(runner.state().stack.len(), 1, "the response leaves the ETB");
    }
    let mut events = Vec::new();
    for _ in 0..player_count {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    if !candidates.is_empty() {
        let WaitingFor::SearchChoice {
            player,
            library_owner,
            cards,
            count,
            up_to,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("eligible cards must open the search prompt");
        };
        // CR 608.2h: Determine the search cap as the triggered ability resolves.
        assert_eq!(
            (*player, *library_owner, *count, *up_to),
            (P0, Some(P0), cap, true)
        );
        let mut actual = cards.clone();
        actual.sort_unstable();
        let mut expected = candidates.to_vec();
        expected.sort_unstable();
        assert_eq!(actual, expected);
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: candidates[..pick].to_vec(),
                })
                .unwrap()
                .events,
        );
    }
    assert_complete(runner);
    events
}

fn assert_selected_delivery(
    runner: &GameRunner,
    source: ObjectId,
    events: &[GameEvent],
    selected: &[ObjectId],
) {
    let search_actions: Vec<_> = events.iter().enumerate().filter_map(|(index, event)| match event {
        GameEvent::PlayerPerformedAction {
            player_id,
            action: action @ (PlayerActionKind::SearchedLibrary | PlayerActionKind::ShuffledLibrary),
            ..
        } => Some((index, *player_id, action)),
        _ => None,
    }).collect();
    let [(search, P0, PlayerActionKind::SearchedLibrary), (shuffle, P0, PlayerActionKind::ShuffledLibrary)] =
        search_actions.as_slice()
    else {
        panic!("controller must search and then shuffle: {search_actions:?}");
    };
    let reveals: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((index, *player, card_ids)),
            _ => None,
        })
        .collect();
    let deliveries: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Hand,
                ..
            } => Some((index, *object_id)),
            _ => None,
        })
        .collect();
    // CR 608.2c + CR 701.20a–b + CR 701.23a–b + CR 701.24a: Reveal the selected cards, deliver them to hand, then shuffle, including on an empty find.
    assert_eq!(
        deliveries.iter().map(|(_, id)| *id).collect::<Vec<_>>(),
        selected
    );
    if selected.is_empty() {
        assert!(reveals.is_empty());
        return;
    }
    let [(reveal, P0, revealed)] = reveals.as_slice() else {
        panic!("one public reveal: {reveals:?}");
    };
    assert_eq!(revealed.as_slice(), selected);
    assert!(search < reveal);
    for (index, card) in deliveries {
        assert!(reveal < &index && &index < shuffle);
        assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
    }
    assert_eq!(
        events[*reveal + 1..*shuffle].iter().filter(|event| matches!(
            event,
            GameEvent::EffectResolved { kind: EffectKind::ChangeZone, source_id, .. } if *source_id == source
        )).count(),
        1,
        "exactly one delivery dispatch, including any empty repeated attempts",
    );
}

fn assert_complete(runner: &GameRunner) {
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.pending_search_found_batch.is_none());
    assert!(state.active_library_searches.is_empty());
    assert!(state.active_search_decision_controls.is_empty());
}

/// CR 701.23b + CR 608.2c + CR 609.3: An accepted search's empty result
/// supplies no object for either destination. The old set is deliberately
/// injected stored state, not a claim about an earlier printed producer action.
#[test]
fn inventor_empty_and_found_searches_bind_only_the_delivered_artifact() {
    for (candidate, assassin, choose_found) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (true, true, true),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let inventor = scenario
            .add_creature_to_hand_from_oracle(P0, "Loyal Inventor", 2, 3, INVENTOR)
            .with_mana_cost(ManaCost::zero())
            .id();
        if assassin {
            scenario
                .add_creature(P0, "Assassin fixture", 1, 1)
                .with_subtypes(vec!["Assassin"]);
        }
        let cover = scenario.add_land_to_library_top(P0, "Covering Forest").id();
        let mut runner = scenario.build();
        let artifact = create_object(
            runner.state_mut(),
            CardId(99001),
            P0,
            "Lower search candidate".into(),
            Zone::Library,
        );
        if candidate {
            let object = runner.state_mut().objects.get_mut(&artifact).unwrap();
            object.card_types.core_types.push(CoreType::Artifact);
            object.base_card_types = object.card_types.clone();
        }
        assert_eq!(runner.state().players[0].library.front(), Some(&cover));
        assert_ne!(cover, artifact);
        let stale = create_object(
            runner.state_mut(),
            CardId(99002),
            P0,
            "Unrelated earlier result".into(),
            Zone::Exile,
        );
        runner
            .state_mut()
            .tracked_object_sets
            .insert(TrackedSetId(991), vec![stale]);
        runner.state_mut().next_tracked_set_id = 992;
        runner.cast(inventor).commit();
        let mut events = Vec::new();
        // Advance only priority; the optional ETB response must be explicit.
        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        events.extend(
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap()
                .events,
        );
        if candidate {
            let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
                panic!("accepted search must offer the artifact");
            };
            assert_eq!(*player, P0);
            assert_eq!(cards, &vec![artifact]);
            let paused_continuation = runner
                .state()
                .active_ability_continuation()
                .expect("the search parks its printed destination")
                .clone();
            assert_eq!(paused_continuation.chain.source_id, inventor);
            assert!(!runner.state().active_library_searches.is_empty());
            assert!(!runner.state().active_search_decision_controls.is_empty());
            let paused_searches = runner.state().active_library_searches.clone();
            let paused_controls = runner.state().active_search_decision_controls.clone();
            // Exercise the actual paused-search persistence boundary before resume.
            let saved = serde_json::to_string(runner.state()).unwrap();
            runner = GameRunner::from_state(serde_json::from_str(&saved).unwrap());
            let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
                panic!("restored search must preserve the actual prompt");
            };
            assert_eq!(*player, P0);
            assert_eq!(cards, &vec![artifact]);
            assert_eq!(
                runner.state().active_ability_continuation(),
                Some(&paused_continuation)
            );
            assert_eq!(runner.state().active_library_searches, paused_searches);
            assert_eq!(
                runner.state().active_search_decision_controls,
                paused_controls
            );
            assert!(runner.state().pending_search_found_batch.is_none());
            events.extend(
                runner
                    .act(GameAction::SelectCards {
                        cards: if choose_found { vec![artifact] } else { vec![] },
                    })
                    .unwrap()
                    .events,
            );
        } else {
            assert!(!matches!(
                runner.state().waiting_for,
                WaitingFor::SearchChoice { .. }
            ));
        }
        assert_complete(&runner);
        assert_eq!(runner.state().objects[&inventor].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&cover].zone, Zone::Library);
        assert_eq!(
            runner.state().objects[&artifact].zone,
            if choose_found {
                Zone::Hand
            } else {
                Zone::Library
            }
        );
        assert_eq!(runner.state().objects[&stale].zone, Zone::Exile);
        assert_eq!(
            runner.state().tracked_object_sets[&TrackedSetId(991)],
            vec![stale]
        );
        assert_eq!(
            runner.state().players[0]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            if choose_found { vec![artifact] } else { vec![] }
        );
        let set = runner
            .state()
            .chain_tracked_set_id
            .expect("ordinary result binds a fresh set");
        assert_ne!(set, TrackedSetId(991));
        assert_eq!(
            runner.state().tracked_object_sets[&set],
            if choose_found { vec![artifact] } else { vec![] }
        );
        assert!(events.iter().any(|e| matches!(e, GameEvent::EffectResolved { kind: EffectKind::SearchLibrary, source_id, .. } if *source_id == inventor)));
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::PlayerPerformedAction {
                player_id: P0,
                action: PlayerActionKind::SearchedLibrary,
                ..
            }
        )));
        let shuffle = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::PlayerPerformedAction {
                        player_id: P0,
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    }
                )
            })
            .expect("accepted search shuffles");
        let destination = events.iter().position(|e| matches!(e, GameEvent::EffectResolved { kind, source_id, .. } if *source_id == inventor && *kind == if assassin { EffectKind::ChangeZone } else { EffectKind::PutAtLibraryPosition })).expect("the printed destination is reached");
        assert!(shuffle < destination);
        let revealed: Vec<ObjectId> = events
            .iter()
            .filter_map(|e| {
                if let GameEvent::CardsRevealed { card_ids, .. } = e {
                    Some(card_ids.clone())
                } else {
                    None
                }
            })
            .flatten()
            .collect();
        assert_eq!(revealed, if choose_found { vec![artifact] } else { vec![] });
        if choose_found {
            let moved = events.iter().position(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Hand, .. } if *object_id == artifact)).unwrap();
            assert!(shuffle < moved);
        }
    }
}

/// CR 608.2c + CR 701.23a: The second search cannot reuse the first land.
#[test]
fn verdant_crescendo_second_empty_search_preserves_the_first_land() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Verdant Crescendo", false, VERDANT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::pregame(land, Zone::Library),
        &mut Vec::new(),
    ));
    assert_eq!(
        runner.state().players[0]
            .library
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![land]
    );
    assert_eq!(runner.state().objects[&land].zone, Zone::Library);
    for types in [
        &runner.state().objects[&land].card_types,
        &runner.state().objects[&land].base_card_types,
    ] {
        assert!(types.supertypes.contains(&Supertype::Basic));
        assert!(types.core_types.contains(&CoreType::Land));
        assert_eq!(types.subtypes, vec!["Forest"]);
    }
    let outcome = runner.cast(spell).resolve();
    let WaitingFor::SearchChoice {
        player: P0, cards, ..
    } = outcome.final_waiting_for()
    else {
        panic!("first search must prompt");
    };
    assert_eq!(cards, &vec![land]);
    let mut events = outcome.events().to_vec();
    let result = runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .unwrap();
    events.extend(result.events);
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    assert!(runner.state().objects[&land].tapped);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().players[0].hand.is_empty());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::SearchLibrary,
                    source_id,
                    ..
                } if *source_id == spell
            ))
            .count(),
        2
    );
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::ShuffledLibrary,
            ..
        }
    )));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, GameEvent::CardsRevealed { .. })),
        "neither Verdant search has a result it may reveal here: {events:?}"
    );
    assert!(!events.iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Hand, .. } if *object_id == land)));
}

/// CR 608.2c + CR 701.23b: Missing objects do not cancel a named player's shuffle.
#[test]
fn bribery_empty_search_keeps_the_opponents_shuffle() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Bribery", false, BRIBERY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let creature = scenario
        .add_spell_to_library_top(P1, "Opponent creature", false)
        .as_creature()
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_player(P1).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::SearchChoice {
            player: P0,
            library_owner: Some(P1),
            ..
        }
    ));
    let result = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .unwrap();
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Library);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerPerformedAction {
            player_id: P1,
            action: PlayerActionKind::ShuffledLibrary,
            ..
        }
    )));
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::EffectResolved {
            kind: EffectKind::ChangeZone,
            ..
        }
    )));
}

/// CR 800.4a + CR 608.2c: An eliminated zone owner's stale candidates cannot deliver.
#[test]
fn bribery_search_owner_concession_settles_the_spell() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Bribery", false, BRIBERY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let creature = scenario
        .add_spell_to_library_top(P1, "Departing owner's creature", false)
        .as_creature()
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_player(P1).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::SearchChoice {
            player: P0,
            library_owner: Some(P1),
            ..
        }
    ));
    let result = runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&creature].owner, P1);
    assert!(result.events.iter().any(|e| matches!(e,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Exile, record }
            if *object_id == creature && record.owner == P1
    )));
    assert!(!result.events.iter().any(|e| matches!(e,
        GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == creature
    )));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::PlayerEliminated { player_id: P1, .. })));
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::EffectResolved {
            kind: EffectKind::ChangeZone,
            ..
        }
    )));
    assert!(!result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
}

/// CR 701.20a + CR 701.23b: the separate reveal names only selected lands.
#[test]
fn shard_convergence_separate_reveal_binds_the_search_result() {
    for choose_found in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_spell_to_hand_from_oracle(P0, "Shard Convergence", false,
            "Search your library for a Plains card, an Island card, a Swamp card, and a Mountain card. Reveal those cards, put them into your hand, then shuffle.")
            .with_mana_cost(ManaCost::zero()).id();
        let land = scenario.add_basic_land(P0, ManaColor::Blue);
        let cover = scenario
            .add_spell_to_library_top(P0, "Unmatched cover", false)
            .id();
        let mut runner = scenario.build();
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::pregame(land, Zone::Library),
            &mut Vec::new()
        ));
        assert_eq!(runner.state().players[0].library.front(), Some(&cover));
        for types in [
            &runner.state().objects[&land].card_types,
            &runner.state().objects[&land].base_card_types,
        ] {
            assert!(types.supertypes.contains(&Supertype::Basic));
            assert!(types.core_types.contains(&CoreType::Land));
            assert_eq!(types.subtypes, vec!["Island"]);
        }
        let outcome = runner.cast(spell).resolve();
        let WaitingFor::SearchChoice {
            player: P0,
            cards,
            count,
            constraint,
            reveal,
            allows_partial_find,
            ..
        } = outcome.final_waiting_for()
        else {
            panic!("Shard must offer its matching land");
        };
        assert_eq!(cards, &vec![land]);
        assert_eq!(*count, 1, "public count is capped by the sole candidate");
        let SearchSelectionConstraint::MatchEachFilter { filters } = constraint else {
            panic!("Shard retains its per-land-type selection constraint");
        };
        assert_eq!(filters.len(), 4);
        assert!(*reveal);
        assert!(*allows_partial_find);
        let mut events = outcome.events().to_vec();
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: if choose_found { vec![land] } else { vec![] },
                })
                .unwrap()
                .events,
        );
        assert_complete(&runner);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&cover].zone, Zone::Library);
        assert_eq!(
            runner.state().objects[&land].zone,
            if choose_found {
                Zone::Hand
            } else {
                Zone::Library
            }
        );
        assert_eq!(
            runner.state().players[0]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            if choose_found { vec![land] } else { vec![] }
        );
        assert!(events.iter().any(|e| matches!(e, GameEvent::EffectResolved { kind: EffectKind::ChangeZone, source_id, .. } if *source_id == spell)));
        let reveals: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CardsRevealed { card_ids, .. } => Some(card_ids.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reveals,
            if choose_found {
                vec![vec![land]]
            } else {
                vec![]
            }
        );
        let shuffle = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::PlayerPerformedAction {
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    }
                )
            })
            .expect("printed shuffle completes");
        assert!(events.iter().any(|e| matches!(e, GameEvent::EffectResolved { kind: EffectKind::SearchLibrary, source_id, .. } if *source_id == spell)));
        if choose_found {
            let reveal = events
                .iter()
                .position(|e| matches!(e, GameEvent::CardsRevealed { .. }))
                .unwrap();
            let delivery = events.iter().position(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Hand, .. } if *object_id == land)).unwrap();
            assert!(reveal < delivery && delivery < shuffle);
        }
    }
}

/// CR 118.8b + CR 701.59a + CR 701.59c: the public cost selects the search;
/// either alternative reveals its own result before delivery and shuffle.
#[test]
fn analyze_the_pollen_folded_searches_reveal_their_own_result() {
    for pay in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_spell_to_hand_from_oracle(P0, "Analyze the Pollen", false,
            "As an additional cost to cast this spell, you may collect evidence 8. (Exile cards with total mana value 8 or greater from your graveyard.)\nSearch your library for a basic land card. If evidence was collected, instead search your library for a creature or land card. Reveal that card, put it into your hand, then shuffle.")
            .with_mana_cost(ManaCost::zero()).id();
        let evidence = scenario
            .add_spell_to_graveyard(P0, "Evidence value eight", false)
            .with_mana_cost(ManaCost::generic(8))
            .id();
        let creature = scenario
            .add_spell_to_library_top(P0, "Creature alternative", false)
            .as_creature()
            .id();
        let cover = scenario
            .add_spell_to_library_top(P0, "Unmatched cover", false)
            .id();
        let land = scenario.add_basic_land(P0, ManaColor::Green);
        let mut runner = scenario.build();
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::pregame(land, Zone::Library),
            &mut Vec::new()
        ));
        assert_eq!(runner.state().players[0].library.front(), Some(&cover));
        let card_id = runner.state().objects[&spell].card_id;
        let mut events = runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap()
            .events;
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { player: P0, .. }
        ));
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost {
                    index: if pay { 0 } else { 1 },
                })
                .unwrap()
                .events,
        );
        if pay {
            let WaitingFor::CollectEvidenceChoice {
                player: P0,
                minimum_mana_value,
                cards,
                ..
            } = &runner.state().waiting_for
            else {
                panic!("evidence must be charged publicly");
            };
            assert_eq!(*minimum_mana_value, 8);
            assert_eq!(cards, &vec![evidence]);
            events.extend(
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![evidence],
                    })
                    .unwrap()
                    .events,
            );
        }
        assert_eq!(
            runner.state().objects[&evidence].zone,
            if pay { Zone::Exile } else { Zone::Graveyard }
        );
        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        let WaitingFor::SearchChoice {
            player: P0,
            cards,
            reveal,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("the chosen search must prompt");
        };
        assert!(*reveal);
        assert!(cards.contains(&land));
        assert_eq!(cards.contains(&creature), pay);
        assert!(!cards.contains(&cover));
        assert_eq!(cards.len(), if pay { 2 } else { 1 });
        let selected = if pay { creature } else { land };
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: vec![selected],
                })
                .unwrap()
                .events,
        );
        assert_complete(&runner);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&selected].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&cover].zone, Zone::Library);
        assert_eq!(
            runner.state().objects[&if pay { land } else { creature }].zone,
            Zone::Library
        );
        assert_eq!(
            runner.state().players[0]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![selected]
        );
        assert!(events.iter().any(|e| matches!(e, GameEvent::EffectResolved { kind: EffectKind::SearchLibrary, source_id, .. } if *source_id == spell)));
        assert!(events.iter().any(|e| matches!(e, GameEvent::EffectResolved { kind: EffectKind::ChangeZone, source_id, .. } if *source_id == spell)));
        let reveals: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CardsRevealed { card_ids, .. } => Some(card_ids.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(reveals, vec![vec![selected]]);
        let reveal = events
            .iter()
            .position(|e| matches!(e, GameEvent::CardsRevealed { .. }))
            .unwrap();
        let delivery = events.iter().position(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Hand, .. } if *object_id == selected)).unwrap();
        let shuffle = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    GameEvent::PlayerPerformedAction {
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    }
                )
            })
            .expect("printed shuffle completes");
        assert!(reveal < delivery && delivery < shuffle);
    }
}

/// CR 701.23a + CR 608.2c + CR 609.3: Dovin's Dismissal's search finds no Dovin, Architect of
/// Law, so "put it into your hand" has no card to move, and the creature its first sentence put
/// on top of its owner's library stays there.
#[test]
fn dovins_dismissal_empty_search_leaves_the_returned_creature_on_the_library() {
    const DOVIN: &str = "Put up to one target tapped creature on top of its owner's library. You may search your library and/or graveyard for a card named Dovin, Architect of Law, reveal it, and put it into your hand. If you search your library this way, shuffle.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dovin's Dismissal", false, DOVIN)
        .with_mana_cost(ManaCost::zero())
        .id();
    let bear = scenario.add_creature(P1, "Tapped Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&bear).unwrap().tapped = true;
    let outcome = runner
        .cast(spell)
        .target_object(bear)
        .accept_optional()
        .resolve();
    let mut events = outcome.events().to_vec();
    answer_searches(&mut runner, &mut events, Pick::Found);
    assert!(
        events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::SearchLibrary,
                source_id,
                ..
            } if *source_id == spell
        )),
        "reach: the search resolved"
    );
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Library);
    assert_eq!(runner.state().players[1].library.iter().next(), Some(&bear));
    assert!(runner.state().players[1].hand.is_empty());
}

const ORB: &str = "Players can't search libraries.";
const CITADEL: &str = "Indestructible\n{T}: Add {C}.";
const SCORN: &str = "Destroy target creature. You may search your library and/or graveyard for a card named Liliana, Death Mage, reveal it, and put it into your hand. If you search your library this way, shuffle.";
const AEGIS: &str = "Put a +1/+1 counter on each of up to two target creatures. You may search your library and/or graveyard for a card named Basri, Devoted Paladin, reveal it, and put it into your hand. If you search your library this way, shuffle.";
const COMBUSTION: &str = "Liberating Combustion deals 6 damage to target creature. You may search your library and/or graveyard for a card named Chandra, Pyrogenius, reveal it, and put it into your hand. If you search your library this way, shuffle.";
const PATH: &str = "Exile target creature. Its controller may search their library for a basic land card, put that card onto the battlefield tapped, then shuffle.";
const LIGHT_YEARS: &str = "Exile target creature or Spacecraft. Its controller may search their library for a basic land card, reveal it, put it into their hand, then shuffle.";
const TROPHY: &str = "Destroy target permanent an opponent controls. Its controller may search their library for a basic land card, put it onto the battlefield, then shuffle.";
const CRUMBLE: &str = "Devoid (This card has no color.)\nExile target nonbasic land. Search its controller's graveyard, hand, and library for any number of cards with the same name as that land and exile them. Then that player shuffles.";
const PRIMAL: &str = "Choose two —\n• Target player gains 7 life.\n• Put target noncreature permanent on top of its owner's library.\n• Target player shuffles their graveyard into their library.\n• Search your library for a creature card, reveal it, put it into your hand, then shuffle.";
const CHARM: &str = "Choose one —\n• Search your library for a creature or land card and reveal it. Put it onto the battlefield tapped if it's a land card. Otherwise, put it into your hand. Then shuffle.\n• Put a +1/+1 counter on target creature you control. It deals damage equal to its power to target creature you don't control.\n• Exile target artifact or enchantment.";
const TITHE: &str = "Search your library for a Plains card. If target opponent controls more lands than you, you may search your library for an additional Plains card. Reveal those cards, put them into your hand, then shuffle.";

fn shufflers(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn moves(events: &[GameEvent], id: ObjectId) -> Vec<(Option<Zone>, Zone)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } if *object_id == id => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

fn searched(events: &[GameEvent], spell: ObjectId) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::SearchLibrary,
                source_id,
                ..
            } if *source_id == spell
        )
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Found,
    Nothing,
    Decline,
}

/// Answers the resolution's remaining search and may-search prompts with `pick`.
fn answer_searches(runner: &mut GameRunner, events: &mut Vec<GameEvent>, pick: Pick) {
    for _ in 0..12 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::SearchChoice { cards, count, .. } => GameAction::SelectCards {
                cards: match pick {
                    Pick::Found => cards.into_iter().take(count).collect(),
                    Pick::Nothing | Pick::Decline => vec![],
                },
            },
            WaitingFor::OptionalEffectChoice { .. } => GameAction::DecideOptionalEffect {
                accept: pick != Pick::Decline,
            },
            // CR 608.2d: branch 0 searches every listed zone.
            ref zones @ WaitingFor::ChooseOneOfBranch { .. } if is_zone_choice(zones) => {
                GameAction::ChooseBranch { index: 0 }
            }
            _ => return,
        };
        events.extend(runner.act(action).unwrap().events);
    }
    panic!("the search prompts did not end");
}

fn put_in_library(runner: &mut GameRunner, id: ObjectId) {
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::pregame(id, Zone::Library),
        &mut Vec::new(),
    ));
}

fn add_library_filler(scenario: &mut GameScenario) {
    for seat in [P0, P1] {
        scenario.add_land_to_library_top(seat, "Evolving Wilds");
        scenario.add_land_to_library_top(seat, "Terramorphic Expanse");
    }
}

/// One cast of a named-planeswalker search card (Liliana's Scorn and its cycle) on `count`
/// Probe Bears of `seat`, with the named card optionally in P0's library.
fn cast_named_search(
    name: &str,
    text: &str,
    seat: PlayerId,
    count: usize,
    named: Option<&str>,
    orb: bool,
) -> (
    GameRunner,
    Vec<GameEvent>,
    ObjectId,
    Vec<ObjectId>,
    Option<ObjectId>,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(ManaCost::zero())
        .id();
    let victims: Vec<ObjectId> = (0..count)
        .map(|_| scenario.add_creature(seat, "Probe Bear", 2, 2).id())
        .collect();
    add_library_filler(&mut scenario);
    if orb {
        scenario.add_artifact_from_oracle(P0, "Mindlock Orb", ORB);
    }
    let planted = named.map(|card| scenario.add_creature(P0, card, 1, 1).id());
    let mut runner = scenario.build();
    if let Some(card) = planted {
        put_in_library(&mut runner, card);
    }
    let outcome = runner
        .cast(spell)
        .target_objects(&victims)
        .accept_optional()
        .resolve();
    let mut events = outcome.events().to_vec();
    answer_searches(&mut runner, &mut events, Pick::Found);
    assert_complete(&runner);
    (runner, events, spell, victims, planted)
}

/// CR 701.23b + CR 609.3 + CR 608.2c: Liliana's Scorn, Basri's Aegis and Liberating Combustion
/// find no named card, so "put it into your hand" moves nothing: each object stays where its
/// own instruction put it, and P0 shuffles.
#[test]
fn named_card_empty_search_leaves_each_object_where_its_own_instruction_put_it() {
    let (runner, events, spell, victims, _) =
        cast_named_search("Liliana's Scorn", SCORN, P1, 1, None, false);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(shufflers(&events), vec![P0]);
    assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
    assert_eq!(
        moves(&events, victims[0]),
        vec![(Some(Zone::Battlefield), Zone::Graveyard)]
    );

    let (runner, events, spell, victims, _) =
        cast_named_search("Basri's Aegis", AEGIS, P0, 2, None, false);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(shufflers(&events), vec![P0]);
    for victim in &victims {
        let creature = &runner.state().objects[victim];
        assert_eq!(creature.zone, Zone::Battlefield);
        assert_eq!(
            creature
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&1)
        );
        assert!(moves(&events, *victim).is_empty());
    }

    let (runner, events, spell, victims, _) =
        cast_named_search("Liberating Combustion", COMBUSTION, P1, 1, None, false);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(shufflers(&events), vec![P0]);
    assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
    assert_eq!(
        moves(&events, victims[0]),
        vec![(Some(Zone::Battlefield), Zone::Graveyard)]
    );
}

/// CR 701.23a + CR 608.2c: Liliana's Scorn finding Liliana, Death Mage puts it into P0's hand,
/// and the destroyed creature stays in P1's graveyard.
#[test]
fn named_card_found_search_puts_the_named_card_in_hand() {
    let (runner, _, _, victims, planted) = cast_named_search(
        "Liliana's Scorn",
        SCORN,
        P1,
        1,
        Some("Liliana, Death Mage"),
        false,
    );
    assert_eq!(runner.state().objects[&planted.unwrap()].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
}

/// CR 101.2 + CR 701.23b + CR 609.3: under Mindlock Orb, Liliana's Scorn searches only the
/// graveyard, finds no Liliana, Death Mage, and leaves the destroyed creature there; with no
/// library searched, nobody shuffles.
#[test]
fn named_card_graveyard_only_search_under_mindlock_orb_leaves_the_creature_in_the_graveyard() {
    let (runner, events, spell, victims, _) =
        cast_named_search("Liliana's Scorn", SCORN, P1, 1, None, true);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
    assert_eq!(
        moves(&events, victims[0]),
        vec![(Some(Zone::Battlefield), Zone::Graveyard)]
    );
    assert!(shufflers(&events).is_empty());
}

/// One cast of a "Its controller may search their library for a basic land card" card on a
/// permanent of `seat`, with an optional basic Forest in that player's library.
fn cast_controller_search(
    name: &str,
    text: &str,
    seat: PlayerId,
    victim_is_citadel: bool,
    basic: bool,
    pick: Pick,
) -> (
    GameRunner,
    Vec<GameEvent>,
    ObjectId,
    ObjectId,
    Option<ObjectId>,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(ManaCost::zero())
        .id();
    let victim = if victim_is_citadel {
        scenario
            .add_land_from_oracle(seat, "Darksteel Citadel", CITADEL)
            .id()
    } else {
        scenario.add_creature(seat, "Probe Bear", 2, 2).id()
    };
    add_library_filler(&mut scenario);
    let forest = basic.then(|| scenario.add_basic_land(seat, ManaColor::Green));
    let mut runner = scenario.build();
    if let Some(forest) = forest {
        put_in_library(&mut runner, forest);
    }
    let cast = runner.cast(spell).target_object(victim);
    let cast = if pick == Pick::Decline {
        cast.decline_optional()
    } else {
        cast.accept_optional()
    };
    let mut events = cast.resolve().events().to_vec();
    answer_searches(&mut runner, &mut events, pick);
    assert_complete(&runner);
    (runner, events, spell, victim, forest)
}

/// CR 701.23b + CR 609.3 + CR 608.2c: Path to Exile's controller finds no basic land; the
/// creature stays in exile and P1 shuffles.
#[test]
fn path_to_exile_empty_search_leaves_the_creature_in_exile() {
    let (runner, events, spell, victim, _) =
        cast_controller_search("Path to Exile", PATH, P1, false, false, Pick::Found);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(shufflers(&events), vec![P1]);
}

/// CR 701.23b + CR 609.3 + CR 608.2c: 70,000 Light-Years from Home's controller finds no basic
/// land, so "reveal it, put it into their hand" has no card and the exiled creature stays in
/// exile; its controller alone shuffles. A found land goes to that player's hand.
#[test]
fn light_years_empty_search_leaves_the_exiled_creature_in_exile() {
    let (runner, events, spell, victim, _) = cast_controller_search(
        "70,000 Light-Years from Home",
        LIGHT_YEARS,
        P1,
        false,
        false,
        Pick::Found,
    );
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(
        moves(&events, victim),
        vec![(Some(Zone::Battlefield), Zone::Exile)]
    );
    assert_eq!(shufflers(&events), vec![P1]);

    let (runner, events, _, victim, _) = cast_controller_search(
        "70,000 Light-Years from Home",
        LIGHT_YEARS,
        P0,
        false,
        false,
        Pick::Found,
    );
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(shufflers(&events), vec![P0]);

    let (runner, _, _, victim, forest) = cast_controller_search(
        "70,000 Light-Years from Home",
        LIGHT_YEARS,
        P1,
        false,
        true,
        Pick::Found,
    );
    assert_eq!(runner.state().objects[&forest.unwrap()].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
}

/// CR 702.12b + CR 701.23b + CR 609.3 + CR 608.2c + CR 701.24a: Assassin's Trophy can't destroy
/// P1's Darksteel Citadel; P1, its controller, finds no basic land, nothing enters, and P1
/// shuffles. A found land enters; choosing nothing still shuffles; declining searches nothing
/// and shuffles nothing.
#[test]
fn assassins_trophy_empty_search_keeps_the_indestructible_lands_controller() {
    let entered = |events: &[GameEvent]| {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        to: Zone::Battlefield,
                        ..
                    }
                )
            })
            .count()
    };
    let (runner, events, spell, citadel, _) =
        cast_controller_search("Assassin's Trophy", TROPHY, P1, true, false, Pick::Found);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(runner.state().objects[&citadel].zone, Zone::Battlefield);
    assert!(moves(&events, citadel).is_empty());
    assert_eq!(entered(&events), 0);
    assert_eq!(shufflers(&events), vec![P1]);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);

    let (runner, events, _, _, forest) =
        cast_controller_search("Assassin's Trophy", TROPHY, P1, true, true, Pick::Found);
    assert_eq!(
        runner.state().objects[&forest.unwrap()].zone,
        Zone::Battlefield
    );
    assert_eq!(shufflers(&events), vec![P1]);

    let (runner, events, _, _, forest) =
        cast_controller_search("Assassin's Trophy", TROPHY, P1, true, true, Pick::Nothing);
    assert_eq!(runner.state().objects[&forest.unwrap()].zone, Zone::Library);
    assert_eq!(entered(&events), 0);
    assert_eq!(shufflers(&events), vec![P1]);

    let (runner, events, spell, _, forest) =
        cast_controller_search("Assassin's Trophy", TROPHY, P1, true, true, Pick::Decline);
    assert!(!searched(&events, spell));
    assert_eq!(runner.state().objects[&forest.unwrap()].zone, Zone::Library);
    assert_eq!(entered(&events), 0);
    assert!(shufflers(&events).is_empty());
}

/// CR 701.23b + CR 609.3 + CR 608.2c + CR 608.2h + CR 701.24a: Crumble to Dust exiles P1's
/// Darksteel Citadel and finds no card of that name, so "exile them" moves nothing more; "Then
/// that player shuffles" is still the land's controller, P1. A second Citadel in P1's library
/// is exiled.
#[test]
fn crumble_to_dust_empty_search_leaves_the_land_in_exile_and_its_controller_shuffles() {
    for twin in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Crumble to Dust", false, CRUMBLE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let land = scenario
            .add_land_from_oracle(P1, "Darksteel Citadel", CITADEL)
            .id();
        add_library_filler(&mut scenario);
        let second = twin.then(|| {
            scenario
                .add_land_to_library_top(P1, "Darksteel Citadel")
                .id()
        });
        let mut runner = scenario.build();
        let library = runner.state().players[1].library.len();
        let mut events = runner
            .cast(spell)
            .target_object(land)
            .resolve()
            .events()
            .to_vec();
        answer_searches(&mut runner, &mut events, Pick::Found);
        assert_complete(&runner);
        assert!(searched(&events, spell), "reach: the search resolved");
        assert_eq!(runner.state().objects[&land].zone, Zone::Exile);
        assert_eq!(
            moves(&events, land),
            vec![(Some(Zone::Battlefield), Zone::Exile)]
        );
        assert_eq!(shufflers(&events), vec![P1]);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        match second {
            None => assert_eq!(runner.state().players[1].library.len(), library),
            Some(second) => assert_eq!(runner.state().objects[&second].zone, Zone::Exile),
        }
    }
}

/// One Primal Command cast choosing "Put target noncreature permanent on top of its owner's
/// library" and its search on P0's Darksteel Citadel, with an optional creature card in P0's
/// library.
fn cast_primal_command(
    creature: bool,
    orb: bool,
) -> (
    GameRunner,
    Vec<GameEvent>,
    ObjectId,
    ObjectId,
    Option<ObjectId>,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Primal Command", false, PRIMAL)
        .with_mana_cost(ManaCost::zero())
        .id();
    let land = scenario
        .add_land_from_oracle(P0, "Darksteel Citadel", CITADEL)
        .id();
    add_library_filler(&mut scenario);
    if orb {
        scenario.add_artifact_from_oracle(P0, "Mindlock Orb", ORB);
    }
    let card = creature.then(|| scenario.add_creature(P0, "Probe Bear", 2, 2).id());
    let mut runner = scenario.build();
    if let Some(card) = card {
        put_in_library(&mut runner, card);
    }
    let mut events = runner
        .cast(spell)
        .modes(&[1, 3])
        .target_object(land)
        .resolve()
        .events()
        .to_vec();
    answer_searches(&mut runner, &mut events, Pick::Found);
    assert_complete(&runner);
    (runner, events, spell, land, card)
}

/// CR 701.23b + CR 609.3 + CR 608.2c: Primal Command's search finds no creature card, so
/// "put it into your hand" leaves the permanent its other mode put on top of P0's library; a
/// found creature card goes to P0's hand instead.
#[test]
fn primal_command_empty_search_leaves_the_permanent_in_the_library() {
    let (runner, events, spell, land, _) = cast_primal_command(false, false);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(shufflers(&events), vec![P0]);
    assert_eq!(
        moves(&events, land),
        vec![(Some(Zone::Battlefield), Zone::Library)]
    );
    assert!(runner.state().players[0].hand.is_empty());

    let (runner, _, _, land, card) = cast_primal_command(true, false);
    assert_eq!(runner.state().objects[&card.unwrap()].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&land].zone, Zone::Library);
}

/// CR 101.2 + CR 609.3 + CR 608.2c: under Mindlock Orb ("Players can't search libraries.") a
/// mandatory search supplies no card, and the player still shuffles. Primal Command's
/// permanent and the creature card stay in P0's library; Archdruid's Charm, with no card to
/// put, goes to P0's graveyard and the land card stays in P0's library.
#[test]
fn mindlock_orb_search_supplies_no_card_to_the_put_step() {
    let (runner, events, spell, land, card) = cast_primal_command(true, true);
    assert!(searched(&events, spell), "reach: the search resolved");
    assert_eq!(runner.state().objects[&land].zone, Zone::Library);
    assert_eq!(runner.state().objects[&card.unwrap()].zone, Zone::Library);
    assert_eq!(shufflers(&events), vec![P0]);

    for orb in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Archdruid's Charm", true, CHARM)
            .with_mana_cost(ManaCost::zero())
            .id();
        for name in ["Filler A", "Filler B"] {
            scenario.add_card_to_library_top(P0, name);
        }
        if orb {
            scenario.add_artifact_from_oracle(P0, "Mindlock Orb", ORB);
        }
        let land = scenario.add_land_to_library_top(P0, "Evolving Wilds").id();
        let mut runner = scenario.build();
        let mut events = runner.cast(spell).modes(&[0]).resolve().events().to_vec();
        answer_searches(&mut runner, &mut events, Pick::Found);
        assert_complete(&runner);
        assert_eq!(shufflers(&events), vec![P0]);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        let expected = if orb {
            Zone::Library
        } else {
            Zone::Battlefield
        };
        assert_eq!(runner.state().objects[&land].zone, expected, "orb={orb}");
    }
}

/// CR 701.23b + CR 609.3: Tithe's second search finds no Plains, so "put them into your hand"
/// moves the first Plains once.
#[test]
fn tithe_empty_second_search_moves_the_first_plains_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tithe", true, TITHE)
        .with_mana_cost(ManaCost::zero())
        .id();
    for color in [ManaColor::Blue, ManaColor::Red] {
        scenario.add_basic_land(P1, color);
    }
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    put_in_library(&mut runner, plains);
    let mut events = runner
        .cast(spell)
        .target_player(P1)
        .accept_optional()
        .resolve()
        .events()
        .to_vec();
    answer_searches(&mut runner, &mut events, Pick::Found);
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&plains].zone, Zone::Hand);
    assert_eq!(
        moves(&events, plains),
        vec![(Some(Zone::Library), Zone::Hand)]
    );
}

/// CR 701.23a + CR 608.2c: Verdant Crescendo's second search finds Nissa, Nature's Artisan, which
/// goes to P0's hand; the first search's land stays on the battlefield tapped.
#[test]
fn verdant_crescendo_found_second_search_keeps_the_first_land() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Verdant Crescendo", false, VERDANT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    let nissa = scenario
        .add_creature(P0, "Nissa, Nature's Artisan", 1, 1)
        .id();
    let mut runner = scenario.build();
    put_in_library(&mut runner, land);
    put_in_library(&mut runner, nissa);
    let outcome = runner.cast(spell).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::SearchChoice { cards, .. } if cards == &vec![land]
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .unwrap();
    answer_searches(&mut runner, &mut Vec::new(), Pick::Found);
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&nissa].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    assert!(runner.state().objects[&land].tapped);
}

/// CR 701.23a + CR 608.2c: Dovin's Dismissal finding Dovin, Architect of Law puts it into P0's
/// hand, and the creature stays on top of P1's library.
#[test]
fn dovins_dismissal_found_search_keeps_the_returned_creature_on_the_library() {
    const DOVIN: &str = "Put up to one target tapped creature on top of its owner's library. You may search your library and/or graveyard for a card named Dovin, Architect of Law, reveal it, and put it into your hand. If you search your library this way, shuffle.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dovin's Dismissal", false, DOVIN)
        .with_mana_cost(ManaCost::zero())
        .id();
    let bear = scenario.add_creature(P1, "Tapped Bear", 2, 2).id();
    let dovin = scenario
        .add_creature(P0, "Dovin, Architect of Law", 1, 1)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&bear).unwrap().tapped = true;
    put_in_library(&mut runner, dovin);
    runner
        .cast(spell)
        .target_object(bear)
        .accept_optional()
        .resolve();
    answer_searches(&mut runner, &mut Vec::new(), Pick::Found);
    assert_complete(&runner);
    assert_eq!(runner.state().objects[&dovin].zone, Zone::Hand);
    assert_eq!(runner.state().players[1].library.iter().next(), Some(&bear));
}
