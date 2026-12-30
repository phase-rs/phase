use engine::analysis::resource::loop_states_equal_modulo_resources;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AbilityResolutionKey, CastPaymentMode, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{
    ResolvedLedgerEdit, ResolvedRulesCommand, ResolvedTurnTally,
};

fn board() -> (GameScenario, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let blink = s.add_spell_to_hand_from_oracle(
        P0, "Cloudshift", true,
        "Exile target creature you control, then return that card to the battlefield under your control.",
    ).id();
    (s, blink)
}

fn blink(r: &mut GameRunner, spell: ObjectId, id: ObjectId) {
    let old = r.state().objects[&id].incarnation;
    r.cast(spell).target_object(id).commit();
    r.pass_both_players();
    assert_ne!(r.state().objects[&id].incarnation, old);
    assert!(r.state().battlefield.contains(&id));
}

fn wilds(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_land_from_oracle(
        player, "Evolving Wilds",
        "{T}, Sacrifice this land: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.",
    ).id()
}

fn omnath(s: &mut GameScenario) -> (ObjectId, [ObjectId; 3]) {
    let id = s.add_creature_from_oracle(
        P0, "Omnath, Locus of Creation", 4, 4,
        "When Omnath enters, draw a card.\nLandfall — Whenever a land you control enters, you gain 4 life if this is the first time this ability has resolved this turn. If it's the second time, add {R}{G}{W}{U}. If it's the third time, Omnath deals 4 damage to each opponent and each planeswalker you don't control.",
    ).id();
    let lands = std::array::from_fn(|_| wilds(s, P0));
    for _ in 0..6 {
        s.add_land_to_library_top(P0, "Island")
            .with_subtypes(vec!["Island"])
            .as_basic();
    }
    (id, lands)
}

fn activate(r: &mut GameRunner, id: ObjectId) {
    let index = r.state().stack.len();
    r.act(GameAction::ActivateAbility {
        source_id: id,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert_eq!(r.state().stack[index].source_id, id);
}

fn fetch(r: &mut GameRunner, id: ObjectId, source: ObjectId) {
    let n = r.state().stack.len();
    activate(r, id);
    r.pass_both_players();
    let WaitingFor::SearchChoice { cards, .. } = &r.state().waiting_for else {
        panic!("{:?}", r.state().waiting_for)
    };
    r.act(GameAction::SelectCards {
        cards: vec![cards[0]],
    })
    .unwrap();
    assert_eq!(r.state().stack.len(), n + 1);
    assert_eq!(r.state().stack.back().unwrap().source_id, source);
}

fn first(r: &mut GameRunner, life: i32) {
    r.pass_both_players();
    assert_eq!(r.life(P0), life);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

fn draw(r: &mut GameRunner, id: ObjectId) {
    assert_eq!(r.state().stack.back().unwrap().source_id, id);
    let n = r.state().players[0].hand.len();
    r.pass_both_players();
    assert_eq!(r.state().players[0].hand.len(), n + 1);
}

// CR 400.7: the returned permanent starts a fresh count.
#[test]
fn omnath_blink() {
    let (mut s, spell) = board();
    let (id, [a, b, _]) = omnath(&mut s);
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    blink(&mut r, spell, id);
    draw(&mut r, id);
    fetch(&mut r, b, id);
    first(&mut r, 28);
    settled(&r);
}

fn pending() -> (GameRunner, ObjectId, ObjectId) {
    let (mut s, spell) = board();
    let (id, [a, b, c]) = omnath(&mut s);
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    fetch(&mut r, b, id);
    blink(&mut r, spell, id);
    draw(&mut r, id);
    assert_eq!(r.state().stack.len(), 1);
    (r, id, c)
}

// CR 113.7a: the pending trigger still belongs to the old permanent.
#[test]
fn omnath_pending() {
    let (mut r, id, c) = pending();
    fetch(&mut r, c, id);
    first(&mut r, 28);
    mana(&mut r, P0);
}

fn ashling(s: &mut GameScenario) -> ObjectId {
    let id = s.add_creature_from_oracle(
        P0, "Ashling the Pilgrim", 1, 1,
        "{1}{R}: Put a +1/+1 counter on Ashling. If this is the third time this ability has resolved this turn, remove all +1/+1 counters from Ashling, and it deals that much damage to each creature and each player.",
    ).id();
    s.with_mana_pool(P0, vec![ManaUnit::new(ManaType::Red, id, false, vec![]); 6]);
    id
}

#[test]
fn ashling_blink() {
    let (mut s, spell) = board();
    let id = ashling(&mut s);
    let mut r = s.build();
    for n in 1..=2 {
        assert_eq!(
            r.activate(id, 0)
                .resolve()
                .counters(id, CounterType::Plus1Plus1),
            n
        );
    }
    blink(&mut r, spell, id);
    assert_eq!(
        r.activate(id, 0)
            .resolve()
            .counters(id, CounterType::Plus1Plus1),
        1
    );
    assert_eq!((r.life(P0), r.life(P1)), (20, 20));
    settled(&r);
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

fn mana(r: &mut GameRunner, player: PlayerId) {
    r.pass_both_players();
    let pool = &r.state().players[usize::from(player.0)].mana_pool;
    assert_eq!(pool.total(), 4);
    for color in [
        ManaType::Red,
        ManaType::Green,
        ManaType::White,
        ManaType::Blue,
    ] {
        assert_eq!(pool.count_color(color), 1);
    }
    settled(r);
}

#[test]
fn uninterrupted_landfalls() {
    let (mut s, _) = board();
    let (id, [a, b, _]) = omnath(&mut s);
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    fetch(&mut r, b, id);
    mana(&mut r, P0);
}

// CR 603.3a: the next trigger has a new controller and the same source.
#[test]
fn control_change() {
    let (mut s, _) = board();
    let (id, [a, ..]) = omnath(&mut s);
    let steal = s.add_spell_to_hand_from_oracle(
        P1, "Ray of Command", true,
        "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.",
    ).id();
    let b = wilds(&mut s, P1);
    s.add_land_to_library_top(P1, "Island")
        .with_subtypes(vec!["Island"])
        .as_basic();
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    r.act(GameAction::PassPriority).unwrap();
    r.cast(steal).target_object(id).resolve();
    assert_eq!(r.state().objects[&id].controller, P1);
    r.act(GameAction::PassPriority).unwrap();
    fetch(&mut r, b, id);
    mana(&mut r, P1);
}

// CR 701.6a: a countered ability never resolves.
#[test]
fn countered_landfall() {
    let (mut s, _) = board();
    let (id, [a, b, _]) = omnath(&mut s);
    let stifle = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Stifle",
            true,
            "Counter target activated or triggered ability. (Mana abilities can't be targeted.)",
        )
        .id();
    let mut r = s.build();
    fetch(&mut r, a, id);
    let trigger = r.state().stack[0].id;
    r.cast(stifle).target_object(trigger).resolve();
    settled(&r);
    assert_eq!(r.life(P0), 20);
    fetch(&mut r, b, id);
    first(&mut r, 24);
    settled(&r);
}

// CR 614.8: regeneration replaces destruction.
#[test]
fn regeneration_preserves_count() {
    let (mut s, _) = board();
    let (id, [a, b, _]) = omnath(&mut s);
    let shield = s.add_spell_to_hand_from_oracle(
        P0, "Regenerate", true,
        "Regenerate target creature. (The next time that creature would be destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)",
    ).id();
    let kill = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    r.cast(shield).target_object(id).resolve();
    assert!(r.cast(kill).target_object(id).resolve().is_tapped(id));
    fetch(&mut r, b, id);
    mana(&mut r, P0);
}

// CR 732.2a: a loop sample keeps the count while a later landfall can still read it.
#[test]
fn loop_samples_keep_a_readable_count() {
    let (mut s, _) = board();
    let (id, [a, ..]) = omnath(&mut s);
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    let sample = |count| {
        let mut state = r.state().clone();
        assert_eq!(state.ability_resolutions_this_turn.len(), 1);
        for (_, n) in state.ability_resolutions_this_turn.iter_mut() {
            *n = count;
        }
        state
    };
    assert!(!loop_states_equal_modulo_resources(&sample(1), &sample(2)));
    assert!(!loop_states_equal_modulo_resources(&sample(3), &sample(4)));
    assert!(loop_states_equal_modulo_resources(&sample(4), &sample(5)));
}

// CR 611.3b: the abilities return, with their counts, when Dress Down leaves.
#[test]
fn loop_samples_keep_a_hidden_abilitys_count() {
    let (mut s, _) = board();
    let (omnath, [a, ..]) = omnath(&mut s);
    let ashling = ashling(&mut s);
    let dress_down = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Dress Down",
            false,
            "Flash\nWhen this enchantment enters, draw a card.\nCreatures lose all abilities.\nAt the beginning of the end step, sacrifice this enchantment.",
        )
        .as_enchantment()
        .id();
    let mut r = s.build();
    fetch(&mut r, a, omnath);
    r.pass_both_players();
    assert_eq!(r.life(P0), 24);
    activate(&mut r, ashling);
    r.pass_both_players();
    r.cast(dress_down).resolve();
    r.advance_until_stack_empty();
    for (source, hidden) in [
        (
            omnath,
            r.state().objects[&omnath].trigger_definitions.is_empty(),
        ),
        (ashling, r.state().objects[&ashling].abilities.is_empty()),
    ] {
        assert!(hidden);
        let sample = |count| {
            let mut state = r.state().clone();
            let row = state
                .ability_resolutions_this_turn
                .iter_mut()
                .find(|(key, _)| match key {
                    AbilityResolutionKey::Activated(key) => key.source == source,
                    AbilityResolutionKey::Indexed { source: id, .. } => *id == source,
                });
            *row.unwrap().1 = count;
            state
        };
        assert!(!loop_states_equal_modulo_resources(&sample(1), &sample(2)));
        assert!(loop_states_equal_modulo_resources(&sample(4), &sample(5)));
    }
}

// Omnath's second landfall waits on the stack after Murder.
fn murdered_landfall() -> (GameRunner, ObjectId) {
    let (mut s, _) = board();
    let (id, [a, b, _]) = omnath(&mut s);
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut r = s.build();
    fetch(&mut r, a, id);
    first(&mut r, 24);
    fetch(&mut r, b, id);
    r.cast(murder).target_object(id).commit();
    r.pass_both_players();
    assert!(r.state().players[0].graveyard.contains(&id));
    assert_eq!(r.state().stack.back().unwrap().source_id, id);
    assert_eq!(departed_counts(&r, id), [1]);
    (r, id)
}

fn source_of(key: &AbilityResolutionKey) -> ObjectId {
    match key {
        AbilityResolutionKey::Activated(key) => key.source,
        AbilityResolutionKey::Indexed { source, .. } => *source,
    }
}

fn departed_counts(r: &GameRunner, id: ObjectId) -> Vec<u32> {
    let rows = r.state().departed_ability_resolutions_this_turn.iter();
    rows.filter(|((key, _), _)| source_of(key) == id)
        .map(|(_, count)| *count)
        .collect()
}

fn live_counts(r: &GameRunner, id: ObjectId) -> Vec<u32> {
    let rows = r.state().ability_resolutions_this_turn.iter();
    rows.filter(|(key, _)| source_of(key) == id)
        .map(|(_, count)| *count)
        .collect()
}

// `r` with the only departed count of `id` set to `count`.
fn with_departed_count(r: &GameRunner, id: ObjectId, count: u32) -> GameState {
    assert_eq!(departed_counts(r, id).len(), 1);
    let mut state = r.state().clone();
    for ((key, _), row) in state.departed_ability_resolutions_this_turn.iter_mut() {
        if source_of(key) == id {
            *row = count;
        }
    }
    state
}

// CR 113.7a: the second landfall still resolves after Murder.
#[test]
fn pending_landfall_in_a_wire_36_save() {
    let (r, id) = murdered_landfall();
    let mut r = restore_wire_36(&r);
    assert_eq!(r.state().stack.back().unwrap().source_id, id);
    mana(&mut r, P0);
    assert_eq!(r.life(P0), 24);
}

// Omnath's largest ordinal is the third resolution.
#[test]
fn loop_samples_keep_a_dead_omnaths_count() {
    let (r, id) = murdered_landfall();
    let sample = |count| with_departed_count(&r, id, count);
    let equal = |a, b| loop_states_equal_modulo_resources(&sample(a), &sample(b));
    assert!(!equal(2, 3));
    assert!(!equal(3, 4));
    assert!(equal(4, 5));
}

// This build's save, rewritten to version 36: one shared count per ability.
fn restore_wire_36(r: &GameRunner) -> GameRunner {
    let mut state = r.state().clone();
    for ((key, _), count) in std::mem::take(&mut state.departed_ability_resolutions_this_turn) {
        state.ability_resolutions_this_turn.insert(key, count);
    }
    let live = state.ability_resolutions_this_turn.clone();
    let mut wire = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
    wire["state"]["resolution_state_version"] = 36.into();
    assert!(wire["state"]
        .get("departed_ability_resolutions_this_turn")
        .is_none());
    let state = serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .into_game_state()
        .unwrap();
    assert_eq!(state.ability_resolutions_this_turn, live);
    GameRunner::from_state(state)
}

fn answer_rings(r: &mut GameRunner, rings: ObjectId, accept: bool) {
    assert_eq!(r.state().stack.back().unwrap().source_id, rings);
    r.pass_both_players();
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice {
        player: P0, source_id, ..
    } if source_id == rings),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

fn pending_rings() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let rings = s.add_artifact_from_oracle(P0, "Rings of Brighthearth",
        "Whenever you activate an ability, if it isn't a mana ability, you may pay {2}. If you do, copy that ability. You may choose new targets for the copy.").id();
    let igniter = s.add_creature_from_oracle(P0, "Inner-Flame Igniter", 2, 2,
        "{2}{R}: Creatures you control get +1/+0 until end of turn. If this is the third time this ability has resolved this turn, creatures you control gain first strike until end of turn.").id();
    let bears = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let stifle = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Stifle",
            true,
            "Counter target activated or triggered ability. (Mana abilities can't be targeted.)",
        )
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, igniter, false, vec![]); 11],
    );
    let mut r = s.build();
    for _ in 0..2 {
        activate(&mut r, igniter);
        answer_rings(&mut r, rings, false);
        r.pass_both_players();
        settled(&r);
    }
    activate(&mut r, igniter);
    assert_eq!(r.state().stack.len(), 2);
    let activation = r.state().stack[0].id;
    r.cast(stifle).target_object(activation).commit();
    r.pass_both_players();
    assert!(r
        .state()
        .departed_activated_abilities
        .contains_key(&activation));
    r.cast(murder).target_object(igniter).commit();
    r.pass_both_players();
    assert!(r.state().players[0].graveyard.contains(&igniter));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, rings);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    assert_eq!(departed_counts(&r, igniter), [2]);
    assert!(!r.state().objects[&bears].has_keyword(&Keyword::FirstStrike));
    (r, rings, igniter, bears)
}

// CR 707.10b: the copy counts as the same ability, never as the live tally's.
#[test]
fn rings_copy_is_the_third_resolution() {
    let (r, rings, igniter, bears) = pending_rings();
    assert!(live_counts(&r, igniter).is_empty());
    copy_is_the_third(r, rings, igniter, bears);
}

#[test]
fn rings_wire_36_copy_is_the_third_resolution() {
    let (r, rings, igniter, bears) = pending_rings();
    copy_is_the_third(restore_wire_36(&r), rings, igniter, bears);
}

fn copy_is_the_third(mut r: GameRunner, rings: ObjectId, igniter: ObjectId, bears: ObjectId) {
    let live = live_counts(&r, igniter);
    assert_eq!(departed_counts(&r, igniter), [2]);
    answer_rings(&mut r, rings, true);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, igniter);
    r.pass_both_players();
    settled(&r);
    assert!(r.state().objects[&bears].has_keyword(&Keyword::FirstStrike));
    assert_eq!(departed_counts(&r, igniter), [3]);
    assert_eq!(live_counts(&r, igniter), live);
}

#[test]
fn rings_loop_keeps_only_referenced_counts() {
    let (mut r, rings, igniter, _) = pending_rings();
    let sample = |r: &GameRunner, count| with_departed_count(r, igniter, count);
    assert!(!loop_states_equal_modulo_resources(
        &sample(&r, 1),
        &sample(&r, 2)
    ));
    assert!(loop_states_equal_modulo_resources(
        &sample(&r, 4),
        &sample(&r, 5)
    ));
    answer_rings(&mut r, rings, false);
    settled(&r);
    assert!(!r.state().departed_activated_abilities.is_empty());
    assert!(loop_states_equal_modulo_resources(
        &sample(&r, 1),
        &sample(&r, 2)
    ));
}

// CR 400.7: the returned permanent's first resolution does not count for the old one.
#[test]
fn current_pending_landfall_starts_at_zero() {
    let (mut s, spell) = board();
    let (id, [a, b, _]) = omnath(&mut s);
    let mut r = s.build();
    fetch(&mut r, a, id);
    blink(&mut r, spell, id);
    draw(&mut r, id);
    fetch(&mut r, b, id);
    first(&mut r, 24);
    let mut r = restore(&r);
    assert_eq!(r.state().stack.back().unwrap().source_id, id);
    first(&mut r, 28);
    settled(&r);
}

fn restore(r: &GameRunner) -> GameRunner {
    let wire = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    assert_eq!(
        wire["state"]
            .get("departed_ability_resolutions_this_turn")
            .is_none(),
        r.state().departed_ability_resolutions_this_turn.is_empty()
    );
    let state = serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .into_game_state()
        .unwrap();
    assert_eq!(
        state.departed_ability_resolutions_this_turn,
        r.state().departed_ability_resolutions_this_turn
    );
    assert_eq!(
        state.ability_resolutions_this_turn,
        r.state().ability_resolutions_this_turn
    );
    GameRunner::from_state(state)
}

#[test]
fn pending_save_and_restore() {
    let (mut r, id, c) = pending();
    let rows = &r.state().departed_ability_resolutions_this_turn;
    assert!(rows.iter().any(|((key, _), count)| {
        matches!(key, AbilityResolutionKey::Indexed { source, .. } if *source == id) && *count == 1
    }));
    fetch(&mut r, c, id);
    first(&mut r, 28);
    assert_eq!(
        r.state().ability_resolutions_this_turn.len(),
        2,
        "the returned Omnath's draw and landfall"
    );
    let mut r = restore(&r);
    mana(&mut r, P0);
}

#[test]
fn ashling_pending() {
    let (mut s, spell) = board();
    let id = ashling(&mut s);
    let mut r = s.build();
    assert_eq!(
        r.activate(id, 0)
            .resolve()
            .counters(id, CounterType::Plus1Plus1),
        1
    );
    assert!(r.state().departed_ability_resolutions_this_turn.is_empty());
    let mut r = restore(&r);
    activate(&mut r, id);
    blink(&mut r, spell, id);
    assert_eq!(r.state().stack.len(), 1);
    let mut r = restore(&r);
    activate(&mut r, id);
    r.pass_both_players();
    assert_eq!(r.state().stack.len(), 1);
    r.pass_both_players();
    settled(&r);
    assert_eq!(departed_counts(&r, id), [2]);
    assert_eq!(live_counts(&r, id), [1]);
}

#[test]
fn departed_replay() {
    let (mut r, _, _) = pending();
    let mut pre = r.state().clone();
    mana(&mut r, P0);
    let post = restore(&r);
    let edit = post
        .state()
        .resolved_rules_journal
        .entries_since(pre.resolved_rules_journal.entries().len())
        .iter()
        .find_map(|entry| {
            let ResolvedRulesCommand::LedgerEdit(cmd) = entry.command.as_ref()? else {
                return None;
            };
            matches!(
                cmd.edit,
                ResolvedLedgerEdit::TurnTally {
                    tally: ResolvedTurnTally::AbilityResolved {
                        departed_incarnation: Some(_),
                        ..
                    },
                    ..
                }
            )
            .then_some(cmd.clone())
        })
        .unwrap();
    assert_ne!(
        pre.departed_ability_resolutions_this_turn,
        r.state().departed_ability_resolutions_this_turn
    );
    engine::game::ledger::apply_resolved_ledger_edit(&mut pre, &edit).unwrap();
    assert_eq!(
        pre.departed_ability_resolutions_this_turn,
        r.state().departed_ability_resolutions_this_turn
    );
    assert_eq!(
        pre.ability_resolutions_this_turn,
        r.state().ability_resolutions_this_turn
    );
}

#[test]
fn departed_visibility_and_cleanup() {
    let (mut r, _, _) = pending();
    mana(&mut r, P0);
    assert!(!r.state().departed_ability_resolutions_this_turn.is_empty());
    for player in [P0, P1] {
        let view = engine::game::visibility::filter_state_for_viewer(r.state(), player);
        assert!(view.departed_ability_resolutions_this_turn.is_empty());
    }
    r.advance_to_phase(Phase::Upkeep);
    assert_eq!(r.state().active_player, P1);
    assert!(r.state().departed_ability_resolutions_this_turn.is_empty());
}
