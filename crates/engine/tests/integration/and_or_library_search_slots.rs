//! "Search your library for a[n] X card and/or a[n] Y card" is one optional find
//! per description, not one card matching either.
//!
//! CR 608.2d: "and/or" leaves which descriptions to look for to the searcher.
//! CR 701.23b: a card with a stated quality may be left in a hidden zone.

use engine::ai_support::legal_actions;
use engine::game::filter::type_filter_matches;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{play_trace_view, AnswerOptionality, EntryKind};
use engine::types::ability::{Effect, TargetRef, TypeFilter};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const INVENT: &str = "Search your library for an instant card and/or a sorcery card, reveal them, put them into your hand, then shuffle.";
const AXGARD_ARMORY: &str = "This land enters tapped.\n{T}: Add {W}.\n{1}{R}{R}{W}, {T}, Sacrifice this land: Search your library for an Aura card and/or an Equipment card, reveal them, put them into your hand, then shuffle.";
const ALPINE_HOUNDMASTER: &str = "When this creature enters, you may search your library for a card named Alpine Watchdog and/or a card named Igneous Cur, reveal them, put them into your hand, then shuffle.\nWhenever this creature attacks, it gets +X/+0 until end of turn, where X is the number of other attacking creatures.";
const AGENCY_OUTFITTER: &str = "Flying\nWhen this creature enters, you may search your graveyard, hand and/or library for a card named Magnifying Glass and/or a card named Thinking Cap and put them onto the battlefield. If you search your library this way, shuffle.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Passes priority, accepts the printed "may" and searches every listed zone,
/// until the search prompt.
fn advance_to_search(runner: &mut GameRunner) {
    for _ in 0..20 {
        let action = match &runner.state().waiting_for {
            WaitingFor::SearchChoice { .. } => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::ChooseOneOfBranch { .. } => GameAction::ChooseBranch { index: 0 },
            other => panic!("unexpected prompt: {}", other.variant_name()),
        };
        runner.act(action).expect("advance to the search");
    }
    panic!("no search prompt was reached");
}

fn select(runner: &mut GameRunner, cards: &[ObjectId]) -> bool {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .is_ok()
}

/// Finds `cards` together and checks that all of them reach `zone`.
fn find_together(runner: &mut GameRunner, cards: &[ObjectId], zone: Zone) {
    advance_to_search(runner);
    assert!(select(runner, cards), "at most one of each is a legal find");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    for id in cards {
        assert_eq!(runner.state().objects[id].zone, zone);
    }
}

#[test]
fn invent_finds_up_to_one_instant_and_one_sorcery() {
    // Which of [instant, instant, sorcery, creature] are picked, and whether
    // that is a legal find.
    let cases: [(&[usize], bool); 7] = [
        (&[0, 2], true),
        (&[2, 1], true),
        (&[0], true),
        (&[2], true),
        (&[], true),
        (&[0, 1], false),
        (&[0, 1, 2], false),
    ];
    for (picks, legal) in cases {
        let mut scenario = scenario();
        let library = [
            scenario.add_spell_to_library_top(P0, "Opt", true).id(),
            scenario.add_spell_to_library_top(P0, "Shock", true).id(),
            scenario.add_spell_to_library_top(P0, "Ponder", false).id(),
            scenario
                .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
                .id(),
        ];
        let invent = scenario
            .add_spell_to_hand_from_oracle(P0, "Invent", true, INVENT)
            .id();
        let mut runner = scenario.build();
        let _ = runner.cast(invent).commit();
        advance_to_search(&mut runner);

        let chosen: Vec<ObjectId> = picks.iter().map(|&i| library[i]).collect();
        assert_eq!(select(&mut runner, &chosen), legal, "picks {picks:?}");
        for id in library {
            let expected = if legal && chosen.contains(&id) {
                Zone::Hand
            } else {
                Zone::Library
            };
            assert_eq!(runner.state().objects[&id].zone, expected, "{picks:?}");
        }
    }
}

/// CR 709.4c: in the library, Carnival // Carnage is an instant card and a
/// sorcery card, so it fills either slot, but only one of them.
#[test]
fn invent_finds_a_split_card_as_an_instant_or_a_sorcery() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    // Which of [Carnival // Carnage, Opt, Ponder] are picked, and whether that
    // is a legal find.
    let cases: [(&[usize], bool); 7] = [
        (&[0, 1], true),
        (&[1, 0], true),
        (&[0, 2], true),
        (&[2, 0], true),
        (&[0], true),
        (&[0, 0], false),
        (&[0, 1, 2], false),
    ];
    for (picks, legal) in cases {
        let mut scenario = scenario();
        let library = ["Carnival", "Opt", "Ponder"]
            .map(|name| scenario.add_real_card(P0, name, Zone::Library, db));
        let invent = scenario
            .add_spell_to_hand_from_oracle(P0, "Invent", true, INVENT)
            .id();
        let mut runner = scenario.build();
        let _ = runner.cast(invent).commit();
        advance_to_search(&mut runner);

        let chosen: Vec<ObjectId> = picks.iter().map(|&i| library[i]).collect();
        assert_eq!(select(&mut runner, &chosen), legal, "picks {picks:?}");
        for id in library {
            let expected = if legal && chosen.contains(&id) {
                Zone::Hand
            } else {
                Zone::Library
            };
            assert_eq!(runner.state().objects[&id].zone, expected, "{picks:?}");
        }
    }
}

/// CR 709.4c: Carnival // Carnage is an instant card and a sorcery card in every zone
/// but the stack.
#[test]
fn a_split_card_has_both_halves_types_off_the_stack() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for zone in [Zone::Library, Zone::Hand, Zone::Graveyard, Zone::Exile] {
        let mut scenario = scenario();
        let id = scenario.add_real_card(P0, "Carnival", zone, db);
        let runner = scenario.build();
        let card = &runner.state().objects[&id];
        let types = [
            TypeFilter::Instant,
            TypeFilter::Sorcery,
            TypeFilter::Non(Box::new(TypeFilter::Sorcery)),
            TypeFilter::Permanent,
        ]
        .map(|filter| type_filter_matches(&filter, card, &[]));
        assert_eq!(types, [true, true, false, false], "{zone:?}");
    }
}

/// CR 709.3b: on the stack only the half being cast exists, so Dispel ("target instant
/// spell") can counter Carnival and not Carnage.
#[test]
fn a_split_spell_has_only_the_types_of_the_half_being_cast() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for (back_face, target, is_instant) in [(false, None, true), (true, Some(P1), false)] {
        let mut scenario = scenario();
        let split = scenario.add_real_card(P0, "Carnival", Zone::Hand, db);
        let dispel = scenario.add_real_card(P1, "Dispel", Zone::Hand, db);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mana = |colors: &[ManaType]| {
            colors
                .iter()
                .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .collect::<Vec<_>>()
        };
        scenario.with_mana_pool(
            P0,
            mana(&[
                ManaType::Black,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
            ]),
        );
        scenario.with_mana_pool(P1, mana(&[ManaType::Blue]));
        let mut runner = scenario.build();
        rehydrate_game_from_card_db(runner.state_mut(), db);

        let cast = |runner: &GameRunner, card: ObjectId| GameAction::CastSpell {
            object_id: card,
            card_id: runner.state().objects[&card].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        let action = cast(&runner, split);
        runner.act(action).expect("cast the split card");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { object_id, .. } if object_id == split
        ));
        runner
            .act(GameAction::ChooseModalFace { back_face })
            .expect("choose the half");
        for _ in 0..5 {
            if !matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ) {
                break;
            }
            let target = target.map_or(TargetRef::Object(bears), TargetRef::Player);
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(target),
                })
                .expect("target for the half");
        }
        assert_eq!(runner.state().objects[&split].zone, Zone::Stack);

        runner
            .act(GameAction::PassPriority)
            .expect("P1 gets priority");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        let can_dispel = legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == dispel),
        );
        assert_eq!(can_dispel, is_instant);
        if is_instant {
            let life = runner.life(P1);
            runner.cast(dispel).target_object(split).resolve();
            assert_eq!(runner.state().objects[&split].zone, Zone::Graveyard);
            assert_eq!(runner.life(P1), life, "Carnival was countered");
        } else {
            let action = cast(&runner, dispel);
            assert!(runner.act(action).is_err(), "no instant spell to target");
        }
    }
}

#[test]
fn axgard_armory_finds_an_aura_and_an_equipment() {
    let mut scenario = scenario();
    let armory = scenario
        .add_land_from_oracle(P0, "Axgard Armory", AXGARD_ARMORY)
        .id();
    let aura = scenario
        .add_spell_to_library_top(P0, "Pacifism", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .id();
    let equipment = scenario
        .add_spell_to_library_top(P0, "Bonesplitter", false)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .id();
    let mana = [
        ManaType::Colorless,
        ManaType::Red,
        ManaType::Red,
        ManaType::White,
    ];
    scenario.with_mana_pool(
        P0,
        mana.map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut runner = scenario.build();
    runner.activate(armory, 1).resolve();
    find_together(&mut runner, &[aura, equipment], Zone::Hand);
}

#[test]
fn alpine_houndmaster_finds_both_named_cards() {
    let mut scenario = scenario();
    let houndmaster = scenario
        .add_creature_to_hand_from_oracle(P0, "Alpine Houndmaster", 2, 2, ALPINE_HOUNDMASTER)
        .id();
    let named = ["Alpine Watchdog", "Igneous Cur"]
        .map(|name| scenario.add_creature_to_library_top(P0, name, 2, 2).id());
    let mut runner = scenario.build();
    let _ = runner.cast(houndmaster).commit();
    find_together(&mut runner, &named, Zone::Hand);
}

/// The slots keep the listed zones: one card is in the graveyard, the other in
/// the library. CR 608.2d: the graveyard card may be left too, though CR 701.23b
/// covers only hidden zones.
#[test]
fn agency_outfitter_finds_up_to_both_named_cards_across_zones() {
    for picks in [&[0, 1][..], &[0], &[1], &[]] {
        let mut scenario = scenario();
        let outfitter = scenario
            .add_creature_to_hand_from_oracle(P0, "Agency Outfitter", 4, 3, AGENCY_OUTFITTER)
            .id();
        let glass = scenario
            .add_artifact_to_graveyard(P0, "Magnifying Glass")
            .id();
        let cap = scenario
            .add_spell_to_library_top(P0, "Thinking Cap", false)
            .as_artifact()
            .with_subtypes(vec!["Equipment"])
            .id();
        let mut runner = scenario.build();
        let _ = runner.cast(outfitter).commit();
        let named = [glass, cap];
        let chosen: Vec<ObjectId> = picks.iter().map(|&i: &usize| named[i]).collect();
        find_together(&mut runner, &chosen, Zone::Battlefield);
        for id in named.iter().filter(|id| !chosen.contains(id)) {
            assert_ne!(runner.state().objects[id].zone, Zone::Battlefield);
        }
    }
}

/// CR 701.23a + CR 701.24a: "graveyard, hand and/or library" lets the searcher pick any of
/// the zones. Only named cards in the picked zones are offered, and the library is
/// shuffled once if it was searched, even when nothing is taken from it.
#[test]
fn agency_outfitter_searches_only_the_chosen_zones() {
    let mut searched = Vec::new();
    for branch in 0..7 {
        for take in [true, false] {
            let mut scenario = scenario();
            let outfitter = scenario
                .add_creature_to_hand_from_oracle(P0, "Agency Outfitter", 4, 3, AGENCY_OUTFITTER)
                .id();
            let zones = [Zone::Graveyard, Zone::Hand, Zone::Library];
            let named = zones.map(|zone| {
                ["Magnifying Glass", "Thinking Cap"].map(|name| match zone {
                    Zone::Graveyard => scenario.add_artifact_to_graveyard(P0, name).id(),
                    Zone::Hand => scenario
                        .add_spell_to_hand(P0, name, false)
                        .as_artifact()
                        .id(),
                    _ => scenario
                        .add_spell_to_library_top(P0, name, false)
                        .as_artifact()
                        .id(),
                })
            });
            scenario.add_spell_to_library_top(P0, "Ponder", false);
            let mut runner = scenario.build();
            let _ = runner.cast(outfitter).commit();

            let mut chosen = Vec::new();
            let mut shuffles = 0;
            let mut offered = None;
            for _ in 0..20 {
                let action = match &runner.state().waiting_for {
                    WaitingFor::SearchChoice { cards, .. } => {
                        assert!(offered.is_none(), "one search");
                        offered = Some(cards.clone());
                        let picks = zones
                            .iter()
                            .position(|zone| runner.state().objects[&cards[0]].zone == *zone)
                            .map(|zone| named[zone].to_vec())
                            .expect("a named card is offered");
                        GameAction::SelectCards {
                            cards: if take { picks } else { Vec::new() },
                        }
                    }
                    WaitingFor::OptionalEffectChoice { .. } => {
                        GameAction::DecideOptionalEffect { accept: true }
                    }
                    WaitingFor::ChooseOneOfBranch { branches, .. } => {
                        assert_eq!(branches.len(), 7);
                        let Effect::SearchLibrary { source_zones, .. } = &*branches[branch].effect
                        else {
                            panic!("{:?}", branches[branch].effect);
                        };
                        chosen = source_zones.clone();
                        GameAction::ChooseBranch { index: branch }
                    }
                    WaitingFor::Priority { .. } if offered.is_some() => break,
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    other => panic!("unexpected prompt: {}", other.variant_name()),
                };
                let result = runner.act(action).expect("the search goes on");
                shuffles += result
                    .events
                    .iter()
                    .filter(|event| {
                        matches!(
                            event,
                            GameEvent::PlayerPerformedAction {
                                player_id: P0,
                                action: PlayerActionKind::ShuffledLibrary,
                                ..
                            }
                        )
                    })
                    .count();
            }

            let offered = offered.expect("the search was made");
            let mut expected: Vec<ObjectId> = zones
                .iter()
                .zip(&named)
                .filter(|(zone, _)| chosen.contains(zone))
                .flat_map(|(_, cards)| *cards)
                .collect();
            expected.sort();
            let mut cards = offered.clone();
            cards.sort();
            assert_eq!(cards, expected, "only named cards in {chosen:?}");
            assert_eq!(
                shuffles,
                usize::from(chosen.contains(&Zone::Library)),
                "{chosen:?}, take {take}"
            );
            let entered = named
                .iter()
                .flatten()
                .filter(|id| runner.state().objects[id].zone == Zone::Battlefield)
                .count();
            assert_eq!(entered, if take { 2 } else { 0 }, "{chosen:?}");
            if take {
                searched.push(chosen);
            }
        }
    }
    // Each branch is a different set of the three zones.
    searched.sort_by_key(|zones| format!("{zones:?}"));
    searched.dedup();
    assert_eq!(searched.len(), 7);
}

const JOURNEY_FOR_THE_ELIXIR: &str = "Search your library and graveyard for a basic land card and a card named Jiang Yanggu, reveal them, put them into your hand, then shuffle.";
const NISSAS_ENCOURAGEMENT: &str = "Search your library and graveyard for a card named Forest, a card named Brambleweft Behemoth, and a card named Nissa, Genesis Mage. Reveal those cards, put them into your hand, then shuffle.";

/// CR 701.23a: an "and" list keeps its listed zones too.
#[test]
fn and_lists_find_one_of_each_across_zones() {
    let cases: [(&str, &str, &[&str]); 2] = [
        (
            "Journey for the Elixir",
            JOURNEY_FOR_THE_ELIXIR,
            &["Jiang Yanggu"],
        ),
        (
            "Nissa's Encouragement",
            NISSAS_ENCOURAGEMENT,
            &["Brambleweft Behemoth", "Nissa, Genesis Mage"],
        ),
    ];
    for (name, text, in_library) in cases {
        let mut scenario = scenario();
        let mut found = vec![scenario.add_land_to_graveyard(P0, "Forest").as_basic().id()];
        for card in in_library {
            found.push(scenario.add_spell_to_library_top(P0, card, false).id());
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, false, text)
            .id();
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let _ = runner.cast(spell).commit();
        find_together(&mut runner, &found, Zone::Hand);
        // The Forest in the graveyard could have been left too.
        let find = GameAction::SelectCards { cards: found };
        let trace = play_trace_view(runner.state()).expect("the search was recorded");
        assert!(
            trace.entries.iter().any(|entry| matches!(
                &entry.kind,
                EntryKind::Answer { action, optional: AnswerOptionality::Optional, .. } if *action == find
            )),
            "{name}"
        );
    }
}
