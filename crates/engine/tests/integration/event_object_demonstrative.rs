//! "that <permanent>" and "the other creature" name the object a trigger event
//! happened to (CR 608.2k). Three players; verbatim MTGJSON Oracle text.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::morph::play_face_down;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::parser::oracle::parse_oracle_text;
use engine::parser::oracle_trigger::parse_trigger_line;
use engine::types::ability::{AbilityDefinition, Effect, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const PINE_WALKER: &str = "Morph {4}{G} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)\nWhenever this creature or another creature you control is turned face up, untap that creature.";
const BIRCHLORE_RANGERS: &str = "Tap two untapped Elves you control: Add one mana of any color.\nMorph {G} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const ZOETIC_CAVERN: &str = "{T}: Add {C}.\nMorph {2} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const KROS: &str = "At the beginning of your upkeep, put a shield counter on target creature an opponent controls.\nWhenever you put one or more counters on a creature you don't control, tap that creature and goad it. It gains trample until your next turn. (Until your next turn, that creature attacks each combat if able and attacks a player other than you if able.)";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const PRICE_OF_GLORY: &str =
    "Whenever a player taps a land for mana, if it's not that player's turn, destroy that land.";
const TREASURE_NABBER: &str = "Whenever an opponent taps an artifact for mana, gain control of that artifact until the end of your next turn.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const SHATTER: &str = "Destroy target artifact.";
const CAPTAINS_HOOK: &str = "Equipped creature gets +2/+0, has menace, and is a Pirate in addition to its other creature types.\nWhenever this Equipment becomes unattached from a permanent, destroy that permanent.\nEquip {1}";
const GRAFTED_WARGEAR: &str = "Equipped creature gets +3/+2.\nWhenever this Equipment becomes unattached from a permanent, sacrifice that permanent.\nEquip {0}";
const MURDER: &str = "Destroy target creature.";
const TEYSA: &str = "Vigilance, protection from creatures\nWhenever a creature deals combat damage to you, destroy that creature. Create a 1/1 white and black Spirit creature token with flying.";
const STAFF_ROOM: &str = "Whenever a creature you control deals combat damage to a player, turn that creature face up or put a +1/+1 counter on it.";
const HIXUS: &str = "Flash (You may cast this spell any time you could cast an instant.)\nWhenever a creature deals combat damage to you, if Hixus entered this turn, exile that creature until Hixus leaves the battlefield. (That creature returns under its owner's control.)";
const VENOMOUS_FANGS: &str =
    "Enchant creature\nWhenever enchanted creature deals damage to a creature, destroy the other creature.";
const CHARISMA: &str = "Enchant creature\nWhenever enchanted creature deals damage to a creature, gain control of the other creature for as long as this Aura remains on the battlefield.";
const DEMYSTIFY: &str = "Destroy target enchantment.";

fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for _ in 0..6 {
            scenario.add_card_to_library_top(player, "Library Card");
        }
    }
    scenario
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn controller(runner: &mut GameRunner, id: ObjectId) -> PlayerId {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    runner.state().objects[&id].controller
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, ty: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(ty, ObjectId(0), false, vec![]);
        runner.state_mut().players[usize::from(player.0)]
            .mana_pool
            .add(unit);
    }
}

fn assert_priority(runner: &GameRunner, expected: PlayerId) {
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::Priority { player } if *player == expected),
        "expected priority for {expected:?}, got {:?}",
        runner.state().waiting_for
    );
}

/// The completion boundary: empty stack and the active player's priority.
fn assert_resolved(runner: &GameRunner, active: PlayerId) {
    assert!(runner.state().stack.is_empty());
    assert_priority(runner, active);
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..2 {
        if matches!(&runner.state().waiting_for, WaitingFor::Priority { player: holder } if *holder == player)
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_priority(runner, player);
}

/// Drive public actions until `done`, declaring no attackers.
fn drive(
    runner: &mut GameRunner,
    blocks: &[(ObjectId, ObjectId)],
    done: impl Fn(&GameState) -> bool,
) {
    for _ in 0..300 {
        if done(runner.state()) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attacks");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(blocks).expect("blocks");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("never reached the wanted state");
}

fn combat_over(state: &GameState) -> bool {
    state.phase == Phase::PostCombatMain
        && state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

fn make_active(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn attack(runner: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(defender)))
        .collect();
    runner.declare_attackers(&attacks).expect("legal attack");
}

fn put_face_down(runner: &mut GameRunner, player: PlayerId, id: ObjectId) {
    play_face_down(runner.state_mut(), player, id, &mut Vec::new()).expect("face down");
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.summoning_sick = false;
    assert!(obj.face_down, "reach-guard: face down on the battlefield");
}

fn set_tapped(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
}

fn turn_up(runner: &mut GameRunner, id: ObjectId) {
    runner
        .act(GameAction::TurnFaceUp {
            object_id: id,
            x: Some(0),
        })
        .expect("turn face up");
    assert!(!runner.state().objects[&id].face_down);
}

fn tap_for_mana(runner: &mut GameRunner, source_id: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("mana ability");
}

#[test]
fn pine_walker_untaps_itself_when_turned_up() {
    let mut scenario = board();
    let walker = scenario
        .add_creature_to_hand_from_oracle(P0, "Pine Walker", 5, 5, PINE_WALKER)
        .id();
    let other = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p2 = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    put_face_down(&mut runner, P0, walker);
    for id in [walker, other, p1, p2] {
        set_tapped(&mut runner, id);
    }

    add_mana(&mut runner, P0, ManaType::Green, 5);
    turn_up(&mut runner, walker);
    assert_eq!(runner.state().stack.len(), 1, "the trigger is on the stack");
    runner.advance_until_stack_empty();

    assert!(!runner.state().objects[&walker].tapped);
    for id in [other, p1, p2] {
        assert!(runner.state().objects[&id].tapped);
    }
    assert_resolved(&runner, P0);
}

#[test]
fn pine_walker_untaps_the_creature_turned_up_and_ignores_opponents() {
    let mut scenario = board();
    let walker = scenario
        .add_creature_from_oracle(P0, "Pine Walker", 5, 5, PINE_WALKER)
        .id();
    let mine = scenario
        .add_creature_to_hand_from_oracle(P0, "Birchlore Rangers", 1, 1, BIRCHLORE_RANGERS)
        .id();
    let theirs = scenario
        .add_creature_to_hand_from_oracle(P1, "Birchlore Rangers", 1, 1, BIRCHLORE_RANGERS)
        .id();
    let p2 = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    put_face_down(&mut runner, P0, mine);
    put_face_down(&mut runner, P1, theirs);
    for id in [walker, mine, theirs, p2] {
        set_tapped(&mut runner, id);
    }

    add_mana(&mut runner, P0, ManaType::Green, 1);
    turn_up(&mut runner, mine);
    runner.advance_until_stack_empty();
    assert!(!runner.state().objects[&mine].tapped);
    assert!(runner.state().objects[&walker].tapped);
    assert_resolved(&runner, P0);

    pass_to(&mut runner, P1);
    add_mana(&mut runner, P1, ManaType::Green, 1);
    turn_up(&mut runner, theirs);
    assert!(runner.state().stack.is_empty(), "no trigger for P1's");
    assert!(runner.state().objects[&theirs].tapped);
    assert_priority(&runner, P1);
}

#[test]
fn pine_walker_ignores_a_noncreature_turned_up() {
    let mut scenario = board();
    scenario.add_creature_from_oracle(P0, "Pine Walker", 5, 5, PINE_WALKER);
    let cavern = scenario
        .add_land_to_hand(P0, "Zoetic Cavern")
        .from_oracle_text(ZOETIC_CAVERN)
        .id();
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    scenario.add_creature(P2, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    put_face_down(&mut runner, P0, cavern);
    set_tapped(&mut runner, cavern);

    add_mana(&mut runner, P0, ManaType::Green, 2);
    turn_up(&mut runner, cavern);

    assert!(runner.state().objects[&cavern].tapped);
    assert_resolved(&runner, P0);
}

/// Kros in P0's upkeep, with the shield-counter trigger targeted at P1's creature.
fn kros_upkeep() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = board();
    scenario.at_phase(Phase::Untap);
    scenario.add_creature_from_oracle(P0, "Kros, Defense Contractor", 2, 4, KROS);
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bystander = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    let shift = scenario
        .add_spell_to_hand_from_oracle(P1, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::Upkeep);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::TriggerTargetSelection { player, .. } if *player == P0),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .expect("target P1's creature");
    (runner, victim, bystander, shift)
}

fn goaded_by_p0(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].goaded_by.contains(&P0)
}

#[test]
fn kros_taps_and_goads_the_creature_that_got_counters() {
    let (mut runner, victim, bystander, _) = kros_upkeep();
    runner.advance_until_stack_empty();

    assert!(runner.state().objects[&victim].tapped);
    assert!(goaded_by_p0(&runner, victim));
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    assert!(runner.state().objects[&victim].has_keyword(&Keyword::Trample));
    assert!(!runner.state().objects[&bystander].tapped);
    assert!(!goaded_by_p0(&runner, bystander));
    assert_resolved(&runner, P0);

    // CR 701.15b: on P1's turn the goaded creature attacks a player other than P0.
    drive(
        &mut runner,
        &[],
        |state| matches!(state.waiting_for, WaitingFor::DeclareAttackers { player, .. } if player == P1),
    );
    assert!(runner
        .declare_attackers(&[(victim, AttackTarget::Player(P0))])
        .is_err());
    runner
        .declare_attackers(&[(victim, AttackTarget::Player(P2))])
        .expect("attacking P2 is legal");
}

#[test]
fn kros_goads_an_already_tapped_creature() {
    let (mut runner, victim, _, _) = kros_upkeep();
    set_tapped(&mut runner, victim);
    runner.advance_until_stack_empty();

    assert!(runner.state().objects[&victim].tapped);
    assert!(goaded_by_p0(&runner, victim));
    assert_resolved(&runner, P0);
}

#[test]
fn kros_does_not_follow_a_blinked_creature() {
    let (mut runner, victim, _, shift) = kros_upkeep();
    for _ in 0..6 {
        if !runner.state().objects[&victim]
            .counters(Reader::Outside)
            .is_empty()
        {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Kros's trigger is on the stack"
    );
    pass_to(&mut runner, P1);
    runner.cast(shift).target_object(victim).resolve();

    assert_eq!(zone(&runner, victim), Zone::Battlefield);
    assert!(!runner.state().objects[&victim].tapped);
    assert!(!goaded_by_p0(&runner, victim));
    assert_resolved(&runner, P0);
}

#[test]
fn price_of_glory_destroys_each_land_tapped_off_turn() {
    let mut scenario = board();
    let price = scenario
        .add_enchantment_from_oracle(P0, "Price of Glory", PRICE_OF_GLORY)
        .id();
    let mine = scenario.add_basic_land(P0, ManaColor::Green);
    let first = scenario.add_basic_land(P1, ManaColor::Green);
    let second = scenario.add_basic_land(P2, ManaColor::Green);
    let mut runner = scenario.build();

    for (player, land) in [(P1, first), (P2, second)] {
        pass_to(&mut runner, player);
        tap_for_mana(&mut runner, land);
        assert_eq!(runner.state().stack.len(), 1);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, land), Zone::Graveyard);
        assert_resolved(&runner, P0);
    }

    tap_for_mana(&mut runner, mine);
    assert_resolved(&runner, P0);
    assert_eq!(zone(&runner, mine), Zone::Battlefield);
    assert_eq!(zone(&runner, price), Zone::Battlefield);
}

/// Treasure Nabber for P0, a Sol Ring for P1, and P1 holding priority.
fn nabber_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = board();
    let nabber = scenario
        .add_creature_from_oracle(P0, "Treasure Nabber", 3, 2, TREASURE_NABBER)
        .id();
    let ring = scenario
        .add_artifact_from_oracle(P1, "Sol Ring", SOL_RING)
        .id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P1, "Shatter", true, SHATTER)
        .id();
    scenario.add_creature(P2, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    pass_to(&mut runner, P1);
    tap_for_mana(&mut runner, ring);
    assert_eq!(runner.state().stack.len(), 1);
    (runner, nabber, ring, shatter)
}

#[test]
fn treasure_nabber_keeps_the_artifact_through_its_next_turn() {
    let (mut runner, nabber, ring, _) = nabber_board();
    runner.advance_until_stack_empty();
    assert_eq!(controller(&mut runner, ring), P0);
    assert_eq!(controller(&mut runner, nabber), P0);
    assert_resolved(&runner, P0);

    let turn = runner.state().turn_number;
    drive(&mut runner, &[], |state| {
        state.turn_number > turn && state.active_player == P0 && state.phase == Phase::PreCombatMain
    });
    assert_eq!(controller(&mut runner, ring), P0);

    drive(&mut runner, &[], |state| {
        state.active_player == P1 && state.phase == Phase::PreCombatMain
    });
    assert_eq!(controller(&mut runner, ring), P1);
}

#[test]
fn treasure_nabber_takes_nothing_once_the_artifact_left() {
    let (mut runner, nabber, ring, shatter) = nabber_board();
    runner.cast(shatter).target_object(ring).resolve();

    assert_eq!(zone(&runner, ring), Zone::Graveyard);
    assert_eq!(controller(&mut runner, ring), P1);
    assert_eq!(controller(&mut runner, nabber), P0);
    assert_resolved(&runner, P0);
}

/// An Equipment of P0's on the first of P0's two creatures. Returns (runner,
/// Equipment, creatures, Murder, Cloudshift).
fn equipped(
    name: &str,
    text: &str,
    equip_cost: usize,
) -> (GameRunner, ObjectId, [ObjectId; 4], ObjectId, ObjectId) {
    let mut scenario = board();
    let first = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let second = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let p1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p2 = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let equipment = scenario
        .add_creature(P0, name, 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(text)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Colorless, equip_cost);
    runner.activate(equipment, 0).target_object(first).resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(first))
    );
    assert_resolved(&runner, P0);
    (runner, equipment, [first, second, p1, p2], murder, shift)
}

fn equipped_hook() -> (GameRunner, ObjectId, [ObjectId; 4], ObjectId, ObjectId) {
    equipped("Captain's Hook", CAPTAINS_HOOK, 1)
}

/// CR 400.7: the equipped creature is blinked, so the permanent the Equipment
/// came off no longer exists and the returned one is left alone.
fn blinked_host_survives(name: &str, text: &str, equip_cost: usize) {
    let (mut runner, equipment, creatures, _, shift) = equipped(name, text, equip_cost);
    let first = creatures[0];
    let before = runner.state().objects[&first].incarnation;
    let _ = runner.cast(shift).target_object(first).commit();
    for _ in 0..3 {
        if runner.state().objects[&first].incarnation != before {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_ne!(runner.state().objects[&first].incarnation, before);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the unattach trigger is on the stack"
    );
    runner.advance_until_stack_empty();

    for id in creatures {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
    }
    assert_eq!(zone(&runner, equipment), Zone::Battlefield);
    assert_eq!(runner.state().objects[&equipment].attached_to, None);
    assert_resolved(&runner, P0);
}

#[test]
fn captains_hook_spares_the_blinked_creature() {
    blinked_host_survives("Captain's Hook", CAPTAINS_HOOK, 1);
}

#[test]
fn grafted_wargear_spares_the_blinked_creature() {
    blinked_host_survives("Grafted Wargear", GRAFTED_WARGEAR, 0);
}

#[test]
fn captains_hook_destroys_the_creature_it_left() {
    let (mut runner, hook, [first, second, p1, p2], _, _) = equipped_hook();
    add_mana(&mut runner, P0, ManaType::Colorless, 1);
    runner.activate(hook, 0).target_object(second).resolve();

    assert_eq!(zone(&runner, first), Zone::Graveyard);
    for id in [second, p1, p2, hook] {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
    }
    assert_resolved(&runner, P0);
}

#[test]
fn captains_hook_destroys_nothing_else_when_the_equipped_creature_dies() {
    let (mut runner, hook, [first, second, p1, p2], murder, _) = equipped_hook();
    runner.cast(murder).target_object(first).resolve();

    assert_eq!(zone(&runner, first), Zone::Graveyard);
    for id in [second, p1, p2, hook] {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
    }
    assert_resolved(&runner, P0);
}

#[test]
fn teysa_destroys_each_creature_that_connects() {
    let mut scenario = board();
    let teysa = scenario
        .add_creature_from_oracle(P0, "Teysa, Envoy of Ghosts", 4, 4, TEYSA)
        .id();
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let second = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let p2 = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    make_active(&mut runner, P1);

    attack(&mut runner, &[first, second], P0);
    drive(&mut runner, &[], combat_over);

    assert_eq!(zone(&runner, first), Zone::Graveyard);
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    assert_eq!(zone(&runner, teysa), Zone::Battlefield);
    assert_eq!(zone(&runner, p2), Zone::Battlefield);
    let spirits = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.controller == P0)
        .count();
    assert_eq!(spirits, 2);
    assert_resolved(&runner, P1);
}

/// A face-down attacker of P0 connects with Staff Room out; `branch` is chosen.
fn staff_room(branch: usize) -> (GameRunner, ObjectId) {
    let mut scenario = board();
    scenario.add_enchantment_from_oracle(P0, "Staff Room", STAFF_ROOM);
    let attacker = scenario
        .add_creature_to_hand_from_oracle(P0, "Birchlore Rangers", 1, 1, BIRCHLORE_RANGERS)
        .id();
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    scenario.add_creature(P2, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    put_face_down(&mut runner, P0, attacker);

    attack(&mut runner, &[attacker], P1);
    drive(&mut runner, &[], |state| {
        matches!(state.waiting_for, WaitingFor::ChooseOneOfBranch { .. })
    });
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseOneOfBranch { player, .. } if *player == P0)
    );
    runner
        .act(GameAction::ChooseBranch { index: branch })
        .expect("choose a branch");
    assert_resolved(&runner, P0);
    (runner, attacker)
}

#[test]
fn staff_room_turns_the_attacker_face_up() {
    let (runner, attacker) = staff_room(0);
    assert!(!runner.state().objects[&attacker].face_down);
}

#[test]
fn staff_room_counter_branch_still_works() {
    let (runner, attacker) = staff_room(1);
    let obj = &runner.state().objects[&attacker];
    assert!(obj.face_down);
    assert_eq!(
        obj.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
        Some(&1)
    );
}

/// P1's creature attacks P0 and Hixus is flashed in before damage.
fn hixus_flashed_in() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = board();
    let attacker = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p2 = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let hixus = scenario
        .add_creature_to_hand_from_oracle(P0, "Hixus, Prison Warden", 4, 4, HIXUS)
        .flash()
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    make_active(&mut runner, P1);
    attack(&mut runner, &[attacker], P0);
    pass_to(&mut runner, P0);
    runner.cast(hixus).resolve();
    assert_eq!(zone(&runner, hixus), Zone::Battlefield);
    assert_eq!(zone(&runner, p2), Zone::Battlefield);
    (runner, attacker, hixus, murder)
}

#[test]
fn hixus_exiles_the_attacker_until_it_leaves() {
    let (mut runner, attacker, hixus, murder) = hixus_flashed_in();
    drive(&mut runner, &[], combat_over);
    assert_eq!(zone(&runner, attacker), Zone::Exile);
    assert_resolved(&runner, P1);

    pass_to(&mut runner, P0);
    runner.cast(murder).target_object(hixus).resolve();
    assert_eq!(zone(&runner, attacker), Zone::Battlefield);
    assert_eq!(controller(&mut runner, attacker), P1);
    assert_resolved(&runner, P1);
}

#[test]
fn hixus_exiles_nothing_if_it_left_first() {
    let (mut runner, attacker, hixus, murder) = hixus_flashed_in();
    drive(&mut runner, &[], |state| !state.stack.is_empty());
    pass_to(&mut runner, P0);
    runner.cast(murder).target_object(hixus).resolve();

    assert_eq!(zone(&runner, hixus), Zone::Graveyard);
    assert_eq!(zone(&runner, attacker), Zone::Battlefield);
    assert_resolved(&runner, P1);
}

#[test]
fn hixus_that_entered_earlier_exiles_nothing() {
    let mut scenario = board();
    scenario.add_creature_from_oracle(P0, "Hixus, Prison Warden", 4, 4, HIXUS);
    let attacker = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_creature(P2, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    make_active(&mut runner, P1);

    attack(&mut runner, &[attacker], P0);
    drive(&mut runner, &[], combat_over);

    assert_eq!(zone(&runner, attacker), Zone::Battlefield);
    assert_resolved(&runner, P1);
}

/// `aura` (P0's) on a 2/2 attacker of `attacking`, blocked by the other
/// player's 1/8. Returns (runner, enchanted, blocker, aura, Demystify).
fn aura_combat(
    name: &str,
    text: &str,
    attacking: PlayerId,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let defending = if attacking == P0 { P1 } else { P0 };
    let mut scenario = board();
    let enchanted = scenario.add_creature(attacking, "Grizzly Bears", 2, 2).id();
    let blocker = scenario.add_creature(defending, "Wall Guard", 1, 8).id();
    scenario.add_creature(P2, "Grizzly Bears", 2, 2);
    let aura = scenario
        .add_creature(P0, name, 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(text)
        .id();
    let demystify = scenario
        .add_spell_to_hand_from_oracle(P0, "Demystify", true, DEMYSTIFY)
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, enchanted);
    make_active(&mut runner, attacking);

    attack(&mut runner, &[enchanted], defending);
    drive(&mut runner, &[(blocker, enchanted)], combat_over);
    assert_resolved(&runner, attacking);
    (runner, enchanted, blocker, aura, demystify)
}

#[test]
fn venomous_fangs_destroys_the_damaged_creature() {
    for attacking in [P0, P1] {
        let (runner, enchanted, blocker, _, _) =
            aura_combat("Venomous Fangs", VENOMOUS_FANGS, attacking);
        assert_eq!(zone(&runner, blocker), Zone::Graveyard);
        assert_eq!(zone(&runner, enchanted), Zone::Battlefield);
    }
}

#[test]
fn charisma_takes_the_damaged_creature_while_it_remains() {
    let (mut runner, enchanted, blocker, aura, demystify) = aura_combat("Charisma", CHARISMA, P0);
    assert_eq!(controller(&mut runner, blocker), P0);
    assert_eq!(controller(&mut runner, enchanted), P0);

    runner.cast(demystify).target_object(aura).resolve();
    assert_eq!(zone(&runner, aura), Zone::Graveyard);
    assert_eq!(controller(&mut runner, blocker), P1);
    assert_resolved(&runner, P0);
}

/// Every effect of `def`, through sub-abilities and delayed triggers.
fn effects<'a>(def: &'a AbilityDefinition, out: &mut Vec<&'a Effect>) {
    match &*def.effect {
        Effect::CreateDelayedTrigger { effect, .. } => effects(effect, out),
        effect => out.push(effect),
    }
    if let Some(sub) = &def.sub_ability {
        effects(sub, out);
    }
}

/// The object filters of `def`, which must have parsed completely.
fn targets(def: &AbilityDefinition) -> Vec<TargetFilter> {
    let mut found = Vec::new();
    effects(def, &mut found);
    assert!(
        !found
            .iter()
            .any(|effect| matches!(effect, Effect::Unimplemented { .. })),
        "{found:?}"
    );
    found
        .iter()
        .filter_map(|effect| effect.target_filter().cloned())
        .collect()
}

fn trigger_targets(text: &str, name: &str) -> Vec<TargetFilter> {
    let def = parse_trigger_line(text, name);
    targets(def.execute.as_deref().expect("trigger body"))
}

/// SHAPE: each printed event line binds its demonstrative to the event object.
#[test]
fn event_demonstrative_binds_the_event_object() {
    for (name, line) in [
        ("Pine Walker", PINE_WALKER.lines().nth(1)),
        ("Kros, Defense Contractor", KROS.lines().nth(1)),
        ("Price of Glory", PRICE_OF_GLORY.lines().next()),
        ("Captain's Hook", CAPTAINS_HOOK.lines().nth(1)),
        ("Teysa, Envoy of Ghosts", TEYSA.lines().nth(1)),
    ] {
        let line = line.expect("printed trigger line");
        let line = line.split(" (").next().expect("text before reminder");
        let found = trigger_targets(line, name);
        assert_eq!(
            found.first(),
            Some(&TargetFilter::TriggeringSource),
            "{name}: {found:?}"
        );
    }
}

/// SHAPE: the two Vanguard cards, which the engine can't play (CR 313.4).
#[test]
fn vanguard_faces_bind_the_event_object() {
    let greven = parse_trigger_line(
        "Whenever a creature you control deals damage to a creature, destroy the other creature. It can't be regenerated.",
        "Greven il-Vec",
    );
    let body = greven.execute.as_deref().expect("trigger body");
    assert!(
        matches!(
            &*body.effect,
            Effect::Destroy {
                target: TargetFilter::EventTarget,
                cant_regenerate: true,
            }
        ),
        "{:?}",
        body.effect
    );

    let phage = parse_oracle_text(
        "Pay 1 life: Until end of turn, whenever a creature deals combat damage to you, destroy that creature.",
        "Phage the Untouchable Avatar",
        &[],
        &["Vanguard".to_string()],
        &[],
    );
    assert_eq!(
        targets(&phage.abilities[0]),
        vec![TargetFilter::TriggeringSource]
    );
}

/// SHAPE: neighbours whose referent is not the event's permanent.
#[test]
fn neighbouring_referents_are_unchanged() {
    assert_eq!(
        trigger_targets(
            "Whenever a Sliver deals combat damage to a creature, destroy that creature. It can't be regenerated.",
            "Toxin Sliver",
        ),
        vec![TargetFilter::EventTarget]
    );
    for (name, text) in [
        (
            "Venom",
            "Whenever enchanted creature blocks or becomes blocked by a non-Wall creature, destroy the other creature at end of combat.",
        ),
        (
            "Mammoth Harness",
            "Whenever enchanted creature blocks or becomes blocked by a creature, the other creature gains first strike until end of turn.",
        ),
        (
            "Yuriko, the Tiger's Shadow",
            "Whenever a Ninja you control deals combat damage to a player, reveal the top card of your library and put that card into your hand. Each opponent loses life equal to that card's mana value.",
        ),
        (
            "Hardened Bonds",
            "Whenever a +1/+1 counter is put on a creature you control, seek a creature card. That card perpetually gets +1/+1. This ability triggers only once each turn.",
        ),
        (
            "Liliana's Talent",
            "Whenever a creature deals damage to enchanted planeswalker, destroy that creature.",
        ),
    ] {
        let found = trigger_targets(text, name);
        assert!(
            !found.contains(&TargetFilter::TriggeringSource),
            "{name}: {found:?}"
        );
    }
    let vraska = parse_oracle_text(
        "[+1]: Until your next turn, whenever a creature deals combat damage to Vraska, destroy that creature.",
        "Vraska the Unseen",
        &[],
        &["Planeswalker".to_string()],
        &["Vraska".to_string()],
    );
    let found = targets(&vraska.abilities[0]);
    assert!(
        !found.contains(&TargetFilter::TriggeringSource),
        "{found:?}"
    );
}
