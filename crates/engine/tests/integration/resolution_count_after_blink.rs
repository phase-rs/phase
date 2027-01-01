use engine::analysis::resource::loop_states_equal_modulo_resources;
use engine::database::card_db::CardDatabase;
use engine::game::effects::attach::attach_to;
use engine::game::layers::flush_layers;
use engine::game::restrictions::ability_resolution_key;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityUseTally, TargetRef};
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
use engine::types::zones::Zone;
use serde_json::Value;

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
    let before = r.state().players[0].mana_pool.clone();
    r.pass_both_players();
    assert_eq!(r.life(P0), life);
    assert_eq!(r.state().players[0].mana_pool, before);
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

const ASHLING: &str = "{1}{R}: Put a +1/+1 counter on Ashling. If this is the third time this ability has resolved this turn, remove all +1/+1 counters from Ashling, and it deals that much damage to each creature and each player.";

fn ashling(s: &mut GameScenario) -> ObjectId {
    let id = s
        .add_creature_from_oracle(P0, "Ashling the Pilgrim", 1, 1, ASHLING)
        .id();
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
    let before = r.state().players[usize::from(player.0)].mana_pool.clone();
    r.pass_both_players();
    let pool = &r.state().players[usize::from(player.0)].mana_pool;
    assert_eq!(pool.total(), before.total() + 4);
    for color in [
        ManaType::Red,
        ManaType::Green,
        ManaType::White,
        ManaType::Blue,
    ] {
        assert_eq!(pool.count_color(color), before.count_color(color) + 1);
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

fn dress_down(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_hand_from_oracle(
            P0,
            "Dress Down",
            false,
            "Flash\nWhen this enchantment enters, draw a card.\nCreatures lose all abilities.\nAt the beginning of the end step, sacrifice this enchantment.",
        )
        .as_enchantment()
        .id()
}

// CR 611.3b: the abilities return, with their counts, when Dress Down leaves.
#[test]
fn loop_samples_keep_a_hidden_abilitys_count() {
    let (mut s, _) = board();
    let (omnath, [a, ..]) = omnath(&mut s);
    let ashling = ashling(&mut s);
    let dress_down = dress_down(&mut s);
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

// CR 113.2c + CR 611.3b: each grant resumes its own count after Dress Down.
#[test]
fn loop_samples_keep_hidden_grants_counts_apart() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ooze = s.add_creature_from_oracle(
        P0, "Necrotic Ooze", 4, 3,
        "As long as this creature is on the battlefield, it has all activated abilities of all creature cards in all graveyards.",
    ).id();
    let [a, b] = [P0, P1].map(|owner| {
        s.add_creature_to_graveyard(owner, "Ashling the Pilgrim", 1, 1)
            .as_legendary()
            .from_oracle_text(ASHLING)
            .id()
    });
    let dress_down = dress_down(&mut s);
    let disenchant = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .id();
    s.add_land_to_library_top(P0, "Island").as_basic();
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ooze, false, vec![]); 6],
    );
    let mut initial = s.build();
    initial.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(initial.state_mut());

    let resolve = |r: &mut GameRunner, provider| {
        let slot = r.state().objects[&ooze]
            .abilities
            .iter()
            .position(|def| {
                def.granting_object
                    .is_some_and(|id| id.object_id == provider)
            })
            .expect("Ooze has this Ashling's ability");
        let counters = r
            .activate(ooze, slot)
            .resolve()
            .counters(ooze, CounterType::Plus1Plus1);
        settled(r);
        counters
    };
    let history = |first| {
        let mut r = GameRunner::from_state(initial.state().clone());
        assert_eq!(resolve(&mut r, first), 1);
        assert_eq!(resolve(&mut r, a), 2);
        r.cast(dress_down).resolve();
        r.advance_until_stack_empty();
        settled(&r);
        assert!(r.state().objects[&ooze].abilities.is_empty());
        r
    };
    let aa = history(a);
    let ba = history(b);
    assert!(!loop_states_equal_modulo_resources(aa.state(), ba.state()));
    let mut sample = aa.state().clone();
    sample.ability_resolutions_this_turn = ba.state().ability_resolutions_this_turn.clone();
    assert!(!loop_states_equal_modulo_resources(aa.state(), &sample));

    for (mut r, life) in [(aa, 17), (ba, 20)] {
        r.cast(disenchant).target_object(dress_down).resolve();
        settled(&r);
        assert_eq!((r.life(P0), r.life(P1)), (20, 20));
        resolve(&mut r, a);
        assert_eq!((r.life(P0), r.life(P1)), (life, life));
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

const ONE_LANDFALL: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/omnath_one_landfall.json.gz");
const BLINKED: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/omnath_blinked_after_landfall.json.gz");
const STIFLED: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/omnath_stifled_then_blinked.json.gz");
const RINGS: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_154_0/rings_copy_of_departed_igniter_waiting.json.gz"
);

fn wire_36(gz: &[u8]) -> Value {
    released_wire(gz, 36)
}

fn released_wire(gz: &[u8], version: u64) -> Value {
    let wire: Value = serde_json::from_reader(flate2::read::GzDecoder::new(gz)).unwrap();
    assert_eq!(wire["state"]["resolution_state_version"], version);
    wire
}

fn load_legacy(wire: Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(wire)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| format!("{error:?}"))
}

fn resume(wire: Value) -> GameRunner {
    let mut state = load_legacy(wire).unwrap();
    let db = engine::database::card_db::CardDatabase::from_integration_fixture_cached().unwrap();
    engine::game::rehydrate_game_from_card_db(&mut state, &db);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    GameRunner::from_state(state)
}

fn named(r: &GameRunner, name: &str, zone: Zone) -> ObjectId {
    r.state()
        .objects
        .iter()
        .find_map(|(id, obj)| (obj.name == name && obj.zone == zone).then_some(*id))
        .unwrap_or_else(|| panic!("missing {name} in {zone:?}"))
}

fn next_landfall(r: &mut GameRunner, id: ObjectId) {
    let land = named(r, "Evolving Wilds", Zone::Battlefield);
    fetch(r, land, id);
}

// CR 400.7: only the draw belongs to the returned Omnath.
#[test]
fn released_blink_starts_a_fresh_landfall_count() {
    let mut r = resume(wire_36(BLINKED));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    assert_eq!(departed_counts(&r, id), [1]);
    assert_eq!(live_counts(&r, id), [1]);
    next_landfall(&mut r, id);
    let key = engine::game::restrictions::ability_resolution_key(
        r.state().stack.back().unwrap().ability().unwrap(),
    )
    .unwrap();
    assert!(!r.state().ability_resolutions_this_turn.contains_key(&key));
    first(&mut r, 28);
    settled(&r);
}

// CR 400.7: one landfall resolved on each side of the blink.
#[test]
fn released_blink_splits_two_landfalls() {
    let mut r = resume(wire_36(include_bytes!(
        "../fixtures/legacy_saves/v0_154_0/omnath_landfall_each_side_of_blink.json.gz"
    )));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    assert_eq!(departed_counts(&r, id), [1]);
    next_landfall(&mut r, id);
    mana(&mut r, P0);
    assert_eq!(r.life(P1), 20);
}

#[test]
fn released_uninterrupted_landfalls() {
    let mut r = resume(wire_36(ONE_LANDFALL));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    next_landfall(&mut r, id);
    mana(&mut r, P0);
}

// CR 113.7a + CR 400.7: the waiting landfall resolves for the dead Omnath.
#[test]
fn pending_landfall_in_a_wire_36_save() {
    let mut r = resume(wire_36(include_bytes!(
        "../fixtures/legacy_saves/v0_154_0/omnath_murdered_with_landfall_waiting.json.gz"
    )));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Graveyard);
    assert_eq!(r.state().stack.back().unwrap().source_id, id);
    assert!(live_counts(&r, id).is_empty());
    assert_eq!(departed_counts(&r, id), [1]);
    mana(&mut r, P0);
    assert_eq!(r.life(P0), 24);
    let reanimate = named(&r, "Reanimate", Zone::Hand);
    r.cast(reanimate).target_object(id).commit();
    r.pass_both_players();
    assert!(r.state().battlefield.contains(&id));
    draw(&mut r, id);
    let life = r.life(P0);
    next_landfall(&mut r, id);
    first(&mut r, life + 4);
    settled(&r);
}

fn assert_shared_count_refused(wire: Value) {
    let error = load_legacy(wire).expect_err("incomplete resolution history");
    assert!(
        error.contains("RESTORE_INCOMPATIBLE_SHARED_RESOLUTION_COUNT:"),
        "{error}"
    );
}

// CR 701.6a: the countered landfall contributes to neither count.
#[test]
fn released_stifled_landfall_leaves_one_resolution_each_side_of_blink() {
    let r = resume(wire_36(STIFLED));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    assert_eq!(departed_counts(&r, id), [1]);
    assert_eq!(live_counts(&r, id), [1, 1]); // Draw and landfall.
}

fn assert_departed_activation(r: &GameRunner, id: ObjectId) {
    assert_eq!(departed_counts(r, id), [1]);
    assert!(r
        .state()
        .departed_ability_resolutions_this_turn
        .keys()
        .any(|(key, _)| matches!(key, AbilityResolutionKey::Activated(k) if k.source == id)));
}

// CR 701.6a: only Longbow resolved in the shared slot.
#[test]
fn released_shared_slot_credits_only_the_departed_activation() {
    let original = include_bytes!("../fixtures/legacy_saves/v0_152_0/omnath_longbow_slot_shared_with_stifled_landfall.json.gz");
    let resaved = include_bytes!(
        "../fixtures/legacy_saves/v0_154_0/omnath_longbow_slot_resaved_from_v0_152_0.json.gz"
    );
    for wire in [released_wire(original, 31), wire_36(resaved)] {
        let mut r = resume(wire);
        let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
        assert_departed_activation(&r, id);
        next_landfall(&mut r, id);
        first(&mut r, 24);
        settled(&r);
    }
}

// CR 400.7: the activation belongs to the departed Omnath.
#[test]
fn released_activation_and_landfall_keep_separate_counts() {
    let mut r = resume(wire_36(include_bytes!(
        "../fixtures/legacy_saves/v0_154_0/omnath_longbow_resolved_then_blinked_landfall.json.gz"
    )));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    settled(&r);
    assert_eq!(r.life(P0), 24);
    assert_departed_activation(&r, id);
    next_landfall(&mut r, id);
    mana(&mut r, P0);
}

// CR 605.4a: the stackless mana trigger shares the granted activation's slot.
#[test]
fn released_mana_trigger_does_not_count_as_an_activation() {
    let mut r = resume(wire_36(include_bytes!(
        "../fixtures/legacy_saves/v0_154_0/zhur_taa_ancient_igniter_and_mana_trigger.json.gz"
    )));
    let ancient = named(&r, "Zhur-Taa Ancient", Zone::Battlefield);
    let activations = r
        .state()
        .ability_resolutions_this_turn
        .iter()
        .filter(|(key, _)| matches!(key, AbilityResolutionKey::Activated(k) if k.source == ancient))
        .map(|(_, count)| *count)
        .collect::<Vec<_>>();
    assert_eq!(activations, [1]);
    for first_strike in [false, true] {
        activate(&mut r, ancient);
        r.pass_both_players();
        settled(&r);
        assert_eq!(
            r.state().objects[&ancient].has_keyword(&Keyword::FirstStrike),
            first_strike
        );
    }
}

fn with_gap(gz: &[u8]) -> Value {
    journal_gap(wire_36(gz))
}

fn journal_gap(mut wire: Value) -> Value {
    let next = &mut wire["state"]["resolved_rules_journal"]["next_command_ordinal"];
    *next = (next.as_u64().unwrap() + 1).into();
    wire
}

fn shared_save(r: &GameRunner) -> Value {
    let mut state = r.state().clone();
    for ((key, _), count) in std::mem::take(&mut state.departed_ability_resolutions_this_turn) {
        *state.ability_resolutions_this_turn.entry(key).or_default() += count;
    }
    let mut wire = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
    wire["state"]["resolution_state_version"] = 36.into();
    journal_gap(wire)
}

// CR 113.7a + CR 608.2c: the instructions after the discard still belong to the departed copy.
#[test]
fn parked_magecraft_reads_the_shared_count_without_a_resolving_entry() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ashling = s.add_creature_from_oracle(P1, "Ashling, Flame Dancer", 4, 4,
        "You don't lose unspent red mana as steps and phases end.\nMagecraft — Whenever you cast or copy an instant or sorcery spell, discard a card, then draw a card. If this is the second time this ability has resolved this turn, Ashling deals 2 damage to each opponent and each creature they control. If it's the third time, add {R}{R}{R}{R}.")
        .as_legendary().id();
    let clone = s
        .add_creature_to_hand_from_oracle(
            P0,
            "Clone",
            0,
            0,
            "You may have this creature enter as a copy of any creature on the battlefield.",
        )
        .id();
    let [first, second] = std::array::from_fn(|_| {
        s.add_spell_to_hand_from_oracle(P0, "Shock", true, "Shock deals 2 damage to any target.")
            .id()
    });
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let discard = s.add_real_card(P0, "Island", Zone::Hand, &db);
    let keep = s.add_real_card(P0, "Island", Zone::Hand, &db);
    for _ in 0..2 {
        s.add_real_card(P0, "Island", Zone::Library, &db);
    }
    let murder = s
        .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
        .id();
    let swamp = s.add_real_card(P1, "Swamp", Zone::Hand, &db);
    s.add_real_card(P1, "Swamp", Zone::Library, &db);
    let mut r = s.build();
    r.cast(clone)
        .replacement_choice(0)
        .accept_optional()
        .copy_target(ashling)
        .resolve();
    assert_eq!(r.state().objects[&clone].name, "Ashling, Flame Dancer");
    r.cast(first).target_player(P1).commit();
    r.pass_both_players();
    assert!(matches!(&r.state().waiting_for, WaitingFor::DiscardChoice {
        player: P0, count: 1, cards, ..
    } if cards.contains(&discard)));
    r.act(GameAction::SelectCards {
        cards: vec![discard],
    })
    .unwrap();
    assert_eq!(live_counts(&r, clone), [1]);
    r.pass_both_players();
    settled(&r);
    assert_eq!(r.life(P1), 18);

    r.cast(second).target_player(P1).commit();
    assert_eq!(r.state().stack.back().unwrap().source_id, clone);
    r.act(GameAction::PassPriority).unwrap();
    r.cast(murder).target_object(clone).commit();
    assert_eq!(r.state().stack.back().unwrap().source_id, ashling);
    r.pass_both_players();
    assert!(r.state().players[1].graveyard.contains(&swamp));
    assert_eq!(live_counts(&r, ashling), [1]);
    r.pass_both_players();
    assert!(r.state().players[0].graveyard.contains(&clone));
    assert_eq!(r.state().objects[&clone].name, "Clone");
    r.pass_both_players();
    assert!(matches!(&r.state().waiting_for, WaitingFor::DiscardChoice {
        player: P0, count: 1, cards, ..
    } if cards.len() == 2 && cards.contains(&keep)));
    assert_eq!(departed_counts(&r, clone), [2]);
    let chain = &r
        .state()
        .ability_continuation_at_top_or_parent()
        .unwrap()
        .pending
        .chain;
    assert_eq!(
        ability_resolution_key(chain),
        Some(AbilityResolutionKey::Indexed {
            source: clone,
            ability_index: 0,
        })
    );
    assert!(chain
        .sub_ability
        .as_ref()
        .unwrap()
        .condition
        .as_ref()
        .unwrap()
        .reads_ability_use_count(AbilityUseTally::Resolved));
    assert!(r.state().departed_triggered_abilities.is_empty());
    let mut wire = shared_save(&r);
    assert_eq!(
        wire["state"]["ability_resolutions_this_turn"][format!("{}_0", clone.0)],
        2
    );
    assert!(wire["state"]["resolving_stack_entry"].is_object());
    assert_shared_count_refused(wire.clone());
    // v0.1.30 saves name neither the resolving entry, its firing nor its report.
    for frame in wire["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .unwrap()
    {
        if let Some(pending) = frame["data"]["pending"].as_object_mut() {
            pending.remove("trigger_firing");
        }
    }
    wire["state"]
        .as_object_mut()
        .unwrap()
        .retain(|field, _| !field.starts_with("resolving_"));
    assert_shared_count_refused(wire);

    r.act(GameAction::SelectCards { cards: vec![keep] })
        .unwrap();
    assert_eq!(r.life(P1), 16);
    load_legacy(shared_save(&r)).expect("journal history alone is not a reader");
}

fn blink_longbow_host(mut s: GameScenario, spell: ObjectId) -> (GameRunner, ObjectId) {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let bow = s.add_real_card(P0, "Viridian Longbow", Zone::Battlefield, &db);
    let mut r = s.build();
    attach_to(r.state_mut(), bow, bears);
    flush_layers(r.state_mut());
    r.activate(bears, 0).target_player(P1).resolve();
    assert_eq!(r.life(P1), 19);
    blink(&mut r, spell, bears);
    settled(&r);
    assert_eq!(departed_counts(&r, bears), [1]);
    assert!(r.state().objects[&bears].abilities.is_empty());
    (r, bears)
}

// CR 400.7: the returned Bears no longer have the Longbow grant.
#[test]
fn an_unrelated_count_reader_does_not_block_a_blinked_longbow_host() {
    let (mut s, spell) = board();
    let igniter = s.add_creature_from_oracle(P0, "Inner-Flame Igniter", 2, 2,
        "{2}{R}: Creatures you control get +1/+0 until end of turn. If this is the third time this ability has resolved this turn, creatures you control gain first strike until end of turn.").id();
    let (r, bears) = blink_longbow_host(s, spell);
    assert!(
        r.state().objects[&igniter].abilities[0].reads_ability_use_count(AbilityUseTally::Resolved)
    );
    let restored = GameRunner::from_state(load_legacy(shared_save(&r)).unwrap());
    assert!(live_counts(&restored, bears).is_empty());
}

// CR 400.7: a slot written for the old Bears does not belong to the returned Bears.
#[test]
fn an_unrelated_landfall_does_not_block_a_legacy_longbow_slot() {
    let (mut s, spell) = board();
    omnath(&mut s);
    let (r, bears) = blink_longbow_host(s, spell);

    // v0.145.0 charged the activation to its slot instead of its announced identity.
    let mut wire = shared_save(&r);
    let counts = wire["state"]["ability_resolutions_this_turn"]
        .as_object_mut()
        .unwrap();
    let prefix = format!("{}#", bears.0);
    let key = counts
        .keys()
        .find(|key| key.starts_with(&prefix))
        .unwrap()
        .clone();
    let count = counts.remove(&key).unwrap();
    assert_eq!(count, 1);
    counts.insert(format!("{}_0", bears.0), count);
    let restored = GameRunner::from_state(load_legacy(wire).unwrap());
    assert!(live_counts(&restored, bears).is_empty());
}

// CR 611.3b: Dress Down hides the grant until it leaves.
#[test]
fn a_hidden_grant_can_read_the_shared_count() {
    let (mut s, spell) = board();
    let ooze = s.add_creature_from_oracle(P0, "Necrotic Ooze", 4, 3,
        "As long as this creature is on the battlefield, it has all activated abilities of all creature cards in all graveyards.").id();
    s.add_creature_to_graveyard(P1, "Ashling the Pilgrim", 1, 1)
        .as_legendary()
        .from_oracle_text(ASHLING);
    let dress = dress_down(&mut s);
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    s.add_real_card(P0, "Island", Zone::Library, &db);
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ooze, false, vec![]); 2],
    );
    let mut r = s.build();
    blink(&mut r, spell, ooze);
    assert_eq!(
        r.activate(ooze, 0)
            .resolve()
            .counters(ooze, CounterType::Plus1Plus1),
        1
    );
    r.cast(dress).resolve();
    r.advance_until_stack_empty();
    settled(&r);
    assert_eq!(live_counts(&r, ooze), [1]);
    assert!(r.state().objects[&ooze].abilities.is_empty());
    assert_shared_count_refused(shared_save(&r));
}

fn koh_borrows_landfall(
    mut s: GameScenario,
    spell: ObjectId,
) -> (GameRunner, ObjectId, AbilityResolutionKey) {
    let (omnath, [land, ..]) = omnath(&mut s);
    let koh = s.add_creature_from_oracle(P0, "Koh, the Face Stealer", 6, 6,
        "When Koh enters, exile up to one other target creature.\nWhenever another nontoken creature dies, you may exile it.\nPay 1 life: Choose a creature card exiled with Koh.\nKoh has all activated and triggered abilities of the last chosen card.")
        .as_legendary()
        .with_subtypes(vec!["Shapeshifter", "Spirit"])
        .id();
    let other = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut r = s.build();
    blink(&mut r, spell, koh);
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for);
    };
    assert_eq!(*player, P0);
    for id in [omnath, other] {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(id)));
    }
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(omnath)),
    })
    .unwrap();
    r.pass_both_players();
    settled(&r);
    assert_eq!(r.state().objects[&omnath].zone, Zone::Exile);

    activate(&mut r, koh);
    assert_eq!(r.life(P0), 19);
    r.pass_both_players();
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &r.state().waiting_for else {
        panic!("{:?}", r.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert_eq!(cards.as_slice(), &[omnath]);
    r.act(GameAction::SelectCards {
        cards: vec![omnath],
    })
    .unwrap();
    settled(&r);

    fetch(&mut r, land, koh);
    let key = ability_resolution_key(r.state().stack.back().unwrap().ability().unwrap()).unwrap();
    let AbilityResolutionKey::Indexed {
        source,
        ability_index,
    } = &key
    else {
        panic!("expected an indexed landfall");
    };
    assert_eq!(*source, koh);
    assert!(r.state().objects[&koh]
        .base_trigger_definitions
        .get(*ability_index)
        .is_none());
    first(&mut r, 23);
    settled(&r);
    assert_eq!(r.state().ability_resolutions_this_turn.get(&key), Some(&1));
    (r, koh, key)
}

// CR 613.1f + CR 611.3b: Dress Down hides both the grant and the granted landfall.
#[test]
fn a_hidden_trigger_grant_can_read_the_shared_count() {
    let (mut s, spell) = board();
    let dress = dress_down(&mut s);
    let (mut r, koh, key) = koh_borrows_landfall(s, spell);
    r.cast(dress).resolve();
    r.advance_until_stack_empty();
    settled(&r);
    assert!(r.state().objects[&koh].trigger_definitions.is_empty());
    assert_eq!(r.state().ability_resolutions_this_turn.get(&key), Some(&1));
    assert_shared_count_refused(shared_save(&r));
}

// CR 400.7 + CR 607.2a: the returned Koh has no link to the exiled Omnath.
#[test]
fn a_returned_koh_cannot_read_the_borrowed_landfalls_count() {
    let (mut s, spell) = board();
    let again = s
        .add_spell_to_hand_from_oracle(
            P0, "Cloudshift", true,
            "Exile target creature you control, then return that card to the battlefield under your control.",
        )
        .id();
    let (mut r, koh, key) = koh_borrows_landfall(s, spell);
    blink(&mut r, again, koh);
    r.act(GameAction::ChooseTarget { target: None }).unwrap();
    r.advance_until_stack_empty();
    settled(&r);
    let restored = load_legacy(shared_save(&r)).unwrap();
    assert_eq!(restored.ability_resolutions_this_turn.get(&key), None);
}

#[test]
fn released_rings_needs_an_attributed_count() {
    assert_shared_count_refused(with_gap(RINGS));
}

#[test]
fn terminal_save_mirrors_the_departed_activation_count() {
    let mut wire = with_gap(RINGS);
    wire["state"]["waiting_for"] =
        serde_json::to_value(WaitingFor::GameOver { winner: Some(P0) }).unwrap();
    let r = GameRunner::from_state(load_legacy(wire).unwrap());
    let igniter = named(&r, "Inner-Flame Igniter", Zone::Graveyard);
    assert_eq!(live_counts(&r, igniter), [2]);
    assert_eq!(departed_counts(&r, igniter), [2]);
}

#[test]
fn terminal_save_needs_no_split() {
    let mut wire = with_gap(BLINKED);
    wire["state"]["waiting_for"] =
        serde_json::to_value(WaitingFor::GameOver { winner: Some(P0) }).unwrap();
    assert!(matches!(
        load_legacy(wire).unwrap().waiting_for,
        WaitingFor::GameOver { .. }
    ));
}

#[test]
fn released_graveyard_resolution_is_not_the_new_cubs() {
    let save = include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/bloodghast_returned_as_scythecat_cub.json.gz"
    );
    assert_shared_count_refused(released_wire(save, 25));
}

#[test]
fn retired_commands_preclude_attribution_only_after_a_move() {
    assert_shared_count_refused(with_gap(BLINKED));
    let mut r = resume(with_gap(ONE_LANDFALL));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    next_landfall(&mut r, id);
    mana(&mut r, P0);
}

const RESOLUTION_EDIT: &str = "/command/LedgerEdit/edit/TurnTally/tally/AbilityResolved";

fn resolution_edits(wire: &mut Value) -> impl Iterator<Item = &mut Value> {
    wire["state"]["resolved_rules_journal"]["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|record| record.pointer(RESOLUTION_EDIT).is_some())
}

// Writers before v0.146.0 recorded no resolution edits.
#[test]
fn unrecorded_resolutions_preclude_attribution_only_after_a_move() {
    let without_edits = |gz: &[u8]| {
        let mut wire = wire_36(gz);
        let mut removed = 0;
        for record in resolution_edits(&mut wire) {
            record.as_object_mut().unwrap().remove("command").unwrap();
            removed += 1;
        }
        assert!(removed > 0);
        wire
    };
    assert_shared_count_refused(without_edits(BLINKED));
    let mut r = resume(without_edits(ONE_LANDFALL));
    let id = named(&r, "Omnath, Locus of Creation", Zone::Battlefield);
    next_landfall(&mut r, id);
    mana(&mut r, P0);
}

#[test]
fn inherited_landfall_count_cannot_be_explained_by_a_later_edit() {
    let mut wire = wire_36(STIFLED);
    // v0.37.0 recorded neither stack pushes nor removals.
    for kind in ["StackPush", "StackRemoval"] {
        let record = wire["state"]["resolved_rules_journal"]["entries"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|record| record["command"][kind]["entry"]["id"] == 26)
            .expect("first Omnath landfall stack entry");
        record.as_object_mut().unwrap().remove("command").unwrap();
    }
    let first = resolution_edits(&mut wire)
        .find(|record| {
            let slot = &record.pointer(RESOLUTION_EDIT).unwrap()["key"]["Indexed"];
            slot["source"] == 17 && slot["ability_index"] == 1
        })
        .expect("first Omnath landfall edit");
    first.as_object_mut().unwrap().remove("command").unwrap();
    assert_shared_count_refused(wire);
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
fn released_rings_copy_is_the_third_resolution() {
    let r = resume(wire_36(RINGS));
    let rings = named(&r, "Rings of Brighthearth", Zone::Battlefield);
    let igniter = named(&r, "Inner-Flame Igniter", Zone::Graveyard);
    let bears = named(&r, "Grizzly Bears", Zone::Battlefield);
    assert!(!r.state().objects[&bears].has_keyword(&Keyword::FirstStrike));
    assert!(live_counts(&r, igniter).is_empty());
    copy_is_the_third(r, rings, igniter, bears);
}

fn copy_is_the_third(mut r: GameRunner, rings: ObjectId, igniter: ObjectId, bears: ObjectId) {
    let live = live_counts(&r, igniter);
    assert_eq!(departed_counts(&r, igniter), [2]);
    let before = r.state().players[0].mana_pool.total();
    answer_rings(&mut r, rings, true);
    assert_eq!(r.state().players[0].mana_pool.total() + 2, before);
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
