//! CR 733.1: the cast-undo record serializes only the members that can differ.
//!
//! Every admitted action of a cast that has already changed a cost (CR 601.2h)
//! records the inverse that canceling the cast replays. The record compares the
//! action's boundary with its result, serializing only the objects either
//! state does not share with the other, plus those a folded earlier inverse
//! names, and the deck pools only when they were written.
//!
//! Each equivalence test holds `CastUndoReferenceCheck`, which also runs the
//! complete comparison (`cast_undo_value` over the whole serialized state) at
//! every recorded step and panics unless both store the identical
//! `SpellCastReversal`. The casts cover a discard cost, a life cost, a library
//! reveal during mana payment, an alternative cost (CR 118.9) and convoke
//! (CR 702.51a) on a real four-player board, and each test asserts the CR 733.1
//! cancel outcome too. The counter test pins how much the record serializes.
//!
//! Mana-only casts start recording at payment. Mixed spells also retain the
//! window provisionally, so a later payment can reverse its mana sources.

use std::collections::BTreeSet;

use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{self, CastUndoRecordCounters};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, ManaChoice, PersistedGameState, StackEntry,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{
    ManaColor, ManaCost, ManaCostShard, ManaSourceOutput, ManaSourcePenalty, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Bitter Triumph, verbatim Oracle text (Scryfall).
const BITTER_TRIUMPH: &str = "As an additional cost to cast this spell, discard a card or pay 3 life.\nDestroy target creature or planeswalker.";

/// Force of Will, verbatim Oracle text (Scryfall).
const FORCE_OF_WILL: &str = "You may pay 1 life and exile a blue card from your hand rather than pay this spell's mana cost.\nCounter target spell.";

/// Battlefield Forge, verbatim Oracle text (Scryfall).
const BATTLEFIELD_FORGE: &str =
    "{T}: Add {C}.\n{T}: Add {R} or {W}. This land deals 1 damage to you.";

/// Chord of Calling, verbatim Oracle text (Scryfall), Convoke reminder included.
const CHORD_OF_CALLING: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nSearch your library for a creature card with mana value X or less, put it onto the battlefield, then shuffle.";

/// A land whose mana ability reveals the top card of its controller's library.
const LIBRARY_WITNESS: &str = "{T}: Add {B}. Reveal the top card of your library.";

/// Serialized key of the reversal descriptor (`GameState::spell_cast_reversal`).
const REVERSAL: &str = "spell_cast_reversal";

/// Chord of Calling in the witherbloom capture, and three untapped green
/// creatures its controller controls. Announced at X = 0, Chord's total cost
/// is {G}{G}{G}, with no generic mana, so each convoker pays one {G} of its
/// own color (CR 702.51a).
const CHORD: ObjectId = ObjectId(31);
const CONVOKERS: [(ObjectId, ManaColor); 3] = [
    (ObjectId(422), ManaColor::Green),
    (ObjectId(397), ManaColor::Green),
    (ObjectId(417), ManaColor::Green),
];

/// CR 733.1: a recorded step serializes its changed-member value once per side
/// (before and after the action) in each of two forms: the exact restoration
/// form that cancellation replays, and the rules-projection form that loop
/// detection compares (CR 104.4b).
const SIDES: u64 = 2;
const CAPTURE_FORMS: u64 = 2;

/// Runs `action` and returns the cast-undo record counts it accrued.
fn act_counted(runner: &mut GameRunner, action: GameAction) -> CastUndoRecordCounters {
    let start = perf_counters::cast_undo_record_snapshot();
    let label = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{label} must be accepted: {error}"));
    perf_counters::cast_undo_record_snapshot().since(start)
}

/// A recorded step built its changed-member values (`SIDES` per form), and the
/// reference check found the stored reversal identical to the complete-state one.
fn assert_recorded(delta: CastUndoRecordCounters, step: &str) {
    assert_inverses(delta, 1, step);
}

/// CR 733.1: after mana payment a mixed spell has two independent
/// inverses unless a library barrier already ruled out voluntary undo.
fn assert_inverses(delta: CastUndoRecordCounters, count: u64, step: &str) {
    assert_eq!(
        delta.values,
        SIDES * CAPTURE_FORMS * count,
        "{step} records the cast's inverse: {delta:?}"
    );
    assert_eq!(
        delta.reference_checks, count,
        "{step} is compared with the complete record: {delta:?}"
    );
}

/// A step with no reversible changes builds nothing.
fn assert_not_recorded(delta: CastUndoRecordCounters, step: &str) {
    assert_eq!(
        delta.values, 0,
        "{step} builds no cast-undo value: {delta:?}"
    );
    assert_eq!(
        delta.reference_checks, 0,
        "{step} records nothing: {delta:?}"
    );
}

/// The serialized reversal descriptor, or `None` when the state has none.
fn reversal(state: &GameState) -> Option<serde_json::Value> {
    serde_json::to_value(state)
        .expect("the game state serializes")
        .get(REVERSAL)
        .cloned()
}

/// One boolean field of the reversal descriptor.
fn reversal_flag(state: &GameState, name: &str) -> bool {
    reversal(state).expect("the cast owns a reversal")[name]
        .as_bool()
        .unwrap_or_else(|| panic!("the reversal's {name} is a boolean"))
}

/// The path of every edit in one stored inverse list.
fn edit_paths(edits: &serde_json::Value, list: &str) -> Vec<Vec<String>> {
    edits
        .as_array()
        .unwrap_or_else(|| panic!("the reversal stores its {list} list"))
        .iter()
        .map(|edit| {
            let (_, fields) = edit
                .as_object()
                .and_then(|edit| edit.iter().next())
                .expect("an inverse edit is a one-variant object");
            fields["path"]
                .as_array()
                .expect("an inverse edit has a path")
                .iter()
                .map(|part| part.as_str().expect("path parts are strings").to_owned())
                .collect()
        })
        .collect()
}

/// The path of every inverse edit the reversal stores.
fn undo_paths(state: &GameState) -> Vec<Vec<String>> {
    let Some(descriptor) = reversal(state) else {
        return Vec::new();
    };
    edit_paths(&descriptor["undo"], "undo")
}

/// The objects the paths address.
fn path_object_ids(paths: &[Vec<String>]) -> BTreeSet<ObjectId> {
    paths
        .iter()
        .filter_map(|path| match path.as_slice() {
            [member, id, ..] if member == "objects" => {
                Some(ObjectId(id.parse().expect("object keys are ids")))
            }
            _ => None,
        })
        .collect()
}

/// The objects the stored inverse addresses.
fn undo_object_ids(state: &GameState) -> BTreeSet<ObjectId> {
    path_object_ids(&undo_paths(state))
}

/// The objects both stored inverses address: the inputs `CastUndoMembers::changed`
/// folds into the member selection (the restoration list and the comparison
/// list). A descriptor without a comparison list contributes only `undo`.
fn folded_inverse_object_ids(state: &GameState) -> BTreeSet<ObjectId> {
    let mut ids = undo_object_ids(state);
    if let Some(descriptor) = reversal(state) {
        if let Some(comparison) = descriptor.get("comparison_undo") {
            ids.extend(path_object_ids(&edit_paths(comparison, "comparison_undo")));
        }
    }
    ids
}

/// The hostile step: `id` was written by an earlier step of this cast and is
/// the same allocation before and after this one, so only the folded inverse
/// names it. Its edit must survive into the new inverse.
fn assert_folded_shared_object_survives(pre: &GameState, post: &GameState, id: ObjectId) {
    assert!(
        pre.objects.shares_object_with(&post.objects, id),
        "{id:?} is shared by the step's boundary and result"
    );
    assert!(
        undo_object_ids(pre).contains(&id),
        "the folded inverse names {id:?}"
    );
    assert!(
        undo_object_ids(post).contains(&id),
        "the recorded inverse still restores {id:?}"
    );
}

fn tap_land(runner: &mut GameRunner, land: ObjectId) -> CastUndoRecordCounters {
    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == land)
            .expect("the land offers its mana");
    act_counted(
        runner,
        GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

struct TriumphBoard {
    runner: GameRunner,
    spell: ObjectId,
    spare_a: ObjectId,
    spare_b: ObjectId,
    swamp: ObjectId,
    second_land: ObjectId,
    foe: ObjectId,
}

/// Bitter Triumph with escape and two spare cards in hand, a Swamp plus either a second
/// Swamp or the library witness, six creatures a side, eight library cards
/// each.
fn triumph_board(witness: Option<&str>) -> TriumphBoard {
    triumph_board_with(witness, |_| {}).0
}

fn triumph_board_with<T>(
    witness: Option<&str>,
    setup: impl FnOnce(&mut GameScenario) -> T,
) -> (TriumphBoard, T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    crate::support::add_breach(&mut scenario);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Bitter Triumph", true)
        .from_oracle_text(BITTER_TRIUMPH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 1,
        })
        .id();
    let spare_a = scenario.add_card_to_hand(P0, "Spare Card A");
    let spare_b = scenario.add_card_to_hand(P0, "Spare Card B");
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let second_land = match witness {
        Some(text) => scenario
            .add_land_from_oracle(P0, "Library witness", text)
            .id(),
        None => scenario.add_basic_land(P0, ManaColor::Black),
    };
    let mut foes = Vec::new();
    for index in 0..6 {
        scenario.add_creature(P0, &format!("Bystander {index}"), 2, 2);
        foes.push(
            scenario
                .add_creature(P1, &format!("Foe {index}"), 2, 2)
                .id(),
        );
    }
    scenario.with_library_top(P0, &["L1", "L2", "L3", "L4", "L5", "L6", "L7", "L8"]);
    scenario.with_library_top(P1, &["M1", "M2", "M3", "M4", "M5", "M6", "M7", "M8"]);
    let extra = setup(&mut scenario);
    let runner = scenario.build();
    (
        TriumphBoard {
            runner,
            spell,
            spare_a,
            spare_b,
            swamp,
            second_land,
            foe: foes[0],
        },
        extra,
    )
}

/// Casts Bitter Triumph at a foe and answers its additional-cost choice,
/// returning that answer's record counts. Announcing and targeting change no
/// cost, so neither records.
fn announce_triumph(board: &mut TriumphBoard, pay_discard: bool) -> CastUndoRecordCounters {
    let card_id = board.runner.state().objects[&board.spell].card_id;
    let delta = act_counted(
        &mut board.runner,
        GameAction::CastSpell {
            object_id: board.spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    assert_not_recorded(delta, "CastSpell");
    assert!(!reversal_flag(board.runner.state(), "cost_mutations"));

    let delta = act_counted(
        &mut board.runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(board.foe)),
        },
    );
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ));
    assert_not_recorded(delta, "ChooseTarget");

    act_counted(
        &mut board.runner,
        GameAction::DecideOptionalCost {
            index: if pay_discard { 0 } else { 1 },
        },
    )
}

/// Electing discard opens the mana window with a provisional inverse but no payment.
fn announce_triumph_discard(board: &mut TriumphBoard) {
    let delta = announce_triumph(board, true);
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    assert_recorded(delta, "opening the mixed mana window");
    assert!(!reversal_flag(board.runner.state(), "cost_mutations"));
}

fn pay_discard(runner: &mut GameRunner, spare_a: ObjectId, spare_b: ObjectId) {
    let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
        panic!("expected discard, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(
        choices.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([spare_a, spare_b])
    );
    let delta = act_counted(
        runner,
        GameAction::SelectCards {
            cards: vec![spare_a],
        },
    );
    if reversal_flag(runner.state(), "library_undo_forbidden") {
        assert_recorded(delta, "discard after disclosure");
    } else {
        assert_inverses(delta, 2, "discard");
    }
    assert_eq!(runner.state().objects[&spare_a].zone, Zone::Graveyard);
    assert!(reversal_flag(runner.state(), "cost_mutations"));
    crate::support::assert_exile_payment(runner.state());
}

/// The capture loaded through the production restore chokepoint.
fn load_witherbloom() -> GameState {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(
        &include_bytes!("../fixtures/witherbloom_altar_sprout_swarm_4p.json.gz")[..],
    )
    .read_to_string(&mut json)
    .expect("fixture .json.gz must inflate to UTF-8 JSON");
    // Committed pre-onset capture; onset-independent test (see record_captured_onsets).
    let json = engine::types::game_state::record_captured_onsets_json(&json);
    let envelope: serde_json::Value =
        serde_json::from_str(&json).expect("capture envelope parses as JSON");
    serde_json::from_value::<PersistedGameState>(envelope["gameState"].clone())
        .expect("the capture's gameState deserializes through the production decoder")
        .into_game_state()
        .expect("the capture satisfies the checked restore contract")
}

/// The witherbloom board with Chord of Calling announced for X = 0 and its
/// convokers checked.
fn chord_announced() -> GameRunner {
    let mut runner = GameRunner::from_state(load_witherbloom());
    let state = runner.state();
    let chord = &state.objects[&CHORD];
    assert_eq!(chord.name, "Chord of Calling");
    assert_eq!(chord.zone, Zone::Hand);
    assert_eq!(
        chord.mana_cost,
        ManaCost::Cost {
            shards: vec![
                ManaCostShard::X,
                ManaCostShard::Green,
                ManaCostShard::Green,
                ManaCostShard::Green,
            ],
            generic: 0,
        },
        "at X = 0 the total cost is three green pips"
    );
    for (id, color) in CONVOKERS {
        let creature = &state.objects[&id];
        assert_eq!(creature.zone, Zone::Battlefield, "{id:?}");
        assert!(!creature.tapped, "{id:?}");
        assert_eq!(creature.controller, chord.owner, "{id:?}");
        assert!(
            creature.card_types.core_types.contains(&CoreType::Creature),
            "{id:?}"
        );
        assert!(
            creature.color.contains(&color),
            "{id:?} must be {color:?} to convoke the {color:?} mana it pays"
        );
    }
    assert_eq!(state.deck_pools.len(), 4);
    let card_id = chord.card_id;
    let delta = act_counted(
        &mut runner,
        GameAction::CastSpell {
            object_id: CHORD,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert_not_recorded(delta, "CastSpell");
    let delta = act_counted(&mut runner, GameAction::ChooseX { value: 0 });
    assert_not_recorded(delta, "ChooseX");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    runner
}

/// CR 733.1 + CR 601.2h: mana taps, pins and an untap before the discard.
/// Every recorded step matches the complete record, including the steps where
/// the discarded card is shared yet named by the folded inverse.
/// Canceling restores the hand and graveyard.
#[test]
fn discard_cost_records_match_the_complete_record_through_payment_and_cancel() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    // Skirge Familiar discards during the window. Its card must stay
    // in the inverse through pinning and untapping. Triumph itself pays
    // a different discard after mana, then pauses for Breach's exile.
    let (mut board, (familiar, fuel)) = triumph_board_with(None, |scenario| {
        let familiar = scenario
            .add_creature_from_oracle(
                P0,
                "Skirge Familiar",
                3,
                2,
                "Flying\nDiscard a card: Add {B}.",
            )
            .id();
        (familiar, scenario.add_land_to_hand(P0, "Island").id())
    });
    announce_triumph_discard(&mut board);
    let TriumphBoard {
        mut runner,
        spell,
        spare_a,
        spare_b,
        swamp,
        second_land,
        ..
    } = board;

    assert_recorded(tap_land(&mut runner, swamp), "TapLandForMana");
    assert!(runner.state().objects[&swamp].tapped);
    let pip_id = runner.state().players[0]
        .mana_pool
        .units()
        .next()
        .expect("the Swamp's mana floats")
        .pip_id;

    runner
        .act(GameAction::ActivateAbility {
            source_id: familiar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { player: P0, .. }
    ));
    assert_recorded(
        act_counted(&mut runner, GameAction::SelectCards { cards: vec![fuel] }),
        "discard for mana",
    );
    assert_eq!(runner.state().objects[&fuel].zone, Zone::Graveyard);
    for (step, action) in [
        ("SpendPoolMana", GameAction::SpendPoolMana { pip_id }),
        ("UnspendPoolMana", GameAction::UnspendPoolMana { pip_id }),
        (
            "UntapLandForMana",
            GameAction::UntapLandForMana { object_id: swamp },
        ),
    ] {
        let pre = runner.state().clone();
        assert_recorded(act_counted(&mut runner, action), step);
        assert_folded_shared_object_survives(&pre, runner.state(), fuel);
    }
    assert_recorded(tap_land(&mut runner, swamp), "retap");
    assert_inverses(
        act_counted(&mut runner, GameAction::PassPriority),
        2,
        "spend mana",
    );
    // Breach refreshes graveyard characteristics on discard. The spell
    // need not share storage across that refresh, but its mana stamp
    // must remain in the inverse together with both discarded cards.
    assert!(undo_object_ids(runner.state()).contains(&spell));
    pay_discard(&mut runner, spare_a, spare_b);
    let ids = undo_object_ids(runner.state());
    assert!([fuel, spare_a, spell].iter().all(|id| ids.contains(id)));

    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    let state = runner.state();
    assert_eq!(state.objects[&fuel].zone, Zone::Hand);
    assert_eq!(state.objects[&spare_a].zone, Zone::Hand);
    assert_eq!(state.objects[&spare_b].zone, Zone::Hand);
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(!state.objects[&swamp].tapped);
    assert!(!state.objects[&second_land].tapped);
    assert_eq!(state.players[0].mana_pool.total(), 0);
    assert!(state.pending_cast.is_none());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

/// CR 733.1 + CR 601.2h: the life payment adds no object to the mana
/// payment's record. Cancellation restores both life and mana.
#[test]
fn life_cost_records_match_the_complete_record_and_cancel_restores_life() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    for floating in [false, true] {
        let mut board = triumph_board(None);
        if floating {
            for _ in 0..2 {
                board
                    .runner
                    .state_mut()
                    .add_mana_to_pool(
                        P0,
                        engine::types::mana::ManaUnit::new(
                            ManaType::Black,
                            ObjectId(0),
                            false,
                            vec![],
                        ),
                    )
                    .unwrap();
            }
        }
        let election = announce_triumph(&mut board, false);
        let TriumphBoard {
            mut runner,
            spell,
            swamp,
            second_land,
            ..
        } = board;
        assert_recorded(election, "opening the mixed mana window");
        assert_eq!(runner.life(P0), 20);
        if !floating {
            assert_recorded(tap_land(&mut runner, swamp), "TapLandForMana");
            assert!(runner.state().objects[&swamp].tapped);
            assert_recorded(tap_land(&mut runner, second_land), "second mana");
        }
        let life_step = act_counted(&mut runner, GameAction::PassPriority);
        crate::support::assert_exile_payment(runner.state());
        assert_inverses(life_step, 2, "the life payment");
        // CR 601.2h: the same step stamps mana on the spell. Life itself
        // must add zero objects beyond the stamp and any folded mana sources.
        let mana_objects = if floating {
            BTreeSet::from([spell])
        } else {
            BTreeSet::from([spell, swamp, second_land])
        };
        assert_eq!(undo_object_ids(runner.state()), mana_objects);
        assert_eq!(
            life_step.objects,
            (mana_objects.len() as u64 + 1) * SIDES * CAPTURE_FORMS
        );
        assert_eq!(runner.life(P0), 17);
        assert!(undo_paths(runner.state()).contains(&vec![
            "players".to_owned(),
            "0".to_owned(),
            "life".to_owned()
        ]));

        runner
            .act(GameAction::CancelCast)
            .expect("the cast can be canceled");
        assert_eq!(runner.life(P0), 20);
        assert!(!runner.state().objects[&swamp].tapped);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            if floating { 2 } else { 0 }
        );
    }
}

/// CR 733.1: once a mana ability reveals a library card, the cast can no
/// longer be reversed. The steps before match the complete record, the
/// barrier step builds no value, and the cancel is refused.
#[test]
fn a_library_reveal_bars_undo_after_matching_records() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let mut board = triumph_board(Some(LIBRARY_WITNESS));
    announce_triumph_discard(&mut board);
    let TriumphBoard {
        mut runner,
        spare_a,
        spare_b,
        swamp,
        second_land: witness,
        ..
    } = board;
    assert_recorded(tap_land(&mut runner, swamp), "TapLandForMana");
    assert!(!reversal_flag(runner.state(), "library_undo_forbidden"));
    let top = runner.state().players[0].library[0];

    assert_not_recorded(tap_land(&mut runner, witness), "the revealing mana ability");
    assert!(runner.state().public_revealed_cards.contains(&top));
    assert!(reversal_flag(runner.state(), "library_undo_forbidden"));

    assert_recorded(
        act_counted(&mut runner, GameAction::PassPriority),
        "spend after disclosure",
    );
    pay_discard(&mut runner, spare_a, spare_b);
    let before_cancel = serde_json::to_value(runner.state()).expect("the state serializes");
    let error = runner
        .act(GameAction::CancelCast)
        .expect_err("a library reveal cannot be undone");
    assert!(
        error
            .to_string()
            .contains("Cannot undo a library disclosure"),
        "{error}"
    );
    assert_eq!(
        serde_json::to_value(runner.state()).expect("the state serializes"),
        before_cancel
    );
}

/// CR 733.1 + CR 118.9: electing Force of Will's alternative cost pays its
/// life at once. That step records like the complete record, and canceling
/// refunds the life.
#[test]
fn an_alternative_cost_election_records_like_the_complete_record_and_cancel_refunds_it() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let force = scenario
        .add_spell_to_hand_from_oracle(P0, "Force of Will", true, FORCE_OF_WILL)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    let pitch = scenario
        .add_creature_to_hand(P0, "Blue Pitch Card", 1, 1)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    let target = engine::game::zones::create_object(
        runner.state_mut(),
        CardId(900_196),
        P1,
        "Target Spell".to_string(),
        Zone::Stack,
    );
    runner
        .state_mut()
        .objects
        .get_mut(&target)
        .expect("the target spell exists")
        .card_types
        .core_types = vec![CoreType::Instant];
    runner.state_mut().stack.push_back(StackEntry {
        id: target,
        source_id: target,
        controller: P1,
        kind: StackEntryKind::Spell {
            card_id: CardId(900_196),
            ability: None,
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });

    let card_id = runner.state().objects[&force].card_id;
    let delta = act_counted(
        &mut runner,
        GameAction::CastSpell {
            object_id: force,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ));
    assert_not_recorded(delta, "CastSpell");

    let delta = act_counted(&mut runner, GameAction::DecideOptionalCost { index: 0 });
    assert_inverses(delta, 2, "the alternative-cost election");
    assert_eq!(runner.life(P0), 19);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { .. }
    ));

    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.state().objects[&force].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&pitch].zone, Zone::Hand);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 733.1 + CR 702.51a: convoking Chord's three green pips with three green
/// creatures on a real four-player board records like the complete record at
/// every tap, with the shared deck pools left out, and canceling untaps them.
#[test]
fn convoke_on_a_real_four_player_board_records_like_the_complete_record() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let mut runner = chord_announced();
    for (object_id, color) in CONVOKERS {
        let delta = act_counted(
            &mut runner,
            GameAction::TapForConvoke {
                object_id,
                mana_type: ManaType::from(color),
            },
        );
        assert_recorded(delta, &format!("TapForConvoke {object_id:?}"));
        assert_eq!(delta.deck_pool_entries, 0, "the deck pools stay shared");
        assert!(runner.state().objects[&object_id].tapped);
    }
    assert_eq!(runner.state().deck_pools.len(), 4);

    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    let state = runner.state();
    for (id, _) in CONVOKERS {
        assert!(!state.objects[&id].tapped, "{id:?} untaps");
    }
    assert_eq!(state.objects[&CHORD].zone, Zone::Hand);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

/// The record's cost: a convoke step serializes exactly the objects the step
/// unshared plus those the folded inverse names, fewer than one complete
/// value holds, and none of the four shared deck pools.
#[test]
fn a_convoke_step_serializes_only_unshared_objects_and_no_shared_deck_pool() {
    let mut runner = chord_announced();
    let (first, first_color) = CONVOKERS[0];
    let delta = act_counted(
        &mut runner,
        GameAction::TapForConvoke {
            object_id: first,
            mana_type: ManaType::from(first_color),
        },
    );
    assert_eq!(
        delta.values,
        SIDES * CAPTURE_FORMS,
        "the first convoke records"
    );

    let pre = runner.state().clone();
    let folded = folded_inverse_object_ids(&pre);
    assert!(!undo_paths(&pre).is_empty(), "an earlier inverse is folded");
    let (object_id, color) = CONVOKERS[1];
    let delta = act_counted(
        &mut runner,
        GameAction::TapForConvoke {
            object_id,
            mana_type: ManaType::from(color),
        },
    );
    let post = runner.state();

    let ids: BTreeSet<ObjectId> = pre
        .objects
        .keys()
        .chain(post.objects.keys())
        .filter(|id| !pre.objects.shares_object_with(&post.objects, **id))
        .copied()
        .chain(folded)
        .collect();
    let expected = ids.iter().filter(|id| pre.objects.contains_key(id)).count()
        + ids
            .iter()
            .filter(|id| post.objects.contains_key(id))
            .count();
    assert_eq!(delta.values, SIDES * CAPTURE_FORMS, "the step records");
    assert_eq!(post.deck_pools.len(), 4);
    // `expected` counts the pre and post side once; each form serializes both.
    assert_eq!(delta.objects, CAPTURE_FORMS * expected as u64);
    assert!(
        delta.objects < post.objects.len() as u64,
        "{} objects serialized, a complete value alone holds {}",
        delta.objects,
        post.objects.len()
    );
    assert_eq!(delta.deck_pool_entries, 0);
}

/// Taps `source` for `mana` through the per-object `TapLandForMana` action the
/// engine offers, which is the only way to pick a painland's colored ability.
fn tap_offered(
    runner: &mut GameRunner,
    source: ObjectId,
    mana: ManaType,
) -> (CastUndoRecordCounters, ManaSourcePenalty) {
    let (_, _, by_object) = engine::ai_support::legal_actions_full(runner.state());
    let action = by_object
        .get(&source)
        .into_iter()
        .flatten()
        .find(|action| {
            matches!(
                action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.output == ManaSourceOutput::Concrete(mana)
            )
        })
        .cloned()
        .unwrap_or_else(|| panic!("{source:?} is offered as a {mana:?} source"));
    let GameAction::TapLandForMana { selection, .. } = &action else {
        unreachable!("the offered action is a land tap");
    };
    let penalty = selection.penalty;
    (act_counted(runner, action), penalty)
}

/// P0's floating mana as `(source, type)` pairs.
fn pool(state: &GameState) -> Vec<(ObjectId, ManaType)> {
    state.players[0]
        .mana_pool
        .units()
        .map(|unit| (unit.source_id, unit.color))
        .collect()
}

/// Gray Ogre ({2}{R}, vanilla) in P0's hand.
fn add_gray_ogre(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Gray Ogre", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id()
}

/// Casts `spell` with manual payment and returns the step's record counts.
fn cast_manually(runner: &mut GameRunner, spell: ObjectId) -> CastUndoRecordCounters {
    let card_id = runner.state().objects[&spell].card_id;
    act_counted(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    )
}

/// CR 601.2g + CR 733.1: with no cost paid, untapping a land reverses its mana
/// ability and records nothing. Pinning and unpinning pool mana record nothing
/// either. Canceling is accepted, keeps the untap, and keeps the other land's
/// legal mana activation.
#[test]
fn untapping_a_land_before_any_cost_payment_records_nothing_and_cancel_keeps_it_untapped() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_basic_land(P0, ManaColor::Red);
    let b = scenario.add_basic_land(P0, ManaColor::Red);
    let c = scenario.add_basic_land(P0, ManaColor::Red);
    let ogre = add_gray_ogre(&mut scenario);
    let mut runner = scenario.build();

    assert_not_recorded(cast_manually(&mut runner, ogre), "CastSpell");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    assert_not_recorded(tap_land(&mut runner, a), "tapping a");
    assert!(runner.state().objects[&a].tapped);

    // CR 118.3a: pinning a floating unit to the cost and unpinning it moves no
    // mana, so neither is a cost payment.
    let pip_id = runner.state().players[0]
        .mana_pool
        .units()
        .next()
        .expect("a's mana floats")
        .pip_id;
    assert_eq!(pool(runner.state()), vec![(a, ManaType::Red)]);
    for (step, action) in [
        ("SpendPoolMana", GameAction::SpendPoolMana { pip_id }),
        ("UnspendPoolMana", GameAction::UnspendPoolMana { pip_id }),
    ] {
        assert_not_recorded(act_counted(&mut runner, action), step);
        assert!(!reversal_flag(runner.state(), "cost_mutations"), "{step}");
    }

    assert_not_recorded(tap_land(&mut runner, b), "tapping b");
    assert!(runner.state().objects[&b].tapped);
    assert!(!reversal_flag(runner.state(), "cost_mutations"));

    let untap = act_counted(&mut runner, GameAction::UntapLandForMana { object_id: b });
    assert!(!runner.state().objects[&b].tapped, "the untap ran");
    assert_eq!(pool(runner.state()), vec![(a, ManaType::Red)]);
    assert!(reversal(runner.state()).is_some(), "the cast is still open");
    let untap_cost_mutations = reversal_flag(runner.state(), "cost_mutations");

    // CR 733.1 + CR 733.2: the cancel is accepted and the spell returns to
    // hand. b stays untapped with its mana gone; a's activation is kept.
    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.objects[&ogre].zone, Zone::Hand);
    assert!(state.pending_cast.is_none());
    assert!(!state.objects[&b].tapped);
    assert!(state.objects[&a].tapped);
    assert!(!state.objects[&c].tapped);
    assert_eq!(pool(state), vec![(a, ManaType::Red)]);

    // CR 601.2g + CR 733.1: the untap reversed b's mana ability and paid no
    // cost, so it recorded nothing.
    assert_not_recorded(untap, "UntapLandForMana");
    assert!(!untap_cost_mutations);
}

/// CR 733.1: after a painland's mana ability, untapping a basic land and
/// canceling keeps the land untapped with its mana gone, while the painland's
/// own activation, and its damage, are kept.
#[test]
fn untapping_after_a_painland_activation_keeps_the_painland_and_its_damage() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forge = scenario
        .add_land_from_oracle(P0, "Battlefield Forge", BATTLEFIELD_FORGE)
        .id();
    let m = scenario.add_basic_land(P0, ManaColor::Red);
    let m2 = scenario.add_basic_land(P0, ManaColor::Red);
    let ogre = add_gray_ogre(&mut scenario);
    let mut runner = scenario.build();

    assert_not_recorded(cast_manually(&mut runner, ogre), "CastSpell");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let (delta, penalty) = tap_offered(&mut runner, forge, ManaType::Red);
    assert_eq!(
        penalty,
        ManaSourcePenalty::DealsDamageOnResolution {
            fixed_amount: Some(1)
        },
        "the Forge's colored ability is the painful one"
    );
    assert_not_recorded(delta, "tapping the Forge");
    // CR 120.3a: the Forge's damage is life loss.
    assert_eq!(runner.life(P0), 19);
    assert!(runner.state().objects[&forge].tapped);

    assert_not_recorded(tap_land(&mut runner, m), "tapping the Mountain");
    let untap = act_counted(&mut runner, GameAction::UntapLandForMana { object_id: m });
    assert!(!runner.state().objects[&m].tapped, "the untap ran");
    let untap_cost_mutations = reversal_flag(runner.state(), "cost_mutations");

    // CR 733.1 + CR 733.2: the Mountain stays untapped and its mana stays out
    // of the pool; the Forge's activation and its damage stay.
    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.objects[&ogre].zone, Zone::Hand);
    assert!(!state.objects[&m].tapped);
    assert!(state.objects[&forge].tapped);
    assert!(!state.objects[&m2].tapped);
    assert_eq!(runner.life(P0), 19);
    assert_eq!(pool(runner.state()), vec![(forge, ManaType::Red)]);

    // CR 601.2g + CR 733.1: the untap paid no cost, so it recorded nothing.
    assert_not_recorded(untap, "UntapLandForMana");
    assert!(!untap_cost_mutations);
}

/// CR 733.1 + CR 702.51a: a land untapped before the first payment is not in
/// the inverse that payment begins. Canceling refunds the convoke tap and
/// leaves the land untapped with its mana gone.
#[test]
fn untapping_before_a_convoke_payment_leaves_the_land_out_of_the_inverse() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let elves: Vec<ObjectId> = (0..3)
        .map(|index| {
            scenario
                .add_creature(P0, &format!("Green Creature {index}"), 1, 1)
                .with_color(vec![ManaColor::Green])
                .id()
        })
        .collect();
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Chord of Calling", true, CHORD_OF_CALLING);
    builder.with_mana_cost(ManaCost::Cost {
        shards: vec![
            ManaCostShard::X,
            ManaCostShard::Green,
            ManaCostShard::Green,
            ManaCostShard::Green,
        ],
        generic: 0,
    });
    builder.from_oracle_text_with_keywords(&["Convoke"], CHORD_OF_CALLING);
    let chord = builder.id();
    let mut runner = scenario.build();

    assert_not_recorded(cast_manually(&mut runner, chord), "CastSpell");
    assert_not_recorded(
        act_counted(&mut runner, GameAction::ChooseX { value: 0 }),
        "ChooseX",
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment {
            convoke_mode: Some(_),
            ..
        }
    ));

    assert_not_recorded(tap_land(&mut runner, forest), "tapping the Forest");
    let untap = act_counted(
        &mut runner,
        GameAction::UntapLandForMana { object_id: forest },
    );
    assert!(!runner.state().objects[&forest].tapped, "the untap ran");
    let untap_cost_mutations = reversal_flag(runner.state(), "cost_mutations");

    let convoke = act_counted(
        &mut runner,
        GameAction::TapForConvoke {
            object_id: elves[0],
            mana_type: ManaType::Green,
        },
    );
    assert!(runner.state().objects[&elves[0]].tapped);
    let convoke_cost_mutations = reversal_flag(runner.state(), "cost_mutations");

    // CR 702.51a + CR 733.1: the convoke payment is refunded; the Forest,
    // reversed before any payment, stays untapped with no mana back.
    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.objects[&chord].zone, Zone::Hand);
    assert!(state.pending_cast.is_none());
    assert!(!state.objects[&elves[0]].tapped);
    assert!(!state.objects[&forest].tapped);
    assert!(pool(state).is_empty());

    // CR 601.2g + CR 733.1: the untap paid no cost, so it recorded nothing;
    // the convoke tap is the first payment and starts the inverse.
    assert_not_recorded(untap, "UntapLandForMana");
    assert!(!untap_cost_mutations);
    assert_recorded(convoke, "TapForConvoke");
    assert!(convoke_cost_mutations);
}

/// Serialized key of the activation descriptor (`GameState::activation_reversal`).
const ACTIVATION_REVERSAL: &str = "activation_reversal";

/// Kopala, Warden of Waves, verbatim Oracle text (Scryfall).
const KOPALA: &str = "Spells your opponents cast that target a Merfolk you control cost {2} more to cast.\nAbilities your opponents activate that target a Merfolk you control cost {2} more to activate.";

/// Both undo descriptors, taken out of the serialized state, and every counter event stored
/// anywhere in the rest of it, whole and in one fixed order.
struct UndoView {
    spell: Option<serde_json::Value>,
    activation: Option<serde_json::Value>,
    stored: Vec<serde_json::Value>,
}

fn collect_counter_events(value: &serde_json::Value, found: &mut Vec<serde_json::Value>) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                collect_counter_events(item, found);
            }
        }
        serde_json::Value::Object(fields) => {
            let kind = fields.get("type").and_then(serde_json::Value::as_str);
            if matches!(kind, Some("CounterAdded" | "CounterRemoved")) {
                found.push(value.clone());
            } else {
                for field in fields.values() {
                    collect_counter_events(field, found);
                }
            }
        }
        _ => {}
    }
}

fn undo_view(state: &GameState) -> UndoView {
    let mut value = serde_json::to_value(state).expect("the game state serializes");
    let fields = value.as_object_mut().expect("the state is an object");
    let spell = fields.remove(REVERSAL);
    let activation = fields.remove(ACTIVATION_REVERSAL);
    let mut stored = Vec::new();
    collect_counter_events(&value, &mut stored);
    stored.sort_by_key(ToString::to_string);
    UndoView {
        spell,
        activation,
        stored,
    }
}

impl UndoView {
    fn assert_no_descriptor(&self, step: &str) {
        assert!(self.spell.is_none(), "{step}: no open cast");
        assert!(self.activation.is_none(), "{step}: no open activation");
    }

    /// How many events of `kind` are stored. Each is about `id` and names the permanent `id` is.
    fn stored_on(&self, runner: &GameRunner, kind: &str, id: ObjectId) -> usize {
        let number = runner.state().objects[&id].incarnation;
        let events: Vec<_> = self.stored.iter().filter(|e| e["type"] == kind).collect();
        for event in &events {
            assert_eq!(event["data"]["object_id"], id.0, "{event}");
            assert_eq!(
                event["data"]["battlefield_incarnation"], number,
                "a stored {kind} names its permanent: {event}"
            );
        }
        events.len()
    }
}

fn assert_has_edits(descriptor: Option<&serde_json::Value>, step: &str) {
    let descriptor = descriptor.unwrap_or_else(|| panic!("{step}: the descriptor is stored"));
    assert!(
        !edit_paths(&descriptor["undo"], "undo").is_empty(),
        "{step}: the descriptor has edits"
    );
}

fn counter_removals(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::CounterRemoved { object_id, count: 1, .. } if *object_id == id),
        )
        .count()
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

/// P0's All Will Be One, Cloudsculpt Armorer and Grizzly Bears against P1's Serra Angel, with
/// Cloudshift and Battlegrowth in hand, their mana, and cards to seek.
struct StoredEventBoard {
    scenario: GameScenario,
    bears: ObjectId,
    angel: ObjectId,
    cloudshift: ObjectId,
    growth: ObjectId,
}

fn stored_event_board() -> StoredEventBoard {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "All Will Be One", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Cloudsculpt Armorer", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    let growth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    }
    scenario.with_mana_pool(
        P0,
        [ManaType::White, ManaType::Green]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .into(),
    );
    StoredEventBoard {
        scenario,
        bears,
        angel,
        cloudshift,
        growth,
    }
}

/// Blinks the Bears, so their number is no other permanent's, then resolves Battlegrowth on them
/// and stops at P0's priority with All Will Be One's trigger on the stack, so the state already
/// stores a `CounterAdded`. `other` is the permanent the test takes counters from. Returns the
/// stored counter events and the priority P0 has.
fn store_a_counter_event(
    runner: &mut GameRunner,
    (cloudshift, growth): (ObjectId, ObjectId),
    bears: ObjectId,
    other: ObjectId,
) -> (Vec<serde_json::Value>, WaitingFor) {
    runner.cast(cloudshift).target_object(bears).resolve();
    let number = |id: ObjectId| runner.state().objects[&id].incarnation;
    assert_ne!(number(bears), number(other), "a swapped number would show");
    runner.cast(growth).target_object(bears).commit();
    for _ in 0..10 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::Priority { .. }
                if runner.state().objects[&growth].zone == Zone::Graveyard =>
            {
                break
            }
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("Battlegrowth resolves");
    }
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert_eq!(state.stack.len(), 1, "All Will Be One's trigger");
    let view = undo_view(state);
    view.assert_no_descriptor("before");
    let added = view.stored_on(runner, "CounterAdded", bears);
    assert!(added > 0, "reach: a stored counter event");
    assert_eq!(view.stored.len(), added, "no removal is stored yet");
    (view.stored, state.waiting_for.clone())
}

/// CR 733.1: Bitter Triumph's discard is elected, and two Pentad Prism activations then remove
/// counters inside its mana payment (CR 601.2g). While the cast is open the live state holds those
/// removals beside the descriptor. The mana is spent before the discard is chosen. Canceling at that
/// choice puts the mana, the counters and the spell back. Choosing the card instead finishes the
/// cast, and the descriptor is gone at the next priority.
#[test]
fn a_cast_that_removes_counters_ends_its_descriptor_at_the_next_priority() {
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let db = shared_card_db().expect("the card fixture");
    let charge = CounterType::Generic("charge".to_string());
    let StoredEventBoard {
        mut scenario,
        bears,
        angel,
        cloudshift,
        growth,
    } = stored_event_board();
    let prism = scenario.add_real_card(P0, "Pentad Prism", Zone::Battlefield, db);
    scenario.with_counter(prism, charge.clone(), 2);
    let triumph = scenario.add_real_card(P0, "Bitter Triumph", Zone::Hand, db);
    // Two other cards, so the discard asks which one after the mana is spent.
    let spare = [(); 2].map(|_| scenario.add_real_card(P0, "Forest", Zone::Hand, db));
    // The offer check doesn't count Pentad Prism's mana, so two Swamps make the cast legal.
    for _ in 0..2 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let (before, priority) = store_a_counter_event(&mut runner, (cloudshift, growth), bears, prism);

    cast_manually(&mut runner, triumph);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(angel)),
        })
        .expect("Serra Angel is a legal target");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ));
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("elect the discard");
    assert!(spare
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Hand));

    let ability_index = runner.state().objects[&prism]
        .abilities
        .iter()
        .position(is_mana_ability)
        .expect("Pentad Prism's mana ability");
    let mut removals = 0;
    for left in [1, 0] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        let mut events = runner
            .act(GameAction::ActivateAbility {
                source_id: prism,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Pentad Prism pays")
            .events;
        events.extend(
            runner
                .act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Black),
                    count: 1,
                })
                .expect("choose black")
                .events,
        );
        assert_eq!(counter_removals(&events, prism), 1);
        assert_eq!(counters(&runner, prism, &charge), left);
        let open = undo_view(runner.state());
        assert_has_edits(open.spell.as_ref(), "the open cast");
        assert!(open.stored_on(&runner, "CounterAdded", bears) > 0);
        let stored = open.stored_on(&runner, "CounterRemoved", prism);
        assert!(
            stored > removals,
            "the live state holds the new removal: {stored} after {removals}"
        );
        removals = stored;
    }

    runner
        .act(GameAction::PassPriority)
        .expect("spend the mana");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost { .. }
    ));
    let paying = undo_view(runner.state());
    assert_has_edits(paying.spell.as_ref(), "the discard choice");
    assert!(paying.stored_on(&runner, "CounterRemoved", prism) >= removals);
    let mut canceled = GameRunner::from_state(runner.state().clone());
    canceled
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    assert!(spare
        .iter()
        .all(|id| canceled.state().objects[id].zone == Zone::Hand));
    assert_eq!(canceled.state().players[0].mana_pool.total(), 0);
    assert_eq!(counters(&canceled, prism, &charge), 2);
    assert_eq!(canceled.state().objects[&triumph].zone, Zone::Hand);
    assert_eq!(canceled.state().waiting_for, priority);
    let after_cancel = undo_view(canceled.state());
    after_cancel.assert_no_descriptor("after the cancel");
    assert_eq!(
        after_cancel.stored, before,
        "the removals are undone and the older event is unchanged"
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![spare[0]],
        })
        .expect("finish the payment");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&triumph].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&spare[0]].zone, Zone::Graveyard);
    let finished = undo_view(runner.state());
    finished.assert_no_descriptor("the next priority");
    assert!(
        finished.stored_on(&runner, "CounterRemoved", prism) > 0,
        "the removals are still stored"
    );
}

/// CR 602.2b + CR 733.1: Kopala makes Triskelion's cost depend on its target, so the activation is
/// open at the target choice, over a state that stores an older `CounterAdded`. Choosing Serra
/// Angel locks the cost and removes the counter, and the descriptor is gone when that action
/// returns.
#[test]
fn an_activation_that_removes_a_counter_ends_its_descriptor_with_that_action() {
    let db = shared_card_db().expect("the card fixture");
    let StoredEventBoard {
        mut scenario,
        bears,
        angel,
        cloudshift,
        growth,
    } = stored_event_board();
    let triskelion = scenario.add_real_card(P0, "Triskelion", Zone::Battlefield, db);
    scenario.with_counter(triskelion, CounterType::Plus1Plus1, 3);
    scenario
        .add_creature_from_oracle(P1, "Kopala, Warden of Waves", 2, 2, KOPALA)
        .with_subtypes(vec!["Merfolk", "Wizard"]);
    let mut runner = scenario.build();
    let (before, priority) =
        store_a_counter_event(&mut runner, (cloudshift, growth), bears, triskelion);
    let stack: Vec<_> = runner.state().stack.iter().map(|entry| entry.id).collect();
    let full = counters(&runner, triskelion, &CounterType::Plus1Plus1);

    let ability_index = runner.state().objects[&triskelion]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::RemoveCounter { .. })))
        .expect("Triskelion's ability");
    let announced = runner
        .act(GameAction::ActivateAbility {
            source_id: triskelion,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Triskelion");
    assert_eq!(counter_removals(&announced.events, triskelion), 0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    let open = undo_view(runner.state());
    assert!(open.spell.is_none());
    assert_has_edits(open.activation.as_ref(), "the open activation");
    assert_eq!(open.stored, before, "the older counter event is stored");
    assert!(open.stored_on(&runner, "CounterAdded", bears) > 0);

    let mut canceled = GameRunner::from_state(runner.state().clone());
    canceled
        .act(GameAction::CancelCast)
        .expect("the activation can be canceled");
    assert_eq!(
        counters(&canceled, triskelion, &CounterType::Plus1Plus1),
        full
    );
    assert_eq!(
        canceled.state().waiting_for,
        priority,
        "the target prompt is gone and P0 has priority again"
    );
    let state = canceled.state();
    assert!(state.pending_cast.is_none());
    assert!(state.stack.iter().map(|entry| entry.id).eq(stack));
    let after_cancel = undo_view(state);
    after_cancel.assert_no_descriptor("after the cancel");
    assert_eq!(
        after_cancel.stored, before,
        "the older counter event is unchanged"
    );

    let locked = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(angel)),
        })
        .expect("Serra Angel is a legal target");
    assert_eq!(counter_removals(&locked.events, triskelion), 1);
    assert_eq!(
        counters(&runner, triskelion, &CounterType::Plus1Plus1),
        full - 1
    );
    let view = undo_view(runner.state());
    view.assert_no_descriptor("the action that locks the cost");
    assert!(
        view.stored_on(&runner, "CounterRemoved", triskelion) > 0,
        "reach: the new removal is stored"
    );

    runner.act(GameAction::PassPriority).expect("pass priority");
    undo_view(runner.state()).assert_no_descriptor("the next action");
}
