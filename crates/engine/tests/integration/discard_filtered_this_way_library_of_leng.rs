//! A discard whose noun names a characteristic ("land cards", "a nonland
//! card"), delivered by Library of Leng to the top of its owner's library.
//!
//! Library of Leng: "If an effect causes you to discard a card, discard it, but
//! you may put it on top of your library instead of into your graveyard."
//! Ruling (2004-10-04): the card is not revealed unless the instruction says
//! so. CR 701.9c: "If a card is discarded, but an effect causes it to be put
//! into a hidden zone instead of into its owner's graveyard without being
//! revealed, all values of that card's characteristics are considered to be
//! undefined." The card was still discarded: Library of Leng's replacement
//! changes only its destination, and CR 701.9c calls such a card discarded.
//! CR 701.9a names only the default destination (the graveyard).
//!
//! A reader that relies on the instruction's own noun ("that many" after
//! "discard any number of land cards", "When you do" after "discard a nonland
//! card") cannot count such a card. A reader that names its own noun ("When you
//! discard one or more cards this way") still counts it. Every row casts or
//! activates the real card and answers the real prompts through public actions.

use std::collections::VecDeque;

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, PendingDiscardBatchCompletion, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim Oracle text (MTGJSON AtomicCards).
const NANTUKO_CULTIVATOR: &str = "When this creature enters, you may discard any number of land cards. Put that many +1/+1 counters on this creature and draw that many cards.";
const BORBORYGMOS_AND_FBLTHP: &str = "Whenever Borborygmos and Fblthp enters or attacks, draw a card, then you may discard any number of land cards. When you discard one or more cards this way, Borborygmos and Fblthp deals twice that much damage to target creature.\n{1}{U}: Put Borborygmos and Fblthp into its owner's library third from the top.";
const HYPOTHESIZZLE: &str = "Draw two cards. Then you may discard a nonland card. When you do, Hypothesizzle deals 4 damage to target creature.";
const POX: &str = "Each player loses a third of their life, then discards a third of the cards in their hand, then sacrifices a third of the creatures they control of their choice, then sacrifices a third of the lands they control of their choice. Round up each time.";

fn mana(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

/// How each prompt is answered.
#[derive(Default)]
struct Answers {
    /// Cards picked at a `DiscardChoice`, in offer order.
    picks: Vec<ObjectId>,
    /// Library of Leng answers ("Accept" / "Decline"), in prompt order.
    leng: VecDeque<&'static str>,
    /// Targets for each target prompt, in prompt order.
    targets: VecDeque<Vec<TargetRef>>,
}

/// What the drive saw: the reach guards of every row.
#[derive(Debug, Default)]
struct Seen {
    optional_prompts: usize,
    discard_choices: usize,
    leng_prompts: usize,
    target_slots: Vec<usize>,
}

/// Drives the board until P0 holds priority on an empty stack, answering every
/// prompt from `answers`.
fn drive(runner: &mut GameRunner, mut answers: Answers) -> Seen {
    let mut seen = Seen::default();
    for _ in 0..100 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return seen,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
                continue;
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                seen.optional_prompts += 1;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::DiscardChoice { cards, count, .. } => {
                seen.discard_choices += 1;
                GameAction::SelectCards {
                    cards: answers
                        .picks
                        .iter()
                        .copied()
                        .filter(|card| cards.contains(card))
                        .take(count)
                        .collect(),
                }
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                seen.leng_prompts += 1;
                let answer = answers
                    .leng
                    .pop_front()
                    .expect("a Library of Leng answer for every prompt");
                let index = candidates
                    .iter()
                    .position(|candidate| leng_option_matches(&candidate.description, answer))
                    .unwrap_or_else(|| panic!("no {answer:?} option"));
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. }
            | WaitingFor::TargetSelection { target_slots, .. } => {
                seen.target_slots.push(target_slots.len());
                GameAction::SelectTargets {
                    targets: answers.targets.pop_front().unwrap_or_default(),
                }
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("answer the prompt");
    }
    panic!("the drive never settled: {:?}", runner.state().waiting_for);
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn library_top(runner: &GameRunner) -> Option<ObjectId> {
    runner.state().players[0].library.front().copied()
}

fn cast(runner: &mut GameRunner, object_id: ObjectId) {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the real card");
}

/// Each new card parses with no `Unimplemented` node, and the fixture's
/// discard is this source tree's parse.
#[test]
fn new_cards_parse_fully_and_the_fixture_matches_the_source_parse() {
    let db = shared_card_db().expect("generated card data");
    for (name, text, types, subtypes) in [
        (
            "Nantuko Cultivator",
            NANTUKO_CULTIVATOR,
            vec!["Creature".to_string()],
            vec!["Insect".to_string(), "Druid".to_string()],
        ),
        (
            "Borborygmos and Fblthp",
            BORBORYGMOS_AND_FBLTHP,
            vec!["Creature".to_string()],
            vec!["Cyclops".to_string(), "Homunculus".to_string()],
        ),
        (
            "Hypothesizzle",
            HYPOTHESIZZLE,
            vec!["Instant".to_string()],
            vec![],
        ),
    ] {
        let parsed = parse_oracle_text(text, name, &[], &types, &subtypes);
        let dbg = format!("{parsed:#?}");
        assert!(
            !dbg.contains("Unimplemented"),
            "{name}: expected zero Unimplemented nodes:\n{dbg}"
        );
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the fixture"));
        assert_eq!(
            face.oracle_text.as_deref(),
            Some(text),
            "{name}: Oracle text"
        );
        // The discard-bearing body: the first trigger's, or the spell's.
        let source_body = match parsed.triggers.first() {
            Some(trigger) => &trigger.execute.as_deref().expect("trigger body").effect,
            None => &parsed.abilities[0].effect,
        };
        let fixture_body = match face.triggers.first() {
            Some(trigger) => &trigger.execute.as_deref().expect("trigger body").effect,
            None => &face.abilities[0].effect,
        };
        assert_eq!(
            fixture_body, source_body,
            "{name}: the fixture is this tree's parse"
        );
        assert!(
            matches!(**source_body, Effect::Draw { .. } | Effect::Discard { .. }),
            "{name}: the body starts with the draw or the discard: {source_body:?}"
        );
    }
}

// --- Nantuko Cultivator: an unconditional "that many" reader ---------------

/// CR 701.9c: the only discarded Forest went to the library unrevealed, so no
/// land card was discarded this way: zero +1/+1 counters and zero cards drawn.
/// Control (no Library of Leng): one counter, one card.
fn nantuko(leng: bool) -> (u32, usize, Seen, Zone) {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cultivator = scenario.add_real_card(P0, "Nantuko Cultivator", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    if leng {
        scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    }
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    let mut runner = scenario.build();
    cast(&mut runner, cultivator);
    let hand_before_discard = 1; // the Forest
    let seen = drive(
        &mut runner,
        Answers {
            picks: vec![forest],
            leng: VecDeque::from(["Accept"]),
            ..Answers::default()
        },
    );
    let counters = runner.state().objects[&cultivator]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0);
    let hand = runner.state().players[0].hand.len();
    let drawn = hand + 1 - hand_before_discard;
    (counters, drawn, seen, zone(&runner, forest))
}

#[test]
fn nantuko_cultivator_counts_no_unrevealed_land() {
    let (counters, drawn, seen, forest_zone) = nantuko(true);
    assert_eq!(seen.discard_choices, 1, "reach: the discard choice");
    assert_eq!(seen.leng_prompts, 1, "reach: Library of Leng was offered");
    assert_eq!(forest_zone, Zone::Library);
    assert_eq!(counters, 0, "no land card was discarded this way");
    assert_eq!(drawn, 0, "draw that many = 0");
}

#[test]
fn nantuko_cultivator_counts_the_discarded_land() {
    let (counters, drawn, seen, forest_zone) = nantuko(false);
    assert_eq!(seen.discard_choices, 1, "reach: the discard choice");
    assert_eq!(seen.leng_prompts, 0);
    assert_eq!(forest_zone, Zone::Graveyard);
    assert_eq!(counters, 1, "one +1/+1 counter");
    assert_eq!(drawn, 1, "draw one card");
}

// --- Miasma Demon: an unfiltered discard keeps membership ------------------

/// CR 701.9c: "discard any number of cards" names no characteristic, so a card
/// Library of Leng puts on the library unrevealed (still discarded, per its
/// "discard it, but ... instead") still counts: "up to that many" is one.
#[test]
fn miasma_demon_unfiltered_discard_counts_the_unrevealed_card() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario.add_real_card(P0, "Miasma Demon", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A"]);
    let mut runner = scenario.build();
    cast(&mut runner, demon);
    let seen = drive(
        &mut runner,
        Answers {
            picks: vec![forest],
            leng: VecDeque::from(["Accept"]),
            targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
        },
    );
    assert_eq!(seen.leng_prompts, 1, "reach: Library of Leng was offered");
    assert_eq!(zone(&runner, forest), Zone::Library);
    assert_eq!(seen.target_slots, vec![1], "up to one target");
}

// --- Serum-Core Chimera: "When you discard a card this way" ----------------

/// Serum-Core Chimera with three oil counters on P0's battlefield, `hand` real
/// cards in P0's hand, `draw` the real card on top of P0's library and a real
/// Kami of Old Stone (1/7) opposing it. Returns the runner, the Chimera and the
/// Kami.
fn serum_core(
    hand: &[&str],
    draw: &str,
    leng: bool,
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chimera = scenario.add_real_card(P0, "Serum-Core Chimera", Zone::Battlefield, db);
    scenario.with_counter(chimera, CounterType::Generic("oil".to_string()), 3);
    let hand = hand
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    scenario.add_real_card(P0, draw, Zone::Library, db);
    if leng {
        scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    }
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: chimera,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("remove three oil counters");
    (runner, chimera, hand, kami)
}

/// CR 701.9c: "When you discard a card this way" names no characteristic, and
/// the card Library of Leng puts on the library unrevealed was still discarded
/// this way (its replacement changes only the destination): 3 damage.
/// `prompted` picks the prompt path (two nonland
/// cards in hand) or the forced path (exactly one).
fn serum_core_leng(prompted: bool, leng: bool) {
    let hand: &[&str] = if prompted {
        &["Sol Ring", "Library of Leng"]
    } else {
        &["Sol Ring"]
    };
    let (mut runner, _, hand, kami) = serum_core(hand, "Forest", leng);
    let discarded = hand[0];
    let seen = drive(
        &mut runner,
        Answers {
            picks: vec![discarded],
            leng: VecDeque::from(["Accept"]),
            targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
        },
    );
    assert_eq!(seen.optional_prompts, 1, "reach: the optional discard");
    assert_eq!(
        seen.discard_choices,
        usize::from(prompted),
        "reach: the prompt path or the forced path"
    );
    assert_eq!(seen.leng_prompts, usize::from(leng));
    let landed = if leng { Zone::Library } else { Zone::Graveyard };
    assert_eq!(zone(&runner, discarded), landed);
    if leng {
        assert_eq!(library_top(&runner), Some(discarded));
    }
    assert_eq!(seen.target_slots, vec![1]);
    assert_eq!(
        runner.state().objects[&kami].damage_marked(Reader::Outside),
        3
    );
}

#[test]
fn serum_core_chimera_prompted_discard_under_library_of_leng_still_deals_three() {
    serum_core_leng(true, true);
}

#[test]
fn serum_core_chimera_prompted_discard_without_library_of_leng_deals_three() {
    serum_core_leng(true, false);
}

#[test]
fn serum_core_chimera_forced_discard_under_library_of_leng_still_deals_three() {
    serum_core_leng(false, true);
}

#[test]
fn serum_core_chimera_forced_discard_without_library_of_leng_deals_three() {
    serum_core_leng(false, false);
}

// --- Borborygmos and Fblthp: "When you discard one or more cards this way" --

/// Casts the real Borborygmos and Fblthp with `forests` real Forests in hand,
/// discards all of them answering Library of Leng with `leng`, and returns the
/// damage marked on the opposing Kami of Old Stone (1/7).
fn borborygmos(forests: usize, leng: &[&'static str]) -> (u32, Seen, Vec<Zone>) {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bf = scenario.add_real_card(P0, "Borborygmos and Fblthp", Zone::Hand, db);
    let forests: Vec<ObjectId> = (0..forests)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Hand, db))
        .collect();
    if !leng.is_empty() {
        scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    }
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A"]);
    let mut runner = scenario.build();
    cast(&mut runner, bf);
    let seen = drive(
        &mut runner,
        Answers {
            picks: forests.clone(),
            leng: leng.iter().copied().collect(),
            targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
        },
    );
    let zones = forests
        .iter()
        .map(|forest| zone(&runner, *forest))
        .collect();
    (
        runner.state().objects[&kami].damage_marked(Reader::Outside),
        seen,
        zones,
    )
}

/// Two Forests, Library of Leng accepted for one and declined for the other:
/// two cards were discarded this way, "twice that much" = 4.
#[test]
fn borborygmos_and_fblthp_mixed_library_of_leng_deals_four() {
    let (damage, seen, zones) = borborygmos(2, &["Accept", "Decline"]);
    assert_eq!(seen.discard_choices, 1, "reach: the discard choice");
    assert_eq!(seen.leng_prompts, 2, "reach: one offer per Forest");
    assert_eq!(zones, vec![Zone::Library, Zone::Graveyard]);
    assert_eq!(seen.target_slots, vec![1]);
    assert_eq!(damage, 4);
}

/// One Forest, Library of Leng accepted: the card was still discarded this way,
/// so the reflexive triggers and deals twice one.
#[test]
fn borborygmos_and_fblthp_all_library_of_leng_still_deals_two() {
    let (damage, seen, zones) = borborygmos(1, &["Accept"]);
    assert_eq!(seen.leng_prompts, 1, "reach: Library of Leng was offered");
    assert_eq!(zones, vec![Zone::Library]);
    assert_eq!(seen.target_slots, vec![1]);
    assert_eq!(damage, 2);
}

/// Control: one Forest, no Library of Leng: 2 damage.
#[test]
fn borborygmos_and_fblthp_without_library_of_leng_deals_two() {
    let (damage, seen, zones) = borborygmos(1, &[]);
    assert_eq!(seen.leng_prompts, 0);
    assert_eq!(zones, vec![Zone::Graveyard]);
    assert_eq!(damage, 2);
}

// --- Hypothesizzle: the forced branch -------------------------------------

/// Hypothesizzle draws two real Forests, leaving Sol Ring the only nonland card
/// in hand, so "you may discard a nonland card" discards it without a choice.
/// Returns the damage on the opposing Kami of Old Stone (1/7).
fn hypothesizzle(leng: Option<&'static str>) -> (u32, Seen, Zone, bool) {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Hypothesizzle", Zone::Hand, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    if leng.is_some() {
        scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    }
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    let seen = drive(
        &mut runner,
        Answers {
            leng: leng.into_iter().collect(),
            targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
            ..Answers::default()
        },
    );
    let on_top = library_top(&runner) == Some(sol_ring);
    let quiet =
        runner.state().deferred_triggers.is_empty() && runner.state().pending_trigger.is_none();
    assert!(quiet, "no reflexive left pending");
    (
        runner.state().objects[&kami].damage_marked(Reader::Outside),
        seen,
        zone(&runner, sol_ring),
        on_top,
    )
}

/// CR 701.9c + CR 603.12: Sol Ring went on top of the library unrevealed, so no
/// nonland card was discarded and "When you do" did not happen: no target
/// prompt and no damage.
#[test]
fn hypothesizzle_forced_discard_under_library_of_leng_deals_nothing() {
    let (damage, seen, sol_ring_zone, on_top) = hypothesizzle(Some("Accept"));
    assert_eq!(seen.optional_prompts, 1, "reach: the optional discard");
    assert_eq!(
        seen.discard_choices, 0,
        "reach: the forced branch, no choice"
    );
    assert_eq!(seen.leng_prompts, 1, "reach: Library of Leng was offered");
    assert_eq!(sol_ring_zone, Zone::Library);
    assert!(on_top, "Sol Ring is on top of the library");
    assert!(seen.target_slots.is_empty(), "no reflexive target prompt");
    assert_eq!(damage, 0);
}

#[test]
fn hypothesizzle_forced_discard_library_of_leng_declined_deals_four() {
    let (damage, seen, sol_ring_zone, _) = hypothesizzle(Some("Decline"));
    assert_eq!(seen.discard_choices, 0, "reach: the forced branch");
    assert_eq!(seen.leng_prompts, 1);
    assert_eq!(sol_ring_zone, Zone::Graveyard);
    assert_eq!(seen.target_slots, vec![1]);
    assert_eq!(damage, 4);
}

#[test]
fn hypothesizzle_forced_discard_without_library_of_leng_deals_four() {
    let (damage, seen, sol_ring_zone, _) = hypothesizzle(None);
    assert_eq!(seen.discard_choices, 0, "reach: the forced branch");
    assert_eq!(seen.leng_prompts, 0);
    assert_eq!(sol_ring_zone, Zone::Graveyard);
    assert_eq!(damage, 4);
}

// --- Pox: a per-seat discard naming no characteristic ---------------------

/// Pox parses with no `Unimplemented` node, and the fixture's spell is this
/// source tree's parse.
#[test]
fn pox_parses_fully_and_the_fixture_matches_the_source_parse() {
    let db = shared_card_db().expect("generated card data");
    let parsed = parse_oracle_text(POX, "Pox", &[], &["Sorcery".to_string()], &[]);
    let dbg = format!("{parsed:#?}");
    assert!(
        !dbg.contains("Unimplemented"),
        "Pox: expected zero Unimplemented nodes:\n{dbg}"
    );
    let face = db.get_face_by_name("Pox").expect("Pox is in the fixture");
    assert_eq!(face.oracle_text.as_deref(), Some(POX), "Pox: Oracle text");
    assert_eq!(
        face.abilities[0].effect, parsed.abilities[0].effect,
        "Pox: the fixture is this tree's parse"
    );
    assert_eq!(
        face.abilities[0].sub_ability, parsed.abilities[0].sub_ability,
        "Pox: the fixture's continuation (the discard onward) is this tree's parse"
    );
}

/// CR 701.9a + CR 608.2f: "discards a third of the cards in their hand" names
/// no characteristic, so P0's Library of Leng pause parks an ordinary batch
/// carrying the rest of the clause's seats, and the clause finishes for P1.
fn pox(leng: bool) {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pox = scenario.add_real_card(P0, "Pox", Zone::Hand, db);
    let mine = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let theirs = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    if leng {
        scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    }
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    let mut runner = scenario.build();
    cast(&mut runner, pox);
    for _ in 0..10 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().stack.is_empty()
        {
            break;
        }
        runner.pass_holding_team().expect("resolve Pox");
    }
    if leng {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "reach: P0's discard paused on Library of Leng, got {:?}",
            runner.state().waiting_for
        );
        let batch = runner
            .state()
            .pending_discard_batch
            .as_deref()
            .expect("P0's discard parked its batch");
        assert_eq!(batch.player, P0);
        assert_eq!(
            batch.completion,
            PendingDiscardBatchCompletion::Standard,
            "a noun naming no characteristic parks an ordinary batch"
        );
        let fan_out = batch
            .fan_out
            .as_deref()
            .expect("the batch carries the clause's remaining seats");
        assert_eq!(fan_out.remaining_players, vec![P1]);
    }
    let seen = drive(
        &mut runner,
        Answers {
            leng: if leng {
                VecDeque::from(["Accept"])
            } else {
                VecDeque::new()
            },
            ..Answers::default()
        },
    );
    assert_eq!(seen.leng_prompts, usize::from(leng));
    let mine_zone = if leng { Zone::Library } else { Zone::Graveyard };
    assert_eq!(zone(&runner, mine), mine_zone);
    if leng {
        assert_eq!(library_top(&runner), Some(mine), "on top of the library");
    }
    assert_eq!(zone(&runner, theirs), Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
}

#[test]
fn pox_under_library_of_leng_parks_an_ordinary_batch_and_finishes_the_clause() {
    pox(true);
}

#[test]
fn pox_without_library_of_leng_discards_both_cards() {
    pox(false);
}

/// Library of Leng's offer labels its accept option with its own replacement
/// text and its decline option "Decline"; `answer` is "Accept" or "Decline".
fn leng_option_matches(description: &str, answer: &str) -> bool {
    match answer {
        "Decline" => description == "Decline",
        "Accept" => description != "Decline",
        other => panic!("unknown Library of Leng answer {other:?}"),
    }
}
