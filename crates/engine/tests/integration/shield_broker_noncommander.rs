//! Shield Broker through its real cast and enters trigger, one test per printed
//! clause and per ruling, plus two other cards that say "noncommander creature":
//! Subjugate the Hobbits and Become the Pilot. The fourth, You Will Know True
//! Suffering, is tested in `you_will_know_true_suffering.rs`.
//!
//! Shield Broker: "When this creature enters, put a shield counter on target
//! noncommander creature you don't control. You gain control of that creature for
//! as long as it has a shield counter on it. (If it would be dealt damage or
//! destroyed, remove a shield counter from it instead.)"
//!
//! CR 122.1c: a shield counter replaces destruction "as the result of an effect",
//! so the state-based destructions of CR 704.5g and CR 704.5h ignore it.

use crate::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, TargetSelectionSlot, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration fixture")
}

/// P0's precombat main phase with mana for every spell a row casts in it.
fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ]
    .into_iter()
    .flat_map(|color| std::iter::repeat_n(color, 12))
    .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
    .collect();
    scenario.with_mana_pool(P0, mana);
    scenario
}

fn permanent(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Battlefield, db())
}

fn in_hand(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Hand, db())
}

fn in_library(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Library, db())
}

/// CR 903.3: mark a battlefield permanent as a commander, leaving it in place.
fn designate_commander(runner: &mut GameRunner, id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("the commander exists")
        .is_commander = true;
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "expected an empty stack, got {:?}",
        runner.stack_names()
    );
}

/// Cast `spell` and resolve it with everything it triggers. A target prompt that
/// `targets` cannot answer panics, so an empty slice also asserts "no prompt".
fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) -> Vec<GameEvent> {
    let events = runner
        .cast(spell)
        .target_objects(targets)
        .resolve()
        .events()
        .to_vec();
    assert_settled(runner);
    events
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn pass(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority is legal")
        .events
}

fn shields(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Shield)
        .copied()
        .unwrap_or(0)
}

fn controller(runner: &GameRunner, id: ObjectId) -> PlayerId {
    runner.state().objects[&id].controller
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (i32, i32) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).expect("creature power"),
        object
            .toughness(Reader::Outside)
            .expect("creature toughness"),
    )
}

fn attached_to(runner: &GameRunner, aura: ObjectId) -> Option<ObjectId> {
    runner.state().objects[&aura]
        .attached_to
        .and_then(|host| host.as_object())
}

fn in_graveyard_of(runner: &GameRunner, id: ObjectId, owner: PlayerId) -> bool {
    runner.state().players[owner.0 as usize]
        .graveyard
        .contains(&id)
}

fn in_combat(runner: &GameRunner, id: ObjectId) -> bool {
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("the combat phase is running");
    combat.attackers.iter().any(|a| a.object_id == id)
        || combat.blocker_to_attacker.contains_key(&id)
}

/// On the battlefield with exactly these shield counters under this controller.
#[track_caller]
fn assert_held(runner: &GameRunner, id: ObjectId, expected_shields: u32, by: PlayerId) {
    assert_eq!(
        (
            zone(runner, id),
            shields(runner, id),
            controller(runner, id)
        ),
        (Zone::Battlefield, expected_shields, by),
        "zone, shield counters and controller of {}",
        runner.state().objects[&id].name
    );
}

/// The amounts of the shield-counter removals reported for `id`, in order.
fn shield_removals(events: &[GameEvent], id: ObjectId) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CounterRemoved {
                object_id,
                counter_type: CounterType::Shield,
                count,
                ..
            } if *object_id == id => Some(*count),
            _ => None,
        })
        .collect()
}

fn regenerations(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::Regenerated { object_id } if *object_id == id))
        .count()
}

fn destructions(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == id)
        })
        .count()
}

/// The legal targets of a one-slot prompt, in object-id order.
fn sole_slot_targets(slots: &[TargetSelectionSlot]) -> Vec<TargetRef> {
    assert_eq!(slots.len(), 1, "one target");
    sorted(slots[0].legal_targets.clone())
}

fn sorted(mut targets: Vec<TargetRef>) -> Vec<TargetRef> {
    targets.sort_by_key(|target| match target {
        TargetRef::Object(id) => id.0,
        other => panic!("a creature target was expected, got {other:?}"),
    });
    targets
}

fn objects(ids: &[ObjectId]) -> Vec<TargetRef> {
    sorted(ids.iter().copied().map(TargetRef::Object).collect())
}

/// Attack P1 with `attacker` alone and stop at the declare-attackers priority.
fn attack(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the haste creature can attack");
    assert_settled(runner);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(in_combat(runner, attacker), "reach: the creature attacks");
}

/// Pass from declare attackers to P1's block of `attacker` with `blocker`.
fn block(runner: &mut GameRunner, blocker: ObjectId, attacker: ObjectId) {
    pass(runner);
    pass(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        ),
        "expected P1's block declaration, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("the block is legal");
    assert_settled(runner);
    assert!(in_combat(runner, blocker), "reach: the creature blocks");
}

/// "Broker ETB" onto P1's only creature: cast Shield Broker, resolve its trigger.
fn steal(runner: &mut GameRunner, broker: ObjectId, target: ObjectId) {
    cast(runner, broker, &[]);
    assert_held(runner, broker, 0, P0);
    assert_held(runner, target, 1, P0);
}

// ---------------------------------------------------------------------------
// "put a shield counter on target noncommander creature you don't control"
// ---------------------------------------------------------------------------

/// T1. Each illegal permanent violates one word of the target: Caelorna
/// "noncommander", Eager Cadet and Shield Broker "you don't control", Amulet of
/// Vigor "creature".
#[test]
fn etb_offers_only_noncommander_creatures_you_dont_control() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let grizzly = permanent(&mut s, P1, "Alpine Grizzly");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let amulet = permanent(&mut s, P1, "Amulet of Vigor");
    let cadet = permanent(&mut s, P0, "Eager Cadet");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    let mut commit = runner.cast(broker).commit();
    commit.act(GameAction::PassPriority).unwrap();
    commit.act(GameAction::PassPriority).unwrap();
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the enters trigger's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(sole_slot_targets(target_slots), objects(&[cub, grizzly]));

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(cub)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_held(&runner, cub, 1, P0);
    for bystander in [grizzly, caelorna, amulet] {
        assert_held(&runner, bystander, 0, P1);
    }
    for own in [cadet, broker] {
        assert_held(&runner, own, 0, P0);
    }
}

/// T2. One legal creature beside an opposing commander: it is targeted without a
/// prompt (`cast` declares no target, so a prompt would panic).
#[test]
fn etb_takes_the_only_noncommander_creature() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let cadet = permanent(&mut s, P0, "Eager Cadet");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    cast(&mut runner, broker, &[]);
    assert_held(&runner, cub, 1, P0);
    assert_held(&runner, caelorna, 0, P1);
    assert_held(&runner, cadet, 0, P0);
    assert_held(&runner, broker, 0, P0);
}

/// T3. CR 603.3d: with only a commander across the table the trigger has no legal
/// target and is removed from the stack.
/// Reach: `etb_takes_the_only_noncommander_creature` adds one legal creature.
#[test]
fn etb_does_nothing_to_a_lone_opposing_commander() {
    let mut s = main_phase();
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let cadet = permanent(&mut s, P0, "Eager Cadet");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    cast(&mut runner, broker, &[]);
    assert_held(&runner, caelorna, 0, P1);
    assert_held(&runner, cadet, 0, P0);
    assert_held(&runner, broker, 0, P0);
}

/// T4. CR 611.2b: Solemnity keeps the counter off, so "for as long as it has a
/// shield counter on it" never starts and no control effect is created.
/// Reach: `etb_takes_the_only_noncommander_creature` is the same cast without it.
#[test]
fn no_counter_placed_means_no_control() {
    let mut s = main_phase();
    let solemnity = permanent(&mut s, P0, "Solemnity");
    let cub = permanent(&mut s, P1, "Bear Cub");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();

    cast(&mut runner, broker, &[]);
    assert_held(&runner, cub, 0, P1);
    assert!(runner.state().transient_continuous_effects.is_empty());
    assert_held(&runner, broker, 0, P0);
    assert_held(&runner, solemnity, 0, P0);
}

/// T22. CR 608.2b + CR 702.11b: the target gains hexproof with the trigger on the
/// stack, so the whole ability does nothing: neither the counter nor control.
/// Reach: the trigger targets the Beast before the response.
#[test]
fn target_made_illegal_before_resolution_is_unaffected() {
    let mut s = main_phase();
    s.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let defense = in_hand(&mut s, P1, "Blossoming Defense");
    let mut runner = s.build();

    let mut commit = runner.cast(broker).commit();
    commit.act(GameAction::PassPriority).unwrap();
    commit.act(GameAction::PassPriority).unwrap();
    assert_eq!(zone(&runner, broker), Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1, "only the enters trigger");
    assert_eq!(
        runner.state().stack[0]
            .ability()
            .expect("a triggered ability")
            .targets,
        vec![TargetRef::Object(beast)]
    );

    pass(&mut runner);
    runner.cast(defense).target_object(beast).commit();
    assert_eq!(runner.state().stack.len(), 2);
    pass(&mut runner);
    pass(&mut runner);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the trigger is still waiting"
    );
    assert!(runner.state().objects[&beast].has_keyword(&Keyword::Hexproof));

    pass(&mut runner);
    pass(&mut runner);
    assert_settled(&runner);
    assert!(runner.state().objects[&beast].has_keyword(&Keyword::Hexproof));
    assert_held(&runner, beast, 0, P1);
    assert_held(&runner, broker, 0, P0);
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .all(|effect| effect.source_name == "Blossoming Defense"),
        "no control effect was created"
    );
    assert!(in_graveyard_of(&runner, defense, P1));
}

// ---------------------------------------------------------------------------
// "You gain control ... for as long as it has a shield counter on it", and the
// shield's own replacement and prevention
// ---------------------------------------------------------------------------

/// T16. Damage spends the shield and ends control. Another creature entering does
/// not trigger Shield Broker, the +1/+1 counter does not keep control, and a later
/// shield counter does not revive it.
#[test]
fn damage_ends_control_and_a_new_shield_does_not_revive_it() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    s.with_counter(beast, CounterType::Plus1Plus1, 1);
    let cub = permanent(&mut s, P1, "Bear Cub");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let cadet = in_hand(&mut s, P0, "Eager Cadet");
    let shock = in_hand(&mut s, P0, "Shock");
    let boon = in_hand(&mut s, P0, "Boon of Safety");
    in_library(&mut s, P0, "Bear Cub");
    let mut runner = s.build();

    cast(&mut runner, broker, &[beast]);
    assert_held(&runner, beast, 1, P0);
    assert_held(&runner, cub, 0, P1);

    cast(&mut runner, cadet, &[]);
    assert_held(&runner, cadet, 0, P0);
    assert_held(&runner, cub, 0, P1);
    assert_held(&runner, beast, 1, P0);

    let events = cast(&mut runner, shock, &[beast]);
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 0);
    assert_eq!(
        runner.state().objects[&beast]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(runner.state().transient_continuous_effects.is_empty());

    cast(&mut runner, boon, &[beast]);
    assert_held(&runner, beast, 1, P1);
    assert_held(&runner, broker, 0, P0);
}

/// T5. CR 122.1c: a destroy effect spends the shield instead, and control ends.
#[test]
fn destroy_effect_spends_the_shield_and_ends_control() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let murder = in_hand(&mut s, P0, "Murder");
    let mut runner = s.build();
    steal(&mut runner, broker, cub);

    let events = cast(&mut runner, murder, &[cub]);
    assert_eq!(shield_removals(&events, cub), vec![1]);
    assert_eq!(destructions(&events, cub), 0);
    assert_held(&runner, cub, 0, P1);
    assert!(runner.state().transient_continuous_effects.is_empty());
    assert!(in_graveyard_of(&runner, murder, P0));
}

/// T17. Ruling: with more than one shield counter the damage is prevented and only
/// one is removed. Control ends with the last one.
#[test]
fn two_shields_absorb_two_damage_events() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let boon = in_hand(&mut s, P0, "Boon of Safety");
    let first = in_hand(&mut s, P0, "Shock");
    let second = in_hand(&mut s, P0, "Shock");
    in_library(&mut s, P0, "Bear Cub");
    let mut runner = s.build();
    steal(&mut runner, broker, beast);

    cast(&mut runner, boon, &[beast]);
    assert_held(&runner, beast, 2, P0);

    let events = cast(&mut runner, first, &[beast]);
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_held(&runner, beast, 1, P0);
    assert_eq!(damage(&runner, beast), 0);

    let events = cast(&mut runner, second, &[beast]);
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 0);
}

/// T13. Ruling: unpreventable damage is dealt and a shield counter is still removed.
#[test]
fn unpreventable_damage_is_dealt_and_still_spends_the_shield() {
    let mut s = main_phase();
    let leyline = permanent(&mut s, P0, "Leyline of Punishment");
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let shock = in_hand(&mut s, P0, "Shock");
    let mut runner = s.build();
    steal(&mut runner, broker, beast);

    let events = cast(&mut runner, shock, &[beast]);
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 2);
    assert_held(&runner, leyline, 0, P0);
}

/// T18. Ruling: "Shield counters don't prevent players from sacrificing creatures."
#[test]
fn a_shielded_creature_can_be_sacrificed() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let seer = permanent(&mut s, P0, "Viscera Seer");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let library = [
        in_library(&mut s, P0, "Bear Cub"),
        in_library(&mut s, P0, "Alpine Grizzly"),
    ];
    let mut runner = s.build();
    steal(&mut runner, broker, beast);

    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the sacrifice choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let mut choices = choices.clone();
    choices.sort();
    let mut expected = vec![beast, seer, broker];
    expected.sort();
    assert_eq!(choices, expected);

    let events = runner
        .act(GameAction::SelectCards { cards: vec![beast] })
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::PermanentSacrificed { object_id, .. } if *object_id == beast
        )),
        "reach: these events carry the payment"
    );
    assert_eq!(shield_removals(&events, beast), Vec::<u32>::new());
    assert!(in_graveyard_of(&runner, beast, P1));
    assert_eq!(runner.state().stack.len(), 1, "the ability is on the stack");

    pass(&mut runner);
    pass(&mut runner);
    let top = runner.state().players[0].library[0];
    assert!(library.contains(&top));
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ScryChoice { player: P0, cards } if *cards == vec![top]
        ),
        "expected the scry, got {:?}",
        runner.state().waiting_for
    );
    // Put the card on the bottom, the choice a default answer would not make.
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .unwrap();
    assert_settled(&runner);
    assert_eq!(runner.state().players[0].library.len(), 2);
    assert_eq!(runner.state().players[0].library[1], top);
    assert_held(&runner, seer, 0, P0);
    assert_held(&runner, broker, 0, P0);
    assert!(in_graveyard_of(&runner, beast, P1));
}

/// T19. Ruling: a creature that loses its abilities keeps the shield's protection.
/// Two damage would kill the 1/1 Frog.
#[test]
fn losing_abilities_does_not_turn_the_shield_off() {
    let mut s = main_phase();
    let bugbear = permanent(&mut s, P1, "Hulking Bugbear");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let frog = in_hand(&mut s, P0, "Turn to Frog");
    let shock = in_hand(&mut s, P0, "Shock");
    let mut runner = s.build();
    steal(&mut runner, broker, bugbear);

    assert!(runner.state().objects[&bugbear].has_keyword(&Keyword::Haste));
    cast(&mut runner, frog, &[bugbear]);
    assert!(!runner.state().objects[&bugbear].has_keyword(&Keyword::Haste));
    assert_held(&runner, bugbear, 1, P0);
    assert_eq!(power_toughness(&runner, bugbear), (1, 1));

    let events = cast(&mut runner, shock, &[bugbear]);
    assert_eq!(shield_removals(&events, bugbear), vec![1]);
    assert_held(&runner, bugbear, 0, P1);
    assert_eq!(damage(&runner, bugbear), 0);
}

/// T20. The duration names only the shield counter: control outlasts Shield Broker.
#[test]
fn control_outlasts_shield_broker() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let unsummon = in_hand(&mut s, P0, "Unsummon");
    let shock = in_hand(&mut s, P0, "Shock");
    let mut runner = s.build();
    steal(&mut runner, broker, beast);

    cast(&mut runner, unsummon, &[broker]);
    assert!(runner.state().players[0].hand.contains(&broker));
    assert_held(&runner, beast, 1, P0);

    cast(&mut runner, shock, &[beast]);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 0);
}

/// T21. Control lasts past the turn, until the shield counter is gone.
#[test]
fn control_lasts_past_the_turn() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let mountain = s.add_basic_land(P1, ManaColor::Red);
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let shock = in_hand(&mut s, P1, "Shock");
    let mut runner = s.build();
    steal(&mut runner, broker, beast);

    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_held(&runner, beast, 1, P0);

    let events = cast(&mut runner, shock, &[beast]);
    assert!(runner.state().objects[&mountain].tapped);
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 0);
}

/// T23. Ruling: "Removing a shield counter in this way isn't the same as
/// regenerating a creature." Snuff Out's "can't be regenerated" does not stop the
/// shield, and the damage regeneration would remove (CR 701.19a) stays.
#[test]
fn the_shield_is_not_regeneration() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let shock = in_hand(&mut s, P0, "Shock");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let snuff = in_hand(&mut s, P0, "Snuff Out");
    let mut runner = s.build();
    cast(&mut runner, shock, &[beast]);
    assert_eq!(damage(&runner, beast), 2);
    steal(&mut runner, broker, beast);

    let events = cast(&mut runner, snuff, &[beast]);
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_eq!(regenerations(&events, beast), 0);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 2);
    assert!(!runner.state().objects[&beast].tapped);
}

// ---------------------------------------------------------------------------
// Ruling: "If the creature loses its shield counter during combat, it will be
// removed from combat when it changes controllers. ..."
// ---------------------------------------------------------------------------

/// T6. CR 506.4 + CR 510.4: first-strike damage spends the shield, so the stolen
/// attacker leaves combat before the regular damage step and deals no damage.
#[test]
fn first_strike_damage_removes_the_stolen_attacker_from_combat() {
    let mut s = main_phase();
    let bugbear = permanent(&mut s, P1, "Hulking Bugbear");
    let zealot = permanent(&mut s, P1, "Serra Zealot");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();
    cast(&mut runner, broker, &[bugbear]);
    assert_held(&runner, bugbear, 1, P0);
    assert_held(&runner, zealot, 0, P1);

    attack(&mut runner, bugbear);
    block(&mut runner, zealot, bugbear);
    let mut events = pass(&mut runner);
    events.extend(pass(&mut runner));
    assert_eq!(shield_removals(&events, bugbear), vec![1]);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_held(&runner, bugbear, 0, P1);
    assert!(!in_combat(&runner, bugbear));

    let end = runner.combat_damage();
    assert_eq!(end.life_delta(P1), 0);
    assert_held(&runner, bugbear, 0, P1);
    assert_held(&runner, zealot, 0, P1);
    assert_eq!(damage(&runner, bugbear), 0);
    assert_eq!(damage(&runner, zealot), 0);
}

/// T6b. The same removal without damage: Vampire Hexmage strips the shield in the
/// declare-attackers step and the attacker deals no combat damage. The control arm
/// leaves the Hexmage alone and P1 takes 3.
#[test]
fn removing_the_shield_in_declare_attackers_stops_the_attack() {
    for hexmage_acts in [true, false] {
        let mut s = main_phase();
        let bugbear = permanent(&mut s, P1, "Hulking Bugbear");
        let hexmage = permanent(&mut s, P0, "Vampire Hexmage");
        let broker = in_hand(&mut s, P0, "Shield Broker");
        let mut runner = s.build();
        steal(&mut runner, broker, bugbear);
        attack(&mut runner, bugbear);

        if hexmage_acts {
            runner.activate(hexmage, 0).target_object(bugbear).resolve();
            assert_settled(&runner);
            assert!(in_graveyard_of(&runner, hexmage, P0));
            assert_eq!(runner.state().phase, Phase::DeclareAttackers);
            assert_held(&runner, bugbear, 0, P1);
            assert!(!in_combat(&runner, bugbear));
        }

        runner.combat_damage();
        assert!(matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ));
        if hexmage_acts {
            assert_eq!(runner.life(P1), 20);
            assert_held(&runner, bugbear, 0, P1);
        } else {
            assert_eq!(runner.life(P1), 17);
            assert_held(&runner, bugbear, 1, P0);
            assert_held(&runner, hexmage, 0, P0);
        }
    }
}

/// T7. CR 510.2: with no first strike the damage is simultaneous, so the stolen
/// attacker's damage is dealt although its shield is spent in the same event.
#[test]
fn simultaneous_combat_damage_is_still_dealt() {
    let mut s = main_phase();
    let bugbear = permanent(&mut s, P1, "Hulking Bugbear");
    let cadet = permanent(&mut s, P1, "Eager Cadet");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();
    cast(&mut runner, broker, &[bugbear]);
    assert_held(&runner, bugbear, 1, P0);

    attack(&mut runner, bugbear);
    block(&mut runner, cadet, bugbear);
    let events = runner.combat_damage().events().to_vec();
    assert_eq!(shield_removals(&events, bugbear), vec![1]);
    assert!(in_graveyard_of(&runner, cadet, P1));
    assert_held(&runner, bugbear, 0, P1);
    assert_eq!(damage(&runner, bugbear), 0);
}

// ---------------------------------------------------------------------------
// Ruling: "A creature with a shield counter on it may still be destroyed by
// state-based actions ..."
// ---------------------------------------------------------------------------

/// T11. CR 704.5g + CR 122.1c: lethal marked damage destroys the shielded Beast in
/// the same state-based action check that kills Grim Haruspex, which therefore sees
/// it die (CR 603.10a). The control arm is the same board without a shield.
#[test]
fn lethal_marked_damage_destroys_a_shielded_creature_at_once() {
    for stolen in [true, false] {
        let mut s = main_phase();
        let owner = if stolen { P1 } else { P0 };
        let haruspex = permanent(&mut s, P0, "Grim Haruspex");
        let beast = permanent(&mut s, owner, "Axebane Beast");
        let shock = in_hand(&mut s, P0, "Shock");
        let broker = stolen.then(|| in_hand(&mut s, P0, "Shield Broker"));
        let infest = in_hand(&mut s, P0, "Infest");
        let drawn = in_library(&mut s, P0, "Bear Cub");
        let mut runner = s.build();
        cast(&mut runner, shock, &[beast]);
        assert_eq!(damage(&runner, beast), 2);
        if let Some(broker) = broker {
            steal(&mut runner, broker, beast);
        }

        let outcome = runner.cast(infest).resolve();
        assert_eq!(
            outcome.hand_drawn(P0),
            1,
            "Grim Haruspex sees the Beast die (stolen: {stolen})"
        );
        assert_eq!(shield_removals(outcome.events(), beast), Vec::<u32>::new());
        assert_settled(&runner);
        assert!(runner.state().players[0].hand.contains(&drawn));
        assert!(in_graveyard_of(&runner, beast, owner));
        assert!(in_graveyard_of(&runner, haruspex, P0));
        if let Some(broker) = broker {
            assert_held(&runner, broker, 0, P0);
            assert_eq!(power_toughness(&runner, broker), (1, 2));
        }
    }
}

/// T11b. CR 704.5g + CR 701.19a: against lethal marked damage only the regeneration
/// shield applies, so there is no CR 616.1 choice and the counter stays.
#[test]
fn regeneration_alone_replaces_lethal_marked_damage() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let shock = in_hand(&mut s, P0, "Shock");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let ward = in_hand(&mut s, P0, "Death Ward");
    let disfigure = in_hand(&mut s, P0, "Disfigure");
    let mut runner = s.build();
    cast(&mut runner, shock, &[beast]);
    steal(&mut runner, broker, beast);
    cast(&mut runner, ward, &[beast]);
    assert_held(&runner, beast, 1, P0);
    assert_eq!(damage(&runner, beast), 2);

    let events = cast(&mut runner, disfigure, &[beast]);
    assert_eq!(regenerations(&events, beast), 1);
    assert_eq!(shield_removals(&events, beast), Vec::<u32>::new());
    assert_held(&runner, beast, 1, P0);
    assert_eq!(damage(&runner, beast), 0);
    assert!(runner.state().objects[&beast].tapped);
    assert_eq!(power_toughness(&runner, beast), (1, 2));
}

/// T11c. CR 122.1c + CR 704.5g: unpreventable lethal damage spends one of two
/// shield counters; the state-based destruction that follows spends none.
#[test]
fn unpreventable_lethal_damage_spends_one_shield_and_kills() {
    let mut s = main_phase();
    permanent(&mut s, P0, "Leyline of Punishment");
    let cub = permanent(&mut s, P1, "Bear Cub");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let boon = in_hand(&mut s, P0, "Boon of Safety");
    let shock = in_hand(&mut s, P0, "Shock");
    in_library(&mut s, P0, "Alpine Grizzly");
    let mut runner = s.build();
    steal(&mut runner, broker, cub);
    cast(&mut runner, boon, &[cub]);
    assert_held(&runner, cub, 2, P0);

    let events = cast(&mut runner, shock, &[cub]);
    assert_eq!(shield_removals(&events, cub), vec![1]);
    assert!(in_graveyard_of(&runner, cub, P1));
    assert_held(&runner, broker, 0, P0);
}

/// T12. CR 704.5h: one unpreventable deathtouch damage destroys the toughness-3
/// Bugbear through its second shield counter.
#[test]
fn unpreventable_deathtouch_damage_kills_through_a_second_shield() {
    let mut s = main_phase();
    permanent(&mut s, P0, "Leyline of Punishment");
    let bugbear = permanent(&mut s, P1, "Hulking Bugbear");
    let rats = permanent(&mut s, P1, "Typhoid Rats");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let boon = in_hand(&mut s, P0, "Boon of Safety");
    in_library(&mut s, P0, "Alpine Grizzly");
    let mut runner = s.build();
    cast(&mut runner, broker, &[bugbear]);
    cast(&mut runner, boon, &[bugbear]);
    assert_held(&runner, bugbear, 2, P0);
    assert_held(&runner, rats, 0, P1);

    attack(&mut runner, bugbear);
    block(&mut runner, rats, bugbear);
    let events = runner.combat_damage().events().to_vec();
    assert_eq!(shield_removals(&events, bugbear), vec![1]);
    assert!(in_graveyard_of(&runner, bugbear, P1));
    assert!(in_graveyard_of(&runner, rats, P1));
}

/// T14. CR 702.89a + CR 122.1c: umbra armor's "destroy this Aura" is an effect even
/// when the host's own destruction was state-based, so a shield counter on the Aura
/// (Nesting Grounds can move one there) replaces it.
#[test]
fn a_shielded_aura_survives_its_umbra_armor() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P0, "Bear Cub");
    // The Cub is the only creature, so the Aura enters attached to it.
    let umbra = permanent(&mut s, P0, "Hyena Umbra");
    s.with_counter(umbra, CounterType::Shield, 1);
    let shock = in_hand(&mut s, P0, "Shock");
    let disfigure = in_hand(&mut s, P0, "Disfigure");
    let mut runner = s.build();
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(attached_to(&runner, umbra), Some(cub));
    assert_eq!(power_toughness(&runner, cub), (3, 3));
    cast(&mut runner, shock, &[cub]);
    assert_eq!(damage(&runner, cub), 2);

    let events = cast(&mut runner, disfigure, &[cub]);
    assert_eq!(shield_removals(&events, umbra), vec![1]);
    assert_held(&runner, umbra, 0, P0);
    assert_eq!(attached_to(&runner, umbra), Some(cub));
    assert_held(&runner, cub, 0, P0);
    assert_eq!(damage(&runner, cub), 0);
    assert_eq!(power_toughness(&runner, cub), (1, 1));
    assert_eq!(destructions(&events, cub), 0);
    assert_eq!(destructions(&events, umbra), 0);
}

/// T15. CR 704.5g + CR 702.89a: against lethal marked damage a shielded host's only
/// replacement is umbra armor, so there is no CR 616.1 choice and the counter stays.
#[test]
fn umbra_armor_alone_replaces_lethal_marked_damage() {
    let mut s = main_phase();
    let bugbear = permanent(&mut s, P0, "Hulking Bugbear");
    // The Bugbear is the only creature, so the Aura enters attached to it.
    let umbra = permanent(&mut s, P0, "Hyena Umbra");
    let shock = in_hand(&mut s, P0, "Shock");
    let boon = in_hand(&mut s, P0, "Boon of Safety");
    let disfigure = in_hand(&mut s, P0, "Disfigure");
    in_library(&mut s, P0, "Bear Cub");
    let mut runner = s.build();
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(attached_to(&runner, umbra), Some(bugbear));
    assert_eq!(power_toughness(&runner, bugbear), (4, 4));
    cast(&mut runner, shock, &[bugbear]);
    cast(&mut runner, boon, &[bugbear]);
    assert_held(&runner, bugbear, 1, P0);
    assert_eq!(damage(&runner, bugbear), 2);

    let events = cast(&mut runner, disfigure, &[bugbear]);
    assert_eq!(shield_removals(&events, bugbear), Vec::<u32>::new());
    assert!(in_graveyard_of(&runner, umbra, P0));
    assert_held(&runner, bugbear, 1, P0);
    assert_eq!(damage(&runner, bugbear), 0);
    assert_eq!(power_toughness(&runner, bugbear), (1, 1));
}

// ---------------------------------------------------------------------------
// Subjugate the Hobbits and Become the Pilot
// ---------------------------------------------------------------------------

/// T8. Subjugate the Hobbits: "Gain control of each noncommander creature with mana
/// value 3 or less." Axebane Beast violates only the mana value, Caelorna only
/// "noncommander", Amulet of Vigor only "creature".
#[test]
fn subjugate_the_hobbits_spares_commanders() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let grizzly = permanent(&mut s, P1, "Alpine Grizzly");
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let amulet = permanent(&mut s, P1, "Amulet of Vigor");
    let subjugate = in_hand(&mut s, P0, "Subjugate the Hobbits");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    cast(&mut runner, subjugate, &[]);
    for taken in [cub, grizzly] {
        assert_held(&runner, taken, 0, P0);
    }
    for spared in [beast, caelorna, amulet] {
        assert_held(&runner, spared, 0, P1);
    }
}

/// T9. CR 303.4a + CR 702.5a: Become the Pilot's "Enchant noncommander creature"
/// offers every noncommander creature, whoever controls it.
#[test]
fn become_the_pilot_offers_only_noncommander_creatures() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let grizzly = permanent(&mut s, P1, "Alpine Grizzly");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let amulet = permanent(&mut s, P1, "Amulet of Vigor");
    let cadet = permanent(&mut s, P0, "Eager Cadet");
    let pilot = in_hand(&mut s, P0, "Become the Pilot");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    let action = cast_action(&runner, pilot);
    runner.act(action).expect("Become the Pilot can be cast");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Aura's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        sole_slot_targets(target_slots),
        objects(&[cub, grizzly, cadet])
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(cub)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_held(&runner, pilot, 0, P0);
    assert_eq!(attached_to(&runner, pilot), Some(cub));
    assert_held(&runner, cub, 0, P0);
    assert_eq!(power_toughness(&runner, cub), (4, 4));
    for bystander in [grizzly, caelorna, amulet] {
        assert_held(&runner, bystander, 0, P1);
    }
    assert_held(&runner, cadet, 0, P0);
}

/// T10. With one noncommander creature Become the Pilot targets it without a
/// prompt; with only a commander on the battlefield it can't be cast.
#[test]
fn become_the_pilot_needs_a_noncommander_creature() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let pilot = in_hand(&mut s, P0, "Become the Pilot");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);
    cast(&mut runner, pilot, &[]);
    assert_held(&runner, pilot, 0, P0);
    assert_eq!(attached_to(&runner, pilot), Some(cub));
    assert_held(&runner, cub, 0, P0);
    assert_held(&runner, caelorna, 0, P1);

    let mut s = main_phase();
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let pilot = in_hand(&mut s, P0, "Become the Pilot");
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);
    let pool = runner.state().players[0].mana_pool.clone();
    let action = cast_action(&runner, pilot);
    let result = runner.act(action);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );
    assert!(runner.state().players[0].hand.contains(&pilot));
    assert_eq!(runner.state().players[0].mana_pool, pool);
    assert_settled(&runner);
    assert_held(&runner, caelorna, 0, P1);
}
