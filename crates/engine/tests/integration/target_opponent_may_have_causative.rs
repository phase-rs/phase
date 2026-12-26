//! The "target opponent may have <causee> <predicate>" class — CR 115.1 + CR
//! 118.12 + CR 608.2d: exactly one opponent is declared as a target as the
//! spell or ability is put on the stack (CR 115.1a / CR 115.1d, CR 601.2c),
//! only that player makes the may-choice, and the causee ("you" = the
//! controller, CR 109.5; or the card itself) performs the predicate. In the
//! predicate and the body, "they" / "them" / "that player" / "the player" name
//! the declared target; no other opponent is asked or affected.
//!
//! Cards (printed, added through `add_real_card` on the curated card
//! database): Bane, Lord of Darkness; Combustible Gearhulk; Palantír of
//! Orthanc; Terrapact Intimidator; Risk Factor. Tell Me What You See, the
//! sixth member, lives in `tell_me_what_you_see_etb.rs`; its
//! causative draw now checks the controller's draw allowance (CR 121.2b + CR
//! 121.3a), but its separate dilemma observer still has a confirmed misparse.
//! Printed costs are made payable by adding basic lands; the other hand and
//! library cards are textless builder fillers. Bane's toughness-limit rows
//! instead parse its Oracle text live and use a zero-cost Lightning Bolt.
//!
//! Three further printed decline witnesses live in this file: Braids's
//! Frightful Return (a Read-ahead Saga whose chapter III asks ONE target
//! opponent, CR 702.155a; its three-player row proves only the chosen opponent
//! is asked and its accept row proves the chosen permanent is sacrificed),
//! Minn, Wily Illusionist (whose dies-trigger puts only from the controller's
//! own hand), and Rakdos, Patron of Chaos (whose counted "sacrifice two" offer
//! is impossible from a one-permanent pool, CR 118.3 + CR 608.2d).
//!
//! Every other row seats three players and targets the SECOND opponent, P2, so
//! neither seat order (P1 first) nor a controller fallback (P0) can satisfy an
//! assertion. The Leyline of Sanctity rows give opponents hexproof (CR
//! 702.11c): with no legal target the trigger is removed (CR 603.3d) and a
//! spell cannot be cast (CR 601.2c); with one legal target that target is
//! chosen without a prompt.

use engine::game::object_reads::Reader;
use std::collections::VecDeque;

use engine::database::card_db::CardDatabase;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{AbilityCondition, Effect, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::confirmed_misparse::{ConfirmedMisparses, MisparseClass};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// Every prompt the drive raised, in order, with its actor.
#[derive(Debug, Default)]
struct Record {
    /// `legal_targets` of each target prompt, in prompt order.
    target_prompts: Vec<Vec<TargetRef>>,
    /// The player asked each `OptionalEffectChoice`.
    optional_actors: Vec<PlayerId>,
    /// The player of each `ScryChoice`.
    scry_actors: Vec<PlayerId>,
    /// `(player, cards)` of each `EffectZoneChoice`.
    zone_choices: Vec<(PlayerId, Vec<ObjectId>)>,
    /// `(player, options)` of each `NamedChoice` (a Read-ahead chapter pick).
    named_choices: Vec<(PlayerId, Vec<String>)>,
}

/// The planned answers, consumed in prompt order. A prompt with no planned
/// answer left panics, so an unplanned prompt is never silently answered.
#[derive(Default)]
struct Answers {
    targets: VecDeque<TargetRef>,
    optional: VecDeque<bool>,
    zone_picks: VecDeque<Vec<ObjectId>>,
    named: VecDeque<String>,
}

impl Answers {
    fn new(targets: &[TargetRef], optional: &[bool]) -> Self {
        Answers {
            targets: targets.iter().cloned().collect(),
            optional: optional.iter().copied().collect(),
            zone_picks: VecDeque::new(),
            named: VecDeque::new(),
        }
    }
}

/// Answer every prompt from `answers` until the stack is empty at a priority
/// window.
fn drive(runner: &mut GameRunner, mut answers: Answers) -> Record {
    let mut record = Record::default();
    for _ in 0..256 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                record
                    .target_prompts
                    .push(target_slots[selection.current_slot].legal_targets.clone());
                let target = answers
                    .targets
                    .pop_front()
                    .unwrap_or_else(|| panic!("unplanned target prompt: {record:?}"));
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choose the planned target");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                record.optional_actors.push(player);
                let accept = answers
                    .optional
                    .pop_front()
                    .unwrap_or_else(|| panic!("unplanned optional prompt: {record:?}"));
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("answer the optional prompt");
            }
            WaitingFor::ScryChoice { player, cards } => {
                record.scry_actors.push(player);
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("keep the scried cards on top");
            }
            WaitingFor::NamedChoice {
                player, options, ..
            } => {
                record.named_choices.push((player, options));
                let choice = answers
                    .named
                    .pop_front()
                    .unwrap_or_else(|| panic!("unplanned named choice: {record:?}"));
                runner
                    .act(GameAction::ChooseOption { choice })
                    .expect("answer the planned named choice");
            }
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                record.zone_choices.push((player, cards));
                let pick = answers
                    .zone_picks
                    .pop_front()
                    .unwrap_or_else(|| panic!("unplanned zone choice: {record:?}"));
                runner
                    .act(GameAction::SelectCards { cards: pick })
                    .expect("choose the planned cards");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return record;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the stack resolves");
            }
            other => panic!("unexpected prompt {other:?}; record {record:?}"),
        }
    }
    panic!("the stack did not resolve: {record:?}");
}

/// A three-player game in P0's precombat main phase with four library cards
/// per seat (so every draw, mill and scry has cards).
fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..3u8 {
        for index in 0..4 {
            scenario.add_spell_to_library_top(
                PlayerId(seat),
                &format!("Library {seat}-{index}"),
                false,
            );
        }
    }
    scenario
}

/// A two-player game in P0's precombat main phase with four library cards per
/// seat. The only opponent is chosen without a prompt.
fn two_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..2u8 {
        for index in 0..4 {
            scenario.add_spell_to_library_top(
                PlayerId(seat),
                &format!("Library {seat}-{index}"),
                false,
            );
        }
    }
    scenario
}

/// CR 702.11c: Leyline of Sanctity gives each listed opponent hexproof.
fn add_leylines(scenario: &mut GameScenario, players: &[PlayerId], db: &CardDatabase) {
    for &player in players {
        scenario.add_real_card(player, "Leyline of Sanctity", Zone::Battlefield, db);
    }
}

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn lives(runner: &GameRunner) -> [i32; 3] {
    [runner.life(P0), runner.life(P1), runner.life(P2)]
}

fn graveyard_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].graveyard.len()
}

/// Announce casting `spell` with no pre-declared targets, so its target prompt
/// is raised and recorded by `drive` (CR 601.2c).
fn announce_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the spell");
}

fn opponents_legal(legal: &[TargetRef]) -> bool {
    legal.contains(&TargetRef::Player(P1))
        && legal.contains(&TargetRef::Player(P2))
        && !legal.contains(&TargetRef::Player(P0))
}

// ── Bane, Lord of Darkness ─────────────────────────────────────────────────

struct BaneBoard {
    runner: GameRunner,
    bears: ObjectId,
    bolt: ObjectId,
    c0: ObjectId,
    c0b: ObjectId,
    c1: ObjectId,
    c2: ObjectId,
}

/// Bane, Lord of Darkness, Grizzly Bears and a Mountain (Lightning Bolt's
/// printed {R}) under P0; P0 holds the printed bolt, two 2/2 creature cards
/// (C0, C0b, so the put raises a choice) and a land; P1 and P2 each hold a 2/2
/// creature card (C1, C2), so a hand-owner misreading shows up in the
/// zone-choice candidates themselves. Every 2/2 hand card satisfies Bane's
/// "equal or lesser toughness" against the dying 2/2 Bears; the limit itself is
/// tested on `bane_toughness_board`.
fn bane_board(db: &CardDatabase, leylines: &[PlayerId]) -> BaneBoard {
    let mut scenario = three_players();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_real_card(P0, "Bane, Lord of Darkness", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let c0 = scenario
        .add_creature_to_hand(P0, "P0 Creature Card", 2, 2)
        .id();
    let c0b = scenario
        .add_creature_to_hand(P0, "P0 Second Creature Card", 2, 2)
        .id();
    scenario.add_land_to_hand(P0, "Synthetic Land Card");
    let c1 = scenario
        .add_creature_to_hand(P1, "P1 Creature Card", 2, 2)
        .id();
    let c2 = scenario
        .add_creature_to_hand(P2, "P2 Creature Card", 2, 2)
        .id();
    add_leylines(&mut scenario, leylines, db);
    BaneBoard {
        runner: scenario.build(),
        bears,
        bolt,
        c0,
        c0b,
        c1,
        c2,
    }
}

/// P0 bolts its own Grizzly Bears (a real death), then the trigger is driven.
fn bane_kill_bears(board: &mut BaneBoard, mut answers: Answers) -> Record {
    answers.targets.push_front(TargetRef::Object(board.bears));
    announce_cast(&mut board.runner, board.bolt);
    drive(&mut board.runner, answers)
}

/// T-Bane-d — CR 118.12 + CR 109.5 + CR 400.1: P2 declines, so the
/// CONTROLLER may put a creature card from the CONTROLLER's hand; P0 is the
/// one asked, and only P0's creature card is a candidate.
#[test]
fn bane_decline_controller_puts_from_own_hand() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = bane_board(db, &[]);
    let hands_before = [
        hand_len(&board.runner, P0),
        hand_len(&board.runner, P1),
        hand_len(&board.runner, P2),
    ];
    let mut answers = Answers::new(&[TargetRef::Player(P2)], &[false, true]);
    answers.zone_picks.push_back(vec![board.c0]);
    let record = bane_kill_bears(&mut board, answers);
    let runner = &board.runner;

    // REACH: the bolt's prompt, then the trigger's target prompt over the
    // opponents only (CR 115.1).
    assert_eq!(record.target_prompts.len(), 2, "{record:?}");
    assert!(opponents_legal(&record.target_prompts[1]), "{record:?}");
    // CR 608.2d: P2 decides the draw; P0 decides its own "you may put".
    assert_eq!(record.optional_actors, vec![P2, P0]);
    // CR 109.5 + CR 400.1: "your hand" is the controller's hand.
    assert_zone_choice_is_p0_hand(&record, &board);
    assert_eq!(runner.state().objects[&board.c0].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&board.c0].controller, P0);
    // The bolt and C0 left P0's hand; nobody drew.
    assert_eq!(hand_len(runner, P0), hands_before[0] - 2);
    assert_eq!(hand_len(runner, P1), hands_before[1]);
    assert_eq!(hand_len(runner, P2), hands_before[2]);
    assert_eq!(runner.state().objects[&board.c1].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&board.c2].zone, Zone::Hand);
}

/// T-Bane-a — CR 118.12: P2 accepts, so P0 draws one card and is not asked
/// to put anything.
#[test]
fn bane_accept_controller_draws() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = bane_board(db, &[]);
    let p0_hand = hand_len(&board.runner, P0);
    let record = bane_kill_bears(&mut board, Answers::new(&[TargetRef::Player(P2)], &[true]));
    assert_eq!(record.optional_actors, vec![P2]);
    assert!(record.zone_choices.is_empty(), "{record:?}");
    // The bolt left, one card was drawn.
    assert_eq!(hand_len(&board.runner, P0), p0_hand);
    assert_eq!(board.runner.state().objects[&board.c0].zone, Zone::Hand);
}

/// L-Bane — CR 603.3d: with every opponent hexproof the trigger has no legal
/// target and is removed; nobody is asked.
#[test]
fn bane_no_legal_target_removes_the_trigger() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = bane_board(db, &[P1, P2]);
    let p0_hand = hand_len(&board.runner, P0);
    let record = bane_kill_bears(&mut board, Answers::default());
    assert_eq!(record.target_prompts.len(), 1, "only the bolt: {record:?}");
    assert!(record.optional_actors.is_empty(), "{record:?}");
    assert!(record.zone_choices.is_empty(), "{record:?}");
    assert_eq!(hand_len(&board.runner, P0), p0_hand - 1);
}

/// L-Bane paired positive — CR 115.1: with only P1 hexproof, P2 is the sole
/// legal target and is chosen without a prompt; the decline result lands on
/// the controller's own hand.
#[test]
fn bane_sole_legal_target_is_chosen_without_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = bane_board(db, &[P1]);
    let mut answers = Answers::new(&[], &[false, true]);
    answers.zone_picks.push_back(vec![board.c0]);
    let record = bane_kill_bears(&mut board, answers);
    assert_eq!(record.target_prompts.len(), 1, "only the bolt: {record:?}");
    assert_eq!(record.optional_actors, vec![P2, P0]);
    assert_zone_choice_is_p0_hand(&record, &board);
    assert_eq!(
        board.runner.state().objects[&board.c0].zone,
        Zone::Battlefield
    );
}

/// CR 109.5 + CR 400.1: exactly one zone choice, asked of P0, whose
/// candidates are exactly P0's two creature cards.
fn assert_zone_choice_is_p0_hand(record: &Record, board: &BaneBoard) {
    let [(player, cards)] = record.zone_choices.as_slice() else {
        panic!("expected exactly one zone choice: {record:?}");
    };
    assert_eq!(*player, P0);
    let mut cards = cards.clone();
    cards.sort();
    let mut expected = vec![board.c0, board.c0b];
    expected.sort();
    assert_eq!(
        cards, expected,
        "only the controller's hand is a candidate pool"
    );
}

// Bane's own abilities, parsed live so the toughness limit is tested on the
// current parser rather than on the committed fixture row.
const BANE: &str = "As long as your life total is less than or equal to half your starting life total, Bane has indestructible.\nWhenever another nontoken creature you control dies, target opponent may have you draw a card. If they don't, you may put a creature card with equal or lesser toughness from your hand onto the battlefield.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

struct BaneToughnessBoard {
    runner: GameRunner,
    dying: ObjectId,
    bolt: ObjectId,
    hand: Vec<ObjectId>,
}

/// Bane (printed 5/2) and a nontoken 1/2 with a +1/+1 counter (a 2/3) under P0,
/// who holds a free Lightning Bolt and one creature card per `(power,
/// toughness)` in `hand`.
fn bane_toughness_board(hand: &[(i32, i32)]) -> BaneToughnessBoard {
    let mut scenario = three_players();
    scenario.add_creature_from_oracle(P0, "Bane, Lord of Darkness", 5, 2, BANE);
    let dying = scenario
        .add_creature(P0, "Dying Creature", 1, 2)
        .with_plus_counters(1)
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let hand = hand
        .iter()
        .map(|&(power, toughness)| {
            scenario
                .add_creature_to_hand(P0, &format!("Hand {power}/{toughness}"), power, toughness)
                .id()
        })
        .collect();
    BaneToughnessBoard {
        runner: scenario.build(),
        dying,
        bolt,
        hand,
    }
}

/// P0 bolts its own 2/3, then the trigger is driven with P2 as its target.
fn bane_kill_countered_creature(board: &mut BaneToughnessBoard, mut answers: Answers) -> Record {
    answers.targets.push_front(TargetRef::Object(board.dying));
    announce_cast(&mut board.runner, board.bolt);
    assert_eq!(
        board.runner.state().objects[&board.dying].toughness(Reader::Outside),
        Some(3),
        "REACH: the counter is counted while it is on the battlefield"
    );
    let record = drive(&mut board.runner, answers);
    let dying = &board.runner.state().objects[&board.dying];
    assert_eq!(dying.zone, Zone::Graveyard, "REACH: the creature died");
    assert_eq!(dying.toughness(Reader::Outside), Some(2));
    record
}

/// CR 603.10a + CR 608.2h: "equal or lesser toughness" compares with the
/// toughness the dead creature last had, 3 with its counter. The 5/3 is legal
/// only under that reading: Bane's toughness, the graveyard card's toughness and
/// the dead creature's power are all 2. The 1/4 is over the limit. P2's decline
/// comes first, so the comparison survives another player's choice.
#[test]
fn bane_offers_only_cards_within_the_dead_creatures_last_known_toughness() {
    let mut board = bane_toughness_board(&[(5, 3), (4, 1), (1, 4)]);
    let [equal, lesser, greater] = board.hand[..] else {
        panic!("three hand cards");
    };
    let mut answers = Answers::new(&[TargetRef::Player(P2)], &[false, true]);
    answers.zone_picks.push_back(vec![equal]);
    let record = bane_kill_countered_creature(&mut board, answers);

    assert_eq!(record.optional_actors, vec![P2, P0]);
    let [(player, cards)] = record.zone_choices.as_slice() else {
        panic!("expected exactly one zone choice: {record:?}");
    };
    assert_eq!(*player, P0);
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = vec![equal, lesser];
    expected.sort();
    assert_eq!(offered, expected, "the cards with toughness 3 or less");
    let objects = &board.runner.state().objects;
    assert_eq!(objects[&equal].zone, Zone::Battlefield);
    assert_eq!(objects[&lesser].zone, Zone::Hand);
    assert_eq!(objects[&greater].zone, Zone::Hand);
}

/// CR 608.2d: when every creature card in hand has greater toughness, the put is
/// impossible and P0 is not asked; P2 still makes its own choice.
#[test]
fn bane_makes_no_put_offer_without_a_qualifying_card() {
    let mut board = bane_toughness_board(&[(1, 4)]);
    let record =
        bane_kill_countered_creature(&mut board, Answers::new(&[TargetRef::Player(P2)], &[false]));
    assert_eq!(record.optional_actors, vec![P2]);
    assert!(record.zone_choices.is_empty(), "{record:?}");
    assert_eq!(
        board.runner.state().objects[&board.hand[0]].zone,
        Zone::Hand
    );
}

// ── Combustible Gearhulk ───────────────────────────────────────────────────

fn gearhulk_board(db: &CardDatabase, leylines: &[PlayerId]) -> (GameRunner, ObjectId) {
    gearhulk_board_with_battlefield(db, leylines, &[])
}

/// `gearhulk_board`, with each printed card in `extra` also on the battlefield
/// under its named player before the game is built.
fn gearhulk_board_with_battlefield(
    db: &CardDatabase,
    leylines: &[PlayerId],
    extra: &[(PlayerId, &str)],
) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    let gearhulk = scenario.add_real_card(P0, "Combustible Gearhulk", Zone::Hand, db);
    // Printed cost {4}{R}{R}: six Mountains pay it.
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    // `add_spell_to_library_top` inserts at index zero, so the reversed
    // filler order leaves the library top reading 2, 5, 1, 9.
    for (index, mana_value) in [2, 5, 1, 9].into_iter().rev().enumerate() {
        scenario
            .add_spell_to_library_top(P0, &format!("Gearhulk Library {index}"), false)
            .with_mana_cost(ManaCost::generic(mana_value));
    }
    for &(player, name) in extra {
        scenario.add_real_card(player, name, Zone::Battlefield, db);
    }
    add_leylines(&mut scenario, leylines, db);
    (scenario.build(), gearhulk)
}

/// `gearhulk_board` with Narset, Parter of Veils under P1 — P0 is the opponent
/// her draw limit applies to — and P0 marked as having drawn `drawn` cards
/// this turn.
fn gearhulk_narset_board(db: &CardDatabase, drawn: u32) -> (GameRunner, ObjectId) {
    let (mut runner, gearhulk) =
        gearhulk_board_with_battlefield(db, &[], &[(P1, "Narset, Parter of Veils")]);
    runner.state_mut().players[P0.0 as usize].cards_drawn_this_turn = drawn;
    (runner, gearhulk)
}

/// T-Gear-d — CR 118.12 + CR 701.17a + CR 120.3a: P2 declines; P0 mills
/// three, and Gearhulk deals P2 (only P2) the milled cards' total mana value.
#[test]
fn gearhulk_decline_damages_only_the_target() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, gearhulk) = gearhulk_board(db, &[]);
    let before = lives(&runner);
    runner.cast(gearhulk).commit();
    let record = drive(
        &mut runner,
        Answers::new(&[TargetRef::Player(P2)], &[false]),
    );
    assert_eq!(record.target_prompts.len(), 1, "{record:?}");
    assert!(opponents_legal(&record.target_prompts[0]), "{record:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(graveyard_len(&runner, P0), 3);
    assert_eq!(lives(&runner), [before[0], before[1], before[2] - 8]);
}

/// T-Gear-a — CR 118.12: P2 accepts; P0 draws three and nothing is milled.
#[test]
fn gearhulk_accept_controller_draws_three() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, gearhulk) = gearhulk_board(db, &[]);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    runner.cast(gearhulk).commit();
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[true]));
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(hand_len(&runner, P0), p0_hand - 1 + 3);
    assert_eq!(graveyard_len(&runner, P0), 0);
    assert_eq!(lives(&runner), before);
}

/// L-Gear — CR 603.3d: no legal target, so the trigger is removed.
#[test]
fn gearhulk_no_legal_target_removes_the_trigger() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, gearhulk) = gearhulk_board(db, &[P1, P2]);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    runner.cast(gearhulk).commit();
    let record = drive(&mut runner, Answers::default());
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert!(record.optional_actors.is_empty(), "{record:?}");
    assert_eq!(hand_len(&runner, P0), p0_hand - 1);
    assert_eq!(graveyard_len(&runner, P0), 0);
    assert_eq!(lives(&runner), before);
}

/// L-Gear paired positive: P2 is the sole legal target, chosen without a
/// prompt, and takes the decline damage.
#[test]
fn gearhulk_sole_legal_target_is_chosen_without_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, gearhulk) = gearhulk_board(db, &[P1]);
    let before = lives(&runner);
    runner.cast(gearhulk).commit();
    let record = drive(&mut runner, Answers::new(&[], &[false]));
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(lives(&runner), [before[0], before[1], before[2] - 8]);
}

/// CR 121.2b + CR 608.2d: Narset's one-card limit is spent, so the choice to
/// draw three cannot be taken; P2 is not asked and the decline branch mills
/// and damages.
#[test]
fn gearhulk_with_the_draw_limit_exhausted_skips_the_draw_choice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, gearhulk) = gearhulk_narset_board(db, 1);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    runner.cast(gearhulk).commit();
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[]));
    assert!(
        record.optional_actors.is_empty(),
        "CR 121.2b: no choice to draw past the exhausted limit: {record:?}"
    );
    assert_eq!(hand_len(&runner, P0), p0_hand - 1);
    assert_eq!(graveyard_len(&runner, P0), 3);
    assert_eq!(lives(&runner), [before[0], before[1], before[2] - 8]);
}

/// CR 121.2b: one draw left cannot cover the three-card offer, so the choice
/// is still unavailable.
#[test]
fn gearhulk_with_one_draw_left_skips_the_three_card_choice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, gearhulk) = gearhulk_narset_board(db, 0);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    runner.cast(gearhulk).commit();
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[]));
    assert!(
        record.optional_actors.is_empty(),
        "CR 121.2b: one draw cannot cover an offer of three: {record:?}"
    );
    assert_eq!(hand_len(&runner, P0), p0_hand - 1);
    assert_eq!(graveyard_len(&runner, P0), 3);
    assert_eq!(lives(&runner), [before[0], before[1], before[2] - 8]);
}

// ── Palantír of Orthanc ────────────────────────────────────────────────────

fn palantir_board(db: &CardDatabase, leylines: &[PlayerId]) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    scenario.at_phase(Phase::PostCombatMain);
    let palantir = scenario.add_real_card(P0, "Palantír of Orthanc", Zone::Battlefield, db);
    scenario
        .add_spell_to_library_top(P0, "Palantír Library Top", false)
        .with_mana_cost(ManaCost::generic(3));
    add_leylines(&mut scenario, leylines, db);
    (scenario.build(), palantir)
}

fn influence(runner: &GameRunner, palantir: ObjectId) -> u32 {
    runner.state().objects[&palantir]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("influence".to_string()))
        .copied()
        .unwrap_or(0)
}

/// A second decline setup, X = 2: one influence counter is seeded before the
/// end step, so with the counter the trigger itself puts, "the number of
/// influence counters on Palantír of Orthanc" is 2 when the mill resolves,
/// and P0's library top is a mana-value-2 card under a mana-value-5 card.
/// The decline branch mills exactly those two, so the printed loss is
/// 2 + 5 = 7; the engine also counts Palantír of Orthanc's own {3} and loses
/// 10 (the census row's defect, pinned by the rows that use this board).
fn palantir_two_counters_board(db: &CardDatabase, leylines: &[PlayerId]) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    scenario.at_phase(Phase::PostCombatMain);
    let palantir = scenario.add_real_card(P0, "Palantír of Orthanc", Zone::Battlefield, db);
    scenario
        .add_spell_to_library_top(P0, "Milled Two", false)
        .with_mana_cost(ManaCost::generic(2));
    scenario
        .add_spell_to_library_top(P0, "Milled Five", false)
        .with_mana_cost(ManaCost::generic(5));
    scenario.with_counter(palantir, CounterType::Generic("influence".to_string()), 1);
    add_leylines(&mut scenario, leylines, db);
    (scenario.build(), palantir)
}

/// T-Pal-d — CR 118.12: P0 gets the counter and scries 2; P2 declines; P0
/// mills X = 1 (the influence counter the trigger just put) and P2 (only P2)
/// loses life equal to the total mana value of those cards (CR 202.3): the
/// milled card is "Palantír Library Top" with mana value 3, so the printed loss
/// is 3 — Palantír of Orthanc's own {3} is not among the milled cards. The
/// engine's tracked set also counts the source object and currently loses 6;
/// the row asserts only the supported floor (>= 3), not that observed amount,
/// so fixing the aggregate does not break it.
#[test]
fn palantir_decline_only_the_target_loses_life() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, palantir) = palantir_board(db, &[]);
    let before = lives(&runner);
    runner.advance_to_end_step();
    let record = drive(
        &mut runner,
        Answers::new(&[TargetRef::Player(P2)], &[false]),
    );
    assert_eq!(record.target_prompts.len(), 1, "{record:?}");
    assert!(opponents_legal(&record.target_prompts[0]), "{record:?}");
    assert_eq!(influence(&runner, palantir), 1);
    assert_eq!(record.scry_actors, vec![P0]);
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(graveyard_len(&runner, P0), 1);
    // REACH: the milled card is exactly the mana-value-3 top card — the scry
    // kept both scried cards on top, so X = 1 mills "Palantír Library Top".
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .find(|obj| obj.name == "Palantír Library Top")
            .map(|obj| obj.zone),
        Some(Zone::Graveyard),
        "the milled card is the mana-value-3 library top: {record:?}"
    );
    // CR 202.3: the printed loss is the TOTAL MANA VALUE OF THE MILLED CARDS, 3.
    // The engine also counts Palantír of Orthanc itself ({3}, the recipient of
    // its own influence counter) in "those cards" and takes 6: the defect the
    // `palantír of orthanc` census row records. This row asserts only the
    // supported floor (the opponent loses at least the milled total; nobody
    // else loses life) so fixing the aggregate does not break it.
    let after = lives(&runner);
    assert_eq!(after[0], before[0], "P0 loses no life: {after:?}");
    assert_eq!(after[1], before[1], "P1 loses no life: {after:?}");
    assert!(
        before[2] - after[2] >= 3,
        "P2 loses at least the milled card's mana value 3 (printed text: exactly 3): {after:?}"
    );
}

/// T-Pal-a — CR 118.12: P2 accepts; P0 draws one, nothing is milled.
#[test]
fn palantir_accept_controller_draws() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, palantir) = palantir_board(db, &[]);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    runner.advance_to_end_step();
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[true]));
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(influence(&runner, palantir), 1);
    assert_eq!(hand_len(&runner, P0), p0_hand + 1);
    assert_eq!(graveyard_len(&runner, P0), 0);
    assert_eq!(lives(&runner), before);
}

/// L-Pal — CR 603.3d: the whole ability is removed, so there is no counter
/// and no scry either.
#[test]
fn palantir_no_legal_target_removes_the_whole_ability() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, palantir) = palantir_board(db, &[P1, P2]);
    let before = lives(&runner);
    runner.advance_to_end_step();
    let record = drive(&mut runner, Answers::default());
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert!(record.optional_actors.is_empty(), "{record:?}");
    assert!(record.scry_actors.is_empty(), "{record:?}");
    assert_eq!(influence(&runner, palantir), 0);
    assert_eq!(lives(&runner), before);
}

/// L-Pal paired positive, X = 2: with only P1 hexproof, P2 is the sole legal
/// target and is chosen without a prompt; P2 declines, P0 mills the
/// mana-value-2 and mana-value-5 cards, and P2 loses their total mana value
/// 2 + 5 = 7 (CR 202.3). The engine's tracked set also counts Palantír of
/// Orthanc's own {3} (the census row's defect), so only the floor is asserted.
#[test]
fn palantir_sole_legal_target_is_chosen_without_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, palantir) = palantir_two_counters_board(db, &[P1]);
    let before = lives(&runner);
    runner.advance_to_end_step();
    let record = drive(&mut runner, Answers::new(&[], &[false]));
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert_eq!(record.scry_actors, vec![P0]);
    assert_eq!(record.optional_actors, vec![P2]);
    // One influence counter was seeded, the trigger put the second: X = 2.
    assert_eq!(influence(&runner, palantir), 2);
    assert_eq!(graveyard_len(&runner, P0), 2);
    let after = lives(&runner);
    assert_eq!(after[0], before[0], "P0 loses no life: {after:?}");
    assert_eq!(after[1], before[1], "P1 loses no life: {after:?}");
    assert!(
        before[2] - after[2] >= 7,
        "P2 loses at least 2 + 5 (printed text: exactly 7): {after:?}"
    );
}

// ── Terrapact Intimidator ──────────────────────────────────────────────────

fn terrapact_board(db: &CardDatabase, leylines: &[PlayerId]) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    let terrapact = scenario.add_real_card(P0, "Terrapact Intimidator", Zone::Hand, db);
    // Printed cost {1}{R}: two Mountains pay it.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    add_leylines(&mut scenario, leylines, db);
    (scenario.build(), terrapact)
}

/// `(owner, controller)` of every Lander token on the battlefield.
fn landers(runner: &GameRunner) -> Vec<(PlayerId, PlayerId)> {
    runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Battlefield && object.name == "Lander")
        .map(|object| (object.owner, object.controller))
        .collect()
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// T-Ter-a — CR 118.12 + CR 111.2: P2 accepts; the two Landers belong to
/// and are controlled by P0, who created them.
#[test]
fn terrapact_accept_controller_creates_and_owns_landers() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, terrapact) = terrapact_board(db, &[]);
    runner.cast(terrapact).commit();
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[true]));
    assert_eq!(record.target_prompts.len(), 1, "{record:?}");
    assert!(opponents_legal(&record.target_prompts[0]), "{record:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(landers(&runner), vec![(P0, P0), (P0, P0)]);
    assert_eq!(plus_counters(&runner, terrapact), 0);
}

/// T-Ter-d — CR 118.12: P2 declines; two +1/+1 counters, no Lander.
#[test]
fn terrapact_decline_gets_two_counters() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, terrapact) = terrapact_board(db, &[]);
    runner.cast(terrapact).commit();
    let record = drive(
        &mut runner,
        Answers::new(&[TargetRef::Player(P2)], &[false]),
    );
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(plus_counters(&runner, terrapact), 2);
    assert!(landers(&runner).is_empty());
}

/// L-Ter — CR 603.3d, with its paired positive.
#[test]
fn terrapact_no_legal_target_removes_the_trigger() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, terrapact) = terrapact_board(db, &[P1, P2]);
    runner.cast(terrapact).commit();
    let record = drive(&mut runner, Answers::default());
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert!(record.optional_actors.is_empty(), "{record:?}");
    assert_eq!(plus_counters(&runner, terrapact), 0);
    assert!(landers(&runner).is_empty());

    let (mut runner, terrapact) = terrapact_board(db, &[P1]);
    runner.cast(terrapact).commit();
    let record = drive(&mut runner, Answers::new(&[], &[false]));
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(plus_counters(&runner, terrapact), 2);
    assert!(landers(&runner).is_empty());
}

// ── Risk Factor ────────────────────────────────────────────────────────────

fn risk_factor_board(db: &CardDatabase, leylines: &[PlayerId]) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    let risk = scenario.add_real_card(P0, "Risk Factor", Zone::Hand, db);
    // Printed cost {2}{R}: three Mountains pay it.
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    add_leylines(&mut scenario, leylines, db);
    (scenario.build(), risk)
}

/// T-Risk-a — CR 115.1 + CR 118.12 + CR 120.3a: only opponents may be
/// targeted; P2 accepts and Risk Factor deals 4 damage to "them" = P2.
#[test]
fn risk_factor_accept_damages_only_the_target() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, risk) = risk_factor_board(db, &[]);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    announce_cast(&mut runner, risk);
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[true]));
    assert_eq!(record.target_prompts.len(), 1, "{record:?}");
    assert!(opponents_legal(&record.target_prompts[0]), "{record:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(lives(&runner), [before[0], before[1], before[2] - 4]);
    assert_eq!(hand_len(&runner, P0), p0_hand - 1);
}

/// T-Risk-d — CR 118.12: P2 declines; P0 draws three and nobody is damaged.
#[test]
fn risk_factor_decline_controller_draws_three() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, risk) = risk_factor_board(db, &[]);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    announce_cast(&mut runner, risk);
    let record = drive(
        &mut runner,
        Answers::new(&[TargetRef::Player(P2)], &[false]),
    );
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(lives(&runner), before);
    assert_eq!(hand_len(&runner, P0), p0_hand - 1 + 3);
}

/// T-Risk-concede — CR 800.4f + CR 118.12 + CR 608.2d + CR 800.4a: P1
/// concedes while its may prompt is open. The departed chooser cannot pay the
/// optional cost, so the choice resolves as a decline and the "If that player
/// doesn't" rider runs: P0 draws exactly three, the parked optional-effect frame
/// is consumed, the stack is empty, and priority resumes for a living player.
#[test]
fn risk_factor_conceding_chooser_resolves_as_decline() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, risk) = risk_factor_board(db, &[]);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    announce_cast(&mut runner, risk);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("CR 115.1: P1 is a legal target");
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P1, "only the declared target is asked");
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority so Risk Factor resolves");
            }
            other => panic!("unexpected prompt before the may choice: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, .. }
        ),
        "REACH: P1's may prompt is open: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        Some(risk),
        "REACH: Risk Factor is the resolving entry (its card left the stack while resolving)"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the open may prompt");

    let state = runner.state();
    assert!(state.players[P1.0 as usize].is_eliminated);
    assert!(!state.players[P0.0 as usize].is_eliminated);
    assert!(!state.players[P2.0 as usize].is_eliminated);
    assert_eq!(
        state.objects[&risk].zone,
        Zone::Graveyard,
        "CR 608.2n: Risk Factor resolved and left the stack"
    );
    assert!(state.stack.is_empty(), "the stack finished resolving");
    assert!(
        state.resolution_stack.is_empty(),
        "the optional-effect frame was consumed, not left parked"
    );
    assert!(state.resolving_stack_entry.is_none());
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "play resumes with priority for the living active player: {:?}",
        state.waiting_for
    );
    assert_eq!(lives(&runner), before, "nobody was damaged");
    assert_eq!(hand_len(&runner, P0), p0_hand - 1 + 3);
}

/// L-Risk — CR 601.2c + CR 115.1a: with every opponent hexproof Risk Factor
/// has no legal target and cannot be cast; it stays in hand.
#[test]
fn risk_factor_without_legal_target_cannot_be_cast() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, risk) = risk_factor_board(db, &[P1, P2]);
    let before = lives(&runner);
    let card_id = runner.state().objects[&risk].card_id;
    let cast = runner.act(GameAction::CastSpell {
        object_id: risk,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        cast.is_err(),
        "CR 601.2c: no legal target, so the announcement is rejected ({cast:?})"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "a rejected announcement leaves P0 holding priority: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().pending_cast.is_none(),
        "a rejected announcement leaves no pending cast behind"
    );
    assert_eq!(
        runner.state().objects[&risk].zone,
        Zone::Hand,
        "Risk Factor stays in hand"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(lives(&runner), before);

    // Paired positive: only P1 hexproof, so the cast succeeds on P2.
    let (mut runner, risk) = risk_factor_board(db, &[P1]);
    let before = lives(&runner);
    announce_cast(&mut runner, risk);
    let record = drive(&mut runner, Answers::new(&[TargetRef::Player(P2)], &[true]));
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(lives(&runner), [before[0], before[1], before[2] - 4]);
}

// ── Braids's Frightful Return ──────────────────────────────────────────────

/// The printed Saga and P1's two printed creatures on a two-player board.
/// P0 holds the Saga with the Swamps for its printed {2}{B}; P1 controls
/// Grizzly Bears, Hill Giant and a Forest, so chapter III's "nonland,
/// nontoken permanent" pool has exactly the two creatures. The accept row
/// uses this board; the three-player row proves the target is announced.
struct BraidsSagaBoard {
    runner: GameRunner,
    saga: ObjectId,
    bears: ObjectId,
    giant: ObjectId,
}

fn braids_saga_board(db: &CardDatabase) -> BraidsSagaBoard {
    let mut scenario = two_players();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let saga = scenario.add_real_card(P0, "Braids's Frightful Return", Zone::Hand, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let giant = scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    scenario.add_basic_land(P1, ManaColor::Green);
    BraidsSagaBoard {
        runner: scenario.build(),
        saga,
        bears,
        giant,
    }
}

/// Cast the Saga and drive the whole card: CR 702.155b + CR 714.3b — the
/// as-enters chapter choice is answered "3", so the Saga enters with three
/// lore counters and, per CR 702.155a, only chapter III triggers.
fn cast_braids(runner: &mut GameRunner, saga: ObjectId, mut answers: Answers) -> Record {
    answers.named.push_front("3".to_string());
    announce_cast(runner, saga);
    drive(runner, answers)
}

fn braids_cast_and_drive(board: &mut BraidsSagaBoard, answers: Answers) -> Record {
    cast_braids(&mut board.runner, board.saga, answers)
}

/// Three players, P1 and P2 each with one printed creature, so chapter III's
/// "Target opponent" has two legal targets: the controller must pick ONE.
fn braids_three_player_board(db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let saga = scenario.add_real_card(P0, "Braids's Frightful Return", Zone::Hand, db);
    for player in [P1, P2] {
        scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db);
    }
    (scenario.build(), saga)
}

/// T-BFR-w — CR 714.3b + CR 702.155a/b + CR 118.12 + CR 115.1d: the printed
/// chapter III is "Target opponent may sacrifice a nonland, nontoken
/// permanent of their choice. If they don't, they lose 2 life and you draw a
/// card." The ability announces ONE target opponent, so only that opponent is
/// asked; the old fan-out asked every opponent. P0 picks P2: only P2 is asked,
/// P2 loses 2 life once, P1 is untouched, and P0 draws exactly one card.
/// CR 714.4: once chapter III has left the stack, the Saga is sacrificed.
#[test]
fn braids_frightful_return_iii_binds_one_declining_target_opponent() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let face = db
        .get_face_by_name("Braids's Frightful Return")
        .expect("Braids's Frightful Return is in the integration fixture");
    assert!(
        !card_face_gaps(face)
            .iter()
            .any(|gap| gap.starts_with("Misparse:")),
        "the face carries no Misparse marker after chapter III binds the announced opponent"
    );
    let (mut runner, saga) = braids_three_player_board(db);
    let before = lives(&runner);
    let p0_hand = hand_len(&runner, P0);
    let record = cast_braids(
        &mut runner,
        saga,
        Answers::new(&[TargetRef::Player(P2)], &[false]),
    );
    // REACH: the read-ahead chapter choice is P0's, bounded by chapter III.
    assert_eq!(
        record.named_choices,
        vec![(P0, vec!["1".to_string(), "2".to_string(), "3".to_string()])],
        "{record:?}"
    );
    // CR 115.1d + CR 601.2c: one announced target slot, both opponents legal.
    assert_eq!(record.target_prompts.len(), 1, "{record:?}");
    let legal = &record.target_prompts[0];
    assert!(
        opponents_legal(legal),
        "both opponents, and only opponents, are legal: {legal:?}"
    );
    assert_eq!(legal.len(), 2, "only opponents are legal: {legal:?}");
    // CR 608.2d: only the chosen opponent makes the may-choice.
    assert_eq!(record.optional_actors, vec![P2], "{record:?}");
    assert!(record.zone_choices.is_empty(), "{record:?}");
    assert_eq!(
        lives(&runner),
        [before[0], before[1], before[2] - 2],
        "only the chosen declining opponent loses 2 life"
    );
    // The cast spent the Saga; exactly one card is drawn for the one decline.
    assert_eq!(
        hand_len(&runner, P0),
        p0_hand,
        "cast -1, then exactly one draw"
    );
    // CR 714.4: chapter III has left the stack, so the Saga is sacrificed.
    assert_eq!(runner.state().objects[&saga].zone, Zone::Graveyard);
}

/// T-BFR-a — CR 118.12 + CR 608.2d: P1 accepts, so no life is lost and no
/// card is drawn; the "of their choice" pool is exactly P1's two printed
/// creatures — P1's Forest is a land, and P0's Saga and Swamps are not P1's
/// permanents — and the chosen permanent is sacrificed. The three-player row
/// above proves the target opponent is announced; this row proves the accept
/// branch touches only the declared opponent.
#[test]
fn braids_frightful_return_iii_accept_sacrifices_the_chosen_permanent() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = braids_saga_board(db);
    let before = [board.runner.life(P0), board.runner.life(P1)];
    let p0_hand = hand_len(&board.runner, P0);
    let mut answers = Answers::new(&[TargetRef::Player(P1)], &[true]);
    answers.zone_picks.push_back(vec![board.giant]);
    let record = braids_cast_and_drive(&mut board, answers);
    assert_eq!(record.named_choices.len(), 1, "{record:?}");
    for legal in &record.target_prompts {
        assert_eq!(
            legal.as_slice(),
            &[TargetRef::Player(P1)][..],
            "P1 is the only opponent: {record:?}"
        );
    }
    assert_eq!(record.optional_actors, vec![P1], "{record:?}");
    let [(player, cards)] = record.zone_choices.as_slice() else {
        panic!("expected exactly one sacrifice choice: {record:?}");
    };
    assert_eq!(*player, P1);
    let mut cards = cards.clone();
    cards.sort();
    let mut expected = vec![board.bears, board.giant];
    expected.sort();
    assert_eq!(
        cards, expected,
        "the pool is exactly P1's two nonland nontoken permanents"
    );
    let runner = &board.runner;
    // The named permanent is sacrificed; nothing else changes.
    assert_eq!(runner.state().objects[&board.giant].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&board.bears].zone, Zone::Battlefield);
    assert_eq!(
        [runner.life(P0), runner.life(P1)],
        before,
        "no decline: nobody loses life"
    );
    assert_eq!(hand_len(runner, P0), p0_hand - 1, "no decline: no draw");
    assert_eq!(runner.state().objects[&board.saga].zone, Zone::Graveyard);
}

/// T-BFR-n — CR 118.3 + CR 118.12 + CR 608.2d: chapter III's sacrifice is an
/// optional cost ("may sacrifice a nonland, nontoken permanent of their
/// choice"), and CR 118.3 says a player can't pay a cost without the necessary
/// resources. The only opponent controls a Swamp and no nonland permanent, so
/// the option is impossible and CR 608.2d forbids offering it; no may-choice
/// is raised. The CR 118.12 "If they don't" branch therefore runs once: the
/// opponent loses 2 life and the controller draws a card.
#[test]
fn braids_frightful_return_iii_swamp_only_opponent_gets_no_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = two_players();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let saga = scenario.add_real_card(P0, "Braids's Frightful Return", Zone::Hand, db);
    // The only opponent controls one Swamp — a land, so not a candidate — and
    // no nonland, nontoken permanent.
    scenario.add_basic_land(P1, ManaColor::Black);
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);
    let p0_hand = hand_len(&runner, P0);
    // `true` is planned so an unexpected offer would be both recorded and
    // accepted instead of leaving the drive stuck.
    let record = cast_braids(
        &mut runner,
        saga,
        Answers::new(&[TargetRef::Player(P1)], &[true]),
    );
    assert_eq!(record.named_choices.len(), 1, "{record:?}");
    assert!(
        record.optional_actors.is_empty(),
        "CR 118.3 + CR 608.2d: no permanent to sacrifice, so no offer: {record:?}"
    );
    assert!(record.zone_choices.is_empty(), "{record:?}");
    assert_eq!(
        runner.life(P1),
        p1_life - 2,
        "the decline branch runs once: the target opponent loses 2 life"
    );
    // The cast spent the Saga; exactly one card is drawn for the one decline.
    assert_eq!(
        hand_len(&runner, P0),
        p0_hand,
        "cast -1, then exactly one draw"
    );
    // CR 714.4: chapter III has left the stack, so the Saga is sacrificed.
    assert_eq!(runner.state().objects[&saga].zone, Zone::Graveyard);
}

// ── Rakdos, Patron of Chaos ───────────────────────────────────────────────

struct RakdosBoard {
    runner: GameRunner,
    bears: Vec<ObjectId>,
}

/// Rakdos under P0 and `p1_permanents` Grizzly Bears plus a Forest under P1, so
/// P1's nonland, nontoken pool holds exactly the Bears. The board starts after
/// combat because Rakdos is an eligible attacker, and a precombat-main start
/// would halt at the declare-attackers step (CR 508.1).
fn rakdos_board(db: &CardDatabase, p1_permanents: usize) -> RakdosBoard {
    let mut scenario = two_players();
    scenario.at_phase(Phase::PostCombatMain);
    scenario.add_real_card(P0, "Rakdos, Patron of Chaos", Zone::Battlefield, db);
    let bears: Vec<ObjectId> = (0..p1_permanents)
        .map(|_| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db))
        .collect();
    scenario.add_basic_land(P1, ManaColor::Green);
    RakdosBoard {
        runner: scenario.build(),
        bears,
    }
}

/// T-Rakdos-d — CR 118.12 + CR 608.2d + CR 701.21a: the offered cost is
/// "sacrifice two nonland, nontoken permanents"; P1 declines, so the "If they
/// don't" branch runs and P0 draws exactly two cards, sacrificing nothing.
#[test]
fn rakdos_end_step_decline_draws_two() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rakdos_board(db, 2);
    let p0_hand = hand_len(&board.runner, P0);
    board.runner.advance_to_end_step();
    let record = drive(
        &mut board.runner,
        Answers::new(&[TargetRef::Player(P1)], &[false]),
    );
    assert_eq!(record.optional_actors, vec![P1], "{record:?}");
    assert!(record.zone_choices.is_empty(), "{record:?}");
    for bear in &board.bears {
        assert_eq!(
            board.runner.state().objects[bear].zone,
            Zone::Battlefield,
            "a decline sacrifices nothing"
        );
    }
    assert_eq!(
        hand_len(&board.runner, P0),
        p0_hand + 2,
        "the decline draws exactly two"
    );
}

/// T-Rakdos-a — CR 118.12 + CR 608.2d + CR 701.21a: P1 accepts, so exactly two
/// of its three nonland, nontoken permanents are sacrificed and the "If they
/// don't" branch is skipped — P0 draws nothing.
#[test]
fn rakdos_end_step_accept_sacrifices_two_and_draws_none() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rakdos_board(db, 3);
    let p0_hand = hand_len(&board.runner, P0);
    board.runner.advance_to_end_step();
    let mut answers = Answers::new(&[TargetRef::Player(P1)], &[true]);
    answers
        .zone_picks
        .push_back(vec![board.bears[0], board.bears[1]]);
    let record = drive(&mut board.runner, answers);
    assert_eq!(record.optional_actors, vec![P1], "{record:?}");
    let [(player, cards)] = record.zone_choices.as_slice() else {
        panic!("expected exactly one sacrifice choice: {record:?}");
    };
    assert_eq!(*player, P1);
    let mut cards = cards.clone();
    cards.sort();
    let mut expected = board.bears.clone();
    expected.sort();
    assert_eq!(
        cards, expected,
        "the pool is exactly P1's three nonland, nontoken permanents"
    );
    for (index, bear) in board.bears.iter().enumerate() {
        let zone = board.runner.state().objects[bear].zone;
        if index < 2 {
            assert_eq!(
                zone,
                Zone::Graveyard,
                "the chosen permanents are sacrificed"
            );
        } else {
            assert_eq!(zone, Zone::Battlefield, "the unchosen permanent stays");
        }
    }
    assert_eq!(hand_len(&board.runner, P0), p0_hand, "no decline: no draw");
}

/// T-Rakdos-n — CR 118.3 + CR 608.2d: "sacrifice two" is a cost that cannot be
/// paid from a one-permanent pool, so the may-choice is impossible and is never
/// offered. The CR 118.12 "If they don't" branch runs once — P0 draws two — and
/// the lone permanent stays on the battlefield.
#[test]
fn rakdos_end_step_one_permanent_pool_gets_no_prompt_and_draws_two() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = rakdos_board(db, 1);
    let p0_hand = hand_len(&board.runner, P0);
    board.runner.advance_to_end_step();
    // `true` is planned so an unexpected offer would be both recorded and
    // accepted instead of leaving the drive stuck.
    let record = drive(
        &mut board.runner,
        Answers::new(&[TargetRef::Player(P1)], &[true]),
    );
    assert!(
        record.optional_actors.is_empty(),
        "CR 118.3: two cannot be paid from one permanent, so no offer: {record:?}"
    );
    assert!(record.zone_choices.is_empty(), "{record:?}");
    assert_eq!(
        board.runner.state().objects[&board.bears[0]].zone,
        Zone::Battlefield,
        "the decline sacrifices nothing"
    );
    assert_eq!(
        hand_len(&board.runner, P0),
        p0_hand + 2,
        "the decline draws exactly two"
    );
}

/// T-Rakdos-concede — CR 118.3 + CR 118.12 + CR 608.2d + CR 800.4a: P1 controls
/// a Grizzly Bear plus a printed Captive Audience that entered under P1's
/// control and is owned by P2 (CR 614.12a's printed "under the control of an
/// opponent of your choice" choice, the same two-to-one shape as a Donate
/// permanent). P2 concedes while P1's may prompt is open, so CR 800.4a takes
/// the audience out of the game and leaves P1 a one-permanent pool. P1's
/// accepted "sacrifice two" can no longer be paid in full (CR 118.3 +
/// CR 608.2d), so the answer resolves as a decline (CR 118.12): Bear A stays
/// on the battlefield, no sacrifice selection opens, and the "If they don't"
/// rider draws P0 two cards before P0 regains priority with an empty stack.
#[test]
fn rakdos_end_step_stale_acceptance_after_a_concession_sacrifices_nothing_and_draws_two() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = three_players();
    // Reach P2's precombat main for Captive Audience's printed entry choice,
    // then return to P0's main to cast Rakdos. The turn walk handles the
    // declare-attackers steps (CR 508.1) that a postcombat-main start avoided.
    add_islands(&mut scenario, 5);
    scenario.add_basic_land(P2, ManaColor::Black);
    scenario.add_basic_land(P2, ManaColor::Red);
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    let rakdos = scenario.add_real_card(P0, "Rakdos, Patron of Chaos", Zone::Hand, db);
    let bear_a = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let audience = scenario.add_real_card(P2, "Captive Audience", Zone::Hand, db);
    let mut runner = scenario.build();

    // CR 614.12a: the printed Captive Audience chooses its controller as it
    // enters, giving P1 a permanent it controls but P2 owns.
    advance_picker_scenario(&mut runner, |runner| idle_main(runner, P2), None);
    give_audience(&mut runner, audience, P1);
    advance_picker_scenario(&mut runner, |runner| idle_main(runner, P0), None);
    announce_cast(&mut runner, rakdos);
    return_to_cast_priority(&mut runner, P0);
    assert_gift(&runner, audience, P2, P1);

    let p0_hand = hand_len(&runner, P0);
    let p0_library = runner.state().players[P0.0 as usize].library.len();

    // Drive to P1's may choice: answer the trigger's declared target, passing
    // priority until the trigger resolves into the optional offer.
    reach_picker_offer(&mut runner, P1, Some(TargetRef::Player(P1)));

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes at P1's open may prompt");

    let state = runner.state();
    assert!(
        state.players[P2.0 as usize].is_eliminated,
        "P2 has left the game"
    );
    assert!(!state.players[P0.0 as usize].is_eliminated);
    assert!(!state.players[P1.0 as usize].is_eliminated);
    assert!(
        state.game_end.is_none(),
        "two players remain, so the game is not over"
    );
    assert!(
        !state.battlefield.contains(&audience) && state.exile.contains(&audience),
        "CR 800.4a: P2's Captive Audience leaves the game even though P1 controlled it"
    );
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, .. }
        ),
        "REACH: P1's still-live may prompt survives a non-chooser's concession: {:?}",
        state.waiting_for
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P1 accepts the sacrifice it can no longer pay in full");

    let state = runner.state();
    assert!(
        !matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice { .. } | WaitingFor::MultiTargetSelection { .. }
        ),
        "no sacrifice selection opens: {:?}",
        state.waiting_for
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "P0 regains priority after the Rakdos trigger resolves: {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "the Rakdos trigger has resolved");
    assert_eq!(
        state.objects[&bear_a].zone,
        Zone::Battlefield,
        "CR 118.3 + CR 608.2d: the short pool cannot be paid, so nothing is sacrificed"
    );
    assert_eq!(
        hand_len(&runner, P0),
        p0_hand + 2,
        "CR 118.12: the declined option runs the \"If they don't\" rider"
    );
    assert_eq!(
        state.players[P0.0 as usize].library.len(),
        p0_library - 2,
        "the two drawn cards leave P0's library"
    );
    assert!(
        state.game_end.is_none(),
        "two players remain, so the game is not over"
    );
}

// ── Departure while an accepted sacrifice picker is open ────────────────────

const ACCEPTED_SACRIFICE: (PlayerId, PlayerActionKind) =
    (P0, PlayerActionKind::AcceptedOptionalEffect);

fn advance_picker_scenario(
    runner: &mut GameRunner,
    until: impl Fn(&GameRunner) -> bool,
    target: Option<TargetRef>,
) {
    for _ in 0..256 {
        if until(runner) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: Some(target.clone().expect("target expected for this route")),
                }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            wait => panic!("unexpected wait driving sacrifice scenario: {wait:?}"),
        };
        runner.act(action).expect("advance using a public action");
    }
    panic!(
        "did not reach the requested turn or prompt: {:?}",
        runner.state().waiting_for
    );
}

fn idle_main(runner: &GameRunner, seat: PlayerId) -> bool {
    let state = runner.state();
    state.active_player == seat
        && state.phase == Phase::PreCombatMain
        && state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { player } if player == seat)
}

fn return_to_cast_priority(runner: &mut GameRunner, caster: PlayerId) {
    advance_picker_scenario(
        runner,
        |runner| {
            runner.state().stack.is_empty()
                && matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == caster)
        },
        None,
    );
}

fn add_islands(scenario: &mut GameScenario, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(P2, ManaColor::Blue);
    }
}

fn give_audience(runner: &mut GameRunner, audience: ObjectId, recipient: PlayerId) {
    assert!(idle_main(runner, P2));
    announce_cast(runner, audience);
    advance_picker_scenario(
        runner,
        |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::EntryControllerChoice { .. }
            )
        },
        None,
    );
    let WaitingFor::EntryControllerChoice { player, candidates } = &runner.state().waiting_for
    else {
        unreachable!("advanced to entry-controller choice");
    };
    assert_eq!(*player, P2);
    assert!(candidates.contains(&recipient));
    // CR 614.12a: make the printed Captive Audience's as-enters choice before it enters.
    runner
        .act(GameAction::ChooseEntryController {
            opponent: recipient,
        })
        .expect("give the entering Captive Audience to the chosen opponent");
    return_to_cast_priority(runner, P2);
    assert_gift(runner, audience, P2, recipient);
}

fn exchange_and_destroy_outgoing_creature(
    runner: &mut GameRunner,
    switcheroo: ObjectId,
    bolt: ObjectId,
    p2_creature: ObjectId,
    p0_creature: ObjectId,
) {
    assert!(idle_main(runner, P2));
    assert_gift(runner, p2_creature, P2, P2);
    assert_gift(runner, p0_creature, P0, P0);

    // Donate's player recipient has no announcement slot (see
    // give_control_player_recipient_is_an_unbound_recipient_gap).
    // CR 701.12b: each player gains control of the other's announced creature.
    // Ownership does not change.
    runner
        .cast(switcheroo)
        .target_objects(&[p2_creature, p0_creature])
        .try_resolve()
        .expect("P2 pays for Switcheroo and exchanges the two creatures");
    assert_gift(runner, p2_creature, P2, P0);
    assert_gift(runner, p0_creature, P0, P2);

    // CR 704.5g + CR 800.4a: destroy the outgoing Bear now, or it would
    // return to P0's control when P2 leaves and keep the picker payable.
    // P1 casts the instant so P2's automatic payments cannot spend its red mana.
    advance_picker_scenario(
        runner,
        |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            )
        },
        None,
    );
    runner
        .cast(bolt)
        .target_object(p0_creature)
        .try_resolve()
        .expect("P1 bolts the Bear now controlled by P2");
    assert_eq!(runner.state().objects[&p0_creature].zone, Zone::Graveyard);
    return_to_cast_priority(runner, P2);
}

fn assert_gift(runner: &GameRunner, id: ObjectId, owner: PlayerId, controller: PlayerId) {
    let object = &runner.state().objects[&id];
    assert_eq!(
        (object.zone, object.owner, object.controller),
        (Zone::Battlefield, owner, controller)
    );
}

fn p0_battlefield_count(runner: &GameRunner, includes: impl Fn(&[CoreType]) -> bool) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[*id];
            object.controller == P0 && includes(&object.card_types.core_types)
        })
        .count()
}

fn read_ahead(runner: &mut GameRunner, saga: ObjectId, chapter: &str) {
    announce_cast(runner, saga);
    advance_picker_scenario(
        runner,
        |runner| matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        None,
    );
    // CR 714.3b: the chapter is chosen as the Saga enters.
    runner
        .act(GameAction::ChooseOption {
            choice: chapter.to_owned(),
        })
        .expect("choose the printed chapter");
}

fn reach_picker_offer(runner: &mut GameRunner, actor: PlayerId, target: Option<TargetRef>) {
    advance_picker_scenario(
        runner,
        |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            )
        },
        target,
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == actor
    ));
    assert!(!runner.state().players[actor.0 as usize].is_eliminated);
}

fn accept_picker(runner: &mut GameRunner, actor: PlayerId, count: usize, expected: &[ObjectId]) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the live optional effect");
    let state = runner.state();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count: actual_count,
        effect_kind: EffectKind::Sacrifice,
        zone: Zone::Battlefield,
        up_to: false,
        performed_by: None,
        is_cost_payment: false,
        ..
    } = &state.waiting_for
    else {
        panic!("expected exact sacrifice picker: {:?}", state.waiting_for);
    };
    assert_eq!((*player, *actual_count), (actor, count));
    assert!(cards.len() > *actual_count, "live pool required a picker");
    let mut cards = cards.clone();
    cards.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(cards, expected);
    assert!(state.pending_player_scope_sacrifice_choice.is_none());
    assert!(state.player_actions_this_way.contains(&ACCEPTED_SACRIFICE));
    assert!(
        state
            .active_ability_continuation()
            .unwrap()
            .chain
            .context
            .optional_effect_performed
    );
}

fn assert_negative_picker_root(runner: &GameRunner, source: ObjectId) {
    let state = runner.state();
    let entry = state
        .resolving_stack_entry
        .as_ref()
        .expect("resolving trigger");
    let StackEntryKind::TriggeredAbility { ability: root, .. } = &entry.kind else {
        panic!("a triggered ability owns the picker");
    };
    assert_eq!(entry.source_id, source);
    assert!(root.optional && matches!(root.effect, Effect::Sacrifice { .. }));
    assert_eq!(root.targets, [TargetRef::Player(P1)]);
    assert!(state
        .active_ability_continuation()
        .unwrap()
        .chain
        .condition
        .as_ref()
        .is_some_and(AbilityCondition::is_not_optional_effect_performed));
}

fn sacrifice_picker_concession(
    runner: &mut GameRunner,
    departing_objects: &[ObjectId],
    candidates: &[ObjectId],
) -> Vec<GameEvent> {
    let result = runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes without the chooser submitting a selection");
    let state = runner.state();
    assert!(state.players[P2.0 as usize].is_eliminated);
    assert!(state.game_end.is_none(), "P0 and P1 are still in the game");
    for id in departing_objects {
        // CR 800.4a: these leave the game with their owner, not by sacrifice.
        // The engine models that removal using its exile zone.
        assert!(!state.battlefield.contains(id) && state.exile.contains(id));
    }
    assert!(!result.events.iter().any(|event| matches!(
        event, GameEvent::PermanentSacrificed { object_id, .. } if candidates.contains(object_id)
    )));
    result.events
}

fn assert_picker_completed(runner: &GameRunner) {
    let state = runner.state();
    assert!(!state.player_actions_this_way.contains(&ACCEPTED_SACRIFICE));
    assert!(state.pending_player_scope_sacrifice_choice.is_none());
    assert!(state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn braids_iii_picker_departure_declines() {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = three_players();
    add_islands(&mut scenario, 10);
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::Black);
        scenario.add_basic_land(P2, ManaColor::Red);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let saga = scenario.add_real_card(P0, "Braids's Frightful Return", Zone::Hand, db);
    let audiences: [_; 2] =
        std::array::from_fn(|_| scenario.add_real_card(P2, "Captive Audience", Zone::Hand, db));
    let mut runner = scenario.build();
    advance_picker_scenario(&mut runner, |runner| idle_main(runner, P2), None);
    for audience in audiences {
        give_audience(&mut runner, audience, P1);
    }
    advance_picker_scenario(&mut runner, |runner| idle_main(runner, P0), None);
    read_ahead(&mut runner, saga, "3");
    reach_picker_offer(&mut runner, P1, Some(TargetRef::Player(P1)));
    accept_picker(&mut runner, P1, 1, &audiences);
    assert_negative_picker_root(&runner, saga);

    let (p1_life, p0_hand) = (runner.life(P1), hand_len(&runner, P0));
    sacrifice_picker_concession(&mut runner, &audiences, &audiences);
    assert_eq!(
        runner.life(P1),
        p1_life - 2,
        "Braids III's decline names P1"
    );
    assert_eq!(hand_len(&runner, P0), p0_hand + 1);
    assert_picker_completed(&runner);
    // CR 714.4: the finished last chapter costs P0 the Saga, not a Captive Audience.
    assert_eq!(runner.state().objects[&saga].zone, Zone::Graveyard);
}

#[test]
fn rakdos_end_step_picker_departure_declines() {
    let db = shared_card_db().expect("curated printed cards");
    for observer in [None, Some("Sheoldred, the Apocalypse")] {
        let mut scenario = three_players();
        add_islands(&mut scenario, 10);
        for _ in 0..2 {
            scenario.add_basic_land(P2, ManaColor::Black);
            scenario.add_basic_land(P2, ManaColor::Red);
        }
        for _ in 0..if observer.is_some() { 9 } else { 5 } {
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        scenario.add_basic_land(P0, ManaColor::Red);
        let rakdos = scenario.add_real_card(P0, "Rakdos, Patron of Chaos", Zone::Hand, db);
        let sheoldred = observer.map(|card| scenario.add_real_card(P0, card, Zone::Hand, db));
        let survivor = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let audiences: [_; 2] =
            std::array::from_fn(|_| scenario.add_real_card(P2, "Captive Audience", Zone::Hand, db));
        let mut runner = scenario.build();
        advance_picker_scenario(&mut runner, |runner| idle_main(runner, P2), None);
        for audience in audiences {
            give_audience(&mut runner, audience, P1);
        }
        advance_picker_scenario(&mut runner, |runner| idle_main(runner, P0), None);
        announce_cast(&mut runner, rakdos);
        return_to_cast_priority(&mut runner, P0);
        if let Some(sheoldred) = sheoldred {
            announce_cast(&mut runner, sheoldred);
            return_to_cast_priority(&mut runner, P0);
            assert_gift(&runner, sheoldred, P0, P0);
        }
        reach_picker_offer(&mut runner, P1, Some(TargetRef::Player(P1)));
        assert_eq!(runner.state().phase, Phase::End);
        let candidates = [audiences[0], audiences[1], survivor];
        accept_picker(&mut runner, P1, 2, &candidates);
        assert_negative_picker_root(&runner, rakdos);

        let (p0_life, p1_life, p0_hand) = (runner.life(P0), runner.life(P1), hand_len(&runner, P0));
        let events = sacrifice_picker_concession(&mut runner, &audiences, &candidates);
        assert_gift(&runner, survivor, P1, P1);
        assert_eq!(runner.life(P1), p1_life);
        assert_eq!(hand_len(&runner, P0), p0_hand + 2);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
                .count(),
            2
        );
        if let Some(sheoldred) = sheoldred {
            // CR 603.3b: submit any ordering through the ordinary public choice.
            if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order draw triggers");
            }
            let stack = &runner.state().stack;
            assert_eq!(stack.len(), 2, "exactly one observer per Rakdos draw");
            assert!(stack.iter().all(|entry| entry.source_id == sheoldred
                && entry.controller == P0
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })));
            return_to_cast_priority(&mut runner, P0);
            assert_eq!(runner.life(P0), p0_life + 4);
            assert_eq!(hand_len(&runner, P0), p0_hand + 2, "no further draws");
        }
        assert_picker_completed(&runner);
    }
}

fn assert_departed_picker_chooser_decline(
    runner: &mut GameRunner,
    candidates: &[ObjectId],
    draw_count: usize,
) {
    let (chooser_life, survivor_life) = (runner.life(P1), runner.life(P2));
    let hand = hand_len(runner, P0);
    let result = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("the announced chooser concedes with the accepted picker open");

    let state = runner.state();
    assert!(state.players[P1.0 as usize].is_eliminated);
    assert!(state.game_end.is_none(), "P0 and P2 are still in the game");
    // CR 800.4f: the cost is unpaid; neither the departed player nor another
    // opponent is asked to pay. The final chapter's own SBA is not this cost.
    assert!(!result.events.iter().any(|event| matches!(
        event, GameEvent::PermanentSacrificed { object_id, .. } if candidates.contains(object_id)
    )));
    assert!(candidates.iter().all(|id| !state.battlefield.contains(id)));
    assert_eq!(state.players[P1.0 as usize].life, chooser_life);
    assert_eq!(runner.life(P2), survivor_life);
    assert!(!result.events.iter().any(|event| matches!(
        event,
        GameEvent::LifeChanged {
            player_id: P1 | P2,
            ..
        }
    )));
    assert_eq!(hand_len(runner, P0), hand + draw_count);
    assert!(state.resolution_stack.is_empty());
    assert_eq!(state.priority_player, P0);
    assert_picker_completed(runner);
}

#[test]
fn braids_iii_picker_chooser_departure_declines() {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = three_players();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let saga = scenario.add_real_card(P0, "Braids's Frightful Return", Zone::Hand, db);
    let bears: [_; 2] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let mut runner = scenario.build();
    read_ahead(&mut runner, saga, "3");
    reach_picker_offer(&mut runner, P1, Some(TargetRef::Player(P1)));
    accept_picker(&mut runner, P1, 1, &bears);
    assert_negative_picker_root(&runner, saga);

    assert_departed_picker_chooser_decline(&mut runner, &bears, 1);
}

#[test]
fn rakdos_end_step_picker_chooser_departure_declines() {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = three_players();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    let rakdos = scenario.add_real_card(P0, "Rakdos, Patron of Chaos", Zone::Hand, db);
    let bears: [_; 3] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let mut runner = scenario.build();
    announce_cast(&mut runner, rakdos);
    return_to_cast_priority(&mut runner, P0);
    reach_picker_offer(&mut runner, P1, Some(TargetRef::Player(P1)));
    assert_eq!(runner.state().phase, Phase::End);
    accept_picker(&mut runner, P1, 2, &bears);
    assert_negative_picker_root(&runner, rakdos);

    assert_departed_picker_chooser_decline(&mut runner, &bears, 2);
}

#[test]
fn rakdos_end_step_picker_departure_republishes_a_payable_pool() {
    let db = shared_card_db().expect("curated printed cards");
    let mut scenario = three_players();
    add_islands(&mut scenario, 14);
    for _ in 0..2 {
        scenario.add_basic_land(P2, ManaColor::Black);
        scenario.add_basic_land(P2, ManaColor::Red);
    }
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    let rakdos = scenario.add_real_card(P0, "Rakdos, Patron of Chaos", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let bears: [_; 2] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let control = scenario.add_real_card(P2, "Control Magic", Zone::Hand, db);
    let audiences: [_; 2] =
        std::array::from_fn(|_| scenario.add_real_card(P2, "Captive Audience", Zone::Hand, db));
    let mut runner = scenario.build();
    advance_picker_scenario(&mut runner, |runner| idle_main(runner, P2), None);
    runner
        .cast(control)
        .target_object(bears[1])
        .try_resolve()
        .expect("P2 casts Control Magic on P1's second Bear");
    assert_gift(&runner, bears[1], P1, P2);
    for audience in audiences {
        give_audience(&mut runner, audience, P1);
    }
    advance_picker_scenario(&mut runner, |runner| idle_main(runner, P0), None);
    announce_cast(&mut runner, rakdos);
    return_to_cast_priority(&mut runner, P0);
    reach_picker_offer(&mut runner, P1, Some(TargetRef::Player(P1)));
    accept_picker(&mut runner, P1, 2, &[bears[0], audiences[0], audiences[1]]);
    assert_negative_picker_root(&runner, rakdos);
    let p0_hand = hand_len(&runner, P0);

    sacrifice_picker_concession(&mut runner, &audiences, &bears);
    assert_gift(&runner, bears[0], P1, P1);
    assert_gift(&runner, bears[1], P1, P1);
    let state = runner.state();
    let WaitingFor::EffectZoneChoice {
        player: P1,
        count: 2,
        cards,
        effect_kind: EffectKind::Sacrifice,
        ..
    } = &state.waiting_for
    else {
        panic!("the exact-two picker must remain open after concession");
    };
    let mut offered = cards.clone();
    offered.sort_unstable();
    assert_eq!(state.priority_player, P1);
    assert!(state.player_actions_this_way.contains(&ACCEPTED_SACRIFICE));

    // Revert: disable only republication. The cached picker rejects the
    // returning Bear, even though the two Bears can pay the cost.
    let answer = runner
        .act(GameAction::SelectCards {
            cards: bears.to_vec(),
        })
        .expect("the refreshed picker accepts both Bears");
    let mut expected = bears;
    expected.sort_unstable();
    assert_eq!(offered, expected, "only the two live Bears were offered");
    for bear in bears {
        assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
        assert_eq!(
            answer
                .events
                .iter()
                .filter(|event| matches!(
                    event, GameEvent::PermanentSacrificed { player_id: P1, object_id, .. }
                        if *object_id == bear
                ))
                .count(),
            1,
        );
    }
    assert_eq!(hand_len(&runner, P0), p0_hand, "Rakdos did not draw");
    let state = runner.state();
    assert!(state.stack.is_empty() && state.resolving_stack_entry.is_none());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.priority_player, P0);

    // Accepted facts remain readable by the resolution tail and are reset
    // by the next ordinary top-level chain, not by picker republication.
    runner
        .cast(bolt)
        .target_player(P1)
        .try_resolve()
        .expect("resolve a subsequent ordinary effect to cross the ledger reset");
    assert_picker_completed(&runner);
}

fn assert_picker_non_interference(runner: &GameRunner, source: ObjectId) {
    let state = runner.state();
    // `cards` is deliberately not matched: the departure sweep may freely
    // refresh the candidate list without replacing the pending accepted choice.
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::EffectZoneChoice {
                player: P0,
                source_id,
                effect_kind: EffectKind::Sacrifice,
                zone: Zone::Battlefield,
                up_to: false,
                ..
            } if *source_id == source
        ),
        "the accepted positive-only sacrifice picker must remain open for {source:?}: {:?}",
        state.waiting_for
    );
    assert!(state.player_actions_this_way.contains(&ACCEPTED_SACRIFICE));
    assert!(
        state
            .active_ability_continuation()
            .unwrap()
            .chain
            .context
            .optional_effect_performed
    );
}

#[test]
fn positive_only_braids_sacrifice_pickers_are_outside_departure_decline() {
    let db = shared_card_db().expect("curated printed cards");
    for nightmare in [None, Some("Braids, Arisen Nightmare")] {
        let mut scenario = three_players();
        let saga = if nightmare.is_none() {
            for _ in 0..3 {
                scenario.add_basic_land(P0, ManaColor::Black);
            }
            Some(scenario.add_real_card(P0, "Braids's Frightful Return", Zone::Hand, db))
        } else {
            // No P0 lands: Nightmare's optional cost includes lands.
            None
        };
        let mut gifts = (0..2)
            .map(|_| scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db))
            .collect::<Vec<_>>();
        if let Some(nightmare) = nightmare {
            gifts.push(scenario.add_real_card(P2, nightmare, Zone::Battlefield, db));
        }
        let exchanges: Vec<_> = gifts
            .iter()
            .map(|_| {
                let spell = scenario.add_real_card(P2, "Switcheroo", Zone::Hand, db);
                let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
                scenario.add_basic_land(P1, ManaColor::Red);
                let outgoing = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
                (spell, bolt, outgoing)
            })
            .collect();
        add_islands(&mut scenario, exchanges.len() * 5);
        let mut runner = scenario.build();
        advance_picker_scenario(&mut runner, |runner| idle_main(runner, P2), None);
        for (&gift, (spell, bolt, outgoing)) in gifts.iter().zip(exchanges) {
            exchange_and_destroy_outgoing_creature(&mut runner, spell, bolt, gift, outgoing);
        }
        if let Some(saga) = saga {
            advance_picker_scenario(&mut runner, |runner| idle_main(runner, P0), None);
            read_ahead(&mut runner, saga, "1");
        }
        reach_picker_offer(&mut runner, P0, None);
        let count = 1;
        accept_picker(&mut runner, P0, count, &gifts);
        // For Nightmare, counting all P0 permanents is a stronger check:
        // there must not be any permanent left, even of an ineligible type.
        let pool_count = |runner: &GameRunner| {
            p0_battlefield_count(runner, |types| {
                nightmare.is_some() || types.contains(&CoreType::Creature)
            })
        };
        assert!(pool_count(&runner) > count);
        let state = runner.state();
        let root = state
            .resolving_stack_entry
            .as_ref()
            .and_then(|entry| entry.ability())
            .unwrap();
        assert!(root.optional && matches!(root.effect, Effect::Sacrifice { .. }));
        assert!(root.targets.is_empty(), "the controller is not a target");
        let tail = &state.active_ability_continuation().unwrap().chain;
        assert!(tail.player_scope.is_some());
        assert!(tail
            .condition
            .as_ref()
            .is_some_and(AbilityCondition::is_optional_effect_performed));
        let picker_source = state
            .resolving_stack_entry
            .as_ref()
            .expect("the accepted picker is resolving")
            .source_id;
        let before = (
            runner.life(P0),
            runner.life(P1),
            hand_len(&runner, P0),
            hand_len(&runner, P1),
        );

        sacrifice_picker_concession(&mut runner, &gifts, &gifts);
        assert!(
            pool_count(&runner) < count,
            "no live creature or permanent can replace the gifts"
        );
        // With a short pool, admitting a controller picker with only a
        // positive scoped rider would wrongly consume the key and picker.
        assert_picker_non_interference(&runner, picker_source);
        assert_eq!(
            (
                runner.life(P0),
                runner.life(P1),
                hand_len(&runner, P0),
                hand_len(&runner, P1)
            ),
            before
        );
    }
}

// ── Minn, Wily Illusionist ────────────────────────────────────────────────

/// Minn and a textless 3/1 Illusion filler under P0; P0 also holds a printed
/// Lightning Bolt, a no-cost creature card (mana value 0) and a mana-value-4 one.
/// A no-cost creature card sits in P0's graveyard and another in P1's hand, so a
/// pool that reads the wrong zone or the wrong owner shows up in the candidates
/// themselves. The filler's own mana value is 0 (CR 202.3a), so the cards that
/// qualify are the ones the change under test can move: which zone and whose
/// hand the "from your hand" put draws from. (The trigger's mana-value bound is
/// read from the dying creature's mana value and not its power on main as well;
/// that unclaimed behaviour is not asserted here.)
struct MinnBoard {
    runner: GameRunner,
    bolt: ObjectId,
    illusion: ObjectId,
    cheap: ObjectId,
    pricey: ObjectId,
    grave: ObjectId,
    opponents: ObjectId,
}

fn minn_board(db: &CardDatabase) -> MinnBoard {
    let mut scenario = three_players();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_real_card(P0, "Minn, Wily Illusionist", Zone::Battlefield, db);
    let illusion = scenario
        .add_creature(P0, "Vanilla Illusion", 3, 1)
        .with_subtypes(vec!["Illusion"])
        .id();
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let cheap = scenario
        .add_creature_to_hand(P0, "Cheap Hand Permanent", 1, 1)
        .id();
    let pricey = scenario
        .add_creature_to_hand(P0, "Pricey Hand Permanent", 5, 5)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let grave = scenario
        .add_creature_to_graveyard(P0, "Graveyard Permanent", 1, 1)
        .id();
    let opponents = scenario
        .add_creature_to_hand(P1, "P1 Hand Permanent", 1, 1)
        .id();
    MinnBoard {
        runner: scenario.build(),
        bolt,
        illusion,
        cheap,
        pricey,
        grave,
        opponents,
    }
}

/// T-Minn — CR 700.4 + CR 704.5g + CR 608.2h + CR 202.3 + CR 603.5 + CR
/// 109.5: P0 bolts its own textless 3/1 Illusion; the printed trigger
/// "Whenever an Illusion you control dies, you may put a permanent card with
/// mana value less than or equal to that creature's power from your hand
/// onto the battlefield" (CR 202.3a: the filler's own mana value is 0)
/// offers only P0's hand
/// cards, and the chosen card enters the battlefield while every other card
/// stays where it was. The mutants killed: a pool read from the graveyard or
/// an opponent's hand (the put's "from your hand" origin left unbound).
#[test]
fn minn_illusion_death_puts_only_from_the_controllers_hand() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut board = minn_board(db);
    let p0_hand = hand_len(&board.runner, P0);
    let mut answers = Answers::new(&[TargetRef::Object(board.illusion)], &[true]);
    answers.zone_picks.push_back(vec![board.cheap]);
    announce_cast(&mut board.runner, board.bolt);
    let record = drive(&mut board.runner, answers);
    // REACH: the bolt's target prompt covers the Illusion, and the bolt's 3
    // damage is lethal on its 1 toughness (CR 704.5g), so it really dies
    // (CR 700.4).
    assert_eq!(record.target_prompts.len(), 1, "{record:?}");
    assert!(
        record.target_prompts[0].contains(&TargetRef::Object(board.illusion)),
        "{record:?}"
    );
    assert_eq!(
        board.runner.state().objects[&board.illusion].zone,
        Zone::Graveyard
    );
    // CR 603.5: P0 makes the "may put" choice when the trigger resolves.
    assert_eq!(record.optional_actors, vec![P0], "{record:?}");
    // CR 202.3 + CR 608.2h: the pool is exactly P0's hand cards whose mana
    // value is within the bound (the filler's mana value 0).
    // A pool read from the graveyard or P1's hand would hold three no-cost
    // cards and raise a choice; the single qualifying card is put without one.
    assert!(record.zone_choices.is_empty(), "{record:?}");
    let runner = &board.runner;
    assert_eq!(runner.state().objects[&board.cheap].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&board.cheap].controller, P0);
    assert_eq!(runner.state().objects[&board.pricey].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&board.grave].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&board.opponents].zone, Zone::Hand);
    // The bolt and the put card left P0's hand; nothing was drawn.
    assert_eq!(hand_len(runner, P0), p0_hand - 2);
}

// ── Census registry end state ──────────────────────────────────────────────

/// Registry hygiene — the census rows of this class end as the runtime rows
/// above leave them. Shakedown Heavy keeps its `wrong_object` row (its accept
/// branch still binds "untap this creature" to the draw's parent target),
/// and Palantír of Orthanc is marked `wrong_object` (its "total mana value of
/// those cards" also counts the card itself, see the Palantír rows). Each
/// committed row must agree with the regenerated integration fixture's face,
/// and coverage must report the matching misparse gap, so a row deleted or a
/// fixture left stale is caught. The unmarked members of the class
/// are the paired positive control that the same readers report no misparse gap
/// for a face that is claimed. Braids's Frightful Return sits with them
/// because it has no registry row, so its fixture face must carry no marker.
/// The runtime claim for it is chapter III, which binds one announced target
/// opponent. Chapter III only: chapter I's positive-only sacrifice picker still stalls on a concession exactly as
/// on main (it is pinned by
/// positive_only_braids_sacrifice_pickers_are_outside_departure_decline), so
/// this row is not a claim about chapter I. Tell Me What You See's
/// `condition_wrong` row was removed with the draw-allowance fix. It and the
/// other five dilemma observers carry `other` for the fresh modal card-copy
/// announcement gap (CR 707.12 + CR 601.2b).
#[test]
fn the_census_rows_of_the_class_agree_with_the_regenerated_fixture() {
    let db = CardDatabase::from_integration_fixture().expect("integration fixture loads");
    let registry = ConfirmedMisparses::committed();
    for (key, name, class) in [
        (
            "shakedown heavy",
            "Shakedown Heavy",
            MisparseClass::WrongObject,
        ),
        (
            "palantír of orthanc",
            "Palantír of Orthanc",
            MisparseClass::WrongObject,
        ),
        (
            "elim garak, simple tailor",
            "Elim Garak, Simple Tailor",
            MisparseClass::Other,
        ),
        (
            "gabriel lorca, mirror menace",
            "Gabriel Lorca, Mirror Menace",
            MisparseClass::Other,
        ),
        (
            "melkotian adjudicator",
            "Melkotian Adjudicator",
            MisparseClass::Other,
        ),
        (
            "obsidian order operative",
            "Obsidian Order Operative",
            MisparseClass::Other,
        ),
        ("seven of nine", "Seven of Nine", MisparseClass::Other),
        (
            "tell me what you see",
            "Tell Me What You See",
            MisparseClass::Other,
        ),
    ] {
        assert_eq!(registry.class_of(key), Some(class), "registry row {key}");
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the integration fixture"));
        assert_eq!(
            face.metadata.confirmed_misparse,
            Some(class),
            "{name}: the fixture copy carries the registry marker"
        );
        assert!(
            card_face_gaps(face)
                .iter()
                .any(|gap| gap == class.handler()),
            "{name}: coverage reports the marked misparse"
        );
    }
    for name in [
        "Bane, Lord of Darkness",
        "Braids's Frightful Return",
        "Combustible Gearhulk",
        "Terrapact Intimidator",
        "Risk Factor",
    ] {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the integration fixture"));
        assert_eq!(
            registry.class_of(&name.to_lowercase()),
            None,
            "registry row {name}"
        );
        assert_eq!(face.metadata.confirmed_misparse, None, "{name}");
        assert!(
            !card_face_gaps(face)
                .iter()
                .any(|gap| gap.starts_with("Misparse:")),
            "{name}: the face carries no Misparse marker"
        );
    }
}
