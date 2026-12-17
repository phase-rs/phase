//! CR 603.12 + CR 115.1d + CR 608.2c: Seasoned Cryomancer's "When you discard
//! one or more nonland cards this way" reflexive counts only the discarded
//! cards matching its head and taps up to that many target creatures; the
//! later "each of them" rider puts a stun counter on each chosen target,
//! including one that was already tapped.

use std::collections::HashSet;

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Seasoned Cryomancer, verbatim from MTGJSON.
const ORACLE: &str = "When this creature enters, draw two cards, then discard two cards. When you discard one or more nonland cards this way, tap up to that many target creatures and put a stun counter on each of them.\n{3}{U}{U}, Exile this card from your graveyard: Draw two cards.";

/// Library of Leng, verbatim from Scryfall.
const LIBRARY_OF_LENG_ORACLE: &str = "You have no maximum hand size.\n\
If an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.";

#[derive(Debug, Default, PartialEq, Eq)]
struct Drive {
    discard_prompts: usize,
    replacement_prompts: usize,
    reflexive_on_stack: usize,
    target_prompts: usize,
    target_slot_counts: Vec<usize>,
}

/// Cast the Cryomancer, answer its ETB discard with `discards`, then answer its
/// reflexive target slots from `targets` (one `Option` per slot, in slot order).
fn resolve_cryomancer(
    runner: &mut GameRunner,
    source: ObjectId,
    discards: &[ObjectId],
    targets: &[Option<ObjectId>],
    expected_target_slots: Option<usize>,
) -> Drive {
    resolve_cryomancer_with_leng(
        runner,
        source,
        discards,
        &[],
        targets,
        expected_target_slots,
    )
}

fn resolve_cryomancer_with_leng(
    runner: &mut GameRunner,
    source: ObjectId,
    discards: &[ObjectId],
    leng_decisions: &[bool],
    targets: &[Option<ObjectId>],
    expected_target_slots: Option<usize>,
) -> Drive {
    let mut cast = runner.cast(source).commit();
    let mut out = Drive::default();
    let mut saw_discard = false;
    let mut seen_reflexives = HashSet::new();

    for _ in 0..64 {
        if saw_discard {
            for entry in &cast.state().stack {
                if matches!(
                    entry.kind,
                    StackEntryKind::TriggeredAbility { source_id, .. } if source_id == source
                ) && seen_reflexives.insert(entry.id)
                {
                    out.reflexive_on_stack += 1;
                }
            }
        }
        if saw_discard
            && cast.state().stack.is_empty()
            && matches!(cast.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }

        match cast.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                cast.act(GameAction::PassPriority)
                    .expect("passing priority must advance the triggers");
            }
            WaitingFor::DiscardChoice {
                player,
                count,
                up_to,
                cards,
                ..
            } => {
                assert_eq!(player, P0);
                assert_eq!(count, 2);
                assert!(!up_to, "the printed discard is exactly two cards");
                assert!(
                    discards.iter().all(|card| cards.contains(card)),
                    "each intended discard must be offered: {discards:?} in {cards:?}"
                );
                assert!(!saw_discard, "the ETB body discards only once");
                cast.act(GameAction::SelectCards {
                    cards: discards.to_vec(),
                })
                .expect("choosing the two discarded cards must succeed");
                saw_discard = true;
                out.discard_prompts += 1;
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let apply_replacement = leng_decisions
                    .get(out.replacement_prompts)
                    .copied()
                    .expect(
                    "unexpected ReplacementChoice without a configured Library of Leng decision",
                );
                out.replacement_prompts += 1;
                let index = candidates
                    .iter()
                    .position(|candidate| (candidate.description == "Decline") != apply_replacement)
                    .expect("matching Library of Leng replacement choice candidate");
                cast.act(GameAction::ChooseReplacement { index })
                    .expect("answering Library of Leng replacement must succeed");
            }
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                assert_eq!(player, P0);
                if selection.current_slot == 0 {
                    let Some(expected) = expected_target_slots else {
                        panic!(
                            "the reflexive must not ask for targets, got {:?}",
                            target_slots.len()
                        );
                    };
                    assert_eq!(target_slots.len(), expected);
                    out.target_prompts += 1;
                    out.target_slot_counts.push(target_slots.len());
                }
                let slot = selection.current_slot;
                let choice = targets.get(slot).copied().flatten();
                match choice {
                    Some(object) => {
                        let target = TargetRef::Object(object);
                        assert!(
                            target_slots[slot].legal_targets.contains(&target),
                            "the selected creature must be legal for target slot {slot}"
                        );
                        cast.act(GameAction::ChooseTarget {
                            target: Some(target),
                        })
                        .expect("choosing the reflexive target must succeed");
                    }
                    None => {
                        assert!(
                            target_slots[slot].optional,
                            "an up-to slot must be optional"
                        );
                        cast.act(GameAction::ChooseTarget { target: None })
                            .expect("skipping an optional target must succeed");
                    }
                }
            }
            other => panic!("unexpected state while resolving Seasoned Cryomancer: {other:?}"),
        }
    }

    assert!(
        saw_discard,
        "the ETB ability must reach its discard instruction"
    );
    assert!(
        cast.state().stack.is_empty(),
        "the ETB ability and any reflexive trigger must finish resolving"
    );
    assert!(
        matches!(cast.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution must return priority"
    );
    match expected_target_slots {
        Some(_) => {
            assert_eq!(out.target_prompts, 1, "one reflexive target prompt");
            assert_eq!(
                out.target_slot_counts,
                vec![expected_target_slots.expect("checked")],
                "the prompt exposes the up-to slot count"
            );
        }
        None => {
            assert_eq!(out.target_prompts, 0, "no reflexive target prompt");
        }
    }
    assert_eq!(out.discard_prompts, 1);
    out
}

fn stun_count(runner: &GameRunner, creature: ObjectId) -> u32 {
    runner.state().objects[&creature]
        .counters(Reader::Outside)
        .get(&CounterType::Stun)
        .copied()
        .unwrap_or_default()
}

fn board(
    hand_cards: &[&str],
    land_in_hand: bool,
) -> (
    GameScenario,
    ObjectId,
    Vec<ObjectId>,
    Option<ObjectId>,
    ObjectId,
    ObjectId,
    ObjectId,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Seasoned Cryomancer", 2, 2, ORACLE)
        .id();
    let hand_cards: Vec<ObjectId> = hand_cards
        .iter()
        .map(|name| scenario.add_card_to_hand(P0, name))
        .collect();
    let land = land_in_hand.then(|| scenario.add_land_to_hand(P0, "Kept Land").id());
    scenario.add_card_to_library_top(P0, "Drawn One");
    scenario.add_card_to_library_top(P0, "Drawn Two");
    let own_target = scenario.add_creature(P0, "Own Target", 2, 2).id();
    let opponent_target = scenario.add_creature(P1, "Opponent Target", 2, 2).id();
    let untouched = scenario.add_creature(P1, "Untouched", 2, 2).id();
    (
        scenario,
        source,
        hand_cards,
        land,
        own_target,
        opponent_target,
        untouched,
    )
}

#[test]
fn seasoned_cryomancer_taps_up_to_two_creatures_for_two_nonland_discards() {
    // Happy path: two nonland cards discarded this way create two target slots.
    let (scenario, source, hand_cards, kept_land, own_target, opponent_target, untouched) =
        board(&["Nonland One", "Nonland Two"], true);
    let mut runner = scenario.build();

    let drive = resolve_cryomancer(
        &mut runner,
        source,
        &hand_cards,
        &[Some(own_target), Some(opponent_target)],
        Some(2),
    );
    assert_eq!(drive.reflexive_on_stack, 1);
    assert_eq!(drive.target_slot_counts, vec![2]);

    let state = runner.state();
    assert_eq!(state.objects[&hand_cards[0]].zone, Zone::Graveyard);
    assert_eq!(state.objects[&hand_cards[1]].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&kept_land.expect("kept land")].zone,
        Zone::Hand
    );
    for target in [own_target, opponent_target] {
        assert!(state.objects[&target].tapped, "the chosen target is tapped");
        assert_eq!(stun_count(&runner, target), 1);
    }
    assert!(!state.objects[&untouched].tapped);
    assert_eq!(stun_count(&runner, untouched), 0);
}

#[test]
fn seasoned_cryomancer_counts_only_nonland_cards_discarded_this_way() {
    // Edge: a land discarded alongside a nonland card does not increase the
    // "that many" target count.
    let (scenario, source, mut hand_cards, kept_land, own_target, opponent_target, untouched) =
        board(&["Nonland Only"], true);
    let land = kept_land.expect("discarded land");
    hand_cards.push(land);
    let mut runner = scenario.build();

    let drive = resolve_cryomancer(
        &mut runner,
        source,
        &hand_cards,
        &[Some(own_target)],
        Some(1),
    );
    assert_eq!(drive.reflexive_on_stack, 1);
    assert_eq!(drive.target_slot_counts, vec![1]);

    let state = runner.state();
    assert_eq!(state.objects[&hand_cards[0]].zone, Zone::Graveyard);
    assert_eq!(state.objects[&land].zone, Zone::Graveyard);
    assert!(state.objects[&own_target].tapped);
    assert_eq!(stun_count(&runner, own_target), 1);
    assert!(!state.objects[&opponent_target].tapped);
    assert_eq!(stun_count(&runner, opponent_target), 0);
    assert!(!state.objects[&untouched].tapped);
    assert_eq!(stun_count(&runner, untouched), 0);
}

#[test]
fn seasoned_cryomancer_discarding_only_lands_creates_no_reflexive_trigger() {
    // Edge: no nonland card was discarded this way, so the reflexive does not
    // trigger and no target prompt is raised.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_to_hand_from_oracle(P0, "Seasoned Cryomancer", 2, 2, ORACLE)
        .id();
    let land_one = scenario.add_land_to_hand(P0, "Discarded Land One").id();
    let land_two = scenario.add_land_to_hand(P0, "Discarded Land Two").id();
    scenario.add_card_to_library_top(P0, "Drawn One");
    scenario.add_card_to_library_top(P0, "Drawn Two");
    let own_target = scenario.add_creature(P0, "Own Target", 2, 2).id();
    let opponent_target = scenario.add_creature(P1, "Opponent Target", 2, 2).id();
    let untouched = scenario.add_creature(P1, "Untouched", 2, 2).id();
    let mut runner = scenario.build();

    let discards = [land_one, land_two];
    let drive = resolve_cryomancer(&mut runner, source, &discards, &[], None);
    assert_eq!(drive.reflexive_on_stack, 0);
    assert_eq!(drive.target_prompts, 0);

    let state = runner.state();
    assert_eq!(state.objects[&land_one].zone, Zone::Graveyard);
    assert_eq!(state.objects[&land_two].zone, Zone::Graveyard);
    for creature in [own_target, opponent_target, untouched] {
        assert!(!state.objects[&creature].tapped);
        assert_eq!(stun_count(&runner, creature), 0);
    }
}

#[test]
fn seasoned_cryomancer_may_target_fewer_than_that_many_creatures() {
    // Edge: "up to that many" lets the controller decline the second optional
    // slot; only the chosen creature is tapped and gets a stun counter.
    let (scenario, source, hand_cards, _kept_land, own_target, opponent_target, untouched) =
        board(&["Nonland One", "Nonland Two"], false);
    let mut runner = scenario.build();

    let drive = resolve_cryomancer(
        &mut runner,
        source,
        &hand_cards,
        &[Some(own_target)],
        Some(2),
    );
    assert_eq!(drive.reflexive_on_stack, 1);
    assert_eq!(drive.target_slot_counts, vec![2]);

    let state = runner.state();
    assert!(state.objects[&own_target].tapped);
    assert_eq!(stun_count(&runner, own_target), 1);
    assert!(!state.objects[&opponent_target].tapped);
    assert_eq!(stun_count(&runner, opponent_target), 0);
    assert!(!state.objects[&untouched].tapped);
    assert_eq!(stun_count(&runner, untouched), 0);
}

#[test]
fn seasoned_cryomancer_two_hidden_library_of_leng_discards_create_no_reflexive_trigger() {
    // CR 701.9c + CR 603.12: both discarded nonland cards are put on top of the
    // hidden library via Library of Leng without being revealed, so their
    // characteristics are undefined and the nonland reflexive must not trigger.
    let (mut scenario, source, hand_cards, _kept_land, own_target, opponent_target, untouched) =
        board(&["Nonland One", "Nonland Two"], true);
    scenario.add_artifact_from_oracle(P0, "Library of Leng", LIBRARY_OF_LENG_ORACLE);
    let mut runner = scenario.build();

    let drive =
        resolve_cryomancer_with_leng(&mut runner, source, &hand_cards, &[true, true], &[], None);
    assert_eq!(drive.replacement_prompts, 2);
    assert_eq!(drive.reflexive_on_stack, 0);
    assert_eq!(drive.target_prompts, 0);

    let state = runner.state();
    assert_eq!(state.objects[&hand_cards[0]].zone, Zone::Library);
    assert_eq!(state.objects[&hand_cards[1]].zone, Zone::Library);
    for creature in [own_target, opponent_target, untouched] {
        assert!(!state.objects[&creature].tapped);
        assert_eq!(stun_count(&runner, creature), 0);
    }
}

#[test]
fn seasoned_cryomancer_one_public_and_one_hidden_nonland_offers_one_target_slot() {
    // CR 701.9c + Library of Leng 2004-10-04 ruling: Library of Leng decides per
    // discarded card. Redirecting the first nonland to the hidden library and
    // letting the second go publicly to the graveyard yields exactly 1 known
    // nonland discard, so the reflexive offers 1 target slot (not 2).
    let (mut scenario, source, hand_cards, _kept_land, own_target, opponent_target, untouched) =
        board(&["Nonland Hidden", "Nonland Public"], true);
    scenario.add_artifact_from_oracle(P0, "Library of Leng", LIBRARY_OF_LENG_ORACLE);
    let mut runner = scenario.build();

    let drive = resolve_cryomancer_with_leng(
        &mut runner,
        source,
        &hand_cards,
        &[true, false],
        &[Some(own_target)],
        Some(1),
    );
    assert_eq!(drive.replacement_prompts, 2);
    assert_eq!(drive.reflexive_on_stack, 1);
    assert_eq!(drive.target_slot_counts, vec![1]);

    let state = runner.state();
    assert_eq!(state.objects[&hand_cards[0]].zone, Zone::Library);
    assert_eq!(state.objects[&hand_cards[1]].zone, Zone::Graveyard);
    assert!(state.objects[&own_target].tapped);
    assert_eq!(stun_count(&runner, own_target), 1);
    assert!(!state.objects[&opponent_target].tapped);
    assert_eq!(stun_count(&runner, opponent_target), 0);
    assert!(!state.objects[&untouched].tapped);
    assert_eq!(stun_count(&runner, untouched), 0);
}
