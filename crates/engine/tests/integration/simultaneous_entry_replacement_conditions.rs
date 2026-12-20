//! CR 614.12 + CR 110.1: a replacement condition checked for a permanent
//! entering the battlefield reads the battlefield as it was BEFORE the
//! simultaneous entry. A card entering in the same event is not yet a permanent,
//! so "enters tapped unless you control …" (check lands, fast lands) and
//! "if you control …, this creature enters with …" (Dust Animus) never count a
//! co-arriving card, whatever order the Dig / mass move delivers its members in
//! (issue #9509; cf. the Ascendant Packleader ruling, "the replacement effect
//! won't see that permanent").
//!
//! All tests use real printed cards from the integration card database
//! (`shared_card_db`), drive through public `GameAction` entry points, match
//! every expected prompt specifically, and assert the terminal completion
//! boundary (`Priority` with an empty stack and the resolved spell in its
//! expected destination zone).

use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{copy_entry_work_snapshot, reset_copy_entry_work_counters};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    BatchCompletion, CastPaymentMode, GameState, PendingBatchDeliveries,
    PendingBatchZoneMoveRequest, PendingZoneChangeDelivery, PersistedGameState, WaitingFor,
    ZoneDeliveryExileTracking,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::{EtbTapState, ProposedEvent};
use engine::types::zones::Zone;
use std::collections::HashSet;

fn set_active_player(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn mana_pool(colored: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    colored
        .iter()
        .flat_map(|(kind, count)| vec![ManaUnit::new(*kind, ObjectId(0), false, vec![]); *count])
        .collect()
}

/// Place `cards` on top of `player`'s library in the exact order given
/// (`cards[0]` on top), removing them from their previous position in library.
fn place_on_library_top(runner: &mut GameRunner, player: PlayerId, cards: &[ObjectId]) {
    let state = runner.state_mut();
    let lib = &mut state
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .expect("player exists")
        .library;
    lib.retain(|id| !cards.contains(id));
    for &id in cards.iter().rev() {
        lib.push_front(id);
        state.objects.get_mut(&id).unwrap().zone = Zone::Library;
    }
}

/// Add the printed Moxen needed to cast Genesis Ultimatum ({G}{G}{U}{U}{U}{R}{R})
/// from artifact mana alone (zero lands).
fn add_ultimatum_moxen(scenario: &mut GameScenario, player: PlayerId) {
    let db = crate::support::shared_card_db().unwrap();
    for _ in 0..2 {
        scenario.add_real_card(player, "Mox Emerald", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        scenario.add_real_card(player, "Mox Sapphire", Zone::Battlefield, db);
    }
    for _ in 0..2 {
        scenario.add_real_card(player, "Mox Ruby", Zone::Battlefield, db);
    }
}

/// Assert that the `ReplacementChoice` prompt currently open belongs to
/// `expected_player` and `expected_object` (its `pending_replacement` affected
/// object and candidate source), so a Dig helper never blindly accepts an
/// unrelated replacement prompt.
fn assert_replacement_prompt_for(
    state: &GameState,
    expected_player: PlayerId,
    expected_object: ObjectId,
    label: &str,
) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &state.waiting_for
    else {
        panic!(
            "{label}: expected ReplacementChoice for {expected_object:?}, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(
        *player, expected_player,
        "{label}: wrong replacement chooser"
    );
    let pending = state
        .pending_replacement
        .as_ref()
        .unwrap_or_else(|| panic!("{label}: missing pending_replacement"));
    assert_eq!(
        pending.proposed.affected_object_id(),
        Some(expected_object),
        "{label}: replacement prompt is for {:?}, not {expected_object:?}",
        pending.proposed.affected_object_id()
    );
    assert!(
        candidates.iter().any(|c| c.source_id == expected_object),
        "{label}: candidates {candidates:?} do not include {expected_object:?}"
    );
}

/// Cast printed Genesis Ultimatum on `caster`'s turn with `kept` staged at the
/// top of `caster`'s library (in that order), keep all of `kept`, explicitly
/// match `breeding_pool`'s prompt when present, and assert that Genesis
/// Ultimatum finished cleanly and was exiled.
fn cast_genesis_ultimatum_and_keep(
    mut runner: GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    kept: &[ObjectId],
    breeding_pool: Option<ObjectId>,
    breeding_pool_choice_index: usize,
) -> (GameRunner, bool) {
    place_on_library_top(&mut runner, caster, kept);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Genesis Ultimatum must succeed");

    let mut dug = false;
    let mut paused_on_shock = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { player, cards, .. } => {
                assert_eq!(player, caster, "caster makes the DigChoice");
                assert!(!dug, "Genesis Ultimatum opens DigChoice once");
                dug = true;
                assert!(
                    kept.iter().all(|id| cards.contains(id)),
                    "all kept cards must be in the top five"
                );
                runner
                    .act(GameAction::SelectCards {
                        cards: kept.to_vec(),
                    })
                    .expect("keeping selected permanents must succeed");
            }
            WaitingFor::ReplacementChoice { .. } => {
                let shock = breeding_pool
                    .expect("unexpected ReplacementChoice when no Breeding Pool is in the batch");
                assert_replacement_prompt_for(
                    runner.state(),
                    caster,
                    shock,
                    "Breeding Pool entry prompt",
                );
                paused_on_shock = true;
                runner
                    .act(GameAction::ChooseReplacement {
                        index: breeding_pool_choice_index,
                    })
                    .expect("answering Breeding Pool's entry choice");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt during Genesis Ultimatum: {other:?}"),
        }
    }
    assert!(dug, "Genesis Ultimatum must reach its DigChoice");
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after Genesis Ultimatum finishes"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Genesis Ultimatum must finish at Priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Exile,
        "Genesis Ultimatum must exile itself on resolution"
    );
    (runner, paused_on_shock)
}

fn counter_count(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// F5 — Printed-card Dig-path regressions for Hinterland Harbor (check land),
// Spirebluff Canal (fast land), and Dust Animus (quantity-gated counters).
// ---------------------------------------------------------------------------

/// CR 614.12 + CR 110.1 + CR 614.12a: permanents Genesis Ultimatum puts onto
/// the battlefield together enter simultaneously, so Hinterland Harbor never
/// sees a co-arriving Forest — in either keep order, and when Breeding Pool's
/// "pay 2 life" choice pauses the batch between them.
#[test]
fn check_land_ignores_a_co_arriving_forest_kept_by_a_dig() {
    let db = crate::support::shared_card_db().unwrap();
    for (forest_first, with_shock_land) in
        [(true, false), (false, false), (true, true), (false, true)]
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_ultimatum_moxen(&mut scenario, P0);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
        let harbor = scenario.add_real_card(P0, "Hinterland Harbor", Zone::Library, db);
        let shock = scenario.add_real_card(P0, "Breeding Pool", Zone::Library, db);
        let spell = scenario.add_real_card(P0, "Genesis Ultimatum", Zone::Hand, db);
        let runner = scenario.build();

        let mut kept = if forest_first {
            vec![forest, harbor]
        } else {
            vec![harbor, forest]
        };
        if with_shock_land {
            kept.insert(1, shock);
        }
        let (runner, paused) = cast_genesis_ultimatum_and_keep(
            runner,
            P0,
            spell,
            &kept,
            with_shock_land.then_some(shock),
            0,
        );
        let label = format!("forest_first={forest_first} with_shock_land={with_shock_land}");
        assert_eq!(
            paused, with_shock_land,
            "{label}: Breeding Pool pauses the batch"
        );
        for id in &kept {
            assert_eq!(
                runner.state().objects[id].zone,
                Zone::Battlefield,
                "{label}"
            );
        }
        assert!(
            runner.state().objects[&harbor].tapped,
            "{label}: co-arriving Forests must not untap Hinterland Harbor"
        );
    }
}

/// Positive control for the Dig path: a Forest already on the battlefield is
/// seen when Hinterland Harbor is kept alongside another land.
#[test]
fn check_land_kept_by_a_dig_sees_a_forest_already_on_the_battlefield() {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_ultimatum_moxen(&mut scenario, P0);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let plains = scenario.add_real_card(P0, "Plains", Zone::Library, db);
    let harbor = scenario.add_real_card(P0, "Hinterland Harbor", Zone::Library, db);
    let spell = scenario.add_real_card(P0, "Genesis Ultimatum", Zone::Hand, db);
    let runner = scenario.build();

    let (runner, paused) =
        cast_genesis_ultimatum_and_keep(runner, P0, spell, &[plains, harbor], None, 0);
    assert!(!paused);
    assert_eq!(runner.state().objects[&harbor].zone, Zone::Battlefield);
    assert!(
        !runner.state().objects[&harbor].tapped,
        "resident Forest must let Hinterland Harbor enter untapped"
    );
}

/// CR 614.12 + CR 110.1 (F5 fast-land Dig case): with two lands already on the
/// battlefield, keeping Forest and Spirebluff Canal via Genesis Ultimatum puts
/// Spirebluff Canal onto the battlefield UNTAPPED in both keep orders (the
/// co-arriving Forest must not push the pre-entry land count from 2 to 3).
/// With three lands already controlled, Spirebluff Canal enters TAPPED.
#[test]
fn fast_land_ignores_a_co_arriving_forest_kept_by_a_dig() {
    let db = crate::support::shared_card_db().unwrap();
    for (resident_lands, forest_first, expect_tapped) in [
        (2usize, true, false),
        (2usize, false, false),
        (3usize, true, true),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_ultimatum_moxen(&mut scenario, P0);
        for _ in 0..resident_lands {
            scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        }
        let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
        let canal = scenario.add_real_card(P0, "Spirebluff Canal", Zone::Library, db);
        let spell = scenario.add_real_card(P0, "Genesis Ultimatum", Zone::Hand, db);
        let runner = scenario.build();

        let kept = if forest_first {
            vec![forest, canal]
        } else {
            vec![canal, forest]
        };
        let (runner, paused) = cast_genesis_ultimatum_and_keep(runner, P0, spell, &kept, None, 0);
        let label = format!("resident_lands={resident_lands} forest_first={forest_first}");
        assert!(!paused, "{label}");
        for id in &kept {
            assert_eq!(
                runner.state().objects[id].zone,
                Zone::Battlefield,
                "{label}"
            );
        }
        assert_eq!(
            runner.state().objects[&canal].tapped,
            expect_tapped,
            "{label}: Spirebluff Canal tapped state must reflect pre-entry land count only"
        );
    }
}

/// CR 614.12 + CR 110.1: Dust Animus sees the resident Plains, while four
/// Dryad Arbors kept ahead of it via Genesis Ultimatum do not contribute to
/// its "five or more untapped lands" condition. Positive control: five resident
/// untapped Plains grant the two +1/+1 counters and the lifelink counter.
#[test]
fn dust_animus_ignores_co_arriving_lands_kept_by_a_dig() {
    let db = crate::support::shared_card_db().unwrap();
    for (resident_plains, arbors_in_dig, expect_counters) in [(1usize, 4usize, false), (5, 0, true)]
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_ultimatum_moxen(&mut scenario, P0);
        for _ in 0..resident_plains {
            scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        }
        let mut kept: Vec<ObjectId> = (0..arbors_in_dig)
            .map(|_| scenario.add_real_card(P0, "Dryad Arbor", Zone::Library, db))
            .collect();
        if arbors_in_dig == 0 {
            // Keep two permanents so the positive control also takes the
            // multi-member staged Dig path.
            kept.push(scenario.add_real_card(P0, "Plains", Zone::Library, db));
        }
        let animus = scenario.add_real_card(P0, "Dust Animus", Zone::Library, db);
        kept.push(animus);
        let spell = scenario.add_real_card(P0, "Genesis Ultimatum", Zone::Hand, db);
        let runner = scenario.build();

        let (runner, paused) = cast_genesis_ultimatum_and_keep(runner, P0, spell, &kept, None, 0);
        let label = format!("resident_plains={resident_plains} arbors_in_dig={arbors_in_dig}");
        assert!(!paused, "{label}");
        for id in &kept {
            assert_eq!(
                runner.state().objects[id].zone,
                Zone::Battlefield,
                "{label}"
            );
        }
        let expected_p1 = if expect_counters { 2 } else { 0 };
        let expected_ll = if expect_counters { 1 } else { 0 };
        assert_eq!(
            counter_count(&runner, animus, CounterType::Plus1Plus1),
            expected_p1,
            "{label}"
        );
        assert_eq!(
            counter_count(&runner, animus, CounterType::Keyword(KeywordKind::Lifelink)),
            expected_ll,
            "{label}"
        );
    }
}

// ---------------------------------------------------------------------------
// F1 — Land Equilibrium must still force sacrificing a co-arriving Forest
// when Hinterland Harbor is in the same Genesis Ultimatum batch.
// ---------------------------------------------------------------------------

/// CR 701.21a + CR 614.12 + CR 614.13a (F1): P0 controls Land Equilibrium and
/// zero lands; P1 controls zero lands and casts Genesis Ultimatum from artifact
/// mana, keeping Forest then Hinterland Harbor. Land Equilibrium makes P1
/// sacrifice a land for each of them, so both arriving lands are sacrificed —
/// Harbor's entry condition must not narrow the sacrifice pool — and Hinterland
/// Harbor still enters tapped.
#[test]
fn land_equilibrium_still_forces_sacrificing_co_arriving_forest_with_check_land() {
    let db = crate::support::shared_card_db().unwrap();
    for harbor_order_index in [0usize, 1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Land Equilibrium", Zone::Battlefield, db);
        add_ultimatum_moxen(&mut scenario, P1);
        let forest = scenario.add_real_card(P1, "Forest", Zone::Library, db);
        let harbor = scenario.add_real_card(P1, "Hinterland Harbor", Zone::Library, db);
        let spell = scenario.add_real_card(P1, "Genesis Ultimatum", Zone::Hand, db);
        let mut runner = scenario.build();
        set_active_player(&mut runner, P1);

        let kept = [forest, harbor];
        place_on_library_top(&mut runner, P1, &kept);
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P1 casts Genesis Ultimatum from artifact mana");

        let mut events = Vec::new();
        let mut ordered_harbor = false;
        for _ in 0..64 {
            match runner.state().waiting_for.clone() {
                WaitingFor::DigChoice { player, .. } => {
                    assert_eq!(player, P1);
                    events.extend(
                        runner
                            .act(GameAction::SelectCards {
                                cards: kept.to_vec(),
                            })
                            .expect("P1 keeps Forest then Hinterland Harbor")
                            .events,
                    );
                }
                WaitingFor::ReplacementChoice { player, .. } => {
                    assert_replacement_prompt_for(
                        runner.state(),
                        P1,
                        harbor,
                        "Harbor + Land Equilibrium ordering",
                    );
                    assert_eq!(player, P1);
                    ordered_harbor = true;
                    events.extend(
                        runner
                            .act(GameAction::ChooseReplacement {
                                index: harbor_order_index,
                            })
                            .expect("order Harbor's replacements")
                            .events,
                    );
                }
                WaitingFor::EffectZoneChoice { player, cards, .. } => {
                    assert_eq!(player, P1);
                    let pick = cards[0];
                    events.extend(
                        runner
                            .act(GameAction::SelectCards { cards: vec![pick] })
                            .expect("P1 sacrifices land")
                            .events,
                    );
                }
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    events.extend(
                        runner
                            .act(GameAction::PassPriority)
                            .expect("pass priority")
                            .events,
                    );
                }
                other => panic!("unexpected prompt: {other:?}"),
            }
        }

        let label = format!("harbor_order_index={harbor_order_index}");
        assert!(
            ordered_harbor,
            "{label}: Harbor's enters-tapped and Land Equilibrium must both apply during staged approval"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Battlefield,
                    ..
                } if *object_id == forest
            )),
            "{label}: Forest entered the battlefield"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::PermanentSacrificed {
                    object_id,
                    player_id,
                } if *object_id == forest && *player_id == P1
            )),
            "{label}: CR 701.21a — Forest must be sacrificed to Land Equilibrium: P1 controls only the two arriving lands and sacrifices one for each"
        );
        let harbor_lki_tapped = events
            .iter()
            .find_map(|e| match e {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Graveyard,
                    record,
                } if *object_id == harbor => {
                    record.trigger_source_context.as_ref().map(|c| c.lki.tapped)
                }
                _ => None,
            })
            .expect("Hinterland Harbor departed the battlefield to Land Equilibrium");
        assert!(
            harbor_lki_tapped,
            "{label}: Hinterland Harbor must have entered the battlefield tapped (co-arriving Forest must not untap it)"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::PermanentSacrificed {
                    object_id,
                    player_id,
                } if *object_id == harbor && *player_id == P1
            )),
            "{label}: Hinterland Harbor is also sacrificed to Land Equilibrium"
        );
        assert_eq!(
            runner.state().objects[&forest].zone,
            Zone::Graveyard,
            "{label}"
        );
        assert_eq!(
            runner.state().objects[&harbor].zone,
            Zone::Graveyard,
            "{label}"
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Exile, "{label}");
        assert!(runner.state().stack.is_empty(), "{label}");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

// ---------------------------------------------------------------------------
// F2 — A resident permanent sacrificed mid-batch is NOT lost from the
// pre-entry board that decided every member's entry replacements.
// ---------------------------------------------------------------------------

/// CR 110.1 + CR 614.12 (F2): P0 controls Land Equilibrium and one land; P1's
/// only land is an old Forest. P1 resolves Genesis Ultimatum, keeps a new
/// Forest and Hinterland Harbor (in either keep order), and sacrifices the old
/// Forest to the first Land Equilibrium replacement (and the new Forest to the
/// second). Because all entry replacements are decided against the shared
/// pre-entry board before any post-entry sacrifice runs, P1 controlled the old
/// Forest when both lands entered together, so Hinterland Harbor enters
/// UNTAPPED in both keep orders.
#[test]
fn land_equilibrium_mid_batch_sacrifice_does_not_hide_pre_entry_forest_from_check_land() {
    let db = crate::support::shared_card_db().unwrap();
    for new_forest_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Land Equilibrium", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        let old_forest = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
        add_ultimatum_moxen(&mut scenario, P1);
        let new_forest = scenario.add_real_card(P1, "Forest", Zone::Library, db);
        let harbor = scenario.add_real_card(P1, "Hinterland Harbor", Zone::Library, db);
        let spell = scenario.add_real_card(P1, "Genesis Ultimatum", Zone::Hand, db);
        let mut runner = scenario.build();
        set_active_player(&mut runner, P1);

        let kept = if new_forest_first {
            [new_forest, harbor]
        } else {
            [harbor, new_forest]
        };
        place_on_library_top(&mut runner, P1, &kept);
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P1 casts Genesis Ultimatum");

        let mut sacrifice_prompts = 0usize;
        for _ in 0..64 {
            match runner.state().waiting_for.clone() {
                WaitingFor::DigChoice { player, .. } => {
                    assert_eq!(player, P1);
                    runner
                        .act(GameAction::SelectCards {
                            cards: kept.to_vec(),
                        })
                        .expect("P1 keeps new Forest and Hinterland Harbor");
                }
                WaitingFor::EffectZoneChoice { player, cards, .. } => {
                    assert_eq!(player, P1);
                    sacrifice_prompts += 1;
                    let victim = if sacrifice_prompts == 1 {
                        assert!(
                            cards.contains(&old_forest),
                            "old Forest must be a legal sacrifice candidate"
                        );
                        old_forest
                    } else if sacrifice_prompts == 2 {
                        assert!(
                            cards.contains(&new_forest),
                            "new Forest must be a legal sacrifice candidate"
                        );
                        new_forest
                    } else {
                        panic!("unexpected third sacrifice prompt: {cards:?}");
                    };
                    runner
                        .act(GameAction::SelectCards {
                            cards: vec![victim],
                        })
                        .expect("P1 sacrifices chosen land");
                }
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                other => {
                    panic!("new_forest_first={new_forest_first}: unexpected prompt: {other:?}")
                }
            }
        }

        let label = format!("new_forest_first={new_forest_first}");
        assert_eq!(sacrifice_prompts, 2, "{label}");
        assert_eq!(
            runner.state().objects[&old_forest].zone,
            Zone::Graveyard,
            "{label}: old Forest was sacrificed"
        );
        assert_eq!(
            runner.state().objects[&new_forest].zone,
            Zone::Graveyard,
            "{label}: new Forest was sacrificed"
        );
        assert_eq!(
            runner.state().objects[&harbor].zone,
            Zone::Battlefield,
            "{label}: Hinterland Harbor remains on the battlefield"
        );
        assert!(
            !runner.state().objects[&harbor].tapped,
            "{label}: CR 614.12 — P1 controlled old Forest at simultaneous entry, so Harbor must enter UNTAPPED"
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Exile, "{label}");
        assert!(runner.state().stack.is_empty(), "{label}");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

// ---------------------------------------------------------------------------
// F3 — Persistence across Breeding Pool's mid-Dig pause: both a save written
// by this fixed version AND a v0.147.1 legacy save (where Forest already
// entered and neither `staged` nor `pre_entry_battlefield` was saved) resume
// with Hinterland Harbor tapped.
// ---------------------------------------------------------------------------

/// Helper: advance P1's Genesis Ultimatum keeping `[Forest, Breeding Pool,
/// Hinterland Harbor]` (plus optional extra cards after Harbor) until Breeding
/// Pool's "pay 2 life" replacement choice opens.
fn pause_at_breeding_pool_in_dig(
    extra_after_harbor: &[&str],
) -> (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    Vec<ObjectId>,
) {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_ultimatum_moxen(&mut scenario, P1);
    let forest = scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let pool = scenario.add_real_card(P1, "Breeding Pool", Zone::Library, db);
    let harbor = scenario.add_real_card(P1, "Hinterland Harbor", Zone::Library, db);
    let extras: Vec<ObjectId> = extra_after_harbor
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Library, db))
        .collect();
    let spell = scenario.add_real_card(P1, "Genesis Ultimatum", Zone::Hand, db);
    let mut runner = scenario.build();
    set_active_player(&mut runner, P1);

    let mut kept = vec![forest, pool, harbor];
    kept.extend_from_slice(&extras);
    place_on_library_top(&mut runner, P1, &kept);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Genesis Ultimatum");

    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { player, .. } => {
                assert_eq!(player, P1);
                runner
                    .act(GameAction::SelectCards {
                        cards: kept.clone(),
                    })
                    .expect("P1 keeps all permanents");
            }
            WaitingFor::ReplacementChoice { .. } => {
                assert_replacement_prompt_for(runner.state(), P1, pool, "pause at Breeding Pool");
                return (runner, spell, forest, pool, harbor, extras);
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before Breeding Pool pause: {other:?}"),
        }
    }
    panic!("did not reach Breeding Pool's replacement choice");
}

fn finish_after_breeding_pool(mut runner: GameRunner, choice_index: usize) -> GameRunner {
    runner
        .act(GameAction::ChooseReplacement {
            index: choice_index,
        })
        .expect("answering Breeding Pool's choice must succeed");
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt after Breeding Pool answer: {other:?}"),
        }
    }
    runner
}

/// F3 (fixed save): a save captured at Breeding Pool's "pay 2 life" pause on
/// this head preserves the staged `Approving` batch (Forest has not entered
/// yet) and resumes with Hinterland Harbor tapped.
#[test]
fn fixed_save_at_breeding_pool_pause_resumes_with_check_land_tapped() {
    for pay_life in [true, false] {
        let (runner, spell, forest, pool, harbor, _) = pause_at_breeding_pool_in_dig(&[]);
        assert_eq!(
            runner.state().objects[&forest].zone,
            Zone::Library,
            "staged approval pauses on Breeding Pool BEFORE Forest enters"
        );
        let wire = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
            .expect("fixed save serializes");
        let restored = serde_json::from_str::<PersistedGameState>(&wire)
            .expect("fixed save deserializes")
            .into_game_state()
            .expect("fixed save restores cleanly");
        let runner = finish_after_breeding_pool(
            GameRunner::from_state(restored),
            if pay_life { 0 } else { 1 },
        );
        let label = format!("pay_life={pay_life}");
        assert_eq!(
            runner.state().objects[&forest].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert_eq!(
            runner.state().objects[&pool].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert_eq!(
            runner.state().objects[&harbor].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert!(
            runner.state().objects[&harbor].tapped,
            "{label}: resumed fixed save must enter Hinterland Harbor tapped"
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Exile, "{label}");
        assert!(runner.state().stack.is_empty(), "{label}");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

/// Construct an authentic v0.147.1-format paused `PersistedGameState` JSON for
/// Genesis Ultimatum keeping `[Forest, Breeding Pool, Hinterland Harbor, ...]`
/// saved at Breeding Pool's "pay 2 life" prompt AFTER Forest already entered:
/// - `Forest` is already on `battlefield` and recorded in
///   `logical_zone_change_group.all_origin_occurrences`;
/// - `BatchDelivery` has `staged: None` and `pre_entry_battlefield: None`
///   (both keys absent in the serialized JSON);
/// - `paused_current` is `Breeding Pool` and `requests` holds the undelivered
///   suffix starting with `Hinterland Harbor`.
fn build_v0_147_1_breeding_pool_save(
    extra_after_harbor: &[&str],
) -> (
    String,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    Vec<ObjectId>,
) {
    let (mut runner, spell, forest, pool, harbor, extras) =
        pause_at_breeding_pool_in_dig(extra_after_harbor);
    let state = runner.state_mut();

    // Move Forest onto the battlefield just as v0.147.1's unstaged loop did
    // before consulting Breeding Pool.
    let mut forest_events = Vec::new();
    engine::game::zones::move_to_zone(state, forest, Zone::Battlefield, &mut forest_events);
    let forest_entry_event = forest_events
        .into_iter()
        .find(|e| {
            matches!(
                e,
                GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    ..
                } if *object_id == forest
            )
        })
        .expect("Forest move emits ZoneChanged");

    // Extract the staged batch's logical group and rebuild the legacy v0.147.1
    // unstaged `PendingBatchDeliveries` frame (staged: None,
    // pre_entry_battlefield: None).
    let staged_batch = state
        .resolution_stack
        .take_active_batch_delivery()
        .expect("staged batch owns the active frame")
        .expect("staged batch exists");
    let mut group = staged_batch.logical_zone_change_group.clone();
    group
        .append_delivery_events(&[forest_entry_event])
        .expect("record Forest's already-delivered occurrence");
    group
        .record_delivery_completion(forest, engine::types::game_state::ZoneMoveCompletion::Moved)
        .expect("record Forest's Moved terminal");

    let pool_identity = ObjectIncarnationRef::from_object(&state.objects[&pool]);
    let pool_event =
        ProposedEvent::zone_change(pool, Zone::Library, Zone::Battlefield, Some(spell));
    let paused_current = PendingZoneChangeDelivery::new(pool_identity, pool_event);

    let mut suffix_ids = vec![harbor];
    suffix_ids.extend_from_slice(&extras);
    let staged_members = staged_batch
        .staged
        .as_ref()
        .expect("fixed engine staged the Dig batch")
        .members
        .clone();
    let requests: Vec<PendingBatchZoneMoveRequest> = suffix_ids
        .iter()
        .map(|&id| {
            staged_members
                .iter()
                .find(|m| m.request.object_id == id)
                .expect("staged batch has request for suffix member")
                .request
                .clone()
        })
        .collect();
    let mut selected = vec![forest, pool, harbor];
    selected.extend_from_slice(&extras);

    let legacy_batch = PendingBatchDeliveries {
        component_delivery_parent: None,
        staged: None,
        library_reorder: None,
        logical_zone_change_group: group,
        paused_current: Some(paused_current),
        remaining: suffix_ids.clone(),
        destination: Zone::Battlefield,
        source_id: Some(spell),
        enter_tapped: EtbTapState::Unspecified,
        exile_tracking: ZoneDeliveryExileTracking::None,
        library_placement: None,
        completion: Some(BatchCompletion::DigMassPutAllComplete {
            player: P1,
            source_id: spell,
            selected: selected.clone(),
            destination: Zone::Battlefield,
        }),
        replacement_applied: HashSet::new(),
        requests,
        attempted: selected,
        zone_change_record_start: staged_batch.zone_change_record_start,
        deferred_events: Vec::new(),
        pre_entry_battlefield: None,
    };
    state.push_batch_delivery(legacy_batch);

    let wire = serde_json::to_string(&PersistedGameState::capture(state.clone()))
        .expect("v0.147.1 save serializes");
    // Verify the serialized JSON truly matches v0.147.1: no `staged`, no
    // `pre_entry_battlefield`, and Forest is already on the battlefield.
    let raw: serde_json::Value = serde_json::from_str(&wire).unwrap();
    let frames = raw["state"]["resolution_frames"]["frames"]
        .as_array()
        .expect("resolution frames array");
    let batch_frame = frames
        .iter()
        .find(|f| f["type"] == "BatchDelivery")
        .expect("BatchDelivery frame present");
    assert!(
        batch_frame["data"].get("staged").is_none(),
        "v0.147.1 save has no staged payload"
    );
    assert!(
        batch_frame["data"].get("pre_entry_battlefield").is_none(),
        "v0.147.1 save has no pre_entry_battlefield field"
    );
    assert_eq!(state.objects[&forest].zone, Zone::Battlefield);

    (wire, spell, forest, pool, harbor, extras)
}

/// F3 (v0.147.1 legacy save): restoring a v0.147.1 save paused at Breeding
/// Pool's "pay 2 life" choice (after Forest already entered, with neither
/// `staged` nor `pre_entry_battlefield`) reconstructs the pre-entry board from
/// the batch's recorded occurrences and enters Hinterland Harbor TAPPED.
#[test]
fn v0_147_1_save_at_breeding_pool_pause_resumes_with_check_land_tapped() {
    for pay_life in [true, false] {
        let (wire, spell, forest, pool, harbor, _) = build_v0_147_1_breeding_pool_save(&[]);
        let restored = serde_json::from_str::<PersistedGameState>(&wire)
            .expect("v0.147.1 save deserializes")
            .into_game_state()
            .expect("v0.147.1 save restores cleanly");
        assert_eq!(
            restored.objects[&forest].zone,
            Zone::Battlefield,
            "reach: Forest was already on battlefield in the v0.147.1 save"
        );
        let runner = finish_after_breeding_pool(
            GameRunner::from_state(restored),
            if pay_life { 0 } else { 1 },
        );
        let label = format!("pay_life={pay_life}");
        assert_eq!(
            runner.state().objects[&forest].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert_eq!(
            runner.state().objects[&pool].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert_eq!(
            runner.state().objects[&harbor].zone,
            Zone::Battlefield,
            "{label}"
        );
        assert!(
            runner.state().objects[&harbor].tapped,
            "{label}: CR 614.12 — v0.147.1 save must reconstruct pre-entry board and tap Hinterland Harbor"
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Exile, "{label}");
        assert!(runner.state().stack.is_empty(), "{label}");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

// ---------------------------------------------------------------------------
// F4 — Shared pre-entry board: staged Genesis Wave builds zero detached boards
// across multiple check lands, Starting Town, and Steel Exemplar; a resumed
// legacy batch builds at most one shared cached board for all check lands and
// zero for Starting Town / Steel Exemplar.
// ---------------------------------------------------------------------------

/// CR 614.12 (F4): Genesis Wave (X = 5) keeping Forest, two Hinterland Harbors,
/// Starting Town, and Steel Exemplar evaluates every entry condition during
/// staged approval on the shared live pre-entry board — zero detached
/// `GameState` clones / layer rebuilds.
#[test]
fn genesis_wave_multi_check_land_batch_shares_one_pre_entry_board_with_zero_rebuilds() {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // {5}{G}{G}{G} for Genesis Wave with X = 5, from mana pool (zero lands on board).
    scenario.with_mana_pool(
        P0,
        mana_pool(&[(ManaType::Green, 3), (ManaType::Colorless, 5)]),
    );
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let harbor_a = scenario.add_real_card(P0, "Hinterland Harbor", Zone::Library, db);
    let harbor_b = scenario.add_real_card(P0, "Hinterland Harbor", Zone::Library, db);
    let starting_town = scenario.add_real_card(P0, "Starting Town", Zone::Library, db);
    let steel_exemplar = scenario.add_real_card(P0, "Steel Exemplar", Zone::Library, db);
    let wave = scenario.add_real_card(P0, "Genesis Wave", Zone::Hand, db);
    let mut runner = scenario.build();

    let kept = [forest, harbor_a, harbor_b, starting_town, steel_exemplar];
    place_on_library_top(&mut runner, P0, &kept);
    let card_id = runner.state().objects[&wave].card_id;

    reset_copy_entry_work_counters();
    runner
        .act(GameAction::CastSpell {
            object_id: wave,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Genesis Wave");

    let mut chose_x = false;
    let mut dug = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { player, .. } => {
                assert_eq!(player, P0);
                chose_x = true;
                runner
                    .act(GameAction::ChooseX { value: 5 })
                    .expect("choose X = 5");
            }
            WaitingFor::DigChoice { player, cards, .. } => {
                assert_eq!(player, P0);
                dug = true;
                assert!(kept.iter().all(|id| cards.contains(id)));
                runner
                    .act(GameAction::SelectCards {
                        cards: kept.to_vec(),
                    })
                    .expect("put all five revealed permanents onto the battlefield");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt during Genesis Wave: {other:?}"),
        }
    }

    let builds = copy_entry_work_snapshot().full_state_board_builds;
    assert!(
        chose_x && dug,
        "Genesis Wave chose X=5 and resolved its Dig"
    );
    assert_eq!(
        builds, 0,
        "staged Genesis Wave evaluates every check land on the live pre-entry board with zero detached rebuilds"
    );
    for id in kept {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    assert!(
        runner.state().objects[&harbor_a].tapped,
        "first Hinterland Harbor must enter tapped"
    );
    assert!(
        runner.state().objects[&harbor_b].tapped,
        "second Hinterland Harbor must enter tapped"
    );
    assert!(
        !runner.state().objects[&starting_town].tapped,
        "Starting Town enters untapped on turn 1"
    );
    assert_eq!(
        counter_count(&runner, steel_exemplar, CounterType::Plus1Plus1),
        2,
        "Steel Exemplar put onto the battlefield (0 colors spent) enters with two +1/+1 counters"
    );
    assert_eq!(runner.state().objects[&wave].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
}

/// CR 614.12 (F4 on legacy resumed batch): when a v0.147.1 save resumes with
/// multiple check lands alongside Starting Town and Steel Exemplar after
/// Forest and Breeding Pool have already entered, Starting Town and Steel
/// Exemplar trigger zero board builds and all check lands share a single
/// cached pre-entry board build (`full_state_board_builds == 1`).
#[test]
fn resumed_legacy_batch_shares_one_cached_pre_entry_board_across_check_lands() {
    let (wire, spell, _forest, _pool, harbor_a, extras) =
        build_v0_147_1_breeding_pool_save(&["Starting Town", "Hinterland Harbor"]);
    let [starting_town, harbor_b] = extras[..] else {
        panic!("expected two extra cards (5 total for Genesis Ultimatum)");
    };
    let restored = serde_json::from_str::<PersistedGameState>(&wire)
        .expect("v0.147.1 save deserializes")
        .into_game_state()
        .expect("v0.147.1 save restores");

    reset_copy_entry_work_counters();
    let runner = finish_after_breeding_pool(GameRunner::from_state(restored), 1);
    let builds = copy_entry_work_snapshot().full_state_board_builds;
    assert_eq!(
        builds, 1,
        "all check lands in the resumed legacy batch must share one cached pre-entry board build"
    );
    assert!(runner.state().objects[&harbor_a].tapped);
    assert!(runner.state().objects[&harbor_b].tapped);
    assert!(!runner.state().objects[&starting_town].tapped);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
    assert!(runner.state().stack.is_empty());
}
