//! Rose Room Treasurer: "Alliance — Whenever another creature you control
//! enters, create a Treasure token if this is the first or second time this
//! ability has resolved this turn. Otherwise, you may pay {X}. When you do, this
//! creature deals X damage to any target."
//!
//! Every row casts real spells and answers each prompt until the stack is empty.
//! Rose Room Treasurer is built from its verbatim Oracle text by the real parser
//! (three rows use the committed card record instead); every other card is the
//! printed card.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    AbilityResolutionKey, AutoMayChoice, LoopDetectionMode, ManaAmountComposition,
    MayTriggerAutoChoiceScope, PayableResource, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{
    accept_shortcut, advance_until_stack_empty_and_collect_events as settle, assert_damage_dealt,
    assert_no_damage_to, named_on_battlefield, offered_shortcut_count, shared_card_db,
};

const ROSE_ROOM: &str = "Rose Room Treasurer";
const ROSE_ROOM_TEXT: &str = "Alliance — Whenever another creature you control enters, create a Treasure token if this is the first or second time this ability has resolved this turn. Otherwise, you may pay {X}. When you do, this creature deals X damage to any target.";

/// Printed creatures with mana cost {0}, in the order the rows cast them.
const FREE_CREATURES: [&str; 4] = ["Memnite", "Ornithopter", "Phyrexian Walker", "Memnite"];

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the integration card fixture is committed")
}

fn rose_room_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 3,
    }
}

/// P0's precombat main phase, with the free creatures in P0's hand.
fn main_phase() -> (GameScenario, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creatures = FREE_CREATURES.map(|name| scenario.add_real_card(P0, name, Zone::Hand, db()));
    (scenario, creatures)
}

fn add_rose_room(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, ROSE_ROOM, 4, 3, ROSE_ROOM_TEXT)
        .with_mana_cost(rose_room_cost())
        .id()
}

fn add_lands(
    scenario: &mut GameScenario,
    player: PlayerId,
    color: ManaColor,
    count: usize,
) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(player, color))
        .collect()
}

/// The usual board: Rose Room Treasurer and three Mountains.
struct Board {
    scenario: GameScenario,
    rose_room: ObjectId,
    creatures: [ObjectId; 4],
    mountains: Vec<ObjectId>,
}

fn board() -> Board {
    let (mut scenario, creatures) = main_phase();
    let rose_room = add_rose_room(&mut scenario);
    let mountains = add_lands(&mut scenario, P0, ManaColor::Red, 3);
    Board {
        scenario,
        rose_room,
        creatures,
        mountains,
    }
}

fn cast(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    runner.cast(spell).commit();
    settle(runner)
}

/// CR 117.4: both players pass once, so exactly the top of the stack resolves.
/// `GameRunner::pass_both_players` ignores a rejected pass; this fails on one.
fn resolve_top_only(runner: &mut GameRunner) {
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
}

/// Treasures on the battlefield. No row gives P1 one, so all of them are P0's.
fn treasures(runner: &GameRunner) -> usize {
    named_on_battlefield(runner.state(), "Treasure")
}

/// How often `rose_room`'s ability has resolved this turn; `None` before the
/// first resolution.
fn resolutions(runner: &GameRunner, rose_room: ObjectId) -> Option<u32> {
    let mut counts = runner
        .state()
        .ability_resolutions_this_turn
        .iter()
        .filter(|(key, _)| {
            matches!(key, AbilityResolutionKey::Indexed { source, .. } if *source == rose_room)
        })
        .map(|(_, count)| *count);
    let count = counts.next();
    assert_eq!(counts.next(), None, "one printed ability, one counter");
    count
}

fn untapped(runner: &GameRunner, ids: &[ObjectId]) -> usize {
    ids.iter()
        .filter(|id| !runner.state().objects[id].tapped)
        .count()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_life(runner: &GameRunner, p0: i32, p1: i32) {
    assert_eq!((runner.life(P0), runner.life(P1)), (p0, p1), "life totals");
}

/// P0 has priority with an empty stack: no prompt and no trigger is pending.
/// `support::assert_complete` accepts either player's priority; this requires P0's.
fn assert_idle(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "no prompt is pending: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
}

/// The "you may pay {X}" prompt is up for P0; returns the ability's source.
fn assert_may_pay(runner: &GameRunner) -> ObjectId {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice {
            player, source_id, ..
        } => {
            assert_eq!(*player, P0, "the ability's controller decides");
            *source_id
        }
        other => panic!("expected the \"you may pay {{X}}\" prompt, got {other:?}"),
    }
}

/// CR 107.3f + CR 605.3a: accept the payment. The very next prompt asks for X,
/// from zero to `max`, the mana P0 can still make; no target has been asked for
/// yet.
fn accept_payment(runner: &mut GameRunner, max: u32) {
    assert_may_pay(runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the payment");
    let WaitingFor::PayAmountChoice {
        player,
        resource,
        min,
        max: offered,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the X prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(
        matches!(
            resource,
            PayableResource::Mana {
                composition: ManaAmountComposition::ConcretizeX,
                ..
            }
        ),
        "{resource:?}"
    );
    assert_eq!((*min, *offered), (0, max), "the legal range of X");
}

/// The legal targets of the reflexive ability's target prompt.
fn reflexive_targets(runner: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the reflexive ability's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let [slot] = target_slots.as_slice() else {
        panic!("\"any target\" is one target: {target_slots:?}");
    };
    slot.legal_targets.clone()
}

/// Pay `amount`; the reflexive ability then asks for its target.
fn pay(runner: &mut GameRunner, amount: u32) -> Vec<TargetRef> {
    runner
        .act(GameAction::SubmitPayAmount { amount })
        .expect("a legal amount");
    reflexive_targets(runner)
}

fn choose_target(runner: &mut GameRunner, target: TargetRef) {
    runner
        .act(GameAction::SelectTargets {
            targets: vec![target],
        })
        .expect("a legal target");
}

/// Resolutions 1 and 2 each make one Treasure and ask nothing.
fn make_two_treasures(runner: &mut GameRunner, rose_room: ObjectId, creatures: &[ObjectId; 4]) {
    for (index, creature) in creatures.iter().take(2).enumerate() {
        cast(runner, *creature);
        assert_idle(runner);
        assert_eq!(zone(runner, *creature), Zone::Battlefield);
        assert_eq!(treasures(runner), index + 1);
        assert_eq!(
            resolutions(runner, rose_room),
            Some(u32::try_from(index).expect("small") + 1)
        );
        assert_life(runner, 20, 20);
    }
}

/// The usual board after two resolutions, with the third at its payment prompt.
fn third_resolution(board: Board) -> (GameRunner, ObjectId, [ObjectId; 4], Vec<ObjectId>) {
    let Board {
        scenario,
        rose_room,
        creatures,
        mountains,
    } = board;
    let mut runner = scenario.build();
    make_two_treasures(&mut runner, rose_room, &creatures);
    cast(&mut runner, creatures[2]);
    assert_eq!(assert_may_pay(&runner), rose_room);
    assert_eq!(resolutions(&runner, rose_room), Some(3));
    assert_eq!(treasures(&runner), 2, "no third Treasure");
    (runner, rose_room, creatures, mountains)
}

/// The usual board after two resolutions, with the third ability still on the
/// stack and P1 holding priority.
fn third_trigger_on_stack(board: Board) -> (GameRunner, ObjectId) {
    let Board {
        scenario,
        rose_room,
        creatures,
        ..
    } = board;
    let mut runner = scenario.build();
    make_two_treasures(&mut runner, rose_room, &creatures);
    runner.cast(creatures[2]).commit();
    resolve_top_only(&mut runner);
    assert_one_trigger_from(&runner, rose_room);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    (runner, rose_room)
}

fn assert_one_trigger_from(runner: &GameRunner, source: ObjectId) {
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the triggered ability is on the stack");
    assert!(
        matches!(
            stack.last().map(|entry| &entry.kind),
            Some(StackEntryKind::TriggeredAbility { source_id, .. }) if *source_id == source
        ),
        "{stack:?}"
    );
}

/// CR 608.2c: the first and second resolutions make a Treasure and nothing else.
/// "When you do" belongs to the payment, so no target is asked for.
#[test]
fn first_and_second_resolutions_only_make_a_treasure() {
    let Board {
        scenario,
        rose_room,
        creatures,
        ..
    } = board();
    let mut runner = scenario.build();
    make_two_treasures(&mut runner, rose_room, &creatures);
}

/// CR 608.2c + CR 603.12: the third resolution offers {X}; the damage is dealt
/// by a reflexive ability that is targeted only after the payment.
#[test]
fn third_resolution_pays_x_then_deals_x_damage_to_a_player() {
    let (mut runner, rose_room, _, mountains) = third_resolution(board());
    // CR 605.3a: three untapped Mountains and two Treasures.
    accept_payment(&mut runner, 5);
    pay(&mut runner, 3);
    choose_target(&mut runner, TargetRef::Player(P1));
    let events = settle(&mut runner);

    assert_idle(&runner);
    assert_life(&runner, 20, 17);
    assert_damage_dealt(&events, rose_room, TargetRef::Player(P1), 3, false);
    assert_eq!(untapped(&runner, &mountains), 0, "the Mountains paid");
    assert_eq!(treasures(&runner), 2, "no Treasure made or spent");
}

/// "Otherwise" covers every later resolution, not only the third. Treasure mana
/// pays {X}, and "any target" includes a creature.
#[test]
fn fourth_resolution_offers_the_payment_again_and_treasures_pay_it() {
    let mut board = board();
    let bears = board
        .scenario
        .add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let (mut runner, rose_room, creatures, mountains) = third_resolution(board);
    accept_payment(&mut runner, 5);
    pay(&mut runner, 3);
    choose_target(&mut runner, TargetRef::Player(P1));
    settle(&mut runner);
    assert_life(&runner, 20, 17);
    assert_eq!(untapped(&runner, &mountains), 0);

    cast(&mut runner, creatures[3]);
    assert_eq!(assert_may_pay(&runner), rose_room);
    assert_eq!(resolutions(&runner, rose_room), Some(4));
    // CR 605.3a: only the two Treasures can still make mana.
    accept_payment(&mut runner, 2);
    pay(&mut runner, 2);
    choose_target(&mut runner, TargetRef::Object(bears));
    let events = settle(&mut runner);

    assert_idle(&runner);
    assert_damage_dealt(&events, rose_room, TargetRef::Object(bears), 2, false);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(treasures(&runner), 0);
    assert_life(&runner, 20, 17);
}

/// "You may": declining pays nothing, and no reflexive ability triggers.
#[test]
fn declining_the_payment_deals_no_damage() {
    let (mut runner, rose_room, _, mountains) = third_resolution(board());
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the payment");
    settle(&mut runner);

    assert_idle(&runner);
    assert_eq!(untapped(&runner, &mountains), 3);
    assert_life(&runner, 20, 20);
    assert_eq!(treasures(&runner), 2);
    assert_eq!(resolutions(&runner, rose_room), Some(3));
}

/// CR 118.5 + CR 603.12 + CR 120.8: paying {0} is still paying, so the reflexive
/// ability triggers and is targeted; it then deals no damage.
#[test]
fn paying_zero_still_triggers_the_reflexive_ability() {
    let (mut runner, _, _, mountains) = third_resolution(board());
    accept_payment(&mut runner, 5);
    pay(&mut runner, 0);
    choose_target(&mut runner, TargetRef::Player(P1));
    let events = settle(&mut runner);

    assert_idle(&runner);
    assert_no_damage_to(&events, TargetRef::Player(P1));
    assert_life(&runner, 20, 20);
    assert_eq!(untapped(&runner, &mountains), 3);
    assert_eq!(treasures(&runner), 2);
}

/// CR 702.11b: "any target" excludes an opponent's hexproof creature, and the
/// prompt rejects it while keeping the legal choices open.
#[test]
fn an_opponents_hexproof_creature_is_not_a_legal_target() {
    let mut board = board();
    let scout = board
        .scenario
        .add_real_card(P1, "Gladecover Scout", Zone::Battlefield, db());
    let bears = board
        .scenario
        .add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let (mut runner, rose_room, _, _) = third_resolution(board);
    accept_payment(&mut runner, 5);
    let legal = pay(&mut runner, 1);
    for target in [
        TargetRef::Object(bears),
        TargetRef::Object(rose_room),
        TargetRef::Player(P0),
        TargetRef::Player(P1),
    ] {
        assert!(legal.contains(&target), "{target:?} is legal: {legal:?}");
    }
    assert!(!legal.contains(&TargetRef::Object(scout)), "{legal:?}");

    let rejected = runner.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(scout)],
    });
    assert!(
        matches!(
            &rejected,
            Err(EngineError::InvalidAction(message)) if message == "Illegal target selected"
        ),
        "{rejected:?}"
    );
    assert_eq!(reflexive_targets(&runner), legal, "the prompt is unchanged");

    choose_target(&mut runner, TargetRef::Object(bears));
    settle(&mut runner);
    assert_idle(&runner);
    let objects = &runner.state().objects;
    assert_eq!(zone(&runner, scout), Zone::Battlefield);
    assert_eq!(objects[&scout].damage_marked(Reader::Outside), 0);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(objects[&bears].damage_marked(Reader::Outside), 1);
    assert_life(&runner, 20, 20);
}

/// "Another creature": Rose Room Treasurer's own entry does not trigger it.
#[test]
fn its_own_entry_does_not_trigger() {
    let (mut scenario, creatures) = main_phase();
    add_lands(&mut scenario, P0, ManaColor::Red, 4);
    let rose_room = scenario
        .add_creature_to_hand_from_oracle(P0, ROSE_ROOM, 4, 3, ROSE_ROOM_TEXT)
        .with_mana_cost(rose_room_cost())
        .id();
    let mut runner = scenario.build();

    cast(&mut runner, rose_room);
    assert_idle(&runner);
    assert_eq!(zone(&runner, rose_room), Zone::Battlefield);
    assert_eq!(treasures(&runner), 0);
    assert_eq!(resolutions(&runner, rose_room), None);

    cast(&mut runner, creatures[0]);
    assert_idle(&runner);
    assert_eq!(treasures(&runner), 1);
    assert_eq!(resolutions(&runner, rose_room), Some(1));
}

/// "Creature you control": an opponent's creatures do not trigger it, and
/// neither does the noncreature Treasure it makes.
#[test]
fn opponents_creatures_and_noncreatures_do_not_trigger() {
    let mut board = board();
    add_lands(&mut board.scenario, P1, ManaColor::White, 2);
    let alarm = board
        .scenario
        .add_real_card(P1, "Raise the Alarm", Zone::Hand, db());
    let Board {
        scenario,
        rose_room,
        creatures,
        ..
    } = board;
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast(&mut runner, alarm);
    assert_idle(&runner);
    let state = runner.state();
    let soldiers = state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == P1 && object.card_types.core_types.contains(&CoreType::Creature)
        })
        .count();
    assert_eq!(soldiers, 2, "reach: P1's creatures entered");
    assert_eq!(treasures(&runner), 0);
    assert_eq!(resolutions(&runner, rose_room), None);

    cast(&mut runner, creatures[0]);
    assert_idle(&runner);
    assert_eq!(treasures(&runner), 1);
    assert_eq!(resolutions(&runner, rose_room), Some(1));
}

/// CR 608.2c: resolutions are counted as they happen, not when the ability
/// triggers. Two simultaneous entries are the second and the third resolution.
#[test]
fn simultaneous_entries_are_counted_as_each_ability_resolves() {
    let (mut scenario, creatures) = main_phase();
    let rose_room = add_rose_room(&mut scenario);
    add_lands(&mut scenario, P0, ManaColor::White, 2);
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let mut runner = scenario.build();

    cast(&mut runner, creatures[0]);
    assert_idle(&runner);
    assert_eq!(treasures(&runner), 1);
    assert_eq!(resolutions(&runner, rose_room), Some(1));

    cast(&mut runner, alarm);
    assert_eq!(assert_may_pay(&runner), rose_room);
    assert_eq!(treasures(&runner), 2);
    assert_eq!(resolutions(&runner, rose_room), Some(3));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the payment");
    settle(&mut runner);
    assert_idle(&runner);
    assert_eq!(treasures(&runner), 2);
    assert_eq!(resolutions(&runner, rose_room), Some(3));
    assert_life(&runner, 20, 20);
}

/// "This ability": each Rose Room Treasurer counts its own resolutions.
#[test]
fn two_copies_count_separately() {
    let (mut scenario, creatures) = main_phase();
    let first = add_rose_room(&mut scenario);
    let second = add_rose_room(&mut scenario);
    let mut runner = scenario.build();

    for (index, creature) in creatures.iter().take(2).enumerate() {
        cast(&mut runner, *creature);
        assert_idle(&runner);
        assert_eq!(treasures(&runner), 2 * (index + 1));
    }
    assert_eq!(resolutions(&runner, first), Some(2));
    assert_eq!(resolutions(&runner, second), Some(2));

    cast(&mut runner, creatures[2]);
    let mut asked = Vec::new();
    for _ in 0..2 {
        asked.push(assert_may_pay(&runner));
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline the payment");
        settle(&mut runner);
    }
    asked.sort();
    assert_eq!(asked, vec![first, second], "each copy asks once");
    assert_idle(&runner);
    assert_eq!(treasures(&runner), 4);
    assert_life(&runner, 20, 20);
}

/// "This turn": the count starts over on the next turn.
#[test]
fn the_count_starts_over_each_turn() {
    let mut board = board();
    for player in [P0, P1] {
        for _ in 0..2 {
            board
                .scenario
                .add_real_card(player, "Grizzly Bears", Zone::Library, db());
        }
    }
    let Board {
        scenario,
        rose_room,
        creatures,
        ..
    } = board;
    let mut runner = scenario.build();
    make_two_treasures(&mut runner, rose_room, &creatures);

    let next_own_turn = runner.state().turn_number + 2;
    for _ in 0..256 {
        let state = runner.state();
        if state.turn_number == next_own_turn && state.phase == Phase::PreCombatMain {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt between turns: {other:?}"),
        };
        runner.act(action).expect("advance the turn");
    }
    assert_eq!(runner.state().turn_number, next_own_turn);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(resolutions(&runner, rose_room), None);

    cast(&mut runner, creatures[2]);
    assert_idle(&runner);
    assert_eq!(treasures(&runner), 3);
    assert_eq!(resolutions(&runner, rose_room), Some(1));
}

/// CR 113.7a + CR 608.2h: the ability resolves in full after its source has left
/// the battlefield, and the damage is still dealt by Rose Room Treasurer.
#[test]
fn source_destroyed_before_the_ability_resolves() {
    let mut board = board();
    add_lands(&mut board.scenario, P1, ManaColor::Black, 3);
    let murder = board.scenario.add_real_card(P1, "Murder", Zone::Hand, db());
    let (mut runner, rose_room) = third_trigger_on_stack(board);
    runner.cast(murder).target_object(rose_room).commit();
    resolve_top_only(&mut runner);
    assert_eq!(zone(&runner, rose_room), Zone::Graveyard);
    assert_one_trigger_from(&runner, rose_room);

    settle(&mut runner);
    assert_eq!(assert_may_pay(&runner), rose_room);
    assert_eq!(treasures(&runner), 2);
    accept_payment(&mut runner, 5);
    pay(&mut runner, 1);
    choose_target(&mut runner, TargetRef::Player(P1));
    let events = settle(&mut runner);
    assert_idle(&runner);
    assert_life(&runner, 20, 19);
    assert_damage_dealt(&events, rose_room, TargetRef::Player(P1), 1, false);
}

/// CR 113.7a + CR 608.2h: the same, with the source leaving while the reflexive
/// ability is on the stack.
#[test]
fn source_destroyed_while_the_reflexive_ability_is_on_the_stack() {
    let mut board = board();
    add_lands(&mut board.scenario, P1, ManaColor::Black, 3);
    let murder = board.scenario.add_real_card(P1, "Murder", Zone::Hand, db());
    let (mut runner, rose_room, _, _) = third_resolution(board);
    accept_payment(&mut runner, 5);
    pay(&mut runner, 2);
    choose_target(&mut runner, TargetRef::Player(P1));
    assert_one_trigger_from(&runner, rose_room);

    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(murder).target_object(rose_room).commit();
    resolve_top_only(&mut runner);
    assert_eq!(zone(&runner, rose_room), Zone::Graveyard);
    assert_one_trigger_from(&runner, rose_room);
    assert_life(&runner, 20, 20);

    let events = settle(&mut runner);
    assert_idle(&runner);
    assert_life(&runner, 20, 18);
    assert_damage_dealt(&events, rose_room, TargetRef::Player(P1), 2, false);
}

/// CR 603.3d + CR 601.2c + CR 702.11c: with no creature left and the opponent
/// hexproof, P0 is the only legal target. The reflexive ability still asks for
/// it, and Rose Room Treasurer deals the damage from its owner's hand
/// (CR 113.7a + CR 608.2h).
#[test]
fn a_single_legal_target_is_still_prompted_for() {
    let mut board = board();
    board
        .scenario
        .add_real_card(P1, "Leyline of Sanctity", Zone::Battlefield, db());
    add_lands(&mut board.scenario, P1, ManaColor::Blue, 5);
    let evacuation = board
        .scenario
        .add_real_card(P1, "Evacuation", Zone::Hand, db());
    let (mut runner, rose_room) = third_trigger_on_stack(board);
    cast(&mut runner, evacuation);
    assert_eq!(assert_may_pay(&runner), rose_room);
    assert_eq!(
        zone(&runner, rose_room),
        Zone::Hand,
        "reach: Rose Room in hand"
    );
    let state = runner.state();
    assert!(
        state.battlefield.iter().all(|id| !state.objects[id]
            .card_types
            .core_types
            .contains(&CoreType::Creature)),
        "reach: Evacuation returned every creature"
    );

    accept_payment(&mut runner, 5);
    assert_eq!(
        pay(&mut runner, 1),
        vec![TargetRef::Player(P0)],
        "the prompt offers P0 and nothing else"
    );
    choose_target(&mut runner, TargetRef::Player(P0));
    assert_one_trigger_from(&runner, rose_room);
    let events = settle(&mut runner);
    assert_idle(&runner);
    assert_life(&runner, 19, 20);
    assert_damage_dealt(&events, rose_room, TargetRef::Player(P0), 1, false);
}

/// The committed card record carries the same behavior.
#[test]
fn the_card_record_makes_two_treasures_then_offers_the_payment() {
    let (mut scenario, creatures) = main_phase();
    let rose_room = scenario.add_real_card(P0, ROSE_ROOM, Zone::Battlefield, db());
    let mut runner = scenario.build();
    make_two_treasures(&mut runner, rose_room, &creatures);
    cast(&mut runner, creatures[2]);
    assert_eq!(assert_may_pay(&runner), rose_room);
    assert_eq!(treasures(&runner), 2);
    assert_eq!(resolutions(&runner, rose_room), Some(3));

    // CR 605.3a: this board has no lands, so only the two Treasures make mana.
    accept_payment(&mut runner, 2);
    pay(&mut runner, 2);
    choose_target(&mut runner, TargetRef::Player(P1));
    let events = settle(&mut runner);
    assert_idle(&runner);
    assert_damage_dealt(&events, rose_room, TargetRef::Player(P1), 2, false);
    assert_life(&runner, 20, 18);
    assert_eq!(treasures(&runner), 0, "both Treasures paid");
    assert_eq!(resolutions(&runner, rose_room), Some(3));
}

/// Engine convenience, not a rule: a remembered "no" answers the next offer of
/// the same ability. The ability still resolves and is counted (CR 603.5).
#[test]
fn a_remembered_decline_answers_the_next_offer() {
    let (mut runner, rose_room, creatures, mountains) = third_resolution(board());
    runner
        .act(GameAction::DecideOptionalEffectAndRemember {
            choice: AutoMayChoice::Decline,
            scope: MayTriggerAutoChoiceScope::ExactInstance,
        })
        .expect("decline and remember");
    settle(&mut runner);
    assert_idle(&runner);

    cast(&mut runner, creatures[3]);
    assert_idle(&runner);
    assert_eq!(resolutions(&runner, rose_room), Some(4));
    assert_eq!(treasures(&runner), 2);
    assert_eq!(untapped(&runner, &mountains), 3);
    assert_life(&runner, 20, 20);
}

/// Shrieking Drake ("When this creature enters, return a creature you control to
/// its owner's hand.") returns itself, so it can be cast again and again beside
/// Rose Room Treasurer. Impact Tremors ("Whenever a creature you control enters,
/// this enchantment deals 1 damage to each opponent.") makes each repetition
/// count, and `payer` is what the first cast is paid with. The engine looks for
/// loops to shortcut.
fn drake_loop(payer: &str) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rose_room = scenario.add_real_card(P0, ROSE_ROOM, Zone::Battlefield, db());
    for name in ["Impact Tremors", payer] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    let drake = scenario.add_real_card(P0, "Shrieking Drake", Zone::Hand, db());
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, rose_room, drake)
}

/// One repetition: cast Shrieking Drake, return it to hand and decline to pay
/// {X} if asked. Returns whether the engine then offers a loop shortcut.
/// `support::settle_loop_repetition` accepts every optional payment, so it does
/// not fit.
fn recast_drake(runner: &mut GameRunner, drake: ObjectId) -> bool {
    runner.cast(drake).free_cast().commit();
    for _ in 0..8 {
        settle(runner);
        let action = match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } => return true,
            WaitingFor::Priority { .. } => {
                assert_idle(runner);
                return false;
            }
            WaitingFor::EffectZoneChoice { .. } => GameAction::SelectCards { cards: vec![drake] },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            other => panic!("unexpected prompt in a repetition: {other:?}"),
        };
        runner.act(action).expect("answer the repetition's prompt");
    }
    panic!("the repetition did not settle");
}

/// CR 608.2c: each Treasure pays for the cast that makes the next one, so the
/// board after the second resolution looks like the board after the first. The
/// third resolution still makes no Treasure: no shortcut is offered over the first
/// two, and the loop stops for lack of mana.
#[test]
fn a_loop_paid_for_by_its_treasures_stops_at_the_third_resolution() {
    let (mut runner, rose_room, drake) = drake_loop("Island");
    for (count, treasures_left, p1_life) in [(1, 1, 19), (2, 1, 18), (3, 0, 17)] {
        assert!(
            !recast_drake(&mut runner, drake),
            "a shortcut was offered after resolution {count}"
        );
        assert_eq!(zone(&runner, drake), Zone::Hand);
        assert_eq!(resolutions(&runner, rose_room), Some(count));
        assert_eq!(treasures(&runner), treasures_left, "resolution {count}");
        assert_life(&runner, 20, p1_life);
    }
    assert!(
        !legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == drake)
        ),
        "no mana is left to cast Shrieking Drake"
    );
}

/// CR 608.2c: under Omniscience ("You may cast spells from your hand without paying
/// their mana costs.") the casts never run out. The loop is offered as a shortcut only once
/// a repetition has declined to pay {X}, and the repetitions the shortcut takes
/// make no Treasure: the turn's total stays two.
#[test]
fn an_accepted_loop_shortcut_makes_no_third_treasure() {
    let (mut runner, rose_room, drake) = drake_loop("Omniscience");
    for (count, p1_life) in [(1, 19), (2, 18)] {
        assert!(
            !recast_drake(&mut runner, drake),
            "a shortcut was offered after resolution {count}"
        );
        assert_eq!(resolutions(&runner, rose_room), Some(count));
        assert_eq!(treasures(&runner), usize::try_from(count).expect("small"));
        assert_life(&runner, 20, p1_life);
    }

    assert!(
        recast_drake(&mut runner, drake),
        "reach: the repetition that declines to pay is offered as a loop"
    );
    assert_eq!(resolutions(&runner, rose_room), Some(3));
    assert_eq!(treasures(&runner), 2);
    assert_life(&runner, 20, 17);
    let offered = offered_shortcut_count(runner.state());
    assert!(offered >= 2, "two repetitions can be taken: {offered}");

    accept_shortcut(&mut runner, 2);
    assert_idle(&runner);
    assert_eq!(zone(&runner, drake), Zone::Hand);
    assert_eq!(
        resolutions(&runner, rose_room),
        Some(5),
        "reach: the shortcut performed two more resolutions"
    );
    assert_eq!(treasures(&runner), 2, "no third Treasure");
    assert_life(&runner, 20, 15);
}
