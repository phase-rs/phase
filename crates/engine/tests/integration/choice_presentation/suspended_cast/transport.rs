use super::*;
use engine::game::object_reads::Reader;
use engine::game::scenario::GameRunner;
use engine::types::counter::CounterType;

pub(crate) fn begin_activation(r: &mut GameRunner, source_id: ObjectId, ability_index: usize) {
    r.act(GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
}

pub(crate) fn suspend(r: &mut GameRunner, id: ObjectId) {
    let ability_index = r.state().objects[&id]
        .abilities
        .iter()
        .position(|a| a.activation_zone == Some(Zone::Hand))
        .unwrap();
    begin_activation(r, id, ability_index);
    assert_eq!(r.state().objects[&id].zone, Zone::Exile);
}

// Skip intervening turns, then let the real upkeep remove the last counter.
pub(crate) fn start_upkeep(r: &mut GameRunner, id: ObjectId) {
    let state = r.state_mut();
    let card = state.objects.get_mut(&id).unwrap();
    assert!(card.counters(Reader::Outside)[&CounterType::Time] > 0);
    card.counters_mut(Reader::Outside)
        .insert(CounterType::Time, 1);
    state.turn_number += 2;
    state.phase = Phase::Untap;
    r.advance_to_upkeep();
}

pub(crate) fn last_upkeep(r: &mut GameRunner, id: ObjectId) {
    start_upkeep(r, id);
    returns::resolve(r, id);
}

pub(super) fn check(t: &mut impl Transport, db: &CardDatabase) {
    let mut s = returns::setup(3, Phase::PreCombatMain);
    let id = s.add_real_card(P0, "Lotus Bloom", Zone::Hand, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    suspend(&mut r, id);
    last_upkeep(&mut r, id);
    returns::resolve(&mut r, id);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("suspend".into())).unwrap();
    for accept in [false, true] {
        t.install(r.state().clone());
        let view = returns::compare(t);
        assert_eq!(
            view["question"],
            json!({"type":"CastWithoutPaying","card":{"object_id":id,"name":"Lotus Bloom"}})
        );
        t.reconnect(P0);
        assert_eq!(returns::compare(t), view);
        let input = exact_choice(&t.state(), P0, &GameAction::DecideOptionalEffect { accept });
        assert!(!t.submit(P1, input.clone()));
        assert!(t.submit(P0, input.clone()));
        assert!(returns::compare(t).is_null());
        assert_eq!(
            t.state().objects[&id].zone,
            if accept { Zone::Stack } else { Zone::Exile }
        );
        assert!(!t.submit(P0, input));
        assert!(matches!(t.state().waiting_for, WaitingFor::Priority { .. }));
    }
}
