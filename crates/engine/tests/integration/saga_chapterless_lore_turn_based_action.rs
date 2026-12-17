//! Issue #11667 — a Saga with no chapter abilities gets no precombat-main lore counter.
//!
//! CR 505.4 + CR 714.3c: as the precombat main phase begins, the active player puts a lore
//! counter on each Saga they control *with one or more chapter abilities*. CR 714.4 likewise
//! sacrifices only a Saga with one or more chapter abilities.
//!
//! CR 305.7: Blood Moon sets Urza's Saga's land subtype to Mountain, so it loses all abilities
//! generated from its rules text (its chapter abilities) and its old land type `Urza's`, but
//! keeps the enchantment subtype `Saga`. CR 613.1f: Humility removes a Saga creature's
//! abilities in layer 6.
//!
//! The FIN "Summon:" Saga creatures carry the official ruling (2025-06-06) that a Saga which
//! has lost all of its chapter abilities is not sacrificed as a state-based action and does
//! not gain a lore counter at the beginning of its controller's first main phase.
//!
//! Every lore assertion measures the delta across the precombat-main entry, so whether the
//! scenario's battlefield entry applied the CR 714.3a entry counter does not matter.

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const URZAS_SAGA: &str = "Urza's Saga";
const URZAS_SAGA_ORACLE: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — This Saga gains \"{T}: Add {C}.\"\nII — This Saga gains \"{2}, {T}: Create a 0/0 colorless Construct artifact creature token with 'This token gets +1/+1 for each artifact you control.'\"\nIII — Search your library for an artifact card with mana cost {0} or {1}, put it onto the battlefield, then shuffle.";
const BLOOD_MOON: &str = "Blood Moon";
const BLOOD_MOON_ORACLE: &str = "Nonbasic lands are Mountains.";
const HUMILITY: &str = "Humility";
const HUMILITY_ORACLE: &str =
    "All creatures lose all abilities and have base power and toughness 1/1.";
const SUMMON_FENRIR: &str = "Summon: Fenrir";
const SUMMON_FENRIR_ORACLE: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — Crescent Fang — Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.\nII — Heavenward Howl — When you next cast a creature spell this turn, that creature enters with an additional +1/+1 counter on it.\nIII — Ecliptic Growl — Draw a card if you control the creature with the greatest power or tied for the greatest power.";
const HISTORY_OF_BENALIA: &str = "History of Benalia";
const HISTORY_OF_BENALIA_ORACLE: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI, II — Create a 2/2 white Knight creature token with vigilance.\nIII — Knights you control get +2/+1 until end of turn.";

fn assert_oracle(db: &CardDatabase, name: &str, oracle: &str) {
    assert_eq!(
        db.get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the fixture"))
            .oracle_text
            .as_deref(),
        Some(oracle)
    );
}

fn lore(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Lore)
        .copied()
        .unwrap_or(0)
}

/// Both players pass priority in P0's draw step, so the game enters P0's precombat main phase
/// and performs its CR 505.4 turn-based action before P0 receives priority.
fn enter_precombat_main(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority in the draw step");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority in the draw step");
    assert_eq!(
        runner.state().phase,
        Phase::PreCombatMain,
        "completion boundary: the precombat main phase began"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "completion boundary: P0 holds priority in the precombat main phase, got {:?}",
        runner.state().waiting_for
    );
}

fn has_stack_entry_from(runner: &GameRunner, source: ObjectId) -> bool {
    runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == source)
}

/// V1 — CR 505.4 + CR 714.3c + CR 305.7: Urza's Saga under Blood Moon has no chapter
/// abilities, so the precombat-main turn-based action puts no lore counter on it, while a
/// normal Saga in the same action still gets one.
#[test]
fn blood_moon_urzas_saga_gets_no_lore_counter() {
    let db = load_db().expect("card db");
    assert_oracle(db, BLOOD_MOON, BLOOD_MOON_ORACLE);
    assert_oracle(db, URZAS_SAGA, URZAS_SAGA_ORACLE);
    assert_oracle(db, HISTORY_OF_BENALIA, HISTORY_OF_BENALIA_ORACLE);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    scenario.add_real_card(P0, BLOOD_MOON, Zone::Battlefield, db);
    let urza = scenario.add_real_card(P0, URZAS_SAGA, Zone::Battlefield, db);
    let benalia = scenario.add_real_card(P0, HISTORY_OF_BENALIA, Zone::Battlefield, db);
    let mut runner = scenario.build();
    let urza_before = lore(&runner, urza);
    let benalia_before = lore(&runner, benalia);

    enter_precombat_main(&mut runner);

    assert_eq!(
        lore(&runner, benalia),
        benalia_before + 1,
        "reach guard: CR 714.3c ran this phase and put a lore counter on History of Benalia"
    );
    assert!(
        has_stack_entry_from(&runner, benalia),
        "reach guard: History of Benalia's chapter ability triggered (CR 714.2b)"
    );
    let urza_obj = &runner.state().objects[&urza];
    let subtypes = &urza_obj.card_types.subtypes;
    assert!(
        subtypes.iter().any(|s| s == "Saga") && subtypes.iter().any(|s| s == "Mountain"),
        "CR 305.7: Urza's Saga under Blood Moon is a Mountain and still a Saga, got {subtypes:?}"
    );
    assert!(
        !subtypes.iter().any(|s| s == "Urza's"),
        "CR 305.7: Urza's Saga loses its old land type, got {subtypes:?}"
    );
    assert_eq!(
        urza_obj.final_chapter_number(),
        None,
        "CR 305.7: Urza's Saga under Blood Moon has no chapter abilities"
    );
    assert_eq!(
        urza_obj.zone,
        Zone::Battlefield,
        "CR 714.4: a Saga with no chapter abilities is not sacrificed"
    );
    assert_eq!(
        lore(&runner, urza),
        urza_before,
        "CR 714.3c: a Saga with no chapter abilities gets no lore counter"
    );
    assert!(
        !has_stack_entry_from(&runner, urza),
        "CR 305.7: Urza's Saga under Blood Moon has no chapter ability to trigger"
    );
}

/// V2 — CR 505.4 + CR 714.3c + CR 613.1f: a Saga creature under Humility has lost its chapter
/// abilities, so it gets no lore counter, while a noncreature Saga still gets one.
#[test]
fn humility_saga_creature_gets_no_lore_counter() {
    let db = load_db().expect("card db");
    assert_oracle(db, HUMILITY, HUMILITY_ORACLE);
    assert_oracle(db, SUMMON_FENRIR, SUMMON_FENRIR_ORACLE);
    assert_oracle(db, HISTORY_OF_BENALIA, HISTORY_OF_BENALIA_ORACLE);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    scenario.add_real_card(P0, HUMILITY, Zone::Battlefield, db);
    let fenrir = scenario.add_real_card(P0, SUMMON_FENRIR, Zone::Battlefield, db);
    let benalia = scenario.add_real_card(P0, HISTORY_OF_BENALIA, Zone::Battlefield, db);
    let mut runner = scenario.build();
    let fenrir_before = lore(&runner, fenrir);
    let benalia_before = lore(&runner, benalia);

    enter_precombat_main(&mut runner);

    assert_eq!(
        lore(&runner, benalia),
        benalia_before + 1,
        "reach guard: CR 714.3c ran this phase and put a lore counter on History of Benalia"
    );
    assert!(
        has_stack_entry_from(&runner, benalia),
        "reach guard: History of Benalia's chapter ability triggered (CR 714.2b)"
    );
    let fenrir_obj = &runner.state().objects[&fenrir];
    assert_eq!(
        fenrir_obj.final_chapter_number(),
        None,
        "CR 613.1f: Summon: Fenrir under Humility has no chapter abilities"
    );
    assert_eq!(
        fenrir_obj.zone,
        Zone::Battlefield,
        "CR 714.4: a Saga with no chapter abilities is not sacrificed"
    );
    assert_eq!(
        lore(&runner, fenrir),
        fenrir_before,
        "CR 714.3c: a Saga creature that lost its chapter abilities gets no lore counter"
    );
}

/// V3 — CR 714.4 + CR 704.5s: Urza's Saga under Blood Moon with lore counters at or past its
/// printed final chapter is not sacrificed, because it has no chapter abilities.
#[test]
fn blood_moon_urzas_saga_past_its_printed_final_chapter_is_not_sacrificed() {
    let db = load_db().expect("card db");
    assert_oracle(db, BLOOD_MOON, BLOOD_MOON_ORACLE);
    assert_oracle(db, URZAS_SAGA, URZAS_SAGA_ORACLE);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    scenario.add_real_card(P0, BLOOD_MOON, Zone::Battlefield, db);
    let urza = scenario.add_real_card(P0, URZAS_SAGA, Zone::Battlefield, db);
    scenario.with_counter(urza, CounterType::Lore, 3);
    let mut runner = scenario.build();

    // CR 704.3: state-based actions are checked as P0 receives priority here.
    enter_precombat_main(&mut runner);

    assert!(
        lore(&runner, urza) >= 3,
        "fixture: Urza's Saga holds at least its printed final chapter's lore count"
    );
    assert_eq!(
        runner.state().objects[&urza].final_chapter_number(),
        None,
        "CR 305.7: Urza's Saga under Blood Moon has no chapter abilities"
    );
    assert!(
        runner.state().battlefield.contains(&urza),
        "CR 714.4 + CR 704.5s: a Saga with no chapter abilities is not sacrificed"
    );
}

/// V3b — positive control for V3: the same board without Blood Moon sacrifices Urza's Saga
/// (CR 714.4 + CR 704.5s), so V3's survival is Blood Moon's doing.
#[test]
fn urzas_saga_past_its_final_chapter_is_sacrificed_without_blood_moon() {
    let db = load_db().expect("card db");
    assert_oracle(db, URZAS_SAGA, URZAS_SAGA_ORACLE);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    let urza = scenario.add_real_card(P0, URZAS_SAGA, Zone::Battlefield, db);
    scenario.with_counter(urza, CounterType::Lore, 3);
    let mut runner = scenario.build();

    enter_precombat_main(&mut runner);

    assert!(
        !runner.state().battlefield.contains(&urza),
        "CR 714.4 + CR 704.5s: a Saga with lore counters at its final chapter is sacrificed"
    );
    assert!(
        runner.state().players[0].graveyard.contains(&urza),
        "CR 714.4: the sacrificed Urza's Saga is in its owner's graveyard"
    );
}

/// V4 — CR 505.4 + CR 714.3c unchanged: without Blood Moon, Urza's Saga gets its lore counter
/// and its chapter ability triggers (CR 714.2b).
#[test]
fn urzas_saga_gets_its_lore_counter_without_blood_moon() {
    let db = load_db().expect("card db");
    assert_oracle(db, URZAS_SAGA, URZAS_SAGA_ORACLE);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    let urza = scenario.add_real_card(P0, URZAS_SAGA, Zone::Battlefield, db);
    let mut runner = scenario.build();
    let urza_before = lore(&runner, urza);

    enter_precombat_main(&mut runner);

    assert_eq!(
        lore(&runner, urza),
        urza_before + 1,
        "CR 714.3c: a Saga with chapter abilities gets a lore counter"
    );
    assert!(
        has_stack_entry_from(&runner, urza),
        "CR 714.2b: Urza's Saga's chapter ability triggered"
    );
}
