use engine::ai_support::legal_actions;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::casting::{can_cast_object_now, legal_target_slots_for_castable_spell};
use engine::game::keywords::has_keyword;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::EngineError;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{ActionResult, CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::{ExileCostSourceZone, Zone};

#[test]
fn cut_down_targets_crawler_using_hand_size_after_announcement() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for land_count in [2, 3] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let crawler = scenario.add_real_card(P0, "Psychosis Crawler", Zone::Battlefield, db);
        let cut_down = scenario.add_real_card(P0, "Cut Down", Zone::Hand, db);
        for _ in 0..land_count {
            scenario.add_real_card(P0, "Forest", Zone::Hand, db);
        }
        scenario.add_basic_land(P0, ManaColor::Black);
        let mut runner = scenario.build();
        mark_layers_full(runner.state_mut());
        flush_layers(runner.state_mut());

        let power_toughness = |state: &engine::types::game_state::GameState| {
            let obj = &state.objects[&crawler];
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
        };
        let original = (Some(land_count + 1), Some(land_count + 1));
        assert_eq!(power_toughness(runner.state()), original);

        let castable = land_count == 2;
        assert_eq!(
            legal_actions(runner.state()).iter().any(|action| matches!(
                action,
                GameAction::CastSpell { object_id, .. } if *object_id == cut_down
            )),
            castable
        );
        let preview = legal_target_slots_for_castable_spell(runner.state(), cut_down);
        if castable {
            assert_eq!(preview.len(), 1);
            assert_eq!(preview[0].legal_targets, [TargetRef::Object(crawler)]);
        } else {
            assert!(preview.is_empty());
        }

        // CR 601.2a + CR 601.2c: The spell leaves the hand before choosing targets.
        let result = runner.act(GameAction::CastSpell {
            object_id: cut_down,
            card_id: runner.state().objects[&cut_down].card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Manual,
        });
        if castable {
            result.expect("announce Cut Down with the 2/2 Crawler as its only target");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            let pending = runner.state().pending_cast.as_ref().expect("pending cast");
            assert_eq!(pending.object_id, cut_down);
            assert_eq!(
                declared_targets_in_chain(&pending.ability),
                [TargetRef::Object(crawler)]
            );
            assert_eq!(power_toughness(runner.state()), (Some(2), Some(2)));
            runner.act(GameAction::CancelCast).expect("cancel Cut Down");
        } else {
            assert!(
                matches!(&result, Err(EngineError::ActionNotAllowed(reason))
                    if reason == "No legal targets available"),
                "a 3/3 Crawler is outside Cut Down's limit: {result:?}"
            );
        }

        // CR 734.1: A canceled or rejected cast restores the origin-zone contribution.
        assert_eq!(power_toughness(runner.state()), original);
        assert_eq!(runner.state().objects[&cut_down].zone, Zone::Hand);
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().pending_cast.is_none());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));

        if castable {
            let resolved = runner.cast(cut_down).target_object(crawler).resolve();
            resolved.assert_zone(&[crawler, cut_down], Zone::Graveyard);
            assert!(resolved.state().stack.is_empty());
            assert!(matches!(
                resolved.final_waiting_for(),
                WaitingFor::Priority { player: P0 }
            ));
        }
    }
}

#[test]
fn tangletrap_offer_does_not_read_the_hidden_card_beneath_it() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for hidden_card in ["Dark Ritual", "Forest"] {
        for has_flyer in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_real_card(P0, "Magus of the Future", Zone::Battlefield, db);
            let nocturnus = scenario.add_real_card(P0, "Vampire Nocturnus", Zone::Battlefield, db);
            if has_flyer {
                scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
            }
            let tangletrap = scenario.add_real_card(P0, "Tangletrap", Zone::Library, db);
            let hidden = scenario.add_real_card(P0, hidden_card, Zone::Library, db);
            scenario.add_basic_land(P0, ManaColor::Green);
            scenario.add_basic_land(P0, ManaColor::Green);
            let mut runner = scenario.build();
            mark_layers_full(runner.state_mut());
            flush_layers(runner.state_mut());

            let state = runner.state();
            assert_eq!(
                state
                    .library_of(P0)
                    .iter()
                    .take(2)
                    .copied()
                    .collect::<Vec<_>>(),
                [tangletrap, hidden]
            );
            assert!(!has_keyword(&state.objects[&nocturnus], &Keyword::Flying));
            // CR 401.5: The unknown next card cannot make a targeting mode available.
            assert_eq!(
                legal_actions(state).iter().any(|action| matches!(
                    action,
                    GameAction::CastSpell { object_id, .. } if *object_id == tangletrap
                )),
                has_flyer,
                "visible flyer: {has_flyer}, hidden second card: {hidden_card}"
            );
        }
    }
}

const MYSTIC_RETRIEVAL: &str = "Return target instant or sorcery card from your graveyard to your hand.\nFlashback {2}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const MEMORYS_JOURNEY: &str = "Target player shuffles up to three target cards from their graveyard into their library.\nFlashback {G} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const CLING_TO_DUST: &str = "Exile target card from a graveyard. If it was a creature card, you gain 3 life. Otherwise, you draw a card.\nEscape\u{2014}{3}{B}, Exile five other cards from your graveyard. (You may cast this card from your graveyard for its escape cost.)";

fn pool(count: usize, mana_type: ManaType) -> Vec<ManaUnit> {
    vec![ManaUnit::new(mana_type, ObjectId(9_999), false, vec![]); count]
}

fn sorted(targets: &[TargetRef]) -> Vec<TargetRef> {
    let mut targets = targets.to_vec();
    targets.sort();
    targets
}

fn objects(ids: &[ObjectId]) -> Vec<TargetRef> {
    sorted(
        &ids.iter()
            .copied()
            .map(TargetRef::Object)
            .collect::<Vec<_>>(),
    )
}

fn cast_offered(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn cast_from_graveyard(
    runner: &mut GameRunner,
    spell: ObjectId,
) -> Result<ActionResult, EngineError> {
    runner.act(GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    })
}

fn mystic_retrieval_in_graveyard(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_graveyard(P0, "Mystic Retrieval", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .from_oracle_text(MYSTIC_RETRIEVAL)
        .id()
}

fn assert_priority_with_empty_stack(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn wallop_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(2, ManaType::Green));
    scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Wallop",
            false,
            "Destroy target blue or black creature with flying.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id()
}

fn assert_required_targets(runner: &GameRunner, spell: ObjectId, expected: &[ObjectId]) {
    let slots = legal_target_slots_for_castable_spell(runner.state(), spell);
    assert_eq!(slots.len(), 1);
    assert!(!slots[0].optional);
    assert_eq!(sorted(&slots[0].legal_targets), objects(expected));
}

// CR 105.2 + CR 115.1a: Either color (including both) qualifies the same creature with flying.
#[test]
fn wallop_requires_flying_for_both_colors() {
    for chosen_color in [ManaColor::Blue, ManaColor::Black] {
        let mut scenario = GameScenario::new();
        let spell = wallop_in_hand(&mut scenario);
        let blue = scenario
            .add_creature(P1, "Blue flier", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .flying()
            .id();
        let black = scenario
            .add_creature(P0, "Black flier", 2, 2)
            .with_color(vec![ManaColor::Black])
            .flying()
            .id();
        let both = scenario
            .add_creature(P1, "Multicolor flier", 2, 2)
            .with_color(vec![ManaColor::Blue, ManaColor::Black])
            .flying()
            .id();
        let blue_ground = scenario
            .add_creature(P1, "Blue ground", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .id();
        let black_ground = scenario
            .add_creature(P1, "Black ground", 2, 2)
            .with_color(vec![ManaColor::Black])
            .id();
        let green = scenario
            .add_creature(P1, "Green flier", 2, 2)
            .with_color(vec![ManaColor::Green])
            .flying()
            .id();
        let reach = scenario
            .add_creature(P1, "Blue with reach", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .reach()
            .id();
        let artifact = scenario
            .add_creature(P1, "Flying noncreature", 2, 2)
            .as_artifact()
            .with_color(vec![ManaColor::Blue])
            .flying()
            .id();
        let mut runner = scenario.build();
        assert_required_targets(&runner, spell, &[blue, black, both]);

        let (chosen, other) = if chosen_color == Blue {
            (blue, black)
        } else {
            (black, blue)
        };
        let resolved = runner.cast(spell).target_object(chosen).resolve();
        resolved.assert_zone(&[chosen, spell], Zone::Graveyard);
        resolved.assert_zone(
            &[
                other,
                both,
                blue_ground,
                black_ground,
                green,
                reach,
                artifact,
            ],
            Zone::Battlefield,
        );
        assert_priority_with_empty_stack(&runner);
    }
}

// CR 601.2c + CR 601.2e: An otherwise castable spell needs a legal choice for its mandatory target.
#[test]
fn wallop_without_a_qualifying_flier_is_not_castable() {
    for flying in [false, true] {
        let mut scenario = GameScenario::new();
        let spell = wallop_in_hand(&mut scenario);
        let mut creature = scenario.add_creature(P1, "Blue creature", 2, 2);
        creature.with_color(vec![ManaColor::Blue]);
        if flying {
            creature.flying();
        }
        let blue = creature.id();
        let green = scenario
            .add_creature(P1, "Green flier", 2, 2)
            .with_color(vec![ManaColor::Green])
            .flying()
            .id();
        let mut runner = scenario.build();
        assert_eq!(can_cast_object_now(runner.state(), P0, spell), flying);
        if flying {
            assert_required_targets(&runner, spell, &[blue]);
            let resolved = runner.cast(spell).target_object(blue).resolve();
            resolved.assert_zone(&[blue, spell], Zone::Graveyard);
            resolved.assert_zone(&[green], Zone::Battlefield);
        } else {
            assert!(legal_target_slots_for_castable_spell(runner.state(), spell).is_empty());
        }
        assert_priority_with_empty_stack(&runner);
    }
}

// CR 608.2b: Recheck flying on the chosen creature even when a different flier is still legal.
#[test]
fn wallop_rechecks_flying_on_its_announced_target() {
    for loses_flying in [false, true] {
        let mut scenario = GameScenario::new();
        let spell = wallop_in_hand(&mut scenario);
        let blue = scenario
            .add_creature(P1, "Blue flier", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .flying()
            .id();
        let black = scenario
            .add_creature(P0, "Black flier", 2, 2)
            .with_color(vec![ManaColor::Black])
            .flying()
            .id();
        let mut runner = scenario.build();
        assert_required_targets(&runner, spell, &[blue, black]);
        let mut cast = runner.cast(spell).target_object(blue).commit();
        let stack = &cast.state().stack;
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].source_id, spell);
        assert_eq!(
            stack[0].ability().expect("Wallop").targets,
            [TargetRef::Object(blue)]
        );
        assert!(has_keyword(&cast.state().objects[&blue], &Keyword::Flying));
        if loses_flying {
            let obj = cast.state_mut().objects.get_mut(&blue).unwrap();
            obj.keywords.retain(|kw| *kw != Keyword::Flying);
            obj.base_keywords.retain(|kw| *kw != Keyword::Flying);
            assert!(!has_keyword(obj, &Keyword::Flying));
        }
        let resolved = cast.resolve();
        resolved.assert_zone(
            &[blue],
            if loses_flying {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            },
        );
        resolved.assert_zone(&[black], Zone::Battlefield);
        resolved.assert_zone(&[spell], Zone::Graveyard);
        assert_priority_with_empty_stack(&runner);
    }
}

// CR 115.1a + CR 608.2c: Only the creature alternative in Broken Wings requires flying.
#[test]
fn broken_wings_keeps_flying_local_to_the_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Broken Wings",
            true,
            "Destroy target artifact, enchantment, or creature with flying.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        })
        .id();
    scenario.with_mana_pool(P0, pool(3, ManaType::Green));
    let artifact = scenario
        .add_creature(P1, "Plain artifact", 2, 2)
        .as_artifact()
        .id();
    let enchantment = scenario
        .add_creature(P1, "Plain enchantment", 2, 2)
        .as_enchantment()
        .id();
    let flier = scenario
        .add_creature(P1, "Flying creature", 2, 2)
        .flying()
        .id();
    let ground = scenario.add_creature(P1, "Ground creature", 2, 2).id();
    let mut runner = scenario.build();
    assert_required_targets(&runner, spell, &[artifact, enchantment, flier]);
    let resolved = runner.cast(spell).target_object(artifact).resolve();
    resolved.assert_zone(&[artifact, spell], Zone::Graveyard);
    resolved.assert_zone(&[enchantment, flier, ground], Zone::Battlefield);
    assert_priority_with_empty_stack(&runner);
}

/// Mystic Retrieval cast with flashback can't target itself (CR 601.2a + CR 601.2c).
#[test]
fn flashback_mystic_retrieval_is_not_its_own_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let retrieval = mystic_retrieval_in_graveyard(&mut scenario);
    let refuse = scenario.add_spell_to_graveyard(P0, "Refuse", true).id();
    let herd = scenario
        .add_spell_to_graveyard(P0, "Storm Herd", false)
        .id();
    scenario.with_mana_pool(P0, pool(3, ManaType::Red));
    let mut runner = scenario.build();

    assert!(cast_offered(&runner, retrieval));
    cast_from_graveyard(&mut runner, retrieval).expect("flashback Mystic Retrieval");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    let expected = objects(&[refuse, herd]);
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert_eq!(sorted(&target_slots[0].legal_targets), expected);
    assert_eq!(sorted(&selection.current_legal_targets), expected);
    assert!(runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(retrieval)),
        })
        .is_err());

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(herd)),
        })
        .expect("target Storm Herd");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&herd].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&retrieval].zone, Zone::Exile);
    assert_priority_with_empty_stack(&runner);
}

/// Mystic Retrieval with no other instant or sorcery card can't be cast with flashback (CR 601.2a + CR 601.2c).
#[test]
fn flashback_mystic_retrieval_without_another_target_is_not_castable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let retrieval = mystic_retrieval_in_graveyard(&mut scenario);
    scenario.add_creature_to_graveyard(P0, "Bear Card", 2, 2);
    scenario.with_mana_pool(P0, pool(3, ManaType::Red));
    let mut runner = scenario.build();

    assert!(!cast_offered(&runner, retrieval));
    let result = cast_from_graveyard(&mut runner, retrieval);
    assert!(
        matches!(&result, Err(EngineError::ActionNotAllowed(reason))
            if reason == "No legal targets available"),
        "{result:?}"
    );

    // CR 734.1: The rejected cast is reversed.
    assert_eq!(runner.state().objects[&retrieval].zone, Zone::Graveyard);
    assert!(runner.state().pending_cast.is_none());
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);
    assert_priority_with_empty_stack(&runner);
}

/// Memory's Journey cast with flashback can't target itself (CR 601.2a + CR 601.2c).
#[test]
fn flashback_memorys_journey_is_not_its_own_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let journey = scenario
        .add_spell_to_graveyard(P0, "Memory's Journey", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .from_oracle_text(MEMORYS_JOURNEY)
        .id();
    let bear = scenario
        .add_creature_to_graveyard(P0, "Bear Card", 2, 2)
        .id();
    scenario.add_creature_to_graveyard(P1, "Opp Card", 2, 2);
    scenario.with_mana_pool(P0, pool(1, ManaType::Green));
    let mut runner = scenario.build();

    cast_from_graveyard(&mut runner, journey).expect("flashback Memory's Journey");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(!target_slots[0].optional);
    assert_eq!(
        sorted(&target_slots[0].legal_targets),
        [TargetRef::Player(P0), TargetRef::Player(P1)]
    );
    assert!(target_slots.len() > 1 && target_slots[1..].iter().all(|slot| slot.optional));

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("target P0");
    let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(sorted(&selection.current_legal_targets), objects(&[bear]));

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("target Bear Card");
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("skip an optional card target");
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bear].zone, Zone::Library);
    assert_eq!(runner.state().objects[&journey].zone, Zone::Exile);
    assert_priority_with_empty_stack(&runner);
}

/// Cling to Dust cast with escape can't target itself but can target its escape fodder (CR 601.2a + CR 601.2c).
#[test]
fn escaped_cling_to_dust_is_not_its_own_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cling = scenario
        .add_spell_to_graveyard(P0, "Cling to Dust", true)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .from_oracle_text(CLING_TO_DUST)
        .id();
    let fodder: Vec<ObjectId> = (0..5)
        .map(|i| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Fodder {i}"), 1, 1)
                .id()
        })
        .collect();
    let opp_card = scenario
        .add_creature_to_graveyard(P1, "Opp Card", 2, 2)
        .id();
    scenario.with_mana_pool(P0, pool(4, ManaType::Black));
    let mut runner = scenario.build();
    let life = runner.state().players[0].life;

    cast_from_graveyard(&mut runner, cling).expect("escape Cling to Dust");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    let mut expected = fodder.clone();
    expected.push(opp_card);
    assert_eq!(target_slots.len(), 1);
    assert_eq!(sorted(&target_slots[0].legal_targets), objects(&expected));

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(opp_card)),
        })
        .expect("target Opp Card");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        choices,
        count: 5,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the escape exile cost, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(objects(choices), objects(&fodder));
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exile five other cards");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&opp_card].zone, Zone::Exile);
    assert_eq!(runner.state().players[0].life, life + 3);
    assert_priority_with_empty_stack(&runner);
}
