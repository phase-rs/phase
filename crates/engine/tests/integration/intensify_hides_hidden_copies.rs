//! Intensity is digital-only and has no CR entry. An effect that intensifies every
//! owned copy must not name the copies in hidden zones (CR 400.2, CR 402.3, CR 401.2).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_events_for_viewer;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState};
use engine::types::identifiers::ObjectId;
use engine::types::log::GameLogEntry;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn mana(s: &mut GameScenario, c: &[ManaType]) {
    s.with_mana_pool(
        P0,
        c.iter()
            .map(|&t| ManaUnit::new(t, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn main_phase() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s
}

fn cast(r: &mut GameRunner, id: ObjectId) -> (Vec<GameEvent>, Vec<GameLogEntry>) {
    let card_id = r.state().objects[&id].card_id;
    let x = r
        .act(GameAction::CastSpell {
            object_id: id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    (x.events, x.log_entries)
}

fn pass_until(
    r: &mut GameRunner,
    ev: &mut Vec<GameEvent>,
    log: &mut Vec<GameLogEntry>,
    stop: impl Fn(&GameState) -> bool,
) {
    for _ in 0..16 {
        if stop(r.state()) {
            return;
        }
        let x = r.act(GameAction::PassPriority).expect("pass");
        ev.extend(x.events);
        log.extend(x.log_entries);
    }
}

#[test]
fn intensify_does_not_name_hidden_copies_to_an_opponent() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = main_phase();
    s.with_library_top(P0, &["A", "B", "C", "D", "E"]);
    let hymn = s.add_real_card(P0, "Hymn to the Ages", Zone::Hand, db);
    s.add_real_card(P0, "Hymn to the Ages", Zone::Hand, db);
    s.add_real_card(P0, "Hymn to the Ages", Zone::Graveyard, db);
    s.add_real_card(P0, "Hymn to the Ages", Zone::Library, db);
    mana(&mut s, &[ManaType::Blue, ManaType::Colorless]);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    let (mut ev, mut log) = cast(&mut r, hymn);
    pass_until(&mut r, &mut ev, &mut log, |s| s.stack.is_empty());
    let ids = |e: &[GameEvent]| {
        e.iter()
            .filter_map(|e| match e {
                GameEvent::ObjectIntensified { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let p0 = ids(&filter_events_for_viewer(&ev, r.state(), P0));
    let p1 = ids(&filter_events_for_viewer(&ev, r.state(), P1));
    let lines = log
        .iter()
        .filter(|l| serde_json::to_string(l).unwrap().contains("intensified by"))
        .count();
    assert_eq!((ids(&ev).len(), p0.len(), p1.len(), lines), (4, 3, 2, 2));
}
