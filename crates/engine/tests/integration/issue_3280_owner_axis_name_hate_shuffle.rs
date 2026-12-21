//! Surgical Extraction casts and resolves through public actions in Two-Headed
//! Giant. The synthetic mandatory-search case preserves the partial #3280 route.
//! Four-seat free-for-all tests (Surgical Extraction, Deadly Cover-Up, The End)
//! separate the active player, the caster and the searched player, so "that
//! player" must be the player whose zones the search examined, and
//! released-checkpoint restores of a paused search resume with the same player.
//! A commandeered Green Sun's Zenith (owner P1, controller P0) checks that the
//! search handoff binds only the search's own readers: its terminal "Shuffle ~
//! into its owner's library" keeps reading Zenith's owner, live and from an
//! emulated v0.124.0 checkpoint whose parser lowered that reader to the
//! parent-owner relation.
//!
//! https://github.com/phase-rs/phase/issues/3280

use std::collections::BTreeSet;

use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::engine::{apply, EngineError};
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    Effect, EffectKind, LibraryShuffleMode, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PhyrexianShard, ShardChoice, ShardOptions, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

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

/// Rewrite every Shuffle/Draw player reader of the parked continuation `node`,
/// above any nested search, to `reader`; returns how many were rewritten.
fn rewrite_tail_readers(node: &mut ResolvedAbility, reader: &TargetFilter) -> usize {
    let own = match &mut node.effect {
        Effect::Shuffle { target } | Effect::Draw { target, .. } => {
            *target = reader.clone();
            1
        }
        // A nested search owns its own continuation.
        Effect::SearchLibrary { .. } => return 0,
        _ => 0,
    };
    own + node
        .child_links_mut()
        .map(|(_, child)| rewrite_tail_readers(child, reader))
        .sum::<usize>()
}

/// The Shuffle/Draw player readers of the parked continuation `node`, above
/// any nested search, in declaration order.
fn tail_readers(node: &ResolvedAbility) -> Vec<TargetFilter> {
    let own = match &node.effect {
        Effect::Shuffle { target } | Effect::Draw { target, .. } => Some(target.clone()),
        // A nested search owns its own continuation.
        Effect::SearchLibrary { .. } => return Vec::new(),
        _ => None,
    };
    own.into_iter()
        .chain(
            node.child_links()
                .flat_map(|(_, child)| tail_readers(child)),
        )
        .collect()
}

/// Capture `runner`'s game and restore it through the same trusted envelope
/// (`PersistedGameState`) that `serialize_trusted_game_state` writes and
/// `prepare_restored_game_state` reads.
fn roundtrip_trusted_checkpoint(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.capture_rng_word_pos();
    let wire = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    *runner.state_mut() = serde_json::from_value::<PersistedGameState>(wire)
        .expect("a released SearchChoice checkpoint decodes")
        .into_game_state()
        .expect("a released SearchChoice checkpoint restores");
}

/// CR 608.2c: Emulate a v0.146.0 SearchChoice checkpoint: restore the parked
/// tail's readers to the released object-relative `reader` (the only
/// difference between the released and current Surgical Extraction chains),
/// then roundtrip the game through the trusted envelope
/// ([`roundtrip_trusted_checkpoint`]).
fn restore_released_checkpoint(runner: &mut GameRunner, reader: TargetFilter, readers: usize) {
    let frame = runner
        .state_mut()
        .active_ability_continuation_frame_mut()
        .expect("the search parks its tail");
    assert_eq!(
        rewrite_tail_readers(&mut frame.pending.chain, &reader),
        readers
    );
    roundtrip_trusted_checkpoint(runner);
    let restored = runner
        .state()
        .active_ability_continuation()
        .expect("the parked tail survives the restore");
    assert_eq!(tail_readers(&restored.chain), vec![reader; readers]);
}

/// The searched player the persisted decision control of `searcher`'s paused
/// search names (CR 701.23a).
fn persisted_searched_zone_owner(runner: &GameRunner, searcher: PlayerId) -> Option<PlayerId> {
    runner
        .state()
        .active_search_decision_controls
        .get(&searcher)
        .map(|decision| decision.searched_zone_owner)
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
fn surgical_extraction_released_checkpoint_zero_cards_shuffles_the_owner_in_two_headed_giant() {
    let mut search = ExtractionSearch::cast();
    search.pass_teams();
    search.assert_offer();
    restore_released_checkpoint(&mut search.runner, TargetFilter::ParentTargetOwner, 1);
    // CR 810.2 + CR 701.23a: The restored prompt still has P0 searching the
    // opposing team's P2, and the persisted decision control still names P2.
    search.assert_offer();
    assert_eq!(persisted_searched_zone_owner(&search.runner, P0), Some(P2));
    // CR 107.1c + CR 608.2c + CR 701.24a: Zero cards; the searched owner P2,
    // not the caster P0 or its teammate, shuffles once.
    search.select_and_assert_resolution(&[]);
}

/// Announce Deadly Cover-Up with its optional collect-evidence cost paid by
/// exiling `evidence` (CR 601.2b + CR 701.59a), leaving it on the stack.
/// `exiled` is the opponent-graveyard card P0 picks and the set offered; with
/// a single opponent-graveyard card (`None`) the engine asks nothing. The
/// cast-time prompt is a known pre-existing deviation from the printed card,
/// whose choice is untargeted and made on resolution (CR 115.1, CR 608.2c).
fn cast_deadly_cover_up_with_evidence(
    runner: &mut GameRunner,
    spell: ObjectId,
    evidence: ObjectId,
    exiled: Option<(ObjectId, BTreeSet<ObjectId>)>,
) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    if let Some((choice, offered)) = exiled {
        // Pre-existing engine behaviour, not the printed rules: Deadly Cover-Up's
        // untargeted "exile a card from an opponent's graveyard" (CR 115.1, CR 608.2c)
        // is asked here as a cast-time target, before the collect-evidence decision
        // (CR 601.2b precedes CR 601.2c). This helper drives whatever the engine asks so
        // the search/shuffle assertions can run. Update it when that lowering is fixed.
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P0 to choose the exiled card: {:?}",
                runner.state().waiting_for
            );
        };
        let [slot] = target_slots.as_slice() else {
            panic!("expected one slot: {target_slots:?}")
        };
        let legal: BTreeSet<_> = slot
            .legal_targets
            .iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            .collect();
        assert_eq!(legal, offered);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(choice)),
            })
            .unwrap();
    }
    // CR 601.2b + CR 701.59a: Elect the additional cost and exile six mana value.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .unwrap();
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::CollectEvidenceChoice { player: P0, minimum_mana_value: 6, cards, .. }
                if cards.as_slice() == [evidence]
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![evidence],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&evidence].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

/// The ids of `player`'s hand and library cards — the hidden cards a search
/// of that player's zones looks at (CR 701.23a).
fn hidden_zone_cards(runner: &GameRunner, player: PlayerId) -> BTreeSet<ObjectId> {
    let player = &runner.state().players[player.0 as usize];
    player
        .hand
        .iter()
        .chain(player.library.iter())
        .copied()
        .collect()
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
    scenario.add_spell_to_hand(P1, "Shock", true);
    scenario.add_spell_to_library_top(P1, "Counterspell", true);
    scenario.add_spell_to_library_top(P1, "Opt", true);
    // The caster's own library: a search of the wrong player's zones would
    // look at these instead.
    let caster_decoys = [
        scenario.add_spell_to_library_top(P0, "Shock", true).id(),
        scenario.add_spell_to_library_top(P0, "Opt", true).id(),
    ];
    let mut runner = scenario.build();
    // The only opponent-graveyard card is exiled without a prompt.
    cast_deadly_cover_up_with_evidence(&mut runner, spell, evidence, None);
    let owner_hidden = hidden_zone_cards(&runner, P1);
    assert_eq!(owner_hidden.len(), 3);

    let mut events = runner.pass_holding_team().unwrap();
    events.extend(runner.pass_holding_team().unwrap());

    // CR 108.3 + CR 608.2c + CR 701.23a + CR 701.24a: Exile removes the only
    // match before the search starts, but its owner still shuffles once.
    assert_eq!(runner.state().objects[&seed].zone, Zone::Exile);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::PlayerPerformedAction {
            player_id: P0,
            action: PlayerActionKind::SearchedLibrary,
            ..
        }
    )));
    // CR 701.23a: "To search for a card in a zone, look at all cards in that
    // zone" — the caster looked at exactly the owner's hidden cards, before
    // the owner shuffled.
    let views: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(idx, event)| match event {
            GameEvent::HiddenSearchViewed {
                searcher: P0,
                cards,
                ..
            } => Some((idx, cards)),
            _ => None,
        })
        .collect();
    let [(view_idx, viewed)] = views.as_slice() else {
        panic!("expected exactly one hidden search view by P0: {events:?}")
    };
    assert!(viewed.iter().all(|view| view.owner == P1), "{viewed:?}");
    let viewed_ids: BTreeSet<_> = viewed.iter().map(|view| view.identity.object_id).collect();
    assert_eq!(viewed_ids, owner_hidden);
    assert!(caster_decoys.iter().all(|id| !viewed_ids.contains(id)));
    let shuffles = shuffle_events(&events);
    let [(shuffle_idx, P1)] = shuffles.as_slice() else {
        panic!("expected exactly one shuffle, by P1: {shuffles:?}")
    };
    assert!(view_idx < shuffle_idx);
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

/// A four-seat free-for-all in P0's precombat main phase, so the active
/// player, the caster and the searched player can all differ.
fn four_seat_scenario(seed: u64) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 4, seed);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Pass priority around the table until the top spell's resolution stops at a
/// prompt or the stack empties, collecting the events.
fn pass_until_resolution_stops(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
        events.extend(runner.pass_holding_team().unwrap());
    }
    panic!("resolution never stopped: {:?}", runner.state().waiting_for);
}

/// CR 117.3d + CR 117.1a: The active player P0 passes, P1 casts `spell` at
/// `target` with priority, and every seat passes until it resolves.
fn cast_by_p1_on_p0s_turn(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
) -> Vec<GameEvent> {
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(spell).target_object(target).commit();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    pass_until_resolution_stops(runner)
}

/// The spell finished resolving: it is in its owner's graveyard and nothing is
/// pending (CR 608.2n).
fn assert_resolution_finished(runner: &GameRunner, spell: ObjectId, owner: PlayerId) {
    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.players[owner.0 as usize].graveyard.contains(&spell));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.active_library_searches.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

fn hand_sizes(runner: &GameRunner) -> Vec<usize> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.hand.len())
        .collect()
}

/// Surgical Extraction cast by P1 on P0's turn at P2's graveyard Lightning
/// Bolt; P2 also has Bolts in hand and library, P3 and P0 hold Bolt decoys.
struct FourSeatExtraction {
    runner: GameRunner,
    spell: ObjectId,
    owner_bolts: BTreeSet<ObjectId>,
    decoys: Vec<(ObjectId, Zone)>,
}

impl FourSeatExtraction {
    fn cast_to_search_choice() -> Self {
        let mut scenario = four_seat_scenario(3280);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P1, "Surgical Extraction", true, SURGICAL_EXTRACTION)
            .with_mana_cost(ManaCost::zero())
            .id();
        let target = scenario
            .add_spell_to_graveyard(P2, "Lightning Bolt", true)
            .id();
        scenario.add_spell_to_hand(P2, "Lightning Bolt", true);
        scenario.add_spell_to_library_top(P2, "Lightning Bolt", true);
        scenario.add_spell_to_library_top(P2, "Counterspell", true);
        let mut decoys = Vec::new();
        for owner in [P3, P0] {
            decoys.push((
                scenario
                    .add_spell_to_graveyard(owner, "Lightning Bolt", true)
                    .id(),
                Zone::Graveyard,
            ));
            decoys.push((
                scenario
                    .add_spell_to_hand(owner, "Lightning Bolt", true)
                    .id(),
                Zone::Hand,
            ));
            decoys.push((
                scenario
                    .add_spell_to_library_top(owner, "Lightning Bolt", true)
                    .id(),
                Zone::Library,
            ));
        }
        scenario.add_spell_to_library_top(P1, "Counterspell", true);
        let mut runner = scenario.build();
        let owner_bolts: BTreeSet<_> = runner
            .state()
            .objects
            .values()
            .filter(|obj| {
                obj.owner == P2
                    && obj.name == "Lightning Bolt"
                    && matches!(obj.zone, Zone::Graveyard | Zone::Hand | Zone::Library)
            })
            .map(|obj| obj.id)
            .collect();
        assert_eq!(owner_bolts.len(), 3);
        assert!(owner_bolts.contains(&target));

        cast_by_p1_on_p0s_turn(&mut runner, spell, target);
        // CR 108.3 + CR 608.2c + CR 701.23a: P1 searches the owner P2's zones —
        // not its own, the active player's, or P3's — for every P2 Bolt.
        let WaitingFor::SearchChoice {
            player: P1,
            library_owner: Some(P2),
            cards,
            up_to: true,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P1 to search P2's zones: {:?}",
                runner.state().waiting_for
            );
        };
        let offered: BTreeSet<_> = cards.iter().copied().collect();
        assert_eq!(offered, owner_bolts);
        assert_eq!(cards.len(), owner_bolts.len());
        Self {
            runner,
            spell,
            owner_bolts,
            decoys,
        }
    }

    fn assert_nothing_moved(&self) {
        for &(id, zone) in &self.decoys {
            assert_eq!(self.runner.state().objects[&id].zone, zone, "{id:?}");
        }
    }
}

#[test]
fn surgical_extraction_zero_card_choice_shuffles_the_searched_owner_in_four_seats() {
    let mut search = FourSeatExtraction::cast_to_search_choice();
    // CR 107.1c + CR 608.2c + CR 701.24a: An "any number" choice of zero
    // still ends with "that player" — the searched owner P2 — shuffling.
    let events = search
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("P1 submits an empty selection")
        .events;
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                to: Zone::Exile,
                ..
            }
        )),
        "{events:?}"
    );
    let shuffles = shuffle_events(&events);
    assert!(
        matches!(shuffles.as_slice(), [(_, P2)]),
        "expected exactly one shuffle, by P2: {shuffles:?}"
    );
    for id in &search.owner_bolts {
        assert_ne!(search.runner.state().objects[id].zone, Zone::Exile);
    }
    search.assert_nothing_moved();
    assert_resolution_finished(&search.runner, search.spell, P1);
}

#[test]
fn surgical_extraction_owner_concession_during_choice_shuffles_no_one() {
    let mut search = FourSeatExtraction::cast_to_search_choice();
    // CR 800.4a: The searched owner leaves the game during the choice; "that
    // player" no longer exists, so no one — not the caster or the active
    // player — shuffles.
    let events = search
        .runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes")
        .events;
    assert!(events
        .iter()
        .any(|event| matches!(event, GameEvent::PlayerEliminated { player_id: P2 })));
    assert!(
        shuffle_events(&events).is_empty(),
        "no living player stands in for the departed owner: {events:?}"
    );
    assert!(!search.runner.state().players[0].library.is_empty());
    assert!(!search.runner.state().players[1].library.is_empty());
    search.assert_nothing_moved();
    assert_resolution_finished(&search.runner, search.spell, P1);
}

/// Restore an emulated released checkpoint of the four-seat Surgical
/// Extraction choice and assert the restored prompt and decision control.
fn restore_four_seat_extraction_checkpoint(search: &mut FourSeatExtraction) {
    restore_released_checkpoint(&mut search.runner, TargetFilter::ParentTargetOwner, 1);
    // CR 108.3 + CR 701.23a: The restored prompt still has P1 searching the
    // owner P2's zones, and the persisted decision control still names P2.
    assert!(
        matches!(
            search.runner.state().waiting_for,
            WaitingFor::SearchChoice {
                player: P1,
                library_owner: Some(P2),
                ..
            }
        ),
        "{:?}",
        search.runner.state().waiting_for
    );
    assert_eq!(persisted_searched_zone_owner(&search.runner, P1), Some(P2));
}

#[test]
fn surgical_extraction_released_checkpoint_zero_cards_shuffles_the_searched_owner_in_four_seats() {
    let mut search = FourSeatExtraction::cast_to_search_choice();
    restore_four_seat_extraction_checkpoint(&mut search);
    // CR 107.1c + CR 608.2c + CR 701.24a: An "any number" choice of zero
    // after the restore still ends with "that player" — the searched owner
    // P2, not the caster P1 — shuffling exactly once.
    let events = search
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("P1 submits an empty selection")
        .events;
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                to: Zone::Exile,
                ..
            }
        )),
        "{events:?}"
    );
    let shuffles = shuffle_events(&events);
    assert!(
        matches!(shuffles.as_slice(), [(_, P2)]),
        "expected exactly one shuffle, by P2: {shuffles:?}"
    );
    for id in &search.owner_bolts {
        assert_ne!(search.runner.state().objects[id].zone, Zone::Exile);
    }
    search.assert_nothing_moved();
    assert_resolution_finished(&search.runner, search.spell, P1);
}

#[test]
fn surgical_extraction_released_checkpoint_owner_concession_shuffles_no_one() {
    let mut search = FourSeatExtraction::cast_to_search_choice();
    restore_four_seat_extraction_checkpoint(&mut search);
    // CR 800.4a: The searched owner leaves the game during the restored
    // choice; "that player" no longer exists, so no one — not the caster or
    // the active player — shuffles.
    let events = search
        .runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes")
        .events;
    assert!(events
        .iter()
        .any(|event| matches!(event, GameEvent::PlayerEliminated { player_id: P2 })));
    assert!(
        shuffle_events(&events).is_empty(),
        "no living player stands in for the departed owner: {events:?}"
    );
    assert!(!search.runner.state().players[0].library.is_empty());
    assert!(!search.runner.state().players[1].library.is_empty());
    search.assert_nothing_moved();
    assert_resolution_finished(&search.runner, search.spell, P1);
}

#[test]
fn deadly_cover_up_no_candidate_search_shuffles_the_searched_owner_in_four_seats() {
    let mut scenario = four_seat_scenario(3281);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Deadly Cover-Up", false, DEADLY_COVER_UP)
        .with_mana_cost(ManaCost::zero())
        .id();
    let evidence = scenario
        .add_spell_to_graveyard(P0, "Farewell", false)
        .with_mana_cost(ManaCost::generic(6))
        .id();
    let p1_card = scenario
        .add_spell_to_graveyard(P1, "Counterspell", true)
        .id();
    let seed = scenario
        .add_spell_to_graveyard(P2, "Lightning Bolt", true)
        .id();
    let p3_card = scenario.add_spell_to_graveyard(P3, "Opt", true).id();
    for player in [P0, P1, P2, P3] {
        scenario.add_spell_to_hand(player, "Shock", true);
        scenario.add_spell_to_library_top(player, "Counterspell", true);
    }
    let mut runner = scenario.build();
    // P0 picks P2's Lightning Bolt among all three opponents' graveyard cards.
    cast_deadly_cover_up_with_evidence(
        &mut runner,
        spell,
        evidence,
        Some((seed, BTreeSet::from([p1_card, seed, p3_card]))),
    );
    let owner_hidden = hidden_zone_cards(&runner, P2);
    assert_eq!(owner_hidden.len(), 2);
    let others_hidden: BTreeSet<_> = [P0, P1, P3]
        .into_iter()
        .flat_map(|player| hidden_zone_cards(&runner, player))
        .collect();
    let hands_before = hand_sizes(&runner);
    let events = pass_until_resolution_stops(&mut runner);
    // CR 701.23a: No card in the searched zones matches the description, so there is
    // nothing to choose and no choice is offered.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );

    // CR 108.3 + CR 608.2c + CR 701.23a + CR 701.24a: the search of the owner
    // P2's zones finds nothing, and "that player" is still P2, not the first
    // opponent in seat order.
    assert_eq!(runner.state().objects[&seed].zone, Zone::Exile);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::PlayerPerformedAction {
            player_id: P0,
            action: PlayerActionKind::SearchedLibrary,
            ..
        }
    )));
    // CR 701.23a: "To search for a card in a zone, look at all cards in that
    // zone" — P0 looked at exactly the owner P2's hidden cards, before P2
    // shuffled; P1 and P3 hold the same names in their hidden zones.
    let views: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(idx, event)| match event {
            GameEvent::HiddenSearchViewed {
                searcher: P0,
                cards,
                ..
            } => Some((idx, cards)),
            _ => None,
        })
        .collect();
    let [(view_idx, viewed)] = views.as_slice() else {
        panic!("expected exactly one hidden search view by P0: {events:?}")
    };
    assert!(viewed.iter().all(|view| view.owner == P2), "{viewed:?}");
    let viewed_ids: BTreeSet<_> = viewed.iter().map(|view| view.identity.object_id).collect();
    assert_eq!(viewed_ids, owner_hidden);
    assert!(viewed_ids.is_disjoint(&others_hidden));
    let shuffles = shuffle_events(&events);
    let [(shuffle_idx, P2)] = shuffles.as_slice() else {
        panic!("expected exactly one shuffle, by P2: {shuffles:?}")
    };
    assert!(view_idx < shuffle_idx);
    // No card was exiled from P2's hand, so P2 draws none.
    assert_eq!(hand_sizes(&runner), hands_before);
    assert_resolution_finished(&runner, spell, P0);
}

const THE_END: &str = "This spell costs {2} less to cast if your life total is 5 or less.\nExile target creature or planeswalker. Search its controller's graveyard, hand, and library for any number of cards with the same name as that permanent and exile them. That player shuffles, then draws a card for each card exiled from their hand this way.";

/// The End cast by P1 on P0's turn at a Grizzly Bears owned by P3 and
/// controlled by P2. `controller_copies` adds Grizzly Bears to P2's hand and
/// library; P3's library always holds one.
struct FourSeatTheEnd {
    runner: GameRunner,
    spell: ObjectId,
    creature: ObjectId,
    owner_copy: ObjectId,
    controller_hand_copy: Option<ObjectId>,
}

impl FourSeatTheEnd {
    fn build(controller_copies: bool) -> Self {
        let mut scenario = four_seat_scenario(3282);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P1, "The End", true, THE_END)
            .with_mana_cost(ManaCost::zero())
            .id();
        let creature = scenario
            .add_creature(P3, "Grizzly Bears", 2, 2)
            .controlled_by(P2)
            .id();
        let owner_copy = scenario
            .add_creature_to_library_top(P3, "Grizzly Bears", 2, 2)
            .id();
        scenario.add_spell_to_hand(P2, "Shock", true);
        scenario.add_spell_to_library_top(P2, "Counterspell", true);
        scenario.add_spell_to_library_top(P2, "Opt", true);
        let controller_hand_copy = controller_copies.then(|| {
            scenario.add_creature_to_library_top(P2, "Grizzly Bears", 2, 2);
            scenario
                .add_creature_to_hand(P2, "Grizzly Bears", 2, 2)
                .id()
        });
        for player in [P0, P1] {
            scenario.add_spell_to_library_top(player, "Counterspell", true);
        }
        let runner = scenario.build();
        let state = runner.state();
        assert_eq!(
            (
                state.objects[&creature].owner,
                state.objects[&creature].controller
            ),
            (P3, P2)
        );
        Self {
            runner,
            spell,
            creature,
            owner_copy,
            controller_hand_copy,
        }
    }

    fn cast(&mut self) -> Vec<GameEvent> {
        cast_by_p1_on_p0s_turn(&mut self.runner, self.spell, self.creature)
    }
}

#[test]
fn the_end_no_candidate_search_shuffles_the_exiled_permanents_controller() {
    let mut the_end = FourSeatTheEnd::build(false);
    let controller_hidden = hidden_zone_cards(&the_end.runner, P2);
    let events = the_end.cast();

    // CR 701.23a + CR 608.2h: The End searches the zones of the exiled
    // permanent's last controller P2 — not its owner P3 (CR 108.3) — and
    // "that player" who shuffles is the same P2.
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, .. }
            if *object_id == the_end.creature
    )));
    let views: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::HiddenSearchViewed {
                searcher: P1,
                cards,
                ..
            } => Some(cards),
            _ => None,
        })
        .collect();
    let [viewed] = views.as_slice() else {
        panic!("expected exactly one hidden search view by P1: {events:?}")
    };
    assert!(!viewed.is_empty());
    assert!(viewed.iter().all(|view| view.owner == P2), "{viewed:?}");
    let viewed_ids: BTreeSet<_> = viewed.iter().map(|view| view.identity.object_id).collect();
    assert_eq!(viewed_ids, controller_hidden);
    let shuffles = shuffle_events(&events);
    assert!(
        matches!(shuffles.as_slice(), [(_, P2)]),
        "expected exactly one shuffle, by P2: {shuffles:?}"
    );
    assert_eq!(
        the_end.runner.state().objects[&the_end.owner_copy].zone,
        Zone::Library
    );
    assert_resolution_finished(&the_end.runner, the_end.spell, P1);
}

#[test]
fn the_end_choice_binds_that_player_for_shuffle_and_draw() {
    for exile_hand_copy in [false, true] {
        let mut the_end = FourSeatTheEnd::build(true);
        the_end.cast();
        // CR 701.23a + CR 608.2h: P1 searches the controller P2's zones.
        assert!(
            matches!(
                the_end.runner.state().waiting_for,
                WaitingFor::SearchChoice {
                    player: P1,
                    library_owner: Some(P2),
                    ..
                }
            ),
            "{:?}",
            the_end.runner.state().waiting_for
        );
        let hand_copy = the_end.controller_hand_copy.expect("P2 holds a copy");
        let selected = if exile_hand_copy {
            vec![hand_copy]
        } else {
            vec![]
        };
        let hands_before = hand_sizes(&the_end.runner);
        let controller_library: BTreeSet<_> = the_end.runner.state().players[2]
            .library
            .iter()
            .copied()
            .collect();
        let events = the_end
            .runner
            .act(GameAction::SelectCards { cards: selected })
            .expect("P1 submits the search selection")
            .events;

        // CR 608.2c + CR 701.24a + CR 121.1: "That player" — P2 — shuffles,
        // then draws one card for each card exiled from P2's hand.
        let shuffles = shuffle_events(&events);
        assert!(
            matches!(shuffles.as_slice(), [(_, P2)]),
            "expected exactly one shuffle, by P2: {shuffles:?}"
        );
        let draws: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardDrawn {
                    player_id,
                    object_id,
                    ..
                } => Some((*player_id, *object_id)),
                _ => None,
            })
            .collect();
        if exile_hand_copy {
            assert_eq!(the_end.runner.state().objects[&hand_copy].zone, Zone::Exile);
            let [(P2, drawn)] = draws.as_slice() else {
                panic!("expected P2 to draw exactly one card: {draws:?}")
            };
            assert!(controller_library.contains(drawn));
            assert_eq!(the_end.runner.state().objects[drawn].zone, Zone::Hand);
        } else {
            assert!(draws.is_empty(), "{draws:?}");
            assert_eq!(the_end.runner.state().objects[&hand_copy].zone, Zone::Hand);
        }
        // P2 lost the exiled copy and drew its replacement; no one else's
        // hand changed.
        assert_eq!(hand_sizes(&the_end.runner), hands_before);
        assert_eq!(
            the_end.runner.state().objects[&the_end.owner_copy].zone,
            Zone::Library
        );
        assert_resolution_finished(&the_end.runner, the_end.spell, P1);
    }
}

#[test]
fn the_end_released_checkpoint_zero_cards_shuffles_the_searched_controller() {
    let mut the_end = FourSeatTheEnd::build(true);
    the_end.cast();
    let assert_offer = |runner: &GameRunner| {
        // CR 109.4 + CR 701.23a + CR 608.2h: P1 searches the exiled
        // permanent's controller P2's zones, not its owner P3's (CR 108.3).
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::SearchChoice {
                    player: P1,
                    library_owner: Some(P2),
                    ..
                }
            ),
            "{:?}",
            runner.state().waiting_for
        );
    };
    assert_offer(&the_end.runner);
    restore_released_checkpoint(&mut the_end.runner, TargetFilter::ParentTargetController, 2);
    assert_offer(&the_end.runner);
    assert_eq!(persisted_searched_zone_owner(&the_end.runner, P1), Some(P2));
    let hand_copy = the_end.controller_hand_copy.expect("P2 holds a copy");
    let hands_before = hand_sizes(&the_end.runner);
    let events = the_end
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("P1 submits an empty selection")
        .events;

    // CR 107.1c + CR 608.2c + CR 701.24a: Zero cards; "that player" — the
    // searched controller P2 — shuffles once and draws nothing, since nothing
    // was exiled from P2's hand.
    let shuffles = shuffle_events(&events);
    assert!(
        matches!(shuffles.as_slice(), [(_, P2)]),
        "expected exactly one shuffle, by P2: {shuffles:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })),
        "{events:?}"
    );
    assert_eq!(the_end.runner.state().objects[&hand_copy].zone, Zone::Hand);
    assert_eq!(hand_sizes(&the_end.runner), hands_before);
    assert_eq!(
        the_end.runner.state().objects[&the_end.owner_copy].zone,
        Zone::Library
    );
    assert_resolution_finished(&the_end.runner, the_end.spell, P1);
}

/// CR 400.3 + CR 701.24a: v0.124.0's parser left this move per-object (the
/// move shuffles its owner's library) and lowered the following shuffle to the
/// parent-owner relation; v0.145.0 lowers them to `TerminalShuffle` and
/// `Owner`. These are the two differences in Green Sun's Zenith's chain that
/// the released `with_shuffle_sub_ability` source shows. The earlier nodes
/// (the found-card delivery and its controller shuffle) are assumed equal;
/// there is no v0.124.0 card-data fixture. Rewrites every move of the source
/// into its owner's library on the `sub_ability` spine of `node` and returns
/// how many it rewrote.
fn lower_self_move_as_released(node: &mut ResolvedAbility) -> usize {
    let mut lowered = 0;
    let mut cursor = Some(node);
    while let Some(node) = cursor {
        if let Effect::ChangeZone {
            target: TargetFilter::SelfRef,
            owner_library: true,
            library_shuffle,
            ..
        } = &mut node.effect
        {
            if let Some(Effect::Shuffle { target }) =
                node.sub_ability.as_deref_mut().map(|sub| &mut sub.effect)
            {
                if *target == TargetFilter::Owner {
                    *library_shuffle = LibraryShuffleMode::PerObject;
                    *target = TargetFilter::ParentTargetOwner;
                    lowered += 1;
                }
            }
        }
        cursor = node.sub_ability.as_deref_mut();
    }
    lowered
}

/// Green Sun's Zenith cast by its owner P1 with X=1 and commandeered by P0,
/// paused at P0's search. Both libraries hold a Llanowar Elves, so the offer
/// shows whose library is searched.
struct CommandeeredZenith {
    runner: GameRunner,
    zenith: ObjectId,
    p0_elves: ObjectId,
    p1_elves: ObjectId,
}

impl CommandeeredZenith {
    fn cast_to_search_choice() -> Self {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let zenith = scenario.add_real_card(P1, "Green Sun's Zenith", Zone::Hand, db);
        let p1_elves = scenario.add_real_card(P1, "Llanowar Elves", Zone::Library, db);
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
        let commandeer = scenario.add_real_card(P0, "Commandeer", Zone::Hand, db);
        let p0_elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
        scenario.with_mana_pool(P1, floating_mana(2, ManaType::Green)); // {X}{G}, X=1.
        scenario.with_mana_pool(P0, floating_mana(7, ManaType::Blue)); // {5}{U}{U}.
        let mut runner = scenario.build();
        // CR 307.1: P1 casts the sorcery in its own main phase with an empty stack.
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

        // CR 107.3a: "the controller of that spell or ability chooses and
        // announces the value of X as part of casting the spell or activating
        // the ability."
        runner.cast(zenith).x(1).commit();
        assert_eq!(runner.state().objects[&zenith].zone, Zone::Stack);
        runner.act(GameAction::PassPriority).expect("P1 passes");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        runner.cast(commandeer).target_object(zenith).commit();
        for _ in 0..16 {
            if runner.state().objects[&commandeer].zone != Zone::Stack
                && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            {
                break;
            }
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: false })
                        .expect("decline Commandeer's new-target option");
                }
                ref other => panic!("unexpected Commandeer prompt: {other:?}"),
            }
        }
        // Reach guards: Commandeer resolved, and P0 controls P1's Zenith.
        let state = runner.state();
        assert!(state.players[0].graveyard.contains(&commandeer));
        assert_eq!(state.objects[&zenith].zone, Zone::Stack);
        assert_eq!(state.objects[&zenith].owner, P1);
        assert_eq!(state.objects[&zenith].controller, P0);
        pass_until_resolution_stops(&mut runner);

        // CR 608.2c + CR 701.23a: the controller P0 searches its own library;
        // P1's Elves are not offered.
        let WaitingFor::SearchChoice {
            player: P0,
            cards,
            up_to,
            allows_partial_find,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected P0 to search: {:?}", runner.state().waiting_for);
        };
        assert!(cards.contains(&p0_elves), "{cards:?}");
        assert!(!cards.contains(&p1_elves), "{cards:?}");
        // CR 701.23b: the stated-quality search may find nothing.
        assert!(*up_to || *allows_partial_find);
        assert_eq!(persisted_searched_zone_owner(&runner, P0), Some(P0));
        Self {
            runner,
            zenith,
            p0_elves,
            p1_elves,
        }
    }

    /// The parked continuation's Shuffle/Draw readers.
    fn parked_readers(&self) -> Vec<TargetFilter> {
        tail_readers(
            &self
                .runner
                .state()
                .active_ability_continuation()
                .expect("the search parks its tail")
                .chain,
        )
    }

    /// Lower the parked chain's self-move as v0.124.0 did
    /// ([`lower_self_move_as_released`]).
    fn lower_as_released(&mut self) {
        let frame = self
            .runner
            .state_mut()
            .active_ability_continuation_frame_mut()
            .expect("the search parks its tail");
        assert_eq!(lower_self_move_as_released(&mut frame.pending.chain), 1);
    }

    /// Submit P0's empty selection with the parked chain's readers pinned to
    /// `[Controller, terminal_reader]`, assert the finished resolution, and
    /// return the shuffled libraries with their event indices and the index
    /// of Zenith's move into a library.
    fn submit_empty_selection(
        &mut self,
        terminal_reader: TargetFilter,
    ) -> (Vec<(usize, PlayerId)>, usize) {
        assert_eq!(
            self.parked_readers(),
            vec![TargetFilter::Controller, terminal_reader]
        );
        let mut events = self
            .runner
            .act(GameAction::SelectCards { cards: vec![] })
            .expect("P0 submits an empty selection")
            .events;
        if !self.runner.state().stack.is_empty() {
            events.extend(pass_until_resolution_stops(&mut self.runner));
        }
        let zenith_move = events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        to: Zone::Library,
                        ..
                    } if *object_id == self.zenith
                )
            })
            .unwrap_or_else(|| panic!("Zenith moves to a library: {events:?}"));
        // CR 108.3 + CR 400.3: Zenith goes to its owner P1's library.
        let state = self.runner.state();
        assert_eq!(state.objects[&self.zenith].zone, Zone::Library);
        assert!(state.players[1].library.contains(&self.zenith));
        assert!(!state.players[0].library.contains(&self.zenith));
        assert!(state
            .players
            .iter()
            .all(|player| !player.graveyard.contains(&self.zenith)));
        // Nothing was found: both Elves stay in their owners' libraries.
        assert!(state.players[0].library.contains(&self.p0_elves));
        assert!(state.players[1].library.contains(&self.p1_elves));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                to: Zone::Battlefield,
                ..
            }
        )));
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        assert!(state.active_library_searches.is_empty());
        assert!(state.active_search_decision_controls.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        (shuffle_events(&events), zenith_move)
    }
}

/// CR 608.2c + CR 701.24a + CR 400.3: in a resumed released chain, P0's
/// searched library is shuffled exactly once, before Zenith moves; after the
/// move only P1's library is shuffled, at least once, and the resolution's
/// last shuffle names P1. (A released chain's per-object self-move shuffles
/// P1's library too; how often P1's library is shuffled is not asserted.)
fn assert_released_zenith_shuffles(shuffles: &[(usize, PlayerId)], zenith_move: usize) {
    let p0: Vec<_> = shuffles.iter().filter(|(_, lib)| *lib == P0).collect();
    assert!(
        matches!(p0.as_slice(), [(at, _)] if *at < zenith_move),
        "expected one shuffle of P0's searched library, before Zenith's move at {zenith_move}: {shuffles:?}"
    );
    let after: Vec<_> = shuffles
        .iter()
        .filter(|(at, _)| *at > zenith_move)
        .collect();
    assert!(
        !after.is_empty() && after.iter().all(|(_, lib)| *lib == P1),
        "expected only P1's library shuffled after Zenith's move at {zenith_move}: {shuffles:?}"
    );
    assert!(
        matches!(shuffles.last(), Some((_, P1))),
        "expected the last shuffle to name P1's library: {shuffles:?}"
    );
}

/// Live Green Sun's Zenith with the current lowering, commandeered:
/// CR 608.2c + CR 701.23b, P0 searches its own library and finds nothing;
/// CR 701.24a, P0's searched library is shuffled once; CR 108.3 +
/// CR 400.3 + CR 701.24c, Zenith goes into its owner P1's library, which is
/// shuffled. Ruling (2016-06-08): "That opponent then shuffles Green Sun's
/// Zenith into your library."
#[test]
fn green_suns_zenith_commandeered_zero_card_choice_shuffles_the_searched_library_then_the_owners() {
    let mut zenith = CommandeeredZenith::cast_to_search_choice();
    let (shuffles, zenith_move) = zenith.submit_empty_selection(TargetFilter::Owner);
    assert!(
        matches!(shuffles.as_slice(), [(i, P0), (j, P1)] if *i < zenith_move && zenith_move < *j),
        "expected P0's searched library then P1's, around Zenith's move at {zenith_move}: {shuffles:?}"
    );
}

/// An emulated v0.124.0 SearchChoice checkpoint of the same game (the
/// released lowering of Zenith's self-move and terminal shuffle, roundtripped
/// through the trusted envelope): CR 608.2c + CR 701.23b, P0 searches and
/// finds nothing; CR 701.24a, P0's searched library is shuffled once;
/// CR 108.3 + CR 400.3 + CR 701.24c, the terminal shuffle is directed to
/// Zenith's owner P1's library. Ruling (2016-06-08): "That opponent then
/// shuffles Green Sun's Zenith into your library."
#[test]
fn green_suns_zenith_released_checkpoint_zero_cards_shuffles_the_searched_library_then_the_owners()
{
    let mut zenith = CommandeeredZenith::cast_to_search_choice();
    zenith.lower_as_released();
    roundtrip_trusted_checkpoint(&mut zenith.runner);
    // The restored prompt and decision control still name P0's own search.
    let WaitingFor::SearchChoice {
        player: P0, cards, ..
    } = &zenith.runner.state().waiting_for
    else {
        panic!("{:?}", zenith.runner.state().waiting_for);
    };
    assert!(cards.contains(&zenith.p0_elves), "{cards:?}");
    assert!(!cards.contains(&zenith.p1_elves), "{cards:?}");
    assert_eq!(persisted_searched_zone_owner(&zenith.runner, P0), Some(P0));
    let (shuffles, zenith_move) = zenith.submit_empty_selection(TargetFilter::ParentTargetOwner);
    assert_released_zenith_shuffles(&shuffles, zenith_move);
}

/// The released lowering without a save: the fresh pause reaches the same
/// search handoff. CR 608.2c + CR 701.23b, P0 finds nothing; CR 701.24a, P0's
/// searched library is shuffled once; CR 108.3 + CR 400.3 + CR 701.24c, the
/// terminal shuffle is directed to Zenith's owner P1's library. Ruling
/// (2016-06-08): "That opponent then shuffles Green Sun's Zenith into your
/// library."
#[test]
fn green_suns_zenith_released_lowering_without_a_save_shuffles_the_searched_library_then_the_owners(
) {
    let mut zenith = CommandeeredZenith::cast_to_search_choice();
    zenith.lower_as_released();
    let (shuffles, zenith_move) = zenith.submit_empty_selection(TargetFilter::ParentTargetOwner);
    assert_released_zenith_shuffles(&shuffles, zenith_move);
}
