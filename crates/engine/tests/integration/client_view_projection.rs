//! `client_view` is the one route from a full game to what a viewer may see
//! (CR 400.2, CR 402.3, CR 702.94a).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_viewer, HandDisclosure};
use engine::game::{client_view, ClientState, ClientView, Viewer, UNSEATED_VIEWER};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::log::{GameLogEntry, LogSegment, LogVisibility};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const WRATH: &str = "Thunderous Wrath deals 5 damage to any target.\nMiracle {R} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";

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

fn miracle() -> (GameRunner, ObjectId, Vec<GameEvent>, Vec<GameLogEntry>) {
    let mut s = main_phase();
    s.with_library_top(P0, &["Island", "Forest", "Swamp"]);
    let wrath = s
        .add_spell_to_library_top(P0, "Thunderous Wrath", true)
        .from_oracle_text_with_keywords(&["Miracle"], WRATH)
        .id();
    s.with_cards_in_hand(P0, &["Plains", "Mountain"]);
    s.add_card_to_hand(P1, "Secret Card");
    let study = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Careful Study",
            false,
            "Draw two cards, then discard two cards.",
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    mana(&mut s, &[ManaType::Blue]);
    let mut r = s.build();
    let (mut ev, mut log) = cast(&mut r, study);
    pass_until(&mut r, &mut ev, &mut log, |s| {
        matches!(s.waiting_for, WaitingFor::DiscardChoice { .. })
    });
    let cards: Vec<_> = r.state().players[0]
        .hand
        .iter()
        .copied()
        .filter(|c| *c != wrath)
        .take(2)
        .collect();
    let x = r.act(GameAction::SelectCards { cards }).expect("discard");
    ev.extend(x.events);
    log.extend(x.log_entries);
    pass_until(&mut r, &mut ev, &mut log, |s| {
        !matches!(s.waiting_for, WaitingFor::Priority { .. })
    });
    (r, wrath, ev, log)
}

#[test]
fn client_view_projects_one_viewer() {
    let (mut r, wrath, ev, log) = miracle();
    let st = r.state().clone();
    assert!(
        matches!(st.waiting_for, WaitingFor::MiracleReveal { .. }),
        "{:?}",
        st.waiting_for
    );
    // C1
    let sp = client_view(&st, &ev, &log, Viewer::Spectator);
    assert_eq!(sp.state().viewer_projection, Some(UNSEATED_VIEWER));
    assert_eq!(sp.state().waiting_for, WaitingFor::Priority { player: P0 });
    let a = serde_json::to_value(sp.state()).unwrap();
    let b = serde_json::to_value(filter_state_for_viewer(&st, PlayerId(255))).unwrap();
    assert_eq!(a, b);
    // C3
    let raw = serde_json::to_string(&ev).unwrap();
    assert!(
        ev.iter()
            .any(|e| matches!(e, GameEvent::CardDrawn { object_id, .. } if *object_id == wrath)),
        "{raw}"
    );
    let v = |p| client_view(&st, &ev, &log, Viewer::seat(p));
    let has = |v: &ClientView| {
        v.events()
            .iter()
            .any(|e| matches!(e, GameEvent::CardDrawn { object_id, .. } if *object_id == wrath))
    };
    assert!(has(&v(P0)) && !has(&v(P1)));
    let j = format!(
        "{}{}",
        serde_json::to_string(v(P1).events()).unwrap(),
        serde_json::to_string(v(P1).log()).unwrap()
    );
    assert!(!j.contains("Thunderous Wrath"));
    // C4
    let mk = |vis| {
        let mut e = log[0].clone();
        e.segments = vec![LogSegment::CardName {
            name: "Thunderous Wrath".into(),
            object_id: wrath,
        }];
        e.presentation.visibility = vis;
        e
    };
    let l = vec![
        mk(LogVisibility::HiddenInformation),
        mk(LogVisibility::Public),
    ];
    let names = |p| {
        client_view(&st, &[], &l, Viewer::seat(p))
            .log()
            .iter()
            .map(|e| match &e.segments[0] {
                LogSegment::CardName { name, .. } => name.clone(),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(names(P0), ["Thunderous Wrath", "Thunderous Wrath"]);
    assert_eq!(names(P1), ["Hidden Card", "Thunderous Wrath"]);
    // C5
    serde_json::from_str::<ClientState>(&serde_json::to_string(v(P1).state()).unwrap())
        .expect("projection decodes");
    assert!(
        serde_json::from_str::<ClientState>(&serde_json::to_string(&st).unwrap())
            .unwrap_err()
            .to_string()
            .contains("viewer projection")
    );
    // C5b
    let f = filter_state_for_viewer(&st, P1);
    assert_eq!(
        serde_json::to_value(v(P1).derived(&st)).unwrap(),
        serde_json::to_value(engine::game::derived_views::derive_filtered_views(
            &st,
            &f,
            Some(P1)
        ))
        .unwrap()
    );
    assert_eq!(
        serde_json::to_value(v(P1).interaction(&st)).unwrap(),
        serde_json::to_value(engine::game::interaction::derive_viewer_interaction(
            &st, &f, P1
        ))
        .unwrap()
    );
    // C2
    let show = |s: &GameState| {
        serde_json::to_string(
            client_view(
                s,
                &[],
                &[],
                Viewer::Seat(P0, HandDisclosure::DebugRevealAll),
            )
            .state(),
        )
        .unwrap()
        .contains("Secret Card")
    };
    assert!(!show(&st));
    r.state_mut().debug_mode = true;
    r.state_mut().debug_permitted.insert(P0);
    assert!(show(r.state()));
}
