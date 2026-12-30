use crate::support::shared_card_db;
use engine::ai_support::visible_land_play_prohibition;
use engine::game::{
    derived::continuously_revealed_cards as shown,
    game_object::PhaseOutCause,
    layers::evaluate_layers,
    phasing::phase_out_object,
    scenario::{GameRunner, GameScenario, P0, P1},
    scenario_db::GameScenarioDbExt,
    static_abilities::player_has_static_other,
};
use engine::types::{
    ability::{AbilityKind, Effect},
    game_state::{GameState, WaitingFor},
    identifiers::ObjectId,
    phase::Phase,
    player::PlayerId,
    statics::StaticMode,
    zones::Zone::{self, *},
};

const MINER: &str = "Pardic Miner";

fn board<const N: usize>(cards: [(PlayerId, &str, Zone); N]) -> (GameRunner, [ObjectId; N]) {
    let mut s = GameScenario::new_n_player(2, 42);
    s.at_phase(Phase::PreCombatMain);
    let ids = cards.map(|(p, n, z)| s.add_real_card(p, n, z, shared_card_db().unwrap()));
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    let st = r.state();
    assert!(st.stack.is_empty() && matches!(st.waiting_for, WaitingFor::Priority { player: P0 }));
    for (id, (p, _, z)) in ids.into_iter().zip(cards) {
        let o = &st.objects[&id];
        assert_eq!((o.owner, o.zone), (p, z));
    }
    (r, ids)
}

#[test]
fn live_permanents() {
    use engine::game::functioning_abilities::active_static_definitions;
    let read =
        |st: &GameState, ids: &[ObjectId]| visible_land_play_prohibition(st, P0, ids, &mut 1024);
    let ban = StaticMode::Other("CantPlayLand".into());
    let (r, [id]) = board([(P1, "Limited Resources", Battlefield)]);
    let st = r.state();
    let o = &st.objects[&id];
    assert_eq!(o.static_definitions[0].mode, ban);
    assert!(!active_static_definitions(st, o).any(|d| d.mode == ban));
    assert!(!player_has_static_other(st, P0, "CantPlayLand"));
    assert_eq!(read(st, &[]), Some(true));

    let (r, [id]) = board([(P1, "Hithlain Rope", Battlefield)]);
    let o = &r.state().objects[&id];
    let other = StaticMode::Other("CantBeSacrificed".into());
    assert_eq!(o.static_definitions[0].mode, other);
    assert_eq!(o.abilities.len(), 2);
    assert!(o.abilities.iter().all(|a| a.kind == AbilityKind::Activated));
    assert_eq!(read(r.state(), &[]), Some(false));

    let (mut r, [id]) = board([(P1, MINER, Battlefield)]);
    let st = r.state();
    let ability = &st.objects[&id].abilities[0];
    assert_eq!(ability.kind, AbilityKind::Activated);
    assert!(
        matches!(ability.effect.as_ref(), Effect::GenericEffect { static_abilities, .. }
        if matches!(static_abilities.as_slice(), [d] if d.mode == ban))
    );
    // One id, one slot, the activation and its granted static.
    for (mut left, want) in [(3, None), (4, Some(true))] {
        assert_eq!(visible_land_play_prohibition(st, P0, &[], &mut left), want);
        assert_eq!(left, 0);
    }
    // CR 702.26b: the phased-out source remains but cannot affect play.
    phase_out_object(r.state_mut(), id, PhaseOutCause::Directly, &mut vec![]);
    let st = r.state();
    assert!(st.battlefield.contains(&id) && st.objects[&id].is_phased_out());
    assert_eq!(st.objects[&id].abilities[0].kind, AbilityKind::Activated);
    assert_eq!(read(st, &[]), Some(false));

    let (r, [elf, jockey]) = board(["Llanowar Elves", "Rock Jockey"].map(|n| (P0, n, Hand)));
    assert_eq!(read(r.state(), &[elf]), Some(false));
    assert_eq!(read(r.state(), &[elf, jockey]), Some(true));

    let wound = "Turf Wound";
    for (controller, owner, hit) in [(P0, P1, true), (P1, P0, false)] {
        let (r, [_, id]) = board([(controller, "Telepathy", Battlefield), (owner, wound, Hand)]);
        assert_eq!(shown(r.state()), [id].into());
        assert_eq!(read(r.state(), &[]), Some(hit));
    }
    let (r, _) = board([(P1, wound, Hand)]);
    assert!(shown(r.state()).is_empty());
    assert_eq!(read(r.state(), &[]), Some(false));

    let (mut r, [_, _, id, spell]) = board([
        (P0, "Plains", Battlefield),
        (P0, "Plains", Battlefield),
        (P0, MINER, Library),
        (P0, "Soul Summons", Hand),
    ]);
    assert_eq!(r.state().players[0].library.front(), Some(&id));
    r.cast(spell).resolve();
    let st = r.state();
    assert!(st.stack.is_empty() && matches!(st.waiting_for, WaitingFor::Priority { player: P0 }));
    // CR 701.40a: manifest removes the printed activation.
    let o = &st.objects[&id];
    assert!(o.zone == Battlefield && o.face_down);
    assert!(o.abilities.is_empty() && o.static_definitions.is_empty());
    assert_eq!(read(st, &[]), Some(false));
}
