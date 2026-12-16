//! Surgical Extraction casts and resolves through public actions in Two-Headed
//! Giant. The synthetic mandatory-search case preserves the partial #3280 route.
//!
//! https://github.com/phase-rs/phase/issues/3280

use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::engine::{apply, EngineError};
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, PhyrexianShard, ShardChoice, ShardOptions, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const OWNER_AXIS_ALL_CARDS_NAME_HATE_ORACLE: &str = "Choose target card in a graveyard. Search its owner's graveyard, hand, and library for all cards with the same name as that card and exile them. Then that player shuffles.";
const SURGICAL_EXTRACTION: &str = "({B/P} can be paid with either {B} or 2 life.)\nChoose target card in a graveyard other than a basic land card. Search its owner's graveyard, hand, and library for any number of cards with the same name as that card and exile them. Then that player shuffles.";
const DEADLY_COVER_UP: &str = "As an additional cost to cast this spell, you may collect evidence 6.\nDestroy all creatures. If evidence was collected, exile a card from an opponent's graveyard. Then search its owner's graveyard, hand, and library for any number of cards with that name and exile them. That player shuffles, then draws a card for each card exiled from their hand this way.";
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn floating_mana(n: usize, ty: ManaType) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ty, ObjectId(0), false, vec![]))
        .collect()
}

#[test]
fn owner_axis_name_hate_exiles_all_same_name_cards_and_shuffles_owner_library() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let target_bolt = scenario
        .add_spell_to_graveyard(P1, "Lightning Bolt", true)
        .id();
    let other_bolt_gy = scenario
        .add_spell_to_graveyard(P1, "Lightning Bolt", true)
        .id();
    let bolt_hand = scenario.add_spell_to_hand(P1, "Lightning Bolt", true).id();
    let filler_lib = scenario
        .add_spell_to_library_top(P1, "Counterspell", true)
        .id();
    let bolt_lib = scenario
        .add_spell_to_library_top(P1, "Lightning Bolt", true)
        .id();
    let counterspell_gy = scenario
        .add_spell_to_graveyard(P1, "Counterspell", true)
        .id();

    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Owner-Axis Name Hate",
            true,
            OWNER_AXIS_ALL_CARDS_NAME_HATE_ORACLE,
        )
        .id();
    scenario.with_mana_pool(P0, floating_mana(1, ManaType::Black));

    let mut runner = scenario.build();
    let lib_before = runner.state().players[1].library.len();
    let outcome = runner.cast(spell).target_objects(&[target_bolt]).resolve();

    for &id in &[target_bolt, other_bolt_gy, bolt_hand, bolt_lib] {
        outcome.assert_zone(&[id], Zone::Exile);
    }
    outcome.assert_zone(&[counterspell_gy], Zone::Graveyard);
    outcome.assert_zone(&[filler_lib], Zone::Library);
    assert_eq!(
        runner.state().players[1].graveyard,
        vec![counterspell_gy].into(),
        "only non-matching graveyard cards may remain after same-name exile"
    );
    assert_eq!(
        runner.state().players[1].library.len(),
        lib_before - 1,
        "matching library cards must be exiled before shuffle; non-matching cards remain"
    );
}

fn extraction_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 3280);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Surgical Extraction", true, SURGICAL_EXTRACTION)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, floating_mana(1, ManaType::Black));
    (scenario, spell)
}

fn announce_extraction(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
    legal: &[ObjectId],
    basics: &[ObjectId],
    payment: Option<ShardChoice>,
) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Surgical Extraction");
    let mut chose_target = false;
    let mut chose_payment = false;
    loop {
        let action = match &runner.state().waiting_for {
            // CR 601.2c + CR 205.4c: One required graveyard target excludes basic lands.
            WaitingFor::TargetSelection {
                player: P0,
                pending_cast,
                target_slots,
                ..
            } => {
                assert!(!chose_target);
                chose_target = true;
                assert_eq!(pending_cast.object_id, spell);
                let [slot] = target_slots.as_slice() else {
                    panic!("expected one target slot")
                };
                assert!(!slot.optional);
                assert_eq!(
                    slot.legal_targets.len(),
                    legal.len(),
                    "{:?}",
                    slot.legal_targets
                );
                assert!(legal
                    .iter()
                    .all(|id| slot.legal_targets.contains(&TargetRef::Object(*id))));
                let prompt = runner.state().waiting_for.clone();
                for id in basics {
                    let result = runner.act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(*id)),
                    });
                    assert!(
                        matches!(result, Err(EngineError::InvalidAction(_))),
                        "{result:?}"
                    );
                    assert_eq!(runner.state().waiting_for, prompt);
                }
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                }
            }
            // CR 107.4f + CR 810.9a: Affordability uses the shared team total.
            WaitingFor::PhyrexianPayment {
                player: P0, shards, ..
            } => {
                assert!(!chose_payment);
                chose_payment = true;
                assert_eq!(
                    shards.as_slice(),
                    [PhyrexianShard {
                        shard_index: 0,
                        color: ManaColor::Black,
                        options: ShardOptions::ManaOrLife,
                    }]
                );
                GameAction::SubmitPhyrexianChoices {
                    choices: vec![payment.expect("both payment options are available")],
                }
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected Surgical Extraction cast prompt: {other:?}"),
        };
        runner
            .act(action)
            .expect("advance Surgical Extraction cast");
    }

    // CR 601.2i: Both announcement and payment finished, and the stack pins the chosen target.
    assert!(chose_target);
    assert_eq!(chose_payment, payment.is_some());
    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
    assert_eq!(state.stack.len(), 1);
    let entry = &state.stack[0];
    assert_eq!((entry.id, entry.controller), (spell, P0));
    let ability = entry
        .ability()
        .expect("Surgical Extraction's spell ability");
    assert_eq!(ability.targets.as_slice(), [TargetRef::Object(target)]);
    assert_eq!(
        declared_targets_in_chain(ability),
        [TargetRef::Object(target)]
    );
}

#[test]
fn surgical_extraction_phyrexian_payment_uses_team_life_and_seat_mana() {
    for (teammate_life, choice, life_paid, mana_left) in [
        (15, Some(ShardChoice::PayLife), 2, 1),
        (15, Some(ShardChoice::PayMana), 0, 0),
        (0, None, 0, 0),
    ] {
        let (mut scenario, spell) = extraction_scenario();
        scenario.with_life(P0, 1).with_life(P1, teammate_life);
        let target = scenario
            .add_spell_to_graveyard(P2, "Lightning Bolt", true)
            .id();
        let other = scenario
            .add_spell_to_graveyard(P3, "Counterspell", true)
            .id();
        let mut runner = scenario.build();
        let before = runner.state();
        let opposing_life = (before.players[2].life, before.players[3].life);
        let opposing_total = team_life_total(before, P2);
        assert_eq!(team_life_total(before, P0), 1 + teammate_life);
        assert_eq!(team_life_total(before, P1), 1 + teammate_life);
        assert_eq!(before.players[0].mana_pool.total(), 1);
        announce_extraction(&mut runner, spell, target, &[target, other], &[], choice);

        // CR 107.4f + CR 118.3 + CR 810.9: Pay from the caster's pool or deduct
        // two from the caster's stored life and the team's shared life total.
        let state = runner.state();
        assert_eq!(state.players[0].mana_pool.total(), mana_left);
        assert_eq!(state.players[0].life, 1 - life_paid);
        assert_eq!(state.players[1].life, teammate_life);
        assert_eq!(team_life_total(state, P0), 1 + teammate_life - life_paid);
        assert_eq!(team_life_total(state, P1), 1 + teammate_life - life_paid);
        assert_eq!(
            (state.players[2].life, state.players[3].life),
            opposing_life
        );
        assert_eq!(team_life_total(state, P2), opposing_total);
        assert_eq!(team_life_total(state, P3), opposing_total);
    }
}

#[test]
fn surgical_extraction_targets_nonbasic_lands_and_nonland_graveyard_cards() {
    let (mut scenario, spell) = extraction_scenario();
    let nonland = scenario
        .add_spell_to_graveyard(P2, "Lightning Bolt", true)
        .id();
    scenario.add_spell_to_hand(P2, "Lightning Bolt", true);
    let other = scenario
        .add_spell_to_graveyard(P3, "Counterspell", true)
        .id();
    // CR 205.4c + CR 305.6: A basic land subtype does not confer the Basic supertype.
    let dual = scenario
        .add_land_to_graveyard(P2, "Watery Grave")
        .with_subtypes(vec!["Island", "Swamp"])
        .id();
    let island = scenario
        .add_land_to_graveyard(P1, "Island")
        .with_subtypes(vec!["Island"])
        .as_basic()
        .id();
    let snow = scenario
        .add_land_to_graveyard(P3, "Snow-Covered Island")
        .with_subtypes(vec!["Island"])
        .as_basic()
        .as_snow()
        .id();
    announce_extraction(
        &mut scenario.build(),
        spell,
        dual,
        &[nonland, other, dual],
        &[island, snow],
        Some(ShardChoice::PayMana),
    );
}

struct ExtractionSearch {
    runner: GameRunner,
    spell: ObjectId,
    target: ObjectId,
    matches: [(ObjectId, Zone); 3],
    decoys: Vec<(ObjectId, Zone)>,
    foreign_graveyard: ObjectId,
}

impl ExtractionSearch {
    fn cast() -> Self {
        let (mut scenario, spell) = extraction_scenario();
        let target = scenario
            .add_spell_to_graveyard(P2, "Lightning Bolt", true)
            .id();
        let mut add_copies = |owner, name| {
            [
                (
                    scenario.add_spell_to_graveyard(owner, name, true).id(),
                    Zone::Graveyard,
                ),
                (
                    scenario.add_spell_to_hand(owner, name, true).id(),
                    Zone::Hand,
                ),
                (
                    scenario.add_spell_to_library_top(owner, name, true).id(),
                    Zone::Library,
                ),
            ]
        };
        let matches = add_copies(P2, "Lightning Bolt");
        let mut decoys = Vec::new();
        decoys.extend(add_copies(P2, "Counterspell"));
        decoys.extend(add_copies(P0, "Lightning Bolt"));
        let opposing_teammate = add_copies(P3, "Lightning Bolt");
        decoys.extend(opposing_teammate);
        let mut runner = scenario.build();
        let legal: Vec<_> = [(target, Zone::Graveyard)]
            .iter()
            .chain(&matches)
            .chain(&decoys)
            .filter_map(|&(id, zone)| (zone == Zone::Graveyard).then_some(id))
            .collect();
        announce_extraction(
            &mut runner,
            spell,
            target,
            &legal,
            &[],
            Some(ShardChoice::PayMana),
        );
        Self {
            runner,
            spell,
            target,
            matches,
            decoys,
            foreign_graveyard: opposing_teammate[0].0,
        }
    }

    fn pass_teams(&mut self) -> Vec<GameEvent> {
        // CR 805.5b: Both teams pass priority to resolve the committed spell.
        let mut events = self.runner.pass_holding_team().unwrap();
        events.extend(self.runner.pass_holding_team().unwrap());
        events
    }

    fn assert_offer(&self) {
        // CR 108.3 + CR 201.2a + CR 608.2c + CR 701.23a + CR 810.5: P0 searches
        // only the named card's owner's zones, using the announced card's name.
        let WaitingFor::SearchChoice {
            player: P0,
            library_owner: Some(P2),
            cards,
            up_to: true,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected P0 to search P2's zones: {:?}",
                self.runner.state().waiting_for
            );
        };
        let mut expected = self.matches.map(|(id, _)| id).to_vec();
        expected.push(self.target);
        assert_eq!(cards.len(), expected.len(), "{cards:?}");
        assert!(expected.iter().all(|id| cards.contains(id)), "{cards:?}");
        assert_eq!(self.runner.state().objects[&self.spell].zone, Zone::Stack);
    }

    fn assert_zones(&self, selected: &[(ObjectId, Zone)]) {
        for &(id, zone) in [(self.target, Zone::Graveyard)]
            .iter()
            .chain(&self.matches)
            .chain(&self.decoys)
        {
            let expected = if selected.iter().any(|(chosen, _)| *chosen == id) {
                Zone::Exile
            } else {
                zone
            };
            assert_eq!(self.runner.state().objects[&id].zone, expected, "{id:?}");
        }
    }

    fn assert_finished(&self) {
        let state = self.runner.state();
        assert_eq!(state.objects[&self.spell].zone, Zone::Graveyard);
        assert!(state.players[0].graveyard.contains(&self.spell));
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        assert!(state.active_library_searches.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    fn select_and_assert_resolution(&mut self, selected: &[(ObjectId, Zone)]) {
        // CR 107.1c + CR 608.2c + CR 701.13a + CR 701.24a: Only the chosen
        // cards move to exile, followed by one shuffle of the announced owner's library.
        let events = self
            .runner
            .act(GameAction::SelectCards {
                cards: selected.iter().map(|&(id, _)| id).collect(),
            })
            .expect("P0 submits the search selection")
            .events;
        let exiles: Vec<_> = events
            .iter()
            .enumerate()
            .filter_map(|(idx, event)| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(from),
                    to: Zone::Exile,
                    ..
                } => Some((idx, (*object_id, *from))),
                _ => None,
            })
            .collect();
        assert_eq!(exiles.len(), selected.len(), "{events:?}");
        let shuffles = shuffle_events(&events);
        let [(shuffle, P2)] = shuffles.as_slice() else {
            panic!("expected exactly one shuffle, by P2: {shuffles:?}")
        };
        for card in selected {
            assert_eq!(
                exiles
                    .iter()
                    .filter(|(idx, moved)| idx < shuffle && moved == card)
                    .count(),
                1,
                "{events:?}"
            );
        }
        self.assert_zones(selected);
        // CR 608.2n: Finishing the search and shuffle puts the instant in its owner's graveyard.
        self.assert_finished();
    }
}

fn shuffle_events(events: &[GameEvent]) -> Vec<(usize, PlayerId)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(idx, event)| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some((idx, *player_id)),
            _ => None,
        })
        .collect()
}

#[test]
fn surgical_extraction_searches_the_owners_zones_and_exiles_only_the_casters_choices() {
    let mut search = ExtractionSearch::cast();
    search.pass_teams();
    search.assert_offer();
    let prompt = search.runner.state().waiting_for.clone();
    let offered_graveyard = search.matches[0].0;

    // CR 608.2c + CR 608.2d: The caster chooses from the offered cards.
    for actor in [P1, P2, P0] {
        let candidate = if actor == P0 {
            search.foreign_graveyard
        } else {
            offered_graveyard
        };
        let result = apply(
            search.runner.state_mut(),
            actor,
            GameAction::SelectCards {
                cards: vec![candidate],
            },
        );
        if actor == P0 {
            assert!(
                matches!(result, Err(EngineError::InvalidAction(ref reason)) if reason == "Selected search cards must be distinct and in the offered pool"),
                "{result:?}"
            );
        } else {
            assert!(
                matches!(result, Err(EngineError::WrongPlayer)),
                "{result:?}"
            );
        }
        assert_eq!(search.runner.state().waiting_for, prompt);
        search.assert_offer();
        search.assert_zones(&[]);
    }
    let selected = search.matches;
    search.select_and_assert_resolution(&selected);
}

#[test]
fn surgical_extraction_shuffles_the_owner_after_exiling_the_announced_target() {
    let mut search = ExtractionSearch::cast();
    search.pass_teams();
    search.assert_offer();
    // CR 608.2c + CR 608.2h: The owner still shuffles after the spell moves its target.
    search.select_and_assert_resolution(&[(search.target, Zone::Graveyard)]);
}

#[test]
fn surgical_extraction_allows_zero_cards_and_still_shuffles_the_owner() {
    let mut search = ExtractionSearch::cast();
    search.pass_teams();
    search.assert_offer();
    // CR 107.1c: An "any number" choice includes zero, even when matches exist.
    search.select_and_assert_resolution(&[]);
}

#[test]
fn deadly_cover_up_shuffles_the_owner_when_no_copies_remain_to_find() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Deadly Cover-Up", false, DEADLY_COVER_UP)
        .with_mana_cost(ManaCost::zero())
        .id();
    let evidence = scenario
        .add_spell_to_graveyard(P0, "Farewell", false)
        .with_mana_cost(ManaCost::generic(6))
        .id();
    let seed = scenario
        .add_spell_to_graveyard(P1, "Lightning Bolt", true)
        .id();
    scenario.add_spell_to_library_top(P1, "Counterspell", true);
    scenario.add_spell_to_library_top(P1, "Opt", true);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // CR 601.2b + CR 701.59a: Elect the additional cost and exile six mana value.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::CollectEvidenceChoice { player: P0, minimum_mana_value: 6, cards, .. }
            if cards.as_slice() == [evidence]
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![evidence],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&evidence].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);

    let mut events = runner.pass_holding_team().unwrap();
    events.extend(runner.pass_holding_team().unwrap());
    if let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for {
        assert_eq!(*player, P0);
        assert_eq!(cards.as_slice(), [seed]);
        events.extend(
            runner
                .act(GameAction::SelectCards { cards: vec![seed] })
                .unwrap()
                .events,
        );
    }

    // CR 108.3 + CR 608.2c + CR 701.23a + CR 701.24a: Exile removes the only
    // match before the search starts, but its owner still shuffles once.
    assert_eq!(runner.state().objects[&seed].zone, Zone::Exile);
    assert!(events.iter().any(|event| matches!(event,
        GameEvent::EffectResolved { source_id, kind: EffectKind::SearchLibrary, .. } if *source_id == spell
    )));
    assert!(matches!(shuffle_events(&events).as_slice(), [(_, P1)]));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn surgical_extraction_cannot_resolve_after_its_only_target_leaves_the_graveyard() {
    let (mut scenario, spell) = extraction_scenario();
    let target = scenario
        .add_spell_to_graveyard(P2, "Lightning Bolt", true)
        .id();
    let spare = scenario
        .add_spell_to_graveyard(P2, "Lightning Bolt", true)
        .id();
    let cremate = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Cremate",
            true,
            "Exile target card from a graveyard.\nDraw a card.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let drawn = scenario
        .add_spell_to_library_top(P2, "Counterspell", true)
        .id();
    scenario.with_mana_pool(P2, floating_mana(1, ManaType::Black));
    let mut runner = scenario.build();
    announce_extraction(
        &mut runner,
        spell,
        target,
        &[target, spare],
        &[],
        Some(ShardChoice::PayMana),
    );

    // CR 117.1a + CR 805.5b: After the first team passes, P2 can respond with an instant.
    runner.pass_holding_team().unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    ));
    runner.cast(cremate).target_object(target).commit();
    runner.pass_holding_team().unwrap();
    runner.pass_holding_team().unwrap();

    // CR 701.13a + CR 121.1: Cremate exiled the announced target and drew a card.
    let state = runner.state();
    assert_eq!(state.objects[&target].zone, Zone::Exile);
    assert_eq!(state.objects[&drawn].zone, Zone::Hand);
    assert_eq!(state.objects[&spare].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spell].zone, Zone::Stack);

    // CR 400.7 + CR 608.2b: An illegal sole target prevents resolution, even
    // with another copy in the same graveyard. The spell goes to its owner's graveyard.
    let mut events = runner.pass_holding_team().unwrap();
    events.extend(runner.pass_holding_team().unwrap());
    assert!(events.iter().any(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Graveyard, .. } if *object_id == spell
    )), "{events:?}");
    assert!(!events.iter().any(|event| matches!(event,
        GameEvent::EffectResolved { source_id, kind: EffectKind::SearchLibrary, .. } if *source_id == spell
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::SearchedLibrary,
            ..
        }
    )));
    assert!(shuffle_events(&events).is_empty());
    let state = runner.state();
    assert_eq!(state.objects[&target].zone, Zone::Exile);
    assert_eq!(state.objects[&spare].zone, Zone::Graveyard);
    assert!(state.players[0].graveyard.contains(&spell));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.active_library_searches.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}
