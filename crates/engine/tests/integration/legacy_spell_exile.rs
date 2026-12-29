//! Frozen v0.151.0 payments. See fixtures/legacy_saves/v0_151_0.provenance.
//! CR 601.2g–i: finish the announced payment without asking for new cards.

use engine::ai_support::{
    classify_payment_continuation, legal_actions_full, witness_payment_continuation,
    PaymentContinuationRoot, PaymentContinuationState,
};
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, P0, P1};
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::zones::Zone;

const FORAGE: &[u8] = include_bytes!("../fixtures/legacy_saves/v0_151_0/forage.json.gz");
const ESCAPE: &[u8] = include_bytes!("../fixtures/legacy_saves/v0_151_0/escape.json.gz");
const SHOAL: &[u8] = include_bytes!("../fixtures/legacy_saves/v0_151_0/shoal.json.gz");
const REPLACEMENT: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_151_0/forage_replacement.json.gz");

fn restore(save: &[u8]) -> GameRunner {
    let db = crate::support::shared_card_db().unwrap();
    let saved: PersistedGameState =
        serde_json::from_reader(flate2::read::GzDecoder::new(save)).unwrap();
    let state = saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
        })
        .expect("released save restores through the host path");
    GameRunner::from_state(state)
}

fn check_window(
    r: &GameRunner,
    spell: ObjectId,
    cards: &[ObjectId],
    zone: Zone,
    action: Option<PlayerActionKind>,
) {
    let state = r.state();
    assert!(matches!(state.waiting_for, WaitingFor::ManaPayment { .. }));
    let pending = state.pending_cast.as_deref().unwrap();
    assert_eq!(pending.object_id, spell);
    assert!(pending.unpaid_spell_costs.is_empty());
    let [held] = pending.deferred_exiled_objects.as_slice() else {
        panic!("expected one saved exile payment")
    };
    assert_eq!(held.object_ids, cards);
    assert_eq!(held.source_zone, zone);
    assert_eq!(held.completed_action, action);
    for id in cards {
        assert_eq!(state.objects[id].zone, zone);
        assert!(pending.holds_deferred_exile(*id));
        assert!(!state.is_delve_selectable(P0, *id));
    }
}

fn pay(r: &mut GameRunner, land: &str, count: usize) -> Vec<GameEvent> {
    let mut events = vec![];
    for _ in 0..count {
        let state = r.state();
        let (_, _, grouped) = legal_actions_full(state);
        let tender = card(r, "Molt Tender");
        assert!(
            !grouped.contains_key(&tender),
            "Molt Tender cannot spend a reserved card"
        );
        let mut actions =
            engine::game::mana_sources::activatable_mana_actions_for_player(state, P0);
        let tap = actions.pop().expect("land available");
        for action in actions.iter().chain([&tap]) {
            let id = action.source_object().unwrap();
            assert_eq!(state.objects[&id].name, land);
            assert!(grouped[&id].contains(action));
        }
        events.extend(r.act(tap).unwrap().events);
    }
    let pass = GameAction::PassPriority;
    assert!(
        witness_payment_continuation(r.state(), &pass).is_some(),
        "AI can finish the saved cast"
    );
    events.extend(r.act(pass).unwrap().events);
    events
}

fn forages(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|e| {
            matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: PlayerActionKind::Forage,
                    ..
                }
            )
        })
        .count()
}

fn check_paid(
    r: &GameRunner,
    events: &[GameEvent],
    spell: ObjectId,
    cards: &[ObjectId],
    zone: Zone,
    mana: u32,
) {
    let state = r.state();
    assert!(state.pending_cast.is_none());
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].source_id, spell);
    assert_eq!(state.players[0].mana_pool.total(), 0);
    let casts: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::SpellCast {
                object_id,
                cast_mana_spent,
                ..
            } => Some((*object_id, *cast_mana_spent)),
            _ => None,
        })
        .collect();
    assert_eq!(casts, [(spell, Some(mana))]);
    let moved: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to: Zone::Exile,
                ..
            } => Some((*object_id, *from)),
            _ => None,
        })
        .collect();
    assert_eq!(
        moved,
        cards.iter().map(|&id| (id, Some(zone))).collect::<Vec<_>>()
    );
    for id in cards {
        assert_eq!(state.objects[id].zone, Zone::Exile);
    }
}

fn card(r: &GameRunner, name: &str) -> ObjectId {
    let mut cards = r
        .state()
        .objects
        .values()
        .filter(|o| o.name == name && o.zone != Zone::Library);
    let id = cards.next().unwrap_or_else(|| panic!("missing {name}")).id;
    assert!(cards.next().is_none(), "ambiguous {name}");
    id
}

fn graveyard_cards(r: &GameRunner) -> [ObjectId; 3] {
    ["Swamp", "Forest", "Island"].map(|name| {
        r.state()
            .graveyard_of(P0)
            .iter()
            .copied()
            .find(|id| r.state().objects[id].name == name)
            .unwrap()
    })
}

#[test]
fn v0_151_0_forage_holds_three_cards_and_publishes_once() {
    let mut r = restore(FORAGE);
    let spell = card(&r, "Feed the Cycle");
    let target = card(&r, "Grizzly Bears");
    let cards = graveyard_cards(&r);
    check_window(
        &r,
        spell,
        &cards,
        Zone::Graveyard,
        Some(PlayerActionKind::Forage),
    );
    let events = pay(&mut r, "Swamp", 2);
    check_paid(&r, &events, spell, &cards, Zone::Graveyard, 2);
    assert_eq!(forages(&events), 1);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&target].zone, Zone::Graveyard);
}

#[test]
fn v0_151_0_escape_reserves_the_three_other_cards() {
    let mut r = restore(ESCAPE);
    let spell = card(&r, "Grizzly Bears");
    let cards = graveyard_cards(&r);
    check_window(&r, spell, &cards, Zone::Graveyard, None);
    let events = pay(&mut r, "Forest", 2);
    check_paid(&r, &events, spell, &cards, Zone::Graveyard, 2);
    assert_eq!(forages(&events), 0);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
}

#[test]
fn v0_151_0_shoal_keeps_the_pitch_private_and_binds_x() {
    let mut r = restore(SHOAL);
    let spell = card(&r, "Nourishing Shoal");
    let pitch = card(&r, "Grizzly Bears");
    let other = card(&r, "Molt Tender");
    check_window(&r, spell, &[pitch], Zone::Hand, None);
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().ability.chosen_x,
        Some(2)
    );
    let own = filter_state_for_viewer(r.state(), P0);
    assert!(own
        .pending_cast
        .as_ref()
        .unwrap()
        .holds_deferred_exile(pitch));
    assert_eq!(own.objects[&other].name, "Molt Tender");
    for view in [
        filter_state_for_viewer(r.state(), P1),
        filter_state_for_unseated_viewer(r.state()),
    ] {
        assert!(!view
            .pending_cast
            .as_ref()
            .is_some_and(|p| p.holds_deferred_exile(pitch)));
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("Grizzly Bears") && !json.contains("Molt Tender"));
    }
    let life = r.life(P0);
    let events = pay(&mut r, "Island", 1);
    check_paid(&r, &events, spell, &[pitch], Zone::Hand, 1);
    assert_eq!(r.state().objects[&other].zone, Zone::Hand);
    r.advance_until_stack_empty();
    assert_eq!(r.life(P0), life + 2);
}

#[test]
fn v0_151_0_cancel_releases_the_forage_cards_without_payment() {
    let mut r = restore(FORAGE);
    let spell = card(&r, "Feed the Cycle");
    let cards = graveyard_cards(&r);
    let events = r.act(GameAction::CancelCast).unwrap().events;
    assert_eq!(forages(&events), 0);
    assert!(!events.iter().any(|e| matches!(
        e,
        GameEvent::SpellCast { .. }
            | GameEvent::ZoneChanged {
                to: Zone::Exile,
                ..
            }
    )));
    assert!(r.state().pending_cast.is_none());
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
    assert_eq!(graveyard_cards(&r), cards);
    for id in cards {
        assert!(r.state().is_delve_selectable(P0, id));
    }
}

#[test]
fn v0_151_0_replacement_resume_publishes_only_after_all_three_moves() {
    let mut r = restore(REPLACEMENT);
    let spell = card(&r, "Feed the Cycle");
    let cards = graveyard_cards(&r);
    let mut events = vec![];
    for _ in 0..3 {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(matches!(classify_payment_continuation(r.state()),
            PaymentContinuationState::Affiliated(PaymentContinuationRoot::Spell {object_id, payer:P0, ..}) if object_id == spell));
        assert_eq!(forages(&events), 0);
        events.extend(
            r.act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events,
        );
    }
    check_paid(&r, &events, spell, &cards, Zone::Graveyard, 2);
    assert_eq!(forages(&events), 1);
}
