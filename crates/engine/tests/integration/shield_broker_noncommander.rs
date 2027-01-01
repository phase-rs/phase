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
//!
//! Shield Broker stays on the confirmed-misparse list: "you don't control" lowers to
//! opponents' creatures, so in team games a teammate's creature is not offered
//! (CR 102.3, issue #12141). No game here has teams.

use crate::support::{assert_complete, shared_card_db};
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::effects::deal_damage::DivisionDamage;
use engine::game::engine::EngineError;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChosenAttribute, EffectKind, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SHIELD_BROKER: &str = "When this creature enters, put a shield counter on target noncommander creature you don't control. You gain control of that creature for as long as it has a shield counter on it. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)";
const BECOME_THE_PILOT: &str = "Enchant noncommander creature\nYou control enchanted creature.\nEnchanted creature gets +2/+2 and can't be blocked unless it's attacking its owner or a permanent its owner controls.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration fixture")
}

/// Twelve mana of each color.
fn plenty_of_mana() -> Vec<ManaUnit> {
    [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ]
    .into_iter()
    .flat_map(|color| std::iter::repeat_n(color, 12))
    .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
    .collect()
}

/// P0's precombat main phase with mana for every spell a row casts in it.
fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, plenty_of_mana());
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

/// CR 903.3: mark a card or permanent as a commander, leaving it where it is.
fn designate_commander(runner: &mut GameRunner, id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("the commander exists")
        .is_commander = true;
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
    assert_complete(runner.state());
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

/// Attack `defender` with `attacker` alone and stop at the declare-attackers priority.
fn attack(runner: &mut GameRunner, attacker: ObjectId, defender: PlayerId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .expect("the creature can attack");
    assert_complete(runner.state());
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(in_combat(runner, attacker), "reach: the creature attacks");
}

/// Pass from declare attackers to `defender`'s block of `attacker` with `blocker`.
fn block(runner: &mut GameRunner, blocker: ObjectId, attacker: ObjectId, defender: PlayerId) {
    pass(runner);
    pass(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == defender
        ),
        "expected {defender:?}'s block declaration, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("the block is legal");
    assert_complete(runner.state());
    assert!(in_combat(runner, blocker), "reach: the creature blocks");
}

/// Advance to `phase`, declaring no attackers on the way.
fn advance_without_attacks(runner: &mut GameRunner, phase: Phase) {
    runner.advance_to_phase(phase);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner
            .declare_attackers(&[])
            .expect("attacking is optional");
        runner.advance_to_phase(phase);
    }
    assert_eq!(runner.state().phase, phase);
}

/// Advance from P0's turn to P1's precombat main phase and fund P1.
fn advance_to_p1_main_phase(runner: &mut GameRunner) {
    advance_without_attacks(runner, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_complete(runner.state());
    for unit in plenty_of_mana() {
        runner.state_mut().players[1].mana_pool.add(unit);
    }
}

/// Cast Shield Broker, resolve it, and return the legal targets of the prompt its
/// enters trigger gives `caster`.
fn etb_prompt_targets(
    runner: &mut GameRunner,
    broker: ObjectId,
    caster: PlayerId,
) -> Vec<TargetRef> {
    runner.cast(broker).commit();
    pass(runner);
    pass(runner);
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
    assert_eq!(*player, caster);
    sole_slot_targets(target_slots)
}

/// Start casting P0's Aura and return the legal targets of its prompt.
fn aura_prompt_targets(runner: &mut GameRunner, aura: ObjectId) -> Vec<TargetRef> {
    let action = cast_action(runner, aura);
    runner.act(action).expect("the Aura can be cast");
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
    sole_slot_targets(target_slots)
}

/// Answer the open target prompt with `target` and resolve the stack.
fn choose(runner: &mut GameRunner, target: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_complete(runner.state());
}

/// CR 702.140c: cast `spell` for its mutate cost and merge it with `host`, which
/// stays the same object and lists both components, topmost first.
fn mutate(runner: &mut GameRunner, spell: ObjectId, host: ObjectId, side: MergeSide) {
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::MutateMergeChoice { player: P0, .. }
        ),
        "expected the over-or-under choice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_complete(runner.state());
    let components = match side {
        MergeSide::Top => [spell, host],
        MergeSide::Bottom => [host, spell],
    };
    assert_eq!(runner.state().objects[&host].merged_components, components);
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

    assert_eq!(
        etb_prompt_targets(&mut runner, broker, P0),
        objects(&[cub, grizzly])
    );
    choose(&mut runner, cub);
    assert_held(&runner, cub, 1, P0);
    for bystander in [grizzly, caelorna, amulet] {
        assert_held(&runner, bystander, 0, P1);
    }
    for own in [cadet, broker] {
        assert_held(&runner, own, 0, P0);
    }
}

/// T1b. The target restriction as parsed from the printed text, not from the card
/// fixture: Caelorna violates only "noncommander", Eager Cadet only "you don't control".
#[test]
fn etb_target_restriction_parses_from_oracle_text() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let grizzly = permanent(&mut s, P1, "Alpine Grizzly");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    permanent(&mut s, P0, "Eager Cadet");
    let broker = s
        .add_creature_to_hand_from_oracle(P0, "Shield Broker", 3, 4, SHIELD_BROKER)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}{U}"))
        .id();
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    assert_eq!(
        etb_prompt_targets(&mut runner, broker, P0),
        objects(&[cub, grizzly])
    );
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
    assert_complete(runner.state());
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
    assert_complete(runner.state());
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

    attack(&mut runner, bugbear, P1);
    block(&mut runner, zealot, bugbear, P1);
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
        attack(&mut runner, bugbear, P1);

        if hexmage_acts {
            runner.activate(hexmage, 0).target_object(bugbear).resolve();
            assert_complete(runner.state());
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

/// T6c. CR 506.4 + CR 510.1c: the same ruling for a stolen blocker. Fencing Ace's
/// first-strike damage spends the shield, so the Beast leaves combat before it would
/// deal its 3 damage. The Ace stays blocked (CR 509.1h), so its regular damage hits
/// nobody.
#[test]
fn first_strike_damage_removes_the_stolen_blocker_from_combat() {
    let mut s = main_phase();
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let ace = permanent(&mut s, P1, "Fencing Ace");
    in_library(&mut s, P1, "Bear Cub");
    let broker = in_hand(&mut s, P0, "Shield Broker");
    let mut runner = s.build();
    cast(&mut runner, broker, &[beast]);
    assert_held(&runner, beast, 1, P0);
    assert_eq!(power_toughness(&runner, beast), (3, 4));

    advance_to_p1_main_phase(&mut runner);
    attack(&mut runner, ace, P0);
    block(&mut runner, beast, ace, P0);
    let mut events = pass(&mut runner);
    events.extend(pass(&mut runner));
    assert_eq!(shield_removals(&events, beast), vec![1]);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_held(&runner, beast, 0, P1);
    assert!(!in_combat(&runner, beast));
    assert!(in_combat(&runner, ace));
    let combat = runner.state().combat.as_ref().unwrap();
    assert!(combat.attackers[0].blocked, "the Ace stays blocked");

    let end = runner.combat_damage();
    assert!(matches!(
        runner.state().phase,
        Phase::EndCombat | Phase::PostCombatMain
    ));
    assert_eq!(end.life_delta(P0), 0);
    assert_held(&runner, ace, 0, P1);
    assert_eq!(damage(&runner, ace), 0);
    assert_held(&runner, beast, 0, P1);
    assert_eq!(damage(&runner, beast), 0);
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

    attack(&mut runner, bugbear, P1);
    block(&mut runner, cadet, bugbear, P1);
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
        assert_complete(runner.state());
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

/// T11d. CR 122.1c + CR 704.5g: `DivisionDamage::lethal_share`, called directly, agrees
/// with the game: Shock's 2 damage is lethal for a shielded Bear Cub only under Leyline of
/// Punishment. Shock divides nothing, so no choice of division is tested here.
#[test]
fn damage_forecast_reads_a_shielded_creature_as_the_game_does() {
    for unpreventable in [true, false] {
        let mut s = main_phase();
        if unpreventable {
            permanent(&mut s, P0, "Leyline of Punishment");
        }
        let cub = permanent(&mut s, P1, "Bear Cub");
        let broker = in_hand(&mut s, P0, "Shield Broker");
        let shock = in_hand(&mut s, P0, "Shock");
        let mut runner = s.build();
        steal(&mut runner, broker, cub);

        assert_eq!(
            DivisionDamage::from_source(runner.state(), shock)
                .lethal_share(&TargetRef::Object(cub), 2),
            unpreventable.then_some(2)
        );

        let events = cast(&mut runner, shock, &[cub]);
        assert_eq!(shield_removals(&events, cub), vec![1]);
        if unpreventable {
            assert!(in_graveyard_of(&runner, cub, P1));
        } else {
            assert_held(&runner, cub, 0, P1);
        }
    }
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

    attack(&mut runner, bugbear, P1);
    block(&mut runner, rats, bugbear, P1);
    let events = runner.combat_damage().events().to_vec();
    assert_eq!(shield_removals(&events, bugbear), vec![1]);
    assert!(in_graveyard_of(&runner, bugbear, P1));
    assert!(in_graveyard_of(&runner, rats, P1));
}

/// T14. CR 702.89a + CR 122.1c, Hyena Umbra ruling: when a spell would destroy the host,
/// that spell causes the Aura's destruction, so a shield counter on the Aura (Nesting
/// Grounds can move one there) replaces it. After lethal damage "the game rules regarding
/// lethal damage cause the Aura to be destroyed", which is no effect, so the counter does
/// not apply. The host is saved either way.
#[test]
fn a_shielded_aura_survives_its_umbra_armor_only_against_an_effect() {
    // Murder destroys the host; Disfigure makes its marked damage lethal (CR 704.5g).
    for (removal, aura_survives) in [("Murder", true), ("Disfigure", false)] {
        let mut s = main_phase();
        let bugbear = permanent(&mut s, P0, "Hulking Bugbear");
        // The Bugbear is the only creature, so the Aura enters attached to it.
        let umbra = permanent(&mut s, P0, "Hyena Umbra");
        s.with_counter(umbra, CounterType::Shield, 1);
        let shock = in_hand(&mut s, P0, "Shock");
        let removal = in_hand(&mut s, P0, removal);
        let mut runner = s.build();
        engine::game::layers::flush_layers(runner.state_mut());
        assert_eq!(attached_to(&runner, umbra), Some(bugbear));
        assert_eq!(power_toughness(&runner, bugbear), (4, 4));
        cast(&mut runner, shock, &[bugbear]);
        assert_eq!(damage(&runner, bugbear), 2);
        assert_held(&runner, umbra, 1, P0);

        let events = cast(&mut runner, removal, &[bugbear]);
        if aura_survives {
            assert_eq!(shield_removals(&events, umbra), vec![1]);
            assert_held(&runner, umbra, 0, P0);
            assert_eq!(attached_to(&runner, umbra), Some(bugbear));
            assert_eq!(power_toughness(&runner, bugbear), (4, 4));
        } else {
            assert_eq!(shield_removals(&events, umbra), Vec::<u32>::new());
            assert!(in_graveyard_of(&runner, umbra, P0));
            assert_eq!(attached_to(&runner, umbra), None);
            assert_eq!(power_toughness(&runner, bugbear), (1, 1));
        }
        assert_held(&runner, bugbear, 0, P0);
        assert_eq!(damage(&runner, bugbear), 0);
        assert_eq!(destructions(&events, bugbear), 0);
    }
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

    assert_eq!(
        aura_prompt_targets(&mut runner, pilot),
        objects(&[cub, grizzly, cadet])
    );
    choose(&mut runner, cub);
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
    assert_complete(runner.state());
    assert_held(&runner, caelorna, 0, P1);
}

/// T9b. Become the Pilot's "Enchant noncommander creature" as parsed from the printed
/// text, not from the card fixture.
#[test]
fn become_the_pilot_enchant_restriction_parses_from_oracle_text() {
    let mut s = main_phase();
    let cub = permanent(&mut s, P1, "Bear Cub");
    let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
    let cadet = permanent(&mut s, P0, "Eager Cadet");
    let pilot = s
        .add_spell_to_hand(P0, "Become the Pilot", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}{U}"))
        .from_oracle_text_with_keywords(&["Enchant"], BECOME_THE_PILOT)
        .id();
    let mut runner = s.build();
    designate_commander(&mut runner, caelorna);

    assert_eq!(
        aura_prompt_targets(&mut runner, pilot),
        objects(&[cub, cadet])
    );
}

/// T10b. CR 608.3b + CR 702.11b: the enchant target gains hexproof with Become the Pilot
/// on the stack, so the Aura goes to its owner's graveyard and control does not change.
/// Reach: the Aura spell targets the Beast before the response.
#[test]
fn become_the_pilot_with_an_illegal_target_goes_to_the_graveyard() {
    let mut s = main_phase();
    s.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let beast = permanent(&mut s, P1, "Axebane Beast");
    let pilot = in_hand(&mut s, P0, "Become the Pilot");
    let defense = in_hand(&mut s, P1, "Blossoming Defense");
    let mut runner = s.build();

    runner.cast(pilot).commit();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(
        runner.state().stack[0]
            .ability()
            .expect("the Aura spell")
            .targets,
        vec![TargetRef::Object(beast)]
    );
    pass(&mut runner);
    runner.cast(defense).target_object(beast).commit();
    assert_eq!(runner.state().stack.len(), 2);
    pass(&mut runner);
    pass(&mut runner);
    assert_eq!(runner.state().stack.len(), 1, "the Aura is still waiting");
    assert!(runner.state().objects[&beast].has_keyword(&Keyword::Hexproof));

    pass(&mut runner);
    pass(&mut runner);
    assert_complete(runner.state());
    assert!(in_graveyard_of(&runner, pilot, P0));
    assert_eq!(attached_to(&runner, pilot), None);
    assert_held(&runner, beast, 0, P1);
    // Blossoming Defense's +2/+2 without Become the Pilot's.
    assert_eq!(power_toughness(&runner, beast), (5, 6));
}

// ---------------------------------------------------------------------------
// A merged or melded permanent with a commander component is a commander
// ---------------------------------------------------------------------------

/// T24. CR 903.3c: P0's merged permanent is a commander whichever component is the
/// commander card and whichever is on top, so P1's Shield Broker can't target it. The
/// arms without a commander are the same boards and can: Shield Broker takes it.
#[test]
fn a_permanent_merged_with_a_commander_is_not_a_noncommander_creature() {
    const OTRIMI: &str = "Otrimi, the Ever-Playful";
    for (host, spell, side, commander) in [
        ("Bear Cub", OTRIMI, MergeSide::Top, Some(OTRIMI)),
        ("Bear Cub", OTRIMI, MergeSide::Bottom, Some(OTRIMI)),
        ("Bear Cub", OTRIMI, MergeSide::Top, None),
        ("Bear Cub", OTRIMI, MergeSide::Bottom, None),
        (OTRIMI, "Gemrazer", MergeSide::Top, Some(OTRIMI)),
        (OTRIMI, "Gemrazer", MergeSide::Top, None),
    ] {
        let mut s = main_phase();
        let pile = permanent(&mut s, P0, host);
        let cadet = permanent(&mut s, P0, "Eager Cadet");
        let grizzly = permanent(&mut s, P0, "Alpine Grizzly");
        let merging = in_hand(&mut s, P0, spell);
        in_library(&mut s, P1, "Bear Cub");
        let broker = in_hand(&mut s, P1, "Shield Broker");
        let mut runner = s.build();
        if let Some(commander) = commander {
            let card = if commander == host { pile } else { merging };
            designate_commander(&mut runner, card);
        }
        mutate(&mut runner, merging, pile, side);

        advance_to_p1_main_phase(&mut runner);
        let mut legal = vec![cadet, grizzly];
        if commander.is_none() {
            legal.push(pile);
        }
        assert_eq!(
            etb_prompt_targets(&mut runner, broker, P1),
            objects(&legal),
            "{spell} {side:?} on {host}, commander: {commander:?}"
        );
        if commander.is_none() {
            choose(&mut runner, pile);
            assert_held(&runner, pile, 1, P1);
        } else {
            choose(&mut runner, cadet);
            assert_held(&runner, cadet, 1, P1);
            assert_held(&runner, pile, 0, P0);
        }
    }
}

/// T25. CR 704.5m + CR 903.3c: when a commander mutates onto the creature Become the
/// Pilot enchants, the Aura is attached to an illegal object and goes to the graveyard.
/// The arm without a commander keeps the Aura.
#[test]
fn become_the_pilot_falls_off_when_a_commander_merges_with_its_host() {
    for is_commander in [true, false] {
        let mut s = main_phase();
        let cub = permanent(&mut s, P0, "Bear Cub");
        let pilot = in_hand(&mut s, P0, "Become the Pilot");
        let otrimi = in_hand(&mut s, P0, "Otrimi, the Ever-Playful");
        let mut runner = s.build();
        if is_commander {
            designate_commander(&mut runner, otrimi);
        }
        cast(&mut runner, pilot, &[]);
        assert_eq!(attached_to(&runner, pilot), Some(cub));
        assert_eq!(power_toughness(&runner, cub), (4, 4));

        mutate(&mut runner, otrimi, cub, MergeSide::Top);
        if is_commander {
            assert!(in_graveyard_of(&runner, pilot, P0));
            assert_eq!(attached_to(&runner, pilot), None);
            assert_eq!(power_toughness(&runner, cub), (6, 6));
        } else {
            assert_held(&runner, pilot, 0, P0);
            assert_eq!(attached_to(&runner, pilot), Some(cub));
            assert_eq!(power_toughness(&runner, cub), (8, 8));
        }
        assert_held(&runner, cub, 0, P0);
    }
}

/// T29. CR 903.3c: Bastion Protector's "Commander creatures you control get +2/+2 and
/// have indestructible" reaches a merged permanent with a commander component. The arm
/// where Otrimi is no commander is the same board without the bonus. Caelorna violates only
/// "you control", Heart of Kiran (an uncrewed Vehicle) only "creature".
#[test]
fn bastion_protector_pumps_a_permanent_merged_with_a_commander() {
    for is_commander in [true, false] {
        let mut s = main_phase();
        let protector = permanent(&mut s, P0, "Bastion Protector");
        let cub = permanent(&mut s, P0, "Bear Cub");
        let kiran = permanent(&mut s, P0, "Heart of Kiran");
        let caelorna = permanent(&mut s, P1, "Caelorna, Coral Tyrant");
        let otrimi = in_hand(&mut s, P0, "Otrimi, the Ever-Playful");
        let mut runner = s.build();
        designate_commander(&mut runner, kiran);
        designate_commander(&mut runner, caelorna);
        if is_commander {
            designate_commander(&mut runner, otrimi);
        }
        mutate(&mut runner, otrimi, cub, MergeSide::Top);

        let merged = if is_commander { (8, 8) } else { (6, 6) };
        for (id, expected, indestructible) in [
            (cub, merged, is_commander),
            (protector, (3, 3), false),
            (kiran, (4, 4), false),
            (caelorna, (0, 8), false),
        ] {
            let name = &runner.state().objects[&id].name;
            assert_eq!(power_toughness(&runner, id), expected, "{name}");
            assert_eq!(
                runner.state().objects[&id].has_keyword(&Keyword::Indestructible),
                indestructible,
                "{name}"
            );
        }
    }
}

/// T26. CR 903.3b: Brisela is a commander when either card of the meld pair is, although
/// Gisela's object represents the melded permanent. The arm without a commander is the
/// same board, and Shield Broker takes Brisela.
#[test]
fn a_permanent_melded_with_a_commander_is_not_a_noncommander_creature() {
    const GISELA: &str = "Gisela, the Broken Blade";
    const BRUNA: &str = "Bruna, the Fading Light";
    for commander in [Some(BRUNA), Some(GISELA), None] {
        let mut s = main_phase();
        let gisela = permanent(&mut s, P0, GISELA);
        let bruna = permanent(&mut s, P0, BRUNA);
        let cadet = permanent(&mut s, P0, "Eager Cadet");
        let grizzly = permanent(&mut s, P0, "Alpine Grizzly");
        in_library(&mut s, P1, "Bear Cub");
        let broker = in_hand(&mut s, P1, "Shield Broker");
        let mut runner = s.build();
        rehydrate_game_from_card_db(runner.state_mut(), db());
        if let Some(commander) = commander {
            let card = if commander == BRUNA { bruna } else { gisela };
            designate_commander(&mut runner, card);
        }

        advance_without_attacks(&mut runner, Phase::End);
        runner.advance_until_stack_empty();
        assert_complete(runner.state());
        let brisela = &runner.state().objects[&gisela];
        assert_eq!(brisela.name, "Brisela, Voice of Nightmares");
        assert_eq!(brisela.merged_components, [gisela, bruna]);

        advance_to_p1_main_phase(&mut runner);
        let mut legal = vec![cadet, grizzly];
        if commander.is_none() {
            legal.push(gisela);
        }
        assert_eq!(
            etb_prompt_targets(&mut runner, broker, P1),
            objects(&legal),
            "commander: {commander:?}"
        );
        if commander.is_none() {
            choose(&mut runner, gisela);
            assert_held(&runner, gisela, 1, P1);
        } else {
            choose(&mut runner, cadet);
            assert_held(&runner, cadet, 1, P1);
            assert_held(&runner, gisela, 0, P0);
        }
    }
}

/// T27. CR 508.1a + CR 903.3c: the attack declaration remembers that a merged permanent
/// is a commander. Neriv, Crackling Vanguard: "During any turn you attacked with a
/// commander, you may play those cards." Neriv itself is no commander here; the arm
/// where Otrimi is none exiles the same card and can't cast it.
#[test]
fn attacking_with_a_permanent_merged_with_a_commander_counts_as_a_commander() {
    for is_commander in [true, false] {
        let mut s = main_phase();
        let neriv = permanent(&mut s, P0, "Neriv, Crackling Vanguard");
        let cub = permanent(&mut s, P0, "Bear Cub");
        let mountain = s.add_basic_land(P0, ManaColor::Red);
        let otrimi = in_hand(&mut s, P0, "Otrimi, the Ever-Playful");
        let alarm = in_hand(&mut s, P0, "Raise the Alarm");
        let shock = in_library(&mut s, P0, "Shock");
        let mut runner = s.build();
        if is_commander {
            designate_commander(&mut runner, otrimi);
        }
        cast(&mut runner, alarm, &[]);
        mutate(&mut runner, otrimi, cub, MergeSide::Top);

        runner.advance_to_combat();
        let at_p1 = AttackTarget::Player(P1);
        runner
            .declare_attackers(&[(neriv, at_p1), (cub, at_p1)])
            .expect("both creatures can attack");
        runner.advance_until_stack_empty();
        assert_complete(runner.state());
        assert_eq!(zone(&runner, shock), Zone::Exile, "one token name");
        assert_eq!(
            runner.state().objects[&shock].casting_permissions.len(),
            1,
            "reach: the exiled card carries Neriv's permission"
        );
        assert!(!runner.state().objects[&mountain].tapped);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));

        if is_commander {
            let outcome = runner.cast(shock).target_player(P1).resolve();
            assert_eq!(outcome.life_delta(P1), -2);
            assert_complete(runner.state());
            assert!(in_graveyard_of(&runner, shock, P0));
        } else {
            let action = cast_action(&runner, shock);
            let result = runner.act(action);
            assert!(
                matches!(&result, Err(EngineError::InvalidAction(reason))
                    if reason == "Card is not in a castable zone"),
                "got {result:?}"
            );
            assert_eq!(zone(&runner, shock), Zone::Exile);
        }
    }
}

/// T28. CR 701.50a + CR 903.3c: the snapshot of a conniving merged permanent records that
/// it is a commander. No printed card asks for it, so this reads the event itself.
#[test]
fn the_connive_snapshot_of_a_merged_commander_is_a_commander() {
    for is_commander in [true, false] {
        let mut s = main_phase();
        s.add_basic_land(P0, ManaColor::Black);
        let vault = permanent(&mut s, P0, "Spymaster's Vault");
        let cub = permanent(&mut s, P0, "Bear Cub");
        let cadet = permanent(&mut s, P0, "Eager Cadet");
        let otrimi = in_hand(&mut s, P0, "Otrimi, the Ever-Playful");
        let shock = in_hand(&mut s, P0, "Shock");
        let drawn = in_library(&mut s, P0, "Alpine Grizzly");
        let mut runner = s.build();
        if is_commander {
            designate_commander(&mut runner, otrimi);
        }
        mutate(&mut runner, otrimi, cub, MergeSide::Top);
        // One creature died this turn, so the merged permanent connives 1.
        cast(&mut runner, shock, &[cadet]);
        assert!(in_graveyard_of(&runner, cadet, P0));

        let outcome = runner.activate(vault, 1).target_object(cub).resolve();
        let recorded: Vec<bool> = outcome
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::EffectResolved {
                    kind: EffectKind::Connive,
                    subject: Some(subject),
                    ..
                } if subject.identity.object_id == cub => Some(subject.is_commander),
                _ => None,
            })
            .collect();
        assert_eq!(recorded, [is_commander]);
        assert_complete(runner.state());
        assert!(in_graveyard_of(&runner, drawn, P0));
        assert_eq!(power_toughness(&runner, cub), (7, 7));
    }
}

/// What the stolen creature attacks in one arm of the block-exception rows.
#[derive(Debug, Clone, Copy)]
enum Defended {
    Owner,
    OwnersPlaneswalker,
    /// A Siege the owner controls and the third player protects.
    OwnersBattle,
    ThirdPlayer,
    ThirdPlayersPlaneswalker,
    /// A Siege the third player controls and the owner protects.
    BattleTheOwnerProtects,
}

/// CR 310.12a: put a real Siege on the battlefield with its protector chosen.
fn siege(runner: &mut GameRunner, id: ObjectId, protector: PlayerId) {
    let obj = runner.state_mut().objects.get_mut(&id).expect("the battle");
    let defense = obj
        .defense(Reader::Outside)
        .expect("a battle has printed defense");
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

/// CR 508.1b + CR 509.1b: Become the Pilot's "You control enchanted creature.
/// Enchanted creature gets +2/+2 and can't be blocked unless it's attacking its
/// owner or a permanent its owner controls." P0 casts it on P1's Bear Cub and
/// attacks with the Cub on a later turn. Eager Cadet attacks alongside, so the
/// defending player's blocker is shown able to block in every arm.
#[test]
fn become_the_pilot_can_be_blocked_only_while_attacking_its_owner_or_their_permanent() {
    const P2: PlayerId = PlayerId(2);
    for (defended, defending, blockable) in [
        (Defended::Owner, P1, true),
        (Defended::OwnersPlaneswalker, P1, true),
        (Defended::OwnersBattle, P2, true),
        (Defended::ThirdPlayer, P2, false),
        (Defended::ThirdPlayersPlaneswalker, P2, false),
        (Defended::BattleTheOwnerProtects, P1, false),
    ] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.with_mana_pool(P0, plenty_of_mana());
        for player in [P0, P1, P2] {
            for _ in 0..4 {
                in_library(&mut s, player, "Eager Cadet");
            }
        }
        let cub = permanent(&mut s, P1, "Bear Cub");
        let cadet = permanent(&mut s, P0, "Eager Cadet");
        let blockers = [
            permanent(&mut s, P1, "Alpine Grizzly"),
            permanent(&mut s, P2, "Alpine Grizzly"),
        ];
        let walkers = [
            permanent(&mut s, P1, "Ajani Goldmane"),
            permanent(&mut s, P2, "Ajani Goldmane"),
        ];
        let battles = [
            permanent(&mut s, P1, "Invasion of Alara"),
            permanent(&mut s, P2, "Invasion of Alara"),
        ];
        let pilot = in_hand(&mut s, P0, "Become the Pilot");
        // Set the phase last: the entries above leave their own priority window.
        s.at_phase(Phase::PreCombatMain);
        let mut runner = s.build();
        siege(&mut runner, battles[0], P2);
        siege(&mut runner, battles[1], P1);

        cast(&mut runner, pilot, &[cub]);
        assert_eq!(attached_to(&runner, pilot), Some(cub));
        assert_eq!(controller(&runner, cub), P0);
        assert_eq!(runner.state().objects[&cub].owner, P1);
        assert_eq!(power_toughness(&runner, cub), (4, 4));

        for player in [P1, P2, P0] {
            advance_without_attacks(&mut runner, Phase::Upkeep);
            assert_eq!(runner.state().active_player, player, "{defended:?}");
            runner.advance_to_phase(Phase::PreCombatMain);
        }

        let target = match defended {
            Defended::Owner => AttackTarget::Player(P1),
            Defended::OwnersPlaneswalker => AttackTarget::Planeswalker(walkers[0]),
            Defended::OwnersBattle => AttackTarget::Battle(battles[0]),
            Defended::ThirdPlayer => AttackTarget::Player(P2),
            Defended::ThirdPlayersPlaneswalker => AttackTarget::Planeswalker(walkers[1]),
            Defended::BattleTheOwnerProtects => AttackTarget::Battle(battles[1]),
        };
        let blocker = blockers[usize::from(defending == P2)];
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(cub, target), (cadet, target)])
            .expect("both creatures can attack");
        pass(&mut runner);
        pass(&mut runner);
        pass(&mut runner);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { player, .. } if player == defending
            ),
            "{defended:?}: {:?}",
            runner.state().waiting_for
        );

        let on_cub = runner.declare_blockers(&[(blocker, cub)]);
        if blockable {
            on_cub.unwrap_or_else(|error| panic!("{defended:?}: {error:?}"));
        } else {
            assert!(
                matches!(on_cub, Err(EngineError::InvalidAction(_))),
                "{defended:?}: {on_cub:?}"
            );
            runner
                .declare_blockers(&[(blocker, cadet)])
                .unwrap_or_else(|error| panic!("{defended:?} reach: {error:?}"));
        }
        assert!(in_combat(&runner, blocker), "{defended:?}");
    }
}

/// Saves written by the released v0.153.0 engine, which offered the shield counter
/// on a state-based destruction. Each is parked on the CR 616.1 ordering prompt for
/// Axebane Beast: lethal damage after Disfigure, with a shield counter from Boon of
/// Safety and either a Death Ward regeneration shield or Hyena Umbra. See
/// `../fixtures/v0_153_0_shield_sba_prompt.provenance`.
const V0_153_0_SHIELD_AND_REGENERATION: &str =
    include_str!("../fixtures/v0_153_0_shield_regeneration_sba_prompt.json");
const V0_153_0_SHIELD_AND_UMBRA: &str =
    include_str!("../fixtures/v0_153_0_shield_umbra_sba_prompt.json");

fn restore(saved: &str) -> GameRunner {
    let state = serde_json::from_str::<PersistedGameState>(saved)
        .expect("the old save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the old save is admissible")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db(state, db());
            Ok(())
        })
        .expect("the rehydrated save is publishable");
    GameRunner::from_state(state)
}

fn named(runner: &GameRunner, name: &str) -> ObjectId {
    let mut found = runner
        .state()
        .objects
        .values()
        .filter(|object| object.name == name);
    let id = found.next().expect(name).id;
    assert!(found.next().is_none(), "one {name}");
    id
}

/// CR 122.1c + CR 704.5g: whichever option a restored v0.153.0 prompt is answered
/// with, the shield counter does not replace the state-based destruction. The other
/// effect on the prompt applies and the counter stays.
#[test]
fn an_older_save_on_the_ordering_prompt_keeps_the_shield_at_a_state_based_destruction() {
    for (saved, other) in [
        (V0_153_0_SHIELD_AND_REGENERATION, "Death Ward"),
        (V0_153_0_SHIELD_AND_UMBRA, "Hyena Umbra"),
    ] {
        for index in [0, 1] {
            let mut runner = restore(saved);
            let beast = named(&runner, "Axebane Beast");
            let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for
            else {
                panic!("{other}: {:?}", runner.state().waiting_for);
            };
            assert_eq!(candidates.len(), 2, "{other}: reach, the old prompt");
            assert_eq!(shields(&runner, beast), 1, "{other}");
            assert_eq!(
                damage(&runner, beast),
                if other == "Hyena Umbra" { 4 } else { 2 }
            );

            let events = runner
                .act(GameAction::ChooseReplacement { index })
                .expect("either option answers the prompt")
                .events;

            assert_complete(runner.state());
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "{other} {index}: {:?}",
                runner.state().waiting_for
            );
            assert_eq!(zone(&runner, beast), Zone::Battlefield, "{other} {index}");
            assert_eq!(shields(&runner, beast), 1, "{other} {index}");
            assert_eq!(shield_removals(&events, beast), Vec::<u32>::new());
            assert_eq!(damage(&runner, beast), 0, "{other} {index}");
            if other == "Death Ward" {
                assert_eq!(regenerations(&events, beast), 1, "{index}");
                assert!(runner.state().objects[&beast].tapped, "{index}");
            } else {
                let umbra = named(&runner, "Hyena Umbra");
                assert_eq!(zone(&runner, umbra), Zone::Graveyard, "{index}");
                assert_eq!(regenerations(&events, beast), 0, "{index}");
            }
        }
    }
}

/// Saves written by the released v0.153.0 engine, which read a merged commander as
/// a noncommander creature. Three players; each opponent has a commander merged under
/// a creature, and Shield Broker's trigger is parked on its target. The second save
/// also has an Alpine Grizzly. See `../fixtures/v0_153_0_shield_sba_prompt.provenance`.
const V0_153_0_ONLY_MERGED_COMMANDERS: &str =
    include_str!("../fixtures/v0_153_0_broker_only_merged_commanders.json");
const V0_153_0_WITH_PLAIN_CREATURE: &str =
    include_str!("../fixtures/v0_153_0_broker_with_plain_creature.json");

/// CR 903.3c: a prompt that offers only merged commanders has no legal answer, so
/// the save is refused. With a noncommander creature also offered it restores, and
/// only that creature can be chosen.
#[test]
fn an_older_target_prompt_offering_only_merged_commanders_is_refused() {
    let load = |saved: &str| {
        serde_json::from_str::<PersistedGameState>(saved)
            .expect("the old save decodes")
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .and_then(|prepared| {
                prepared.finalize_after_rehydration(|state| {
                    rehydrate_game_from_card_db(state, db());
                    Ok(())
                })
            })
    };
    let refused = load(V0_153_0_ONLY_MERGED_COMMANDERS);
    assert!(
        matches!(
            &refused,
            Err(PersistedRestoreError::RehydrationFailed(reason))
                if reason.contains("only merged commanders")
        ),
        "got {:?}",
        refused.err()
    );

    let mut runner = GameRunner::from_state(
        load(V0_153_0_WITH_PLAIN_CREATURE).expect("an answerable prompt restores"),
    );
    let grizzly = named(&runner, "Alpine Grizzly");
    let merged = named(&runner, "Bear Cub");
    let answer = |id| GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    };
    let rejected = runner.act(answer(merged));
    assert!(
        matches!(rejected, Err(EngineError::InvalidAction(_))),
        "got {rejected:?}"
    );
    runner
        .act(answer(grizzly))
        .expect("the noncommander creature is legal");
    runner.advance_until_stack_empty();
    assert_held(&runner, grizzly, 1, P0);
}

/// A restored prompt that offers only merged commanders is kept when its filter
/// accepts them. Skyfire Kirin's reads the mana value of the spell that fired it,
/// so the restore check has to read the slot with that event.
#[test]
fn a_restored_event_dependent_prompt_keeps_its_merged_commander_targets() {
    let mut s = main_phase();
    let kirin = permanent(&mut s, P0, "Skyfire Kirin");
    let cubs = [
        permanent(&mut s, P0, "Bear Cub"),
        permanent(&mut s, P0, "Bear Cub"),
    ];
    let gemrazers = [
        in_hand(&mut s, P0, "Gemrazer"),
        in_hand(&mut s, P0, "Gemrazer"),
    ];
    let kami = in_hand(&mut s, P0, "Kami of Ancient Law");
    let mut runner = s.build();
    for (gemrazer, cub) in gemrazers.into_iter().zip(cubs) {
        designate_commander(&mut runner, gemrazer);
        mutate(&mut runner, gemrazer, cub, MergeSide::Bottom);
    }
    let action = cast_action(&runner, kami);
    runner.act(action).expect("Kami of Ancient Law can be cast");
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected Skyfire Kirin's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        sorted(sole_slot_targets(target_slots)),
        sorted(objects(&cubs)),
        "reach: only the merged commanders have mana value 2, not Kirin ({kirin:?})"
    );
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the game saves");

    let mut restored = restore(&saved);
    restored
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(cubs[0])),
        })
        .expect("a merged commander is still a legal target");
    assert!(
        restored
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == kirin),
        "the trigger is on the stack"
    );
}
