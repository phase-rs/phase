//! CR 605.3b + CR 608.2d: an instruction after a mana ability's mana can ask something. The
//! question is asked as the ability resolves, and what the player was doing goes on after it.
//!
//! Every card comes from the card fixture, except Mirari, Corrosive Gale, Elves of Deep
//! Shadow and Rootwater Depths, which have their printed Oracle text.
//!
//! Vexing Puzzlebox:
//! > Whenever you roll one or more dice, put a number of charge counters on this artifact
//! > equal to the result.
//! > {T}: Add one mana of any color. Roll a d20.
//!
//! Barbarian Class (level 1) and Pixie Guide:
//! > If you would roll one or more dice, instead roll that many dice plus one and ignore the
//! > lowest roll.
//!
//! Urza's Armor: "If a source would deal damage to you, prevent 1 of that damage."
//!
//! Furnace of Rath: "If a source would deal damage to a permanent or player, it deals double
//! that damage to that permanent or player instead."

use engine::ai_support::{legal_actions, legal_actions_full, witness_payment_continuations};
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameRng, ManaChoice, ManaChoicePrompt, PersistedGameState, RandomDraw,
    ShardChoice, ShardOptions, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use rand::Rng;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const MIRARI: &str = "Whenever you cast an instant or sorcery spell, you may pay {3}. If you do, copy that spell. You may choose new targets for the copy.";
const ELVES_OF_DEEP_SHADOW: &str = "{T}: Add {B}. This creature deals 1 damage to you.";
const ROOTWATER_DEPTHS: &str =
    "{T}: Add {C}.\n{T}: Add {U} or {B}. This land doesn't untap during your next untap step.";
const CORROSIVE_GALE: &str = "({G/P} can be paid with either {G} or 2 life.)\nCorrosive Gale deals X damage to each creature with flying.";

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

/// P0's precombat main phase in a game of `players`.
fn table(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in 0..players {
        scenario.with_library_top(PlayerId(player), &["Card A", "Card B", "Card C"]);
    }
    scenario
}

fn add(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("the committed card fixture loads");
    scenario.add_real_card(player, name, zone, db)
}

fn put(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    add(scenario, player, name, Zone::Battlefield)
}

fn hold(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    add(scenario, player, name, Zone::Hand)
}

fn float(scenario: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    let mana = mana
        .iter()
        .map(|&mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(player, mana);
}

/// P0 has priority on their own turn with a Vexing Puzzlebox and the given replacements.
fn board(class: bool, guide: bool) -> (GameRunner, ObjectId) {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    if class {
        put(&mut scenario, P0, "Barbarian Class");
    }
    if guide {
        put(&mut scenario, P0, "Pixie Guide");
    }
    (scenario.build(), puzzlebox)
}

/// Give the game a seed whose next `count` d20s are as `wanted`.
fn next_d20s(runner: &mut GameRunner, count: usize, wanted: impl Fn(&[u8]) -> bool) {
    let rng = (0..100_000)
        .map(GameRng::seed_from_u64)
        .find(|rng| {
            let mut rng = rng.clone();
            let dice: Vec<u8> = (0..count)
                .map(|_| rng.draw(RandomDraw::Outcome).random_range(1..=20))
                .collect();
            wanted(&dice)
        })
        .expect("a seed gives the wanted dice");
    runner.state_mut().rng = rng;
}

/// The next roll of two dice ties. Returns the tied value.
fn next_roll_ties(runner: &mut GameRunner) -> u8 {
    next_d20s(runner, 2, |dice| dice[0] == dice[1]);
    let mut rng = runner.state().rng.clone();
    rng.draw(RandomDraw::Outcome).random_range(1..=20)
}

/// The next roll of two or three dice doesn't tie.
fn next_roll_doesnt_tie(runner: &mut GameRunner) {
    next_d20s(runner, 3, |dice| {
        dice[0] != dice[1] && dice[1] != dice[2] && dice[0] != dice[2]
    });
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    runner
        .act(action.clone())
        .unwrap_or_else(|err| panic!("{action:?} rejected: {err:?}"))
        .events
}

fn activate(
    runner: &mut GameRunner,
    source_id: ObjectId,
    ability_index: usize,
    payment_mode: CastPaymentMode,
) -> Vec<GameEvent> {
    act(
        runner,
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode,
        },
    )
}

/// Tap a source whose first ability is a mana ability with nothing to choose.
fn tap(runner: &mut GameRunner, source: ObjectId) -> Vec<GameEvent> {
    activate(runner, source, 0, CastPaymentMode::Auto)
}

fn choose_color(runner: &mut GameRunner, color: ManaType, count: u32) -> Vec<GameEvent> {
    act(
        runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count,
        },
    )
}

fn choose_red(runner: &mut GameRunner, count: u32) -> Vec<GameEvent> {
    choose_color(runner, ManaType::Red, count)
}

/// The Signet made {W}{U}, and Kinnan's controller chooses one of those types.
fn choose_kinnans_blue(runner: &mut GameRunner) {
    let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &runner.state().waiting_for
    else {
        panic!("no type to choose: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*options, [ManaType::White, ManaType::Blue]);
    choose_color(runner, ManaType::Blue, 1);
}

/// Tap the Puzzlebox for red.
fn tap_for_red(runner: &mut GameRunner, puzzlebox: ObjectId) -> Vec<GameEvent> {
    let mut events = tap(runner, puzzlebox);
    events.extend(choose_red(runner, 1));
    events
}

/// Tap Battlefield Forge for red.
fn tap_forge_for_red(runner: &mut GameRunner, forge: ObjectId) -> Vec<GameEvent> {
    let mut events = activate(runner, forge, 1, CastPaymentMode::Auto);
    events.extend(choose_red(runner, 1));
    events
}

/// Cast `spell` and choose its targets. A target with only one legal choice isn't asked for.
fn cast(
    runner: &mut GameRunner,
    spell: ObjectId,
    payment_mode: CastPaymentMode,
    targets: &[TargetRef],
) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&spell].card_id;
    let mut events = act(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode,
        },
    );
    for target in targets {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            events.extend(act(
                runner,
                GameAction::ChooseTarget {
                    target: Some(target.clone()),
                },
            ));
        }
    }
    events
}

fn leave(runner: &mut GameRunner, player: PlayerId) -> Vec<GameEvent> {
    act(runner, GameAction::Concede { player_id: player })
}

/// CR 706.6: `player` is asked which of their tied lowest rolls to ignore.
fn assert_asked_for_a_die(runner: &GameRunner, asked: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DieKeepChoice { player, .. } if player == asked
        ),
        "{asked:?} is asked which roll to ignore: {:?}",
        runner.state().waiting_for
    );
}

/// Ignore the first of the tied rolls. Returns the roll that is left.
fn ignore_a_die(runner: &mut GameRunner, asked: PlayerId) -> (u8, Vec<GameEvent>) {
    assert_asked_for_a_die(runner, asked);
    let WaitingFor::DieKeepChoice {
        results,
        ignorable_indices,
        ignore_count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        unreachable!("asserted above");
    };
    let events = act(
        runner,
        GameAction::SelectDieRolls {
            ignore_indices: ignorable_indices[..ignore_count].to_vec(),
        },
    );
    let kept = *results.iter().max().expect("dice were rolled");
    assert_eq!(rolled(&events), [kept], "one roll happened");
    (kept, events)
}

/// CR 616.1: `asked` chooses which of two effects applies first.
fn assert_asked_for_an_order(runner: &GameRunner, asked: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, candidate_count: 2, .. } if player == asked
        ),
        "{asked:?} is asked for the order: {:?}, replacement parked: {}, roll parked: {}",
        runner.state().waiting_for,
        runner.state().pending_replacement.is_some(),
        runner.state().pending_die_roll_instruction.is_some()
    );
}

/// Apply the effect of `first` first.
fn apply_first(runner: &mut GameRunner, asked: PlayerId, first: ObjectId) -> Vec<GameEvent> {
    assert_asked_for_an_order(runner, asked);
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("asserted above");
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == first)
        .expect("the effect is one of the two");
    act(runner, GameAction::ChooseReplacement { index })
}

/// Apply the first effect offered first, and roll dice that don't tie.
fn apply_either_without_a_tie(runner: &mut GameRunner) -> Vec<GameEvent> {
    assert_asked_for_an_order(runner, P0);
    next_roll_doesnt_tie(runner);
    act(runner, GameAction::ChooseReplacement { index: 0 })
}

/// Pass priority until `stop`, ordering triggers as offered.
fn pass_until(runner: &mut GameRunner, stop: impl Fn(&GameRunner) -> bool) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        if stop(runner) {
            return events;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected question while passing: {other:?}"),
        };
        events.extend(act(runner, action));
    }
    panic!("never got there: {:?}", runner.state().waiting_for);
}

/// Put waiting triggers on the stack, in the order offered.
fn stack_triggers(runner: &mut GameRunner) {
    pass_until(runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. })
    });
}

fn resolve_the_stack(runner: &mut GameRunner) -> Vec<GameEvent> {
    pass_until(runner, |runner| {
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    })
}

// ---------------------------------------------------------------------------
// Readings
// ---------------------------------------------------------------------------

fn rolled(events: &[GameEvent]) -> Vec<u8> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DieRolled {
                result: Some(result),
                ..
            } => Some(*result),
            _ => None,
        })
        .collect()
}

fn pool(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)]
        .mana_pool
        .total()
}

fn pool_of(runner: &GameRunner, player: PlayerId, mana: ManaType) -> usize {
    runner.state().players[usize::from(player.0)]
        .mana_pool
        .count_color(mana)
}

fn hand(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)].hand.len()
}

fn counters(runner: &GameRunner, object: ObjectId, kind: &str) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Generic(kind.to_string()))
        .copied()
        .unwrap_or(0)
}

/// Untap a land and give a Gemstone Mine or a Peat Bog `left` counters of its kind.
fn untap_with_counters(runner: &mut GameRunner, land: ObjectId, left: u32) {
    let land = runner.state_mut().objects.get_mut(&land).expect("the land");
    land.tapped = false;
    let kind = match land.name.as_str() {
        "Gemstone Mine" => "mining",
        "Peat Bog" => "depletion",
        _ => return,
    };
    land.counters_mut(Reader::Outside)
        .insert(CounterType::Generic(kind.to_string()), left);
}

fn tapped(runner: &GameRunner, object: ObjectId) -> bool {
    runner.state().objects[&object].tapped
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn on_stack(runner: &GameRunner, name: &str) -> usize {
    runner
        .stack_names()
        .iter()
        .filter(|entry| *entry == name)
        .count()
}

fn named(runner: &GameRunner, player: PlayerId, name: &str) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield && object.controller == player && object.name == name
        })
        .count()
}

fn treasures(runner: &GameRunner, player: PlayerId) -> usize {
    named(runner, player, "Treasure Token")
}

fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    let mut spells: Vec<ObjectId> = legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::CastSpell { object_id, .. } => Some(object_id),
            _ => None,
        })
        .collect();
    spells.sort();
    spells.dedup();
    spells
}

fn assert_priority(runner: &GameRunner, player: PlayerId) {
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
}

fn assert_mana_payment(runner: &GameRunner, payer: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player, .. } if player == payer
        ),
        "{payer:?} is paying: {:?}, replacement parked: {}",
        runner.state().waiting_for,
        runner.state().pending_replacement.is_some()
    );
}

fn assert_unless_payment(runner: &GameRunner, payer: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player, .. } if player == payer
        ),
        "{payer:?} is asked to pay or not: {:?}",
        runner.state().waiting_for
    );
}

fn assert_offer(runner: &GameRunner, offered: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == offered
        ),
        "{offered:?} has the offer: {:?}",
        runner.state().waiting_for
    );
}

fn assert_mana_ability_payment(runner: &GameRunner, payer: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { player, .. } if player == payer
        ),
        "{payer:?} is paying for a mana ability: {:?}, pool {}, replacement parked: {}",
        runner.state().waiting_for,
        pool(runner, payer),
        runner.state().pending_replacement.is_some()
    );
}

/// The game goes on: nothing is left over, and a player who is still in it has priority.
fn assert_somebody_else_has_priority(runner: &GameRunner, gone: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player != gone
        ),
        "a player still in the game has priority: {:?}",
        runner.state().waiting_for
    );
}

/// Nothing of the ability or of its question is left.
fn assert_nothing_parked(runner: &GameRunner) {
    let state = runner.state();
    assert!(state.resolution_stack.is_empty());
    assert!(state.pending_cost_move_resume.is_none());
    assert!(state.pending_replacement.is_none());
    assert!(state.pending_die_roll_instruction.is_none());
}

/// The stack resolves, nothing is left over, and the game goes on to the next turn.
fn finishes(runner: &mut GameRunner) -> Vec<GameEvent> {
    let events = resolve_the_stack(runner);
    assert_nothing_parked(runner);
    let turn = runner.state().turn_number;
    pass_until(runner, |runner| runner.state().turn_number > turn);
    events
}

/// P0 has priority again with the red mana, the Puzzlebox gets `kept` counters, and the game
/// goes on.
fn finishes_at_priority(runner: &mut GameRunner, puzzlebox: ObjectId, kept: u8) {
    assert_priority(runner, P0);
    assert_eq!(
        (pool_of(runner, P0, ManaType::Red), pool(runner, P0)),
        (1, 1)
    );
    finishes(runner);
    assert_eq!(counters(runner, puzzlebox, "charge"), u32::from(kept));
}

// ---------------------------------------------------------------------------
// At priority
// ---------------------------------------------------------------------------

/// With nothing to ask, the ability finishes at once.
#[test]
fn a_roll_with_nothing_to_choose_finishes_at_once() {
    let (mut runner, puzzlebox) = board(false, false);
    let results = rolled(&tap_for_red(&mut runner, puzzlebox));
    assert_eq!(results.len(), 1);
    finishes_at_priority(&mut runner, puzzlebox, results[0]);
}

/// CR 706.6: two equal lowest rolls, and the roller chooses which one to ignore. The mana is
/// already there (CR 608.2c).
#[test]
fn a_tied_roll_asks_the_roller() {
    let (mut runner, puzzlebox) = board(true, false);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    assert!(
        runner.act(GameAction::PassPriority).is_err(),
        "the question comes first"
    );
    let (kept, _) = ignore_a_die(&mut runner, P0);
    finishes_at_priority(&mut runner, puzzlebox, kept);
}

/// CR 616.1: two replacements of the same roll, and the roller orders them.
#[test]
fn two_replacements_of_the_roll_ask_for_their_order() {
    for index in [0, 1] {
        let (mut runner, puzzlebox) = board(true, true);
        tap_for_red(&mut runner, puzzlebox);
        assert_asked_for_an_order(&runner, P0);
        next_roll_doesnt_tie(&mut runner);
        let results = rolled(&act(&mut runner, GameAction::ChooseReplacement { index }));
        assert_eq!(results.len(), 1);
        finishes_at_priority(&mut runner, puzzlebox, results[0]);
    }
}

/// CR 616.1 + CR 706.6: the order, and then a tie among the three dice.
#[test]
fn a_tie_after_the_order_is_a_second_question() {
    let (mut runner, puzzlebox) = board(true, true);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_an_order(&runner, P0);
    // The lowest is ignored, and one of the two others.
    next_d20s(&mut runner, 3, |dice| {
        dice[0] < dice[1] && dice[1] == dice[2]
    });
    act(&mut runner, GameAction::ChooseReplacement { index: 0 });
    let (kept, _) = ignore_a_die(&mut runner, P0);
    finishes_at_priority(&mut runner, puzzlebox, kept);
}

// ---------------------------------------------------------------------------
// While paying for a spell or an ability
// ---------------------------------------------------------------------------

/// P0 is paying for Voltaic Key ({1}) by hand and controls a Puzzlebox and Barbarian Class.
fn paying_by_hand(players: u8) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(players);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    let mut runner = scenario.build();
    cast(&mut runner, key, CastPaymentMode::Manual, &[]);
    assert_mana_payment(&runner, P0);
    (runner, key, puzzlebox)
}

/// CR 605.3a + CR 706.6: a tie while P0 pays for a spell by hand. The payment goes on after it.
#[test]
fn a_tie_while_paying_for_a_spell_by_hand_returns_to_the_payment() {
    let (mut runner, key, puzzlebox) = paying_by_hand(2);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_mana_payment(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );

    act(&mut runner, GameAction::PassPriority);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Voltaic Key"), 1);
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(zone(&runner, key), Zone::Battlefield);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// CR 602.2b + CR 605.3a: the same for Voltaic Key's own "{1}, {T}: Untap target artifact."
#[test]
fn a_tie_while_paying_for_an_ability_by_hand_returns_to_the_payment() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    let key = put(&mut scenario, P0, "Voltaic Key");
    let mut runner = scenario.build();
    activate(&mut runner, key, 0, CastPaymentMode::Manual);
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(puzzlebox)),
        },
    );
    assert_mana_payment(&runner, P0);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_mana_payment(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);

    act(&mut runner, GameAction::PassPriority);
    assert_priority(&runner, P0);
    assert_eq!(pool(&runner, P0), 0);
    assert!(tapped(&runner, key) && tapped(&runner, puzzlebox));
    resolve_the_stack(&mut runner);
    assert!(!tapped(&runner, puzzlebox), "the Key untapped it");
    assert_nothing_parked(&runner);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// CR 706.6: tied dice show the same number, so whichever is ignored, the roll has the same
/// result. An automatic payment doesn't stop for it. Azorius Signet ({2}) is cast from a
/// Puzzlebox and an Island. Brazen Dwarf: "Whenever you roll one or more dice, this creature
/// deals 1 damage to each opponent."
#[test]
fn a_tie_in_an_automatic_payment_is_settled_and_the_spell_is_cast() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let island = put(&mut scenario, P0, "Island");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Brazen Dwarf");
    let signet = hold(&mut scenario, P0, "Azorius Signet");
    let mut runner = scenario.build();
    let tied = next_roll_ties(&mut runner);
    let events = cast(&mut runner, signet, CastPaymentMode::Auto, &[]);
    assert_eq!(rolled(&events), [tied], "one roll happened");
    stack_triggers(&mut runner);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Azorius Signet"), 1);
    assert!(tapped(&runner, puzzlebox) && tapped(&runner, island));
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(zone(&runner, signet), Zone::Battlefield);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(tied));
    assert_eq!(runner.life(P1), 19, "Brazen Dwarf saw one roll");
}

/// CR 605.4a: Kinnan, Bonder Prodigy ("Whenever you tap a nonland permanent for mana, add one
/// mana of any type that permanent produced.") pays the second {1} of the Signet, once.
#[test]
fn kinnan_adds_mana_once_for_a_tap_whose_roll_ties() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Kinnan, Bonder Prodigy");
    put(&mut scenario, P0, "Barbarian Class");
    let signet = hold(&mut scenario, P0, "Azorius Signet");
    let mut runner = scenario.build();
    let tied = next_roll_ties(&mut runner);
    let events = cast(&mut runner, signet, CastPaymentMode::Auto, &[]);
    assert_eq!(rolled(&events), [tied]);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Azorius Signet"), 1);
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(tied));
}

/// CR 605.3a: the Puzzlebox pays for the mana ability of an Azorius Signet ("{1}, {T}: Add
/// {W}{U}."), which pays for a second Signet ({2}).
#[test]
fn a_tie_while_paying_for_a_mana_ability_finishes_both() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let signet = put(&mut scenario, P0, "Azorius Signet");
    put(&mut scenario, P0, "Barbarian Class");
    let second = hold(&mut scenario, P0, "Azorius Signet");
    let mut runner = scenario.build();
    let tied = next_roll_ties(&mut runner);
    let events = cast(&mut runner, second, CastPaymentMode::Auto, &[]);
    assert_eq!(rolled(&events), [tied]);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Azorius Signet"), 1);
    assert!(tapped(&runner, puzzlebox) && tapped(&runner, signet));
    assert_eq!(pool(&runner, P0), 0, "{{W}}{{U}} once");
    finishes(&mut runner);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(tied));
}

// ---------------------------------------------------------------------------
// While paying for another mana ability by hand
// ---------------------------------------------------------------------------

/// CR 605.3a + CR 616.1 + CR 605.4a: P0 clicks an Azorius Signet and pays its {1} with a
/// Puzzlebox. The order of the two replacements is asked, and then everything finishes at
/// once: Kinnan adds {R} for the Puzzlebox, the Signet takes {1} and adds {W}{U}, and Kinnan
/// adds one more of those.
#[test]
fn an_order_while_paying_for_a_mana_ability_finishes_both() {
    let (scenario, [puzzlebox, signet]) = signet_and_kinnan();
    let mut runner = scenario.build();
    tap(&mut runner, signet);
    assert_mana_ability_payment(&runner, P0);
    tap_for_red(&mut runner, puzzlebox);
    let results = rolled(&apply_either_without_a_tie(&mut runner));
    assert_eq!(results.len(), 1);
    choose_kinnans_blue(&mut runner);
    assert_priority(&runner, P0);
    assert!(tapped(&runner, puzzlebox) && tapped(&runner, signet));
    assert_eq!(
        (
            pool_of(&runner, P0, ManaType::Red),
            pool_of(&runner, P0, ManaType::White),
            pool_of(&runner, P0, ManaType::Blue),
            pool(&runner, P0)
        ),
        (1, 1, 2, 4)
    );
    finishes(&mut runner);
    assert_eq!(
        counters(&runner, puzzlebox, "charge"),
        u32::from(results[0])
    );
}

/// P0 pays for an Azorius Signet's own {1} by hand, and the roll of the Puzzlebox tied.
fn tie_while_paying_for_a_signet(players: u8) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(players);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let signet = put(&mut scenario, P0, "Azorius Signet");
    put(&mut scenario, P0, "Barbarian Class");
    let mut runner = scenario.build();
    activate(&mut runner, signet, 0, CastPaymentMode::Manual);
    assert_mana_ability_payment(&runner, P0);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    (runner, puzzlebox, signet)
}

/// CR 605.3a + CR 706.6: a tie while P0 pays for a mana ability by hand. The payment goes on
/// after it.
#[test]
fn a_tie_while_paying_for_a_mana_ability_by_hand_returns_to_the_payment() {
    let (mut runner, puzzlebox, signet) = tie_while_paying_for_a_signet(2);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_mana_ability_payment(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    act(&mut runner, GameAction::PassPriority);
    assert_priority(&runner, P0);
    assert!(tapped(&runner, puzzlebox) && tapped(&runner, signet));
    assert_eq!(
        (
            pool_of(&runner, P0, ManaType::White),
            pool_of(&runner, P0, ManaType::Blue),
            pool(&runner, P0)
        ),
        (1, 1, 2)
    );
    finishes(&mut runner);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// CR 702.132a + CR 706.6: Huddle Up ({2}{U}): "Assist (Another player can pay up to {2} of this
/// spell's cost.) / Two target players each draw a card." P1 pays {2} from a Puzzlebox and an
/// Island, and the roll ties. Nothing is asked, and the spell is cast.
#[test]
fn a_tie_of_an_assisting_player_is_settled_and_the_spell_is_cast() {
    let mut scenario = table(3);
    let own = [(); 3].map(|()| put(&mut scenario, P0, "Island"));
    let puzzlebox = put(&mut scenario, P1, "Vexing Puzzlebox");
    let island = put(&mut scenario, P1, "Island");
    put(&mut scenario, P1, "Barbarian Class");
    let huddle = hold(&mut scenario, P0, "Huddle Up");
    let mut runner = scenario.build();
    cast(
        &mut runner,
        huddle,
        CastPaymentMode::Auto,
        &[TargetRef::Player(P0), TargetRef::Player(P2)],
    );
    act(
        &mut runner,
        GameAction::ChooseAssistPlayer { player: Some(P1) },
    );
    let tied = next_roll_ties(&mut runner);
    let mut events = act(&mut runner, GameAction::CommitAssistPayment { generic: 2 });
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        events.extend(act(&mut runner, GameAction::PassPriority));
    }
    assert_eq!(rolled(&events), [tied], "one roll happened");
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Huddle Up"), 1);
    assert!(tapped(&runner, puzzlebox) && tapped(&runner, island));
    assert_eq!(
        own.iter().filter(|&&own| tapped(&runner, own)).count(),
        1,
        "P0 paid {{U}}"
    );
    assert_eq!((pool(&runner, P0), pool(&runner, P1)), (0, 0));
    finishes(&mut runner);
    assert_eq!((hand(&runner, P0), hand(&runner, P2)), (1, 1));
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(tied));
}

// ---------------------------------------------------------------------------
// While a spell or ability resolves
// ---------------------------------------------------------------------------

/// Mana Leak: "Counter target spell unless its controller pays {3}." P0 has cast Voltaic Key,
/// P1's Mana Leak resolves, and P0 is asked to pay. P0 controls a Puzzlebox, Barbarian Class
/// and two Islands.
fn at_mana_leak(players: u8) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(players);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Island");
    put(&mut scenario, P0, "Island");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    let leak = hold(&mut scenario, P1, "Mana Leak");
    float(&mut scenario, P0, &[ManaType::Colorless]);
    float(&mut scenario, P1, &[ManaType::Blue, ManaType::Colorless]);
    let mut runner = scenario.build();
    cast(&mut runner, key, CastPaymentMode::Auto, &[]);
    act(&mut runner, GameAction::PassPriority);
    assert_priority(&runner, P1);
    cast(
        &mut runner,
        leak,
        CastPaymentMode::Auto,
        &[TargetRef::Object(key)],
    );
    pass_until(&mut runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_unless_payment(&runner, P0);
    (runner, key, puzzlebox)
}

/// CR 608.2g + CR 118.12: a tie while P0 decides about Mana Leak. The same question comes back,
/// and paying {3} saves the spell.
#[test]
fn a_tie_at_mana_leak_returns_to_the_question_and_paying_saves_the_spell() {
    let (mut runner, key, puzzlebox) = at_mana_leak(2);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_unless_payment(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    act(&mut runner, GameAction::PayUnlessCost { pay: true });
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(zone(&runner, key), Zone::Battlefield);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// CR 118.12: after the same tie P0 doesn't pay, and the spell is countered.
#[test]
fn a_tie_at_mana_leak_then_not_paying_counters_the_spell() {
    let (mut runner, key, puzzlebox) = at_mana_leak(2);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    ignore_a_die(&mut runner, P0);
    assert_unless_payment(&runner, P0);
    act(&mut runner, GameAction::PayUnlessCost { pay: false });
    finishes(&mut runner);
    assert_eq!(zone(&runner, key), Zone::Graveyard);
}

/// CR 608.2g + CR 706.6: a tie at Mirari's offer. The offer comes back, and paying {3} copies
/// Shock ("Shock deals 2 damage to any target.") once.
#[test]
fn a_tie_at_miraris_offer_returns_to_the_offer() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Island");
    put(&mut scenario, P0, "Island");
    scenario.add_artifact_from_oracle(P0, "Mirari", MIRARI);
    let shock = hold(&mut scenario, P0, "Shock");
    float(&mut scenario, P0, &[ManaType::Red]);
    let mut runner = scenario.build();
    cast(
        &mut runner,
        shock,
        CastPaymentMode::Auto,
        &[TargetRef::Player(P1)],
    );
    pass_until(&mut runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_offer(&runner, P0);

    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_offer(&runner, P0);
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    assert_eq!(pool(&runner, P0), 0, "{{3}} was paid");
    if matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        act(&mut runner, GameAction::KeepAllCopyTargets);
    }
    finishes(&mut runner);
    assert_eq!(runner.life(P1), 16, "Shock and one copy");
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// Dawn of Hope: "Whenever you gain life, you may pay {2}. If you do, draw a card." P0 tapped
/// Pristine Talisman ("{T}: Add {C}. You gain 1 life.") and has the offer, {C}, a Puzzlebox
/// and Barbarian Class.
fn at_dawn_of_hope() -> (GameRunner, ObjectId) {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Dawn of Hope");
    let talisman = put(&mut scenario, P0, "Pristine Talisman");
    let mut runner = scenario.build();
    tap(&mut runner, talisman);
    pass_until(&mut runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_offer(&runner, P0);
    (runner, puzzlebox)
}

/// CR 608.2g + CR 706.6: a tie at Dawn of Hope's offer. The offer comes back, and paying {2}
/// draws one card.
#[test]
fn a_tie_at_dawn_of_hopes_offer_returns_to_the_offer() {
    let (mut runner, puzzlebox) = at_dawn_of_hope();
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_offer(&runner, P0);
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    assert_eq!((pool(&runner, P0), hand(&runner, P0)), (0, 1));
    finishes(&mut runner);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// Smothering Tithe: "Whenever an opponent draws a card, that player may pay {2}. If the player
/// doesn't, you create a Treasure token." P1 controls it. P0 drew with Reach Through Mists
/// ("Draw a card."), controls a Puzzlebox, Barbarian Class and an Island, and has the offer.
fn at_smothering_tithe(players: u8) -> (GameRunner, ObjectId) {
    let mut scenario = table(players);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Island");
    put(&mut scenario, P1, "Smothering Tithe");
    let mists = hold(&mut scenario, P0, "Reach Through Mists");
    float(&mut scenario, P0, &[ManaType::Blue]);
    let mut runner = scenario.build();
    cast(&mut runner, mists, CastPaymentMode::Auto, &[]);
    pass_until(&mut runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_offer(&runner, P0);
    (runner, puzzlebox)
}

/// CR 118.12 + CR 706.6: P0 accepts, and the roll of the automatic payment ties. {2} is paid
/// once, nothing is asked, and there is no Treasure.
#[test]
fn a_tie_while_paying_for_smothering_tithe_finishes_the_payment() {
    let (mut runner, puzzlebox) = at_smothering_tithe(2);
    let tied = next_roll_ties(&mut runner);
    let events = act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    assert_eq!(rolled(&events), [tied]);
    assert!(tapped(&runner, puzzlebox));
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(treasures(&runner, P1), 0);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(tied));
}

/// CR 118.12: P0 declines, so P1 gets one Treasure and nobody rolls.
#[test]
fn declining_smothering_tithe_makes_one_treasure() {
    let (mut runner, puzzlebox) = at_smothering_tithe(2);
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: false },
    );
    finishes(&mut runner);
    assert_eq!(treasures(&runner, P1), 1);
    assert_eq!(counters(&runner, puzzlebox, "charge"), 0);
}

// ---------------------------------------------------------------------------
// Several sources from one color answer
// ---------------------------------------------------------------------------

/// Tap two Puzzleboxes for red with one answer.
fn tap_both_for_red(runner: &mut GameRunner, boxes: &[ObjectId]) -> Vec<GameEvent> {
    let mut events = tap(runner, boxes[0]);
    events.extend(choose_red(runner, 2));
    events
}

/// `count` of 2 is refused, and the second source isn't touched.
fn assert_one_answer_doesnt_tap_both(runner: &mut GameRunner, second: ObjectId) {
    let both = GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(ManaType::Red),
        count: 2,
    };
    assert!(
        runner.act(both).is_err(),
        "one answer doesn't tap both: {:?}, second tapped: {}",
        runner.state().waiting_for,
        tapped(runner, second)
    );
    assert_eq!(pool(runner, P0), 0);
    assert!(!tapped(runner, second));
}

/// CR 605.3b: each ability resolves before the next one is activated. Under Barbarian Class
/// either roll might ask, so each Puzzlebox is tapped with an answer of its own.
#[test]
fn two_sources_that_might_ask_are_tapped_one_by_one() {
    let mut scenario = table(2);
    let boxes = [
        put(&mut scenario, P0, "Vexing Puzzlebox"),
        put(&mut scenario, P0, "Vexing Puzzlebox"),
    ];
    put(&mut scenario, P0, "Barbarian Class");
    let mut runner = scenario.build();
    next_roll_ties(&mut runner);
    tap(&mut runner, boxes[0]);
    assert_one_answer_doesnt_tap_both(&mut runner, boxes[1]);

    choose_red(&mut runner, 1);
    let (first, _) = ignore_a_die(&mut runner, P0);
    stack_triggers(&mut runner);
    assert_priority(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    assert!(tapped(&runner, boxes[0]) && !tapped(&runner, boxes[1]));

    next_roll_doesnt_tie(&mut runner);
    let second = rolled(&tap_for_red(&mut runner, boxes[1]));
    assert_eq!(second.len(), 1);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 2);
    finishes(&mut runner);
    for puzzlebox in boxes {
        assert_eq!(
            counters(&runner, puzzlebox, "charge"),
            u32::from(first) + u32::from(second[0])
        );
    }
}

/// Two Puzzleboxes, one answer and nothing to ask: two mana and two rolls.
#[test]
fn two_sources_from_one_answer_each_roll() {
    let mut scenario = table(2);
    let boxes = [
        put(&mut scenario, P0, "Vexing Puzzlebox"),
        put(&mut scenario, P0, "Vexing Puzzlebox"),
    ];
    let mut runner = scenario.build();
    let results = rolled(&tap_both_for_red(&mut runner, &boxes));
    assert_eq!(results.len(), 2);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 2);
    stack_triggers(&mut runner);
    assert_priority(&runner, P0);
    finishes(&mut runner);
    for puzzlebox in boxes {
        assert_eq!(
            counters(&runner, puzzlebox, "charge"),
            results.iter().copied().map(u32::from).sum::<u32>()
        );
    }
}

/// CR 113.6: an ability of a card that isn't a permanent on the battlefield functions only
/// where it says so, and Barbarian Class and Pixie Guide don't. Such a card, seen or hidden,
/// doesn't keep one answer from tapping both Puzzleboxes.
fn one_answer_taps_both_with(owner: PlayerId, name: &str, elsewhere: Zone) {
    let mut scenario = table(2);
    let boxes = [
        put(&mut scenario, P0, "Vexing Puzzlebox"),
        put(&mut scenario, P0, "Vexing Puzzlebox"),
    ];
    let card = add(&mut scenario, owner, name, elsewhere);
    let mut runner = scenario.build();
    assert_eq!(zone(&runner, card), elsewhere);
    let results = rolled(&tap_both_for_red(&mut runner, &boxes));
    assert_eq!(results.len(), 2, "each Puzzlebox rolls one die");
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 2);
    assert!(boxes.iter().all(|&puzzlebox| tapped(&runner, puzzlebox)));
    finishes(&mut runner);
}

#[test]
fn a_class_in_the_library_doesnt_stop_one_answer_for_two_sources() {
    one_answer_taps_both_with(P0, "Barbarian Class", Zone::Library);
}

#[test]
fn a_guide_in_an_opponents_hand_doesnt_stop_one_answer_for_two_sources() {
    one_answer_taps_both_with(P1, "Pixie Guide", Zone::Hand);
}

/// CR 614.1a: Pixie Guide changes only its controller's rolls, so an opponent's leaves P0's
/// Puzzleboxes alone.
#[test]
fn an_opponents_guide_doesnt_stop_one_answer_for_two_sources() {
    one_answer_taps_both_with(P1, "Pixie Guide", Zone::Battlefield);
}

/// Two Battlefield Forges, one answer and nothing to order: two mana and 2 damage.
#[test]
fn two_forges_from_one_answer_each_deal_their_damage() {
    let mut scenario = table(2);
    let forges = [
        put(&mut scenario, P0, "Battlefield Forge"),
        put(&mut scenario, P0, "Battlefield Forge"),
    ];
    let mut runner = scenario.build();
    activate(&mut runner, forges[0], 1, CastPaymentMode::Auto);
    choose_red(&mut runner, 2);
    assert_priority(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (2, 2)
    );
    assert!(forges.iter().all(|&forge| tapped(&runner, forge)));
    assert_eq!(runner.life(P0), 18);
    finishes(&mut runner);
}

/// CR 616.1: under Urza's Armor and Furnace of Rath each Forge asks for an order, so each is
/// tapped with an answer of its own.
#[test]
fn two_forges_that_ask_are_tapped_one_by_one() {
    let mut scenario = table(2);
    let forges = [
        put(&mut scenario, P0, "Battlefield Forge"),
        put(&mut scenario, P0, "Battlefield Forge"),
    ];
    let armor = put(&mut scenario, P0, "Urza's Armor");
    let furnace = put(&mut scenario, P0, "Furnace of Rath");
    let mut runner = scenario.build();
    activate(&mut runner, forges[0], 1, CastPaymentMode::Auto);
    assert_one_answer_doesnt_tap_both(&mut runner, forges[1]);
    choose_red(&mut runner, 1);
    apply_first(&mut runner, P0, armor);
    assert_priority(&runner, P0);
    assert_eq!(runner.life(P0), 20);
    tap_forge_for_red(&mut runner, forges[1]);
    apply_first(&mut runner, P0, furnace);
    assert_priority(&runner, P0);
    assert_eq!(runner.life(P0), 19);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 2);
    finishes(&mut runner);
}

// ---------------------------------------------------------------------------
// A player leaves
// ---------------------------------------------------------------------------

/// CR 800.4a: P0 leaves. The two others play on, and no ability of P0's does anything (CR
/// 800.4d).
fn play_goes_on_without_p0(runner: &mut GameRunner) {
    leave(runner, P0);
    assert_somebody_else_has_priority(runner, P0);
    finishes(runner);
    assert_eq!((runner.life(P1), runner.life(P2)), (20, 20));
}

/// Three players, and P0 has a Puzzlebox, Brazen Dwarf, Barbarian Class and, if `guide`, Pixie
/// Guide.
fn board_of_three(guide: bool) -> (GameRunner, ObjectId) {
    let mut scenario = table(3);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Brazen Dwarf");
    put(&mut scenario, P0, "Barbarian Class");
    if guide {
        put(&mut scenario, P0, "Pixie Guide");
    }
    (scenario.build(), puzzlebox)
}

#[test]
fn the_roller_leaves_at_a_tie() {
    let (mut runner, puzzlebox) = board_of_three(false);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    play_goes_on_without_p0(&mut runner);
}

#[test]
fn the_roller_leaves_at_the_order_question() {
    let (mut runner, puzzlebox) = board_of_three(true);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_an_order(&runner, P0);
    play_goes_on_without_p0(&mut runner);
}

#[test]
fn the_roller_leaves_at_a_tie_in_a_payment() {
    let (mut runner, _, puzzlebox) = paying_by_hand(3);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    play_goes_on_without_p0(&mut runner);
    assert_eq!(on_stack(&runner, "Voltaic Key"), 0);
}

#[test]
fn the_roller_leaves_at_a_tie_while_paying_for_a_mana_ability() {
    let (mut runner, ..) = tie_while_paying_for_a_signet(3);
    play_goes_on_without_p0(&mut runner);
}

#[test]
fn the_roller_leaves_at_a_tie_at_mana_leak() {
    let (mut runner, _, puzzlebox) = at_mana_leak(3);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    play_goes_on_without_p0(&mut runner);
    assert_eq!(on_stack(&runner, "Voltaic Key"), 0);
}

/// CR 120.3b + CR 120.3f + CR 800.4a: Elves of Deep Shadow has infect (Grafted Exoskeleton) and
/// lifelink (Basilisk Collar), so its damage gives P0 a poison counter, and then life. P0's
/// Vorinclex, Monstrous Raider doubles the counter and P1's halves it, so P0 is asked for the
/// order. P0 leaves there, and the life they would still gain goes with them.
#[test]
fn the_rest_of_the_damage_goes_with_the_player_who_leaves() {
    let mut scenario = table(3);
    let elves = scenario
        .add_creature_from_oracle(P0, "Elves of Deep Shadow", 1, 1, ELVES_OF_DEEP_SHADOW)
        .id();
    let exoskeleton = put(&mut scenario, P0, "Grafted Exoskeleton");
    let collar = put(&mut scenario, P0, "Basilisk Collar");
    put(&mut scenario, P0, "Vorinclex, Monstrous Raider");
    put(&mut scenario, P1, "Vorinclex, Monstrous Raider");
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), exoskeleton, elves);
    attach_to(runner.state_mut(), collar, elves);
    tap(&mut runner, elves);
    assert_asked_for_an_order(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Black), 1);
    assert!(runner.state().pending_damage_post_loss.is_some());
    leave(&mut runner, P0);
    assert!(runner.state().pending_damage_post_loss.is_none());
    assert!(runner.state().pending_damage_post_counter.is_none());
    assert_somebody_else_has_priority(&runner, P0);
    finishes(&mut runner);
    assert_eq!((runner.life(P1), runner.life(P2)), (20, 20));
}

/// CR 800.4f + CR 118.12: P0 taps a Puzzlebox at the offer of P1's Smothering Tithe and leaves
/// at the tie. The cost isn't paid, so P1 gets exactly one Treasure.
#[test]
fn a_payer_who_leaves_at_the_tie_hasnt_paid_smothering_tithe() {
    let (mut runner, puzzlebox) = at_smothering_tithe(3);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    play_goes_on_without_p0(&mut runner);
    assert_eq!(treasures(&runner, P1), 1);
}

/// CR 104.2a: in a two-player game, leaving at the tie ends the game.
#[test]
fn leaving_at_the_tie_ends_a_two_player_game() {
    let (mut runner, puzzlebox) = board(true, false);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    leave(&mut runner, P0);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
    assert_nothing_parked(&runner);
}

/// Esper Sentinel: "Whenever an opponent casts their first noncreature spell each turn, draw a
/// card unless that player pays {X}, where X is this creature's power." P1 controls it, and P0
/// is asked to pay {1} for Voltaic Key.
fn at_esper_sentinel() -> (GameRunner, ObjectId) {
    let mut scenario = table(3);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P1, "Esper Sentinel");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    float(&mut scenario, P0, &[ManaType::Colorless]);
    let mut runner = scenario.build();
    cast(&mut runner, key, CastPaymentMode::Auto, &[]);
    pass_until(&mut runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_unless_payment(&runner, P0);
    (runner, puzzlebox)
}

/// CR 800.4a: P0 leaves at a tie at Esper Sentinel's question, and the others play on.
#[test]
fn the_roller_leaves_at_a_tie_at_esper_sentinel() {
    let (mut runner, puzzlebox) = at_esper_sentinel();
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    play_goes_on_without_p0(&mut runner);
}

// ---------------------------------------------------------------------------
// Questions about counters and damage
// ---------------------------------------------------------------------------

/// Glittering Stockpile: "{T}: Add {R}. Put a stash counter on this artifact."
/// Winding Constrictor: "If one or more counters would be put on an artifact or creature you
/// control, that many plus one of each of those kinds of counters are put on that permanent
/// instead."
/// Doubling Season: "If an effect would put one or more counters on a permanent you control, it
/// puts twice that many of those counters on that permanent instead."
fn stash_counters(first: &str) -> u32 {
    let mut scenario = table(2);
    let stockpile = put(&mut scenario, P0, "Glittering Stockpile");
    let constrictor = put(&mut scenario, P0, "Winding Constrictor");
    let season = put(&mut scenario, P0, "Doubling Season");
    let first = match first {
        "Winding Constrictor" => constrictor,
        "Doubling Season" => season,
        other => panic!("{other} isn't on the board"),
    };
    let mut runner = scenario.build();
    tap(&mut runner, stockpile);
    assert_asked_for_an_order(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    apply_first(&mut runner, P0, first);
    assert_priority(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    finishes(&mut runner);
    counters(&runner, stockpile, "stash")
}

/// CR 616.1: 1 → 2 → 3.
#[test]
fn a_stash_counter_doubled_first_becomes_three() {
    assert_eq!(stash_counters("Doubling Season"), 3);
}

/// CR 616.1: 1 → 2 → 4.
#[test]
fn a_stash_counter_with_one_added_first_becomes_four() {
    assert_eq!(stash_counters("Winding Constrictor"), 4);
}

/// Battlefield Forge ("{T}: Add {R} or {W}. This land deals 1 damage to you.") under Urza's
/// Armor and Furnace of Rath. Returns the runner, the Forge, the Armor and the Furnace.
fn forge_board(growth: bool) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    let armor = put(&mut scenario, P0, "Urza's Armor");
    let furnace = put(&mut scenario, P0, "Furnace of Rath");
    let growth = growth.then(|| {
        float(&mut scenario, P0, &[ManaType::Green]);
        hold(&mut scenario, P0, "Wild Growth")
    });
    let mut runner = scenario.build();
    if let Some(growth) = growth {
        runner.cast(growth).target_object(forge).resolve();
        assert_eq!(zone(&runner, growth), Zone::Battlefield);
    }
    (runner, forge, armor, furnace)
}

/// CR 616.1: 1 → 0, and nothing is left to double.
#[test]
fn a_forges_damage_prevented_first_is_none() {
    let (mut runner, forge, armor, _) = forge_board(false);
    tap_forge_for_red(&mut runner, forge);
    apply_first(&mut runner, P0, armor);
    assert_priority(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    assert_eq!(runner.life(P0), 20);
    finishes(&mut runner);
}

/// CR 616.1: 1 → 2 → 1.
#[test]
fn a_forges_damage_doubled_first_is_one() {
    let (mut runner, forge, _, furnace) = forge_board(false);
    tap_forge_for_red(&mut runner, forge);
    apply_first(&mut runner, P0, furnace);
    assert_priority(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    assert_eq!(runner.life(P0), 19);
    finishes(&mut runner);
}

/// CR 605.4a: Wild Growth ("Whenever enchanted land is tapped for mana, its controller adds an
/// additional {G}.") resolves after the mana ability that triggered it, so after the answer.
#[test]
fn wild_growth_adds_its_mana_after_the_forge_has_finished() {
    let (mut runner, forge, _, furnace) = forge_board(true);
    tap_forge_for_red(&mut runner, forge);
    assert_asked_for_an_order(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    assert_eq!(pool_of(&runner, P0, ManaType::Green), 0);
    apply_first(&mut runner, P0, furnace);
    assert_priority(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    assert_eq!(pool_of(&runner, P0, ManaType::Green), 1);
    assert_eq!(runner.life(P0), 19);
    finishes(&mut runner);
}

/// CR 616.1: Gemstone Mine ("{T}, Remove a mining counter from this land: Add one mana of any
/// color. If there are no mining counters on this land, sacrifice it.") with its last counter.
/// P0's Rest in Peace ("If a card or token would be put into a graveyard from anywhere, exile
/// it instead.") and P1's Leyline of the Void ("If a card would be put into an opponent's
/// graveyard from anywhere, exile it instead.") both apply to it.
#[test]
fn a_sacrificed_gemstone_mine_asks_where_it_goes() {
    let mut scenario = table(2);
    let mine = put(&mut scenario, P0, "Gemstone Mine");
    put(&mut scenario, P0, "Rest in Peace");
    let leyline = put(&mut scenario, P1, "Leyline of the Void");
    let mut runner = scenario.build();
    let land = runner.state_mut().objects.get_mut(&mine).expect("the land");
    land.tapped = false;
    land.counters_mut(Reader::Outside)
        .insert(CounterType::Generic("mining".to_string()), 1);
    tap_for_red(&mut runner, mine);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    apply_first(&mut runner, P0, leyline);
    assert_priority(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    assert_eq!(zone(&runner, mine), Zone::Exile);
    finishes(&mut runner);
}

/// Grove of the Burnwillows: "{T}: Add {R} or {G}. Each opponent gains 1 life." P0 tapped it
/// for {R} in a game of three. P1 has Boon Reflection ("If you would gain life, you gain twice
/// that much life instead.") and Angel of Vitality ("If you would gain life, you gain that much
/// life plus 1 instead."). Returns the runner, the Boon and the Angel.
fn grove_of_the_burnwillows() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(3);
    let grove = put(&mut scenario, P0, "Grove of the Burnwillows");
    let boon = put(&mut scenario, P1, "Boon Reflection");
    let angel = put(&mut scenario, P1, "Angel of Vitality");
    let mut runner = scenario.build();
    activate(&mut runner, grove, 1, CastPaymentMode::Auto);
    choose_red(&mut runner, 1);
    assert_asked_for_an_order(&runner, P1);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    (runner, boon, angel)
}

/// CR 616.1: the player whose life would change orders the effects, not the one who tapped the
/// land.
fn groves_life(first: &str) -> i32 {
    let (mut runner, boon, angel) = grove_of_the_burnwillows();
    let first = match first {
        "Boon Reflection" => boon,
        "Angel of Vitality" => angel,
        other => panic!("{other} isn't on the board"),
    };
    apply_first(&mut runner, P1, first);
    assert_priority(&runner, P0);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    assert_eq!((runner.life(P0), runner.life(P2)), (20, 21));
    finishes(&mut runner);
    runner.life(P1)
}

/// CR 616.1: 1 → 2 → 3.
#[test]
fn an_opponents_life_doubled_first_grows_by_three() {
    assert_eq!(groves_life("Boon Reflection"), 23);
}

/// CR 616.1: 1 → 2 → 4.
#[test]
fn an_opponents_life_with_one_added_first_grows_by_four() {
    assert_eq!(groves_life("Angel of Vitality"), 24);
}

/// CR 614.6 + CR 616.1: P0 has Tainted Remedy ("If an opponent would gain life, that player loses
/// that much life instead.") and P1 has Boon Reflection. P1 orders them for their own life.
/// Remedy first makes it a loss, which the Boon doesn't change: 20 - 1. Boon first makes it 2:
/// 20 - 2. P2 has nothing to order and loses 1 after that. Then P0 goes on with the mana.
#[test]
fn a_gain_that_becomes_a_loss_doesnt_cut_off_the_next_opponent() {
    for (remedy_first, p1_life) in [(true, 19), (false, 18)] {
        let mut scenario = table(3);
        let grove = put(&mut scenario, P0, "Grove of the Burnwillows");
        let remedy = put(&mut scenario, P0, "Tainted Remedy");
        let boon = put(&mut scenario, P1, "Boon Reflection");
        let mut runner = scenario.build();
        activate(&mut runner, grove, 1, CastPaymentMode::Auto);
        choose_red(&mut runner, 1);
        let first = if remedy_first { remedy } else { boon };
        apply_first(&mut runner, P1, first);
        assert_priority(&runner, P0);
        assert_nothing_parked(&runner);
        assert_eq!(
            [P0, P1, P2].map(|player| runner.life(player)),
            [20, p1_life, 19]
        );
        assert_eq!(
            (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
            (1, 1)
        );
        finishes(&mut runner);
    }
}

/// P1 has Tainted Remedy and Boon Reflection, and P2 has Tainted Remedy. P0 taps the Grove for
/// {R}, and P1 orders P2's Remedy and their own Boon as above: 19 or 18. P1's Remedy turns P2's
/// gain into a loss with nothing to order: 19.
fn grove_against_two_remedies(scenario: &mut GameScenario) -> [ObjectId; 3] {
    let grove = put(scenario, P0, "Grove of the Burnwillows");
    put(scenario, P1, "Tainted Remedy");
    let boon = put(scenario, P1, "Boon Reflection");
    let remedy = put(scenario, P2, "Tainted Remedy");
    [grove, remedy, boon]
}

fn tap_grove_and_order(
    runner: &mut GameRunner,
    [grove, remedy, boon]: [ObjectId; 3],
    remedy_first: bool,
) -> Vec<GameEvent> {
    activate(runner, grove, 1, CastPaymentMode::Auto);
    choose_red(runner, 1);
    let events = apply_first(runner, P1, if remedy_first { remedy } else { boon });
    assert_eq!(
        [P0, P1, P2].map(|player| runner.life(player)),
        [20, if remedy_first { 19 } else { 18 }, 19]
    );
    assert_eq!(
        (pool_of(runner, P0, ManaType::Red), pool(runner, P0)),
        (1, 1)
    );
    events
}

/// CR 601.2g + CR 605.3b: the same while P0 pays {R}{R} for Ash Zealot. Both opponents' parts
/// have happened before the payment goes on, and the spell is cast when P0 has finished paying.
#[test]
fn a_spell_waits_for_every_opponents_part_of_the_grove() {
    for remedy_first in [true, false] {
        let mut scenario = table(3);
        let cards = grove_against_two_remedies(&mut scenario);
        put(&mut scenario, P0, "Mountain");
        let zealot = hold(&mut scenario, P0, "Ash Zealot");
        let mut runner = scenario.build();
        cast(&mut runner, zealot, CastPaymentMode::Auto, &[]);
        assert_mana_payment(&runner, P0);
        let events = tap_grove_and_order(&mut runner, cards, remedy_first);
        assert_mana_payment(&runner, P0);
        assert_eq!(times_cast(&events), 0, "P0 is still paying");

        let events = act(&mut runner, GameAction::PassPriority);
        assert_priority(&runner, P0);
        assert_eq!(times_cast(&events), 1);
        assert_eq!(pool(&runner, P0), 0);
        finishes(&mut runner);
        assert_eq!(zone(&runner, zealot), Zone::Battlefield);
    }
}

/// CR 800.4a: the opponent who is asked leaves. P0 goes on with the mana.
#[test]
fn an_opponent_leaves_at_the_groves_question() {
    let (mut runner, ..) = grove_of_the_burnwillows();
    leave(&mut runner, P1);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    finishes(&mut runner);
}

/// CR 800.4a: the player who tapped the Grove leaves while P1 is asked. The rest of the ability
/// goes with them, so nobody is asked, P1 gains nothing, and the others play on.
#[test]
fn the_player_who_tapped_the_grove_leaves_at_the_opponents_question() {
    let (mut runner, ..) = grove_of_the_burnwillows();
    leave(&mut runner, P0);
    assert_somebody_else_has_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(runner.life(P1), 20);
    finishes(&mut runner);
    assert_eq!(runner.life(P1), 20);
}

// ---------------------------------------------------------------------------
// Later instructions that ask nothing
// ---------------------------------------------------------------------------

/// Battlefield Forge through its color prompt: one mana and 1 damage.
#[test]
fn a_forge_with_nothing_to_order_finishes_through_its_color_prompt() {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    let mut runner = scenario.build();
    tap_forge_for_red(&mut runner, forge);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
        (1, 1)
    );
    assert_eq!(runner.life(P0), 19);
    finishes(&mut runner);
}

/// Battlefield Forge tapped as a land for red: the same.
#[test]
fn a_forge_with_nothing_to_order_finishes_as_a_land_tap() {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    let mut runner = scenario.build();
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    let taps: Vec<GameAction> = grouped[&forge]
        .iter()
        .filter(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .cloned()
        .collect();
    assert!(!taps.is_empty(), "the Forge can be tapped as a land");
    let start = runner.state().clone();
    let mut red = 0;
    for action in taps {
        runner = GameRunner::from_state(start.clone());
        act(&mut runner, action);
        assert_priority(&runner, P0);
        assert_nothing_parked(&runner);
        assert_eq!(pool(&runner, P0), 1);
        let colorless = pool_of(&runner, P0, ManaType::Colorless) == 1;
        assert_eq!(runner.life(P0), if colorless { 20 } else { 19 });
        red += pool_of(&runner, P0, ManaType::Red);
    }
    assert_eq!(red, 1, "one of the taps is for red");
    finishes(&mut runner);
}

/// Pristine Talisman: "{T}: Add {C}. You gain 1 life."
#[test]
fn a_talisman_finishes_at_once() {
    let mut scenario = table(2);
    let talisman = put(&mut scenario, P0, "Pristine Talisman");
    let mut runner = scenario.build();
    tap(&mut runner, talisman);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(
        (pool_of(&runner, P0, ManaType::Colorless), pool(&runner, P0)),
        (1, 1)
    );
    assert_eq!(runner.life(P0), 21);
    finishes(&mut runner);
}

/// A Puzzlebox with nothing to choose, tapped by hand for Voltaic Key.
#[test]
fn a_roll_with_nothing_to_choose_finishes_while_paying_by_hand() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    let mut runner = scenario.build();
    cast(&mut runner, key, CastPaymentMode::Manual, &[]);
    let results = rolled(&tap_for_red(&mut runner, puzzlebox));
    assert_eq!(results.len(), 1);
    assert_mana_payment(&runner, P0);
    assert_nothing_parked(&runner);
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(on_stack(&runner, "Voltaic Key"), 1);
    finishes(&mut runner);
    assert_eq!(
        counters(&runner, puzzlebox, "charge"),
        u32::from(results[0])
    );
}

/// The same, tapped by an automatic payment.
#[test]
fn a_roll_with_nothing_to_choose_finishes_in_an_automatic_payment() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    let mut runner = scenario.build();
    let results = rolled(&cast(&mut runner, key, CastPaymentMode::Auto, &[]));
    assert_eq!(results.len(), 1);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(on_stack(&runner, "Voltaic Key"), 1);
    finishes(&mut runner);
    assert_eq!(
        counters(&runner, puzzlebox, "charge"),
        u32::from(results[0])
    );
}

// ---------------------------------------------------------------------------
// The computer player
// ---------------------------------------------------------------------------

/// Every answer to the open question lets the payment go on to its end, so the payment search
/// keeps all of them.
fn assert_every_answer_is_kept(runner: &GameRunner, answers: usize) {
    let actions: Vec<GameAction> = legal_actions(runner.state())
        .into_iter()
        .filter(|action| {
            matches!(
                action,
                GameAction::SelectDieRolls { .. } | GameAction::ChooseReplacement { .. }
            )
        })
        .collect();
    assert_eq!(actions.len(), answers, "{actions:?}");
    let batch = witness_payment_continuations(runner.state(), &actions);
    for (action, successor) in actions.iter().zip(&batch.successors) {
        assert!(
            successor.is_some(),
            "{action:?} is kept: {:?}",
            batch.status
        );
    }
}

#[test]
fn the_payment_search_keeps_each_answer_to_a_tie_by_hand() {
    let (mut runner, _, puzzlebox) = paying_by_hand(2);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_a_die(&runner, P0);
    assert_every_answer_is_kept(&runner, 2);
}

#[test]
fn the_payment_search_keeps_each_order_in_a_payment() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Pixie Guide");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    let mut runner = scenario.build();
    cast(&mut runner, key, CastPaymentMode::Manual, &[]);
    assert_mana_payment(&runner, P0);
    tap_for_red(&mut runner, puzzlebox);
    assert_asked_for_an_order(&runner, P0);
    assert_every_answer_is_kept(&runner, 2);
}

// ---------------------------------------------------------------------------
// What can be paid for
// ---------------------------------------------------------------------------

/// P0 controls a Puzzlebox, Barbarian Class, Pixie Guide and `forests` Forests, and holds
/// Doubling Season ({4}{G}).
fn doubling_season_in_hand(forests: usize) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Pixie Guide");
    for _ in 0..forests {
        put(&mut scenario, P0, "Forest");
    }
    let season = hold(&mut scenario, P0, "Doubling Season");
    (scenario.build(), season, puzzlebox)
}

/// CR 118.3: one Puzzlebox makes one mana, whatever its roll asks.
#[test]
fn a_source_that_asks_doesnt_make_an_unpayable_spell_castable() {
    let (runner, season, _) = doubling_season_in_hand(0);
    assert!(!offered(&runner).contains(&season));
}

/// With four Forests the Puzzlebox is the fifth mana, and the spell can be cast. The automatic
/// payment leaves the Puzzlebox, which asks, for P0 to tap.
#[test]
fn a_source_that_asks_pays_the_last_mana_of_a_spell() {
    let (mut runner, season, puzzlebox) = doubling_season_in_hand(4);
    assert!(offered(&runner).contains(&season));
    cast(&mut runner, season, CastPaymentMode::Auto, &[]);
    assert_mana_payment(&runner, P0);
    assert!(!tapped(&runner, puzzlebox));
    tap_for_red(&mut runner, puzzlebox);
    apply_either_without_a_tie(&mut runner);
    assert_mana_payment(&runner, P0);
    act(&mut runner, GameAction::PassPriority);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Doubling Season"), 1);
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
}

/// CR 706.2: nobody knows a roll before it is made, so the spells P0 can cast don't depend on
/// whether the next one ties.
#[test]
fn the_castable_spells_dont_reveal_the_next_roll() {
    let mut scenario = table(2);
    put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    hold(&mut scenario, P0, "Doubling Season");
    let key = hold(&mut scenario, P0, "Voltaic Key");
    let mut runner = scenario.build();
    next_roll_ties(&mut runner);
    let before_a_tie = offered(&runner);
    next_d20s(&mut runner, 2, |dice| dice[0] != dice[1]);
    let before_no_tie = offered(&runner);
    assert_eq!(before_a_tie, before_no_tie);
    assert_eq!(before_no_tie, [key], "one mana pays for the Key alone");
}

/// Dismember ({1}{B/P}{B/P}) from a Puzzlebox and a Swamp, with two replacements of the roll. P0
/// taps the Puzzlebox first and is asked for the order once, then. CR 601.2b: the Phyrexian
/// symbols are chosen as the spell is cast, and nothing more is asked after that.
#[test]
fn a_source_that_asked_pays_for_a_spell_with_phyrexian_symbols() {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let swamp = put(&mut scenario, P0, "Swamp");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Pixie Guide");
    let bears = put(&mut scenario, P1, "Grizzly Bears");
    let dismember = hold(&mut scenario, P0, "Dismember");
    let mut runner = scenario.build();
    tap_for_red(&mut runner, puzzlebox);
    apply_either_without_a_tie(&mut runner);
    assert_priority(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);

    cast(
        &mut runner,
        dismember,
        CastPaymentMode::Auto,
        &[TargetRef::Object(bears)],
    );
    let WaitingFor::PhyrexianPayment { player, shards, .. } = &runner.state().waiting_for else {
        panic!("no Phyrexian choice: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert_eq!(
        shards.iter().map(|shard| shard.options).collect::<Vec<_>>(),
        [ShardOptions::ManaOrLife, ShardOptions::ManaOrLife]
    );
    assert!(!tapped(&runner, swamp));
    act(
        &mut runner,
        GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayMana, ShardChoice::PayLife],
        },
    );
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Dismember"), 1);
    assert_eq!((pool(&runner, P0), runner.life(P0)), (0, 18));
    finishes(&mut runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
}

/// A Puzzlebox, Azorius Signet ("{1}, {T}: Add {W}{U}."), Kinnan ("Whenever you tap a nonland
/// permanent for mana, add one mana of any type that permanent produced.") and two replacements
/// of the roll. The Puzzlebox and Kinnan make 2, {1} of it goes to the Signet, and the Signet
/// and Kinnan make 3: 4 mana. Returns the board, the Puzzlebox and the Signet.
fn signet_and_kinnan() -> (GameScenario, [ObjectId; 2]) {
    let mut scenario = table(2);
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let signet = put(&mut scenario, P0, "Azorius Signet");
    put(&mut scenario, P0, "Kinnan, Bonder Prodigy");
    put(&mut scenario, P0, "Barbarian Class");
    put(&mut scenario, P0, "Pixie Guide");
    (scenario, [puzzlebox, signet])
}

/// CR 605.4a + CR 118.3: each tap triggers Kinnan once, so a {5} spell can't be cast.
#[test]
fn a_source_that_asks_counts_once_through_another_mana_ability() {
    let (mut scenario, _) = signet_and_kinnan();
    let lotus = hold(&mut scenario, P0, "Gilded Lotus");
    assert!(!offered(&scenario.build()).contains(&lotus));
}

/// The same four mana pay for a {4} spell, once the Puzzlebox has asked. P0 taps both by hand.
/// CR 301.1 + CR 106.4: the roll's trigger has to resolve before an artifact can be cast, and
/// the mana stays until the phase ends.
#[test]
fn a_source_that_asked_pays_through_another_mana_ability() {
    let (mut scenario, [puzzlebox, signet]) = signet_and_kinnan();
    let archive = hold(&mut scenario, P0, "Hedron Archive");
    let mut runner = scenario.build();
    tap_for_red(&mut runner, puzzlebox);
    apply_either_without_a_tie(&mut runner);
    assert_priority(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 2, "Kinnan added one");
    resolve_the_stack(&mut runner);
    assert_eq!(pool(&runner, P0), 2);
    tap(&mut runner, signet);
    choose_kinnans_blue(&mut runner);
    assert_priority(&runner, P0);
    assert_eq!(pool(&runner, P0), 4);
    assert!(offered(&runner).contains(&archive));
    cast(&mut runner, archive, CastPaymentMode::Auto, &[]);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Hedron Archive"), 1);
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(zone(&runner, archive), Zone::Battlefield);
}

/// Leyline Tyrant: "When this creature dies, you may pay any amount of {R}." Vendetta destroys
/// P0's own, and P0 accepts with a Puzzlebox, a Mountain and Barbarian Class. Returns the runner
/// and the most {R} the game lets P0 pay.
fn at_leyline_tyrant(tie: bool) -> (GameRunner, u32) {
    let mut scenario = table(2);
    put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Mountain");
    put(&mut scenario, P0, "Barbarian Class");
    let tyrant = put(&mut scenario, P0, "Leyline Tyrant");
    let vendetta = hold(&mut scenario, P0, "Vendetta");
    float(&mut scenario, P0, &[ManaType::Black]);
    let mut runner = scenario.build();
    cast(
        &mut runner,
        vendetta,
        CastPaymentMode::Auto,
        &[TargetRef::Object(tyrant)],
    );
    pass_until(&mut runner, |runner| {
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    });
    assert_offer(&runner, P0);
    next_d20s(&mut runner, 2, |dice| (dice[0] == dice[1]) == tie);
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    let WaitingFor::PayAmountChoice { player, max, .. } = runner.state().waiting_for else {
        panic!("no amount to choose: {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P0);
    (runner, max)
}

/// CR 706.2: the amount offered doesn't tell P0 whether the next roll ties.
#[test]
fn the_offered_amount_doesnt_reveal_the_next_roll() {
    let (_, before_a_tie) = at_leyline_tyrant(true);
    let (_, before_no_tie) = at_leyline_tyrant(false);
    // One {R} from the Puzzlebox and one from the Mountain.
    assert_eq!((before_a_tie, before_no_tie), (2, 2));
}

/// CR 608.2g: P0 can pay the most the game offers, whether or not the roll ties, and the Tyrant
/// deals that much damage ("When you do, it deals that much damage to any target.").
fn pays_the_most_for_leyline_tyrant(tie: bool) {
    let (mut runner, max) = at_leyline_tyrant(tie);
    assert_eq!(max, 2, "the Puzzlebox and the Mountain each add one");
    act(&mut runner, GameAction::SubmitPayAmount { amount: max });
    pass_until(&mut runner, |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        )
    });
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        },
    );
    finishes(&mut runner);
    assert_eq!(
        (runner.life(P1), pool(&runner, P0)),
        (20 - i32::try_from(max).expect("a small amount"), 0)
    );
}

#[test]
fn the_offered_amount_can_be_paid_when_the_roll_ties() {
    pays_the_most_for_leyline_tyrant(true);
}

#[test]
fn the_offered_amount_can_be_paid_when_the_roll_doesnt_tie() {
    pays_the_most_for_leyline_tyrant(false);
}

/// The life P0 lost or paid in `events`.
fn life_change(events: &[GameEvent]) -> i32 {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id: P0,
                amount,
                ..
            } => Some(*amount),
            _ => None,
        })
        .sum()
}

/// P0 has 6 life, holds Dismember ({1}{B/P}{B/P}) and tapped Ancient Tomb ("{T}: Add {C}{C}.
/// This land deals 2 damage to you."), the only source of mana, under Urza's Armor and Furnace
/// of Rath. Both Phyrexian symbols need life. `first` picks the Armor or the Furnace. Returns
/// the runner after the order, and Dismember.
fn dismember_after_ancient_tomb(first: &str) -> (GameRunner, ObjectId) {
    let mut scenario = table(2);
    scenario.with_life(P0, 6);
    let tomb = put(&mut scenario, P0, "Ancient Tomb");
    let effects =
        ["Urza's Armor", "Furnace of Rath"].map(|name| (name, put(&mut scenario, P0, name)));
    put(&mut scenario, P1, "Grizzly Bears");
    let dismember = hold(&mut scenario, P0, "Dismember");
    let mut runner = scenario.build();
    legal_actions(runner.state());
    assert_nothing_parked(&runner);
    tap(&mut runner, tomb);
    let (_, first) = effects
        .into_iter()
        .find(|(name, _)| *name == first)
        .expect("one of the two effects");
    apply_first(&mut runner, P0, first);
    assert_priority(&runner, P0);
    assert_eq!(pool_of(&runner, P0, ManaType::Colorless), 2);
    (runner, dismember)
}

/// CR 616.1 + CR 119.4: 2 → 1 → 2 damage leaves 4 life, which pays both symbols. P0 is then at
/// 0 life and loses (CR 704.5a).
#[test]
fn dismember_is_paid_when_the_tombs_damage_is_prevented_first() {
    let (mut runner, dismember) = dismember_after_ancient_tomb("Urza's Armor");
    assert_eq!(runner.life(P0), 4);
    assert!(offered(&runner).contains(&dismember));
    let mut events = cast(&mut runner, dismember, CastPaymentMode::Auto, &[]);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::PhyrexianPayment { .. }
    ) {
        events.extend(act(
            &mut runner,
            GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayLife, ShardChoice::PayLife],
            },
        ));
    }
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCast { object_id, .. } if *object_id == dismember
        )),
        "Dismember was cast: {events:?}"
    );
    assert_eq!(life_change(&events), -4);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
}

/// CR 616.1 + CR 119.4: 2 → 4 → 3 damage leaves 3 life, which can't pay both symbols.
#[test]
fn dismember_cant_be_paid_when_the_tombs_damage_is_doubled_first() {
    let (mut runner, dismember) = dismember_after_ancient_tomb("Furnace of Rath");
    assert_eq!(runner.life(P0), 3);
    assert!(!offered(&runner).contains(&dismember));
    finishes(&mut runner);
    assert_eq!(runner.life(P0), 3);
}

/// P0 has 4 life and uses Birthing Pod's "{1}{G/P}, {T}, Sacrifice a creature: ..." In its
/// payment they tap Ancient Tomb by hand, under Urza's Armor and Furnace of Rath. Returns the
/// runner at the order question, with the Pod, the creature, the Armor and the Furnace.
fn birthing_pod_from_ancient_tomb() -> (GameRunner, [ObjectId; 4]) {
    let mut scenario = table(2);
    scenario.with_life(P0, 4);
    let tomb = put(&mut scenario, P0, "Ancient Tomb");
    let armor = put(&mut scenario, P0, "Urza's Armor");
    let furnace = put(&mut scenario, P0, "Furnace of Rath");
    let pod = put(&mut scenario, P0, "Birthing Pod");
    let bears = put(&mut scenario, P0, "Grizzly Bears");
    let mut runner = scenario.build();
    activate(&mut runner, pod, 0, CastPaymentMode::Auto);
    assert_mana_payment(&runner, P0);
    tap(&mut runner, tomb);
    assert_asked_for_an_order(&runner, P0);
    assert_eq!(runner.life(P0), 4);
    (runner, [pod, bears, armor, furnace])
}

/// CR 616.1 + CR 119.4: 2 → 1 → 2 damage leaves 2 life, which pays {G/P}. P0 is then at 0 life
/// and loses (CR 704.5a).
#[test]
fn birthing_pod_is_paid_when_the_tombs_damage_is_prevented_first() {
    let (mut runner, [_, bears, armor, _]) = birthing_pod_from_ancient_tomb();
    let mut events = apply_first(&mut runner, P0, armor);
    assert_eq!(runner.life(P0), 2);
    assert_mana_payment(&runner, P0);
    for _ in 0..4 {
        let action = match runner.state().waiting_for {
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::PayCost { .. } => GameAction::SelectCards { cards: vec![bears] },
            WaitingFor::PhyrexianPayment { .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayLife],
            },
            _ => break,
        };
        events.extend(act(&mut runner, action));
    }
    assert_eq!(life_change(&events), -4, "2 damage and 2 life");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
}

/// CR 616.1 + CR 602.2b + CR 734.1: 2 → 4 → 3 damage leaves 1 life, which can't pay {G/P}. P0
/// takes the activation back. The Tomb's ability is finished.
#[test]
fn birthing_pod_is_taken_back_when_the_tombs_damage_is_doubled_first() {
    let (mut runner, [pod, bears, _, furnace]) = birthing_pod_from_ancient_tomb();
    apply_first(&mut runner, P0, furnace);
    assert_eq!(runner.life(P0), 1);
    assert_mana_payment(&runner, P0);
    assert!(runner.act(GameAction::PassPriority).is_err());
    act(&mut runner, GameAction::CancelCast);
    assert_priority(&runner, P0);
    assert_eq!(runner.life(P0), 1);
    assert!(runner.state().stack.is_empty());
    assert!(!tapped(&runner, pod));
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    finishes(&mut runner);
}

/// CR 601.2g + CR 601.2h: Thrill of Possibility ({1}{R}, "As an additional cost to cast this
/// spell, discard a card.") with its red mana from Battlefield Forge, which asks for an order.
/// The discard is still owed while the question is open, and is paid once, after the mana.
#[test]
fn a_discard_is_paid_after_the_question() {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    let plains = put(&mut scenario, P0, "Plains");
    let armor = put(&mut scenario, P0, "Urza's Armor");
    put(&mut scenario, P0, "Furnace of Rath");
    let bears = hold(&mut scenario, P0, "Grizzly Bears");
    let island = hold(&mut scenario, P0, "Island");
    let thrill = hold(&mut scenario, P0, "Thrill of Possibility");
    let mut runner = scenario.build();
    assert!(offered(&runner).contains(&thrill));
    cast(&mut runner, thrill, CastPaymentMode::Auto, &[]);
    assert_mana_payment(&runner, P0);
    assert!(!tapped(&runner, forge));
    tap(&mut runner, plains);
    tap_forge_for_red(&mut runner, forge);
    assert_asked_for_an_order(&runner, P0);
    let both_in_hand = |runner: &GameRunner| {
        [bears, island]
            .iter()
            .all(|&card| zone(runner, card) == Zone::Hand)
    };
    assert!(both_in_hand(&runner), "nothing is discarded yet");
    let mut events = apply_first(&mut runner, P0, armor);
    assert_mana_payment(&runner, P0);
    assert!(both_in_hand(&runner), "nothing is discarded yet");
    assert_eq!(pool(&runner, P0), 2);

    events.extend(act(&mut runner, GameAction::PassPriority));
    let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
        panic!("no discard is asked for: {:?}", runner.state().waiting_for);
    };
    assert!(choices.contains(&bears) && choices.contains(&island));
    assert_eq!(times_cast(&events), 0, "P0 is still paying");
    events.extend(act(
        &mut runner,
        GameAction::SelectCards { cards: vec![bears] },
    ));
    assert_priority(&runner, P0);
    assert_eq!(times_cast(&events), 1);
    let discarded: Vec<ObjectId> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Discarded { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(discarded, [bears]);
    assert_eq!(on_stack(&runner, "Thrill of Possibility"), 1);
    assert_eq!((hand(&runner, P0), pool(&runner, P0)), (1, 0));
    finishes(&mut runner);
    assert_eq!(runner.life(P0), 20);
}

/// CR 601.2g + CR 734.1: P0 takes the spell back after the question. The Forge's ability is
/// finished: its mana stays, and so does its damage, 1 → 2 → 1.
fn take_a_spell_back_after_the_question(name: &str) {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    put(&mut scenario, P0, "Mountain");
    put(&mut scenario, P0, "Urza's Armor");
    let furnace = put(&mut scenario, P0, "Furnace of Rath");
    hold(&mut scenario, P0, "Grizzly Bears");
    let spell = hold(&mut scenario, P0, name);
    let mut runner = scenario.build();
    cast(&mut runner, spell, CastPaymentMode::Manual, &[]);
    assert_mana_payment(&runner, P0);
    tap_forge_for_red(&mut runner, forge);
    apply_first(&mut runner, P0, furnace);
    assert_mana_payment(&runner, P0);

    act(&mut runner, GameAction::CancelCast);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(zone(&runner, spell), Zone::Hand);
    assert_eq!(hand(&runner, P0), 2);
    assert!(tapped(&runner, forge));
    assert_eq!(pool_of(&runner, P0, ManaType::Red), 1);
    assert_eq!(runner.life(P0), 19);
    finishes(&mut runner);
}

#[test]
fn a_spell_is_taken_back_after_the_question() {
    take_a_spell_back_after_the_question("Ash Zealot");
}

/// The discard of Thrill of Possibility is still owed when it is taken back.
#[test]
fn a_spell_that_owes_a_discard_is_taken_back_after_the_question() {
    take_a_spell_back_after_the_question("Thrill of Possibility");
}

// ---------------------------------------------------------------------------
// Sources an automatic payment leaves alone
// ---------------------------------------------------------------------------

/// Battlefield Forge can pay {3} with "{T}: Add {C}.", which deals no damage and asks nothing.
#[test]
fn an_automatic_payment_uses_the_ability_of_a_forge_that_asks_nothing() {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    put(&mut scenario, P0, "Mountain");
    put(&mut scenario, P0, "Mountain");
    put(&mut scenario, P0, "Urza's Armor");
    put(&mut scenario, P0, "Furnace of Rath");
    let ingot = hold(&mut scenario, P0, "Darksteel Ingot");
    let mut runner = scenario.build();
    cast(&mut runner, ingot, CastPaymentMode::Auto, &[]);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(on_stack(&runner, "Darksteel Ingot"), 1);
    assert!(tapped(&runner, forge));
    finishes(&mut runner);
    assert_eq!(runner.life(P0), 20);
}

/// Ash Zealot ({R}{R}) from a Mountain and `source`, whose red mana asks for an order. The
/// automatic payment leaves the source for P0 to tap.
fn ash_zealot_from(source: &str, effects: [&str; 2]) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(2);
    let source = put(&mut scenario, P0, source);
    put(&mut scenario, P0, "Mountain");
    let first = put(&mut scenario, P0, effects[0]);
    put(&mut scenario, P0, effects[1]);
    let zealot = hold(&mut scenario, P0, "Ash Zealot");
    let mut runner = scenario.build();
    assert!(offered(&runner).contains(&zealot));
    cast(&mut runner, zealot, CastPaymentMode::Auto, &[]);
    assert_mana_payment(&runner, P0);
    assert!(!tapped(&runner, source));
    (runner, source, first)
}

/// The order is chosen, and the spell is paid for.
fn ash_zealot_is_cast(runner: &mut GameRunner, first: ObjectId) {
    apply_first(runner, P0, first);
    assert_mana_payment(runner, P0);
    act(runner, GameAction::PassPriority);
    assert_priority(runner, P0);
    assert_eq!(on_stack(runner, "Ash Zealot"), 1);
    assert_eq!(pool(runner, P0), 0);
    finishes(runner);
}

/// CR 616.1: the Forge's damage is prevented first, 1 → 0.
#[test]
fn a_forge_that_asks_is_left_to_the_player() {
    let (mut runner, forge, armor) =
        ash_zealot_from("Battlefield Forge", ["Urza's Armor", "Furnace of Rath"]);
    tap_forge_for_red(&mut runner, forge);
    ash_zealot_is_cast(&mut runner, armor);
    assert_eq!(runner.life(P0), 20);
}

/// CR 616.1: the stash counter is doubled first, 1 → 2 → 3.
#[test]
fn a_stockpile_that_asks_is_left_to_the_player() {
    let (mut runner, stockpile, season) = ash_zealot_from(
        "Glittering Stockpile",
        ["Doubling Season", "Winding Constrictor"],
    );
    tap(&mut runner, stockpile);
    ash_zealot_is_cast(&mut runner, season);
    assert_eq!(counters(&runner, stockpile, "stash"), 3);
}

/// With one effect there is nothing to order, and the automatic payment uses the Forge.
#[test]
fn an_automatic_payment_uses_a_forge_with_one_effect() {
    let mut scenario = table(2);
    let forge = put(&mut scenario, P0, "Battlefield Forge");
    put(&mut scenario, P0, "Mountain");
    put(&mut scenario, P0, "Urza's Armor");
    let zealot = hold(&mut scenario, P0, "Ash Zealot");
    let mut runner = scenario.build();
    cast(&mut runner, zealot, CastPaymentMode::Auto, &[]);
    assert_priority(&runner, P0);
    assert_nothing_parked(&runner);
    assert_eq!(on_stack(&runner, "Ash Zealot"), 1);
    assert!(tapped(&runner, forge));
    finishes(&mut runner);
    assert_eq!(runner.life(P0), 20, "the damage was prevented");
}

/// Darksteel Ingot ({3}) from two Mountains and a Gemstone Mine, or one Mountain and a Peat Bog
/// ("{T}, Remove a depletion counter from this land: Add {B}{B}. If there are no depletion
/// counters on this land, sacrifice it."). The Mine or Bog has `left` counters. P0's Rest in
/// Peace and P1's Leyline of the Void both apply to its sacrifice. P0 has cast the Ingot with
/// an automatic payment. Returns the land and the Leyline too.
fn ingot_from_a_depletion_land(land: &str, left: u32) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(2);
    let depletion_land = put(&mut scenario, P0, land);
    let mountains = if land == "Peat Bog" { 1 } else { 2 };
    for _ in 0..mountains {
        put(&mut scenario, P0, "Mountain");
    }
    put(&mut scenario, P0, "Rest in Peace");
    let leyline = put(&mut scenario, P1, "Leyline of the Void");
    let ingot = hold(&mut scenario, P0, "Darksteel Ingot");
    let mut runner = scenario.build();
    untap_with_counters(&mut runner, depletion_land, left);
    assert!(offered(&runner).contains(&ingot));
    cast(&mut runner, ingot, CastPaymentMode::Auto, &[]);
    (runner, depletion_land, leyline)
}

/// CR 616.1 + CR 701.21a: its last counter pays, so it is sacrificed, and P0 orders the two
/// effects. The automatic payment leaves it for P0 to tap.
#[test]
fn a_depletion_land_that_asks_is_left_to_the_player() {
    for land in ["Gemstone Mine", "Peat Bog"] {
        let (mut runner, source, leyline) = ingot_from_a_depletion_land(land, 1);
        assert_mana_payment(&runner, P0);
        assert!(!tapped(&runner, source), "{land}");
        tap(&mut runner, source);
        if land == "Gemstone Mine" {
            choose_red(&mut runner, 1);
        }
        apply_first(&mut runner, P0, leyline);
        assert_mana_payment(&runner, P0);
        assert_eq!(zone(&runner, source), Zone::Exile, "{land}");
        act(&mut runner, GameAction::PassPriority);
        assert_priority(&runner, P0);
        assert_eq!(on_stack(&runner, "Darksteel Ingot"), 1, "{land}");
        assert_eq!(pool(&runner, P0), 0, "{land}");
        finishes(&mut runner);
    }
}

/// With a counter left the land isn't sacrificed, and the automatic payment uses it.
#[test]
fn an_automatic_payment_uses_a_depletion_land_that_stays() {
    for land in ["Gemstone Mine", "Peat Bog"] {
        let (mut runner, source, _) = ingot_from_a_depletion_land(land, 2);
        assert_priority(&runner, P0);
        assert_nothing_parked(&runner);
        assert_eq!(on_stack(&runner, "Darksteel Ingot"), 1, "{land}");
        assert!(tapped(&runner, source), "{land}");
        assert_eq!(zone(&runner, source), Zone::Battlefield, "{land}");
        finishes(&mut runner);
    }
}

/// A question about a mana ability's cost, not about what comes after its mana. Propaganda:
/// "Creatures can't attack you unless their controller pays {2} for each creature they control
/// that's attacking you." Astrolabe: "{1}, {T}, Sacrifice this artifact: Add two mana of any
/// one color. Draw a card at the beginning of the next turn's upkeep." An Island pays its {1}.
/// Rest in Peace and Leyline of the Void both apply to the sacrifice.
#[test]
fn a_sacrifice_that_asks_pays_for_an_attack() {
    let mut scenario = table(2);
    let island = put(&mut scenario, P0, "Island");
    let astrolabe = put(&mut scenario, P0, "Astrolabe");
    let bears = put(&mut scenario, P0, "Grizzly Bears");
    let peace = put(&mut scenario, P0, "Rest in Peace");
    put(&mut scenario, P1, "Leyline of the Void");
    put(&mut scenario, P1, "Propaganda");
    let mut runner = scenario.build();
    pass_until(&mut runner, |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        )
    });
    act(
        &mut runner,
        GameAction::DeclareAttackers {
            attacks: vec![(bears, AttackTarget::Player(P1))],
            bands: vec![],
        },
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CombatTaxPayment { player: P0, .. }
        ),
        "P0 is asked for the tax: {:?}",
        runner.state().waiting_for
    );
    act(&mut runner, GameAction::PayCombatTax { accept: true });
    apply_first(&mut runner, P0, peace);
    assert_priority(&runner, P0);
    let attackers: Vec<ObjectId> = runner
        .state()
        .combat
        .iter()
        .flat_map(|combat| &combat.attackers)
        .map(|attacker| attacker.object_id)
        .collect();
    assert_eq!(attackers, [bears]);
    assert!(tapped(&runner, bears) && tapped(&runner, island));
    assert_eq!(zone(&runner, astrolabe), Zone::Exile);
    assert_eq!(pool(&runner, P0), 0, "{{2}} was paid");
    finishes(&mut runner);
    assert_eq!(runner.life(P1), 18);
}

// ---------------------------------------------------------------------------
// What the player could do by tapping first
// ---------------------------------------------------------------------------

fn can_use(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == source && *ability_index == index
        )
    })
}

/// Halo Fountain: "{W}, {T}, Untap a tapped creature you control: Create a 1/1 green and white
/// Citizen creature token." P0's Puzzlebox is a creature through Ensoul Artifact ("Enchanted
/// artifact is a creature with base power and toughness 5/5 in addition to its other types.")
/// and the only source of mana. Tapping it gives both the {W} and the tapped creature. Returns
/// the runner, the Fountain and the Puzzlebox.
fn halo_fountain(guide: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = table(2);
    let fountain = put(&mut scenario, P0, "Halo Fountain");
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    put(&mut scenario, P0, "Barbarian Class");
    if guide {
        put(&mut scenario, P0, "Pixie Guide");
    }
    let ensoul = hold(&mut scenario, P0, "Ensoul Artifact");
    float(&mut scenario, P0, &[ManaType::Blue, ManaType::Blue]);
    let mut runner = scenario.build();
    runner.cast(ensoul).target_object(puzzlebox).resolve();
    assert_eq!(zone(&runner, ensoul), Zone::Battlefield);
    assert_eq!(pool(&runner, P0), 0);
    assert!(!tapped(&runner, puzzlebox));
    (runner, fountain, puzzlebox)
}

/// CR 706.2: whether the Fountain can be used doesn't depend on the next roll.
#[test]
fn halo_fountain_is_offered_whatever_the_next_roll_is() {
    for guide in [false, true] {
        let (mut runner, fountain, _) = halo_fountain(guide);
        next_roll_ties(&mut runner);
        assert!(can_use(&runner, fountain, 0), "a tie next, guide: {guide}");
        next_roll_doesnt_tie(&mut runner);
        assert!(can_use(&runner, fountain, 0), "no tie next, guide: {guide}");
    }
}

/// CR 601.2g + CR 602.2b: P0 taps the Puzzlebox in the payment, answers, and untaps it for the
/// rest of the cost.
fn halo_fountain_makes_a_citizen(guide: bool) {
    let (mut runner, fountain, puzzlebox) = halo_fountain(guide);
    activate(&mut runner, fountain, 0, CastPaymentMode::Manual);
    assert_mana_payment(&runner, P0);
    next_roll_ties(&mut runner);
    tap(&mut runner, puzzlebox);
    let mut events = choose_color(&mut runner, ManaType::White, 1);
    events.extend(if guide {
        apply_either_without_a_tie(&mut runner)
    } else {
        ignore_a_die(&mut runner, P0).1
    });
    assert_eq!(rolled(&events).len(), 1);
    assert_mana_payment(&runner, P0);
    assert!(tapped(&runner, puzzlebox));
    act(&mut runner, GameAction::PassPriority);
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![puzzlebox],
            },
        );
    }
    assert!(tapped(&runner, fountain) && !tapped(&runner, puzzlebox));
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(named(&runner, P0, "Citizen Token"), 1);
}

#[test]
fn a_tie_while_paying_for_halo_fountain_makes_a_citizen() {
    halo_fountain_makes_a_citizen(false);
}

#[test]
fn an_order_while_paying_for_halo_fountain_makes_a_citizen() {
    halo_fountain_makes_a_citizen(true);
}

/// Necropolis Fiend: "{X}, {T}, Exile X cards from your graveyard: Target creature gets -X/-X
/// until end of turn." Announces it and returns the highest X the game offers.
fn highest_x(runner: &mut GameRunner, fiend: ObjectId) -> u32 {
    activate(runner, fiend, 0, CastPaymentMode::Manual);
    let WaitingFor::ChooseXValue { player, max, .. } = runner.state().waiting_for else {
        panic!("no X to choose: {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P0);
    max
}

/// The highest X with a tie next and with no tie next.
fn highest_x_before_each_roll(board: impl Fn() -> (GameRunner, ObjectId)) -> [u32; 2] {
    let (mut runner, fiend) = board();
    next_roll_ties(&mut runner);
    let before_a_tie = highest_x(&mut runner, fiend);
    let (mut runner, fiend) = board();
    next_roll_doesnt_tie(&mut runner);
    [before_a_tie, highest_x(&mut runner, fiend)]
}

/// CR 706.2: the highest X doesn't tell P0 whether the next roll ties. P0 has eight cards in the
/// graveyard, a Puzzlebox and Krark-Clan Ironworks ("Sacrifice an artifact: Add {C}{C}."). By
/// the cards X can be 5: the Puzzlebox makes 1 and is sacrificed for 2, and the Ironworks is
/// sacrificed for 2. The game counts each source for one use, which makes at least 3.
#[test]
fn the_highest_x_doesnt_reveal_the_next_roll() {
    for guide in [false, true] {
        let [before_a_tie, before_no_tie] = highest_x_before_each_roll(|| {
            let mut scenario = table(2);
            let fiend = put(&mut scenario, P0, "Necropolis Fiend");
            put(&mut scenario, P0, "Vexing Puzzlebox");
            put(&mut scenario, P0, "Krark-Clan Ironworks");
            put(&mut scenario, P0, "Barbarian Class");
            if guide {
                put(&mut scenario, P0, "Pixie Guide");
            }
            for _ in 0..8 {
                add(&mut scenario, P0, "Shock", Zone::Graveyard);
            }
            (scenario.build(), fiend)
        });
        assert_eq!(before_a_tie, before_no_tie, "guide: {guide}");
        assert!((3..=5).contains(&before_no_tie), "{before_no_tie}");
    }
}

/// P0 has Necropolis Fiend, one card in the graveyard, and a Puzzlebox that is a creature
/// through Ensoul Artifact. Phyrexian Altar: "Sacrifice a creature: Add one mana of any color."
struct AltarBoard {
    runner: GameRunner,
    fiend: ObjectId,
    puzzlebox: ObjectId,
    altar: ObjectId,
    /// The card in the graveyard.
    shock: ObjectId,
    /// P1's 2/2.
    bears: ObjectId,
}

fn fiend_and_altar(guide: bool) -> AltarBoard {
    let mut scenario = table(2);
    let fiend = put(&mut scenario, P0, "Necropolis Fiend");
    let puzzlebox = put(&mut scenario, P0, "Vexing Puzzlebox");
    let altar = put(&mut scenario, P0, "Phyrexian Altar");
    put(&mut scenario, P0, "Barbarian Class");
    if guide {
        put(&mut scenario, P0, "Pixie Guide");
    }
    let shock = add(&mut scenario, P0, "Shock", Zone::Graveyard);
    let bears = put(&mut scenario, P1, "Grizzly Bears");
    let ensoul = hold(&mut scenario, P0, "Ensoul Artifact");
    float(&mut scenario, P0, &[ManaType::Blue, ManaType::Blue]);
    let mut runner = scenario.build();
    runner.cast(ensoul).target_object(puzzlebox).resolve();
    assert_eq!(zone(&runner, ensoul), Zone::Battlefield);
    assert_eq!(pool(&runner, P0), 0);
    AltarBoard {
        runner,
        fiend,
        puzzlebox,
        altar,
        shock,
        bears,
    }
}

/// CR 107.3a + CR 118.3 + CR 706.2: the Puzzlebox makes one mana and is sacrificed for another,
/// and is then the second card in the graveyard: X is at most 2. With Pixie Guide, which can be
/// sacrificed too, it is at most 3, but the game counts the Altar for one use. The next roll
/// changes neither.
#[test]
fn the_highest_x_counts_a_source_that_is_tapped_and_then_sacrificed() {
    for (guide, highest) in [(false, 2), (true, 3)] {
        let [before_a_tie, before_no_tie] = highest_x_before_each_roll(|| {
            let board = fiend_and_altar(guide);
            (board.runner, board.fiend)
        });
        assert_eq!(before_a_tie, before_no_tie, "guide: {guide}");
        assert!((2..=highest).contains(&before_no_tie), "{before_no_tie}");
    }
}

/// CR 601.2g + CR 706.6: that X is paid by hand, and the Puzzlebox's roll ties.
#[test]
fn a_tie_while_paying_for_x_leaves_the_whole_x_payable() {
    let AltarBoard {
        mut runner,
        fiend,
        puzzlebox,
        altar,
        shock,
        bears,
    } = fiend_and_altar(false);
    let x = highest_x(&mut runner, fiend);
    act(&mut runner, GameAction::ChooseX { value: x });
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        },
    );
    assert_mana_payment(&runner, P0);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    ignore_a_die(&mut runner, P0);
    assert_mana_payment(&runner, P0);
    tap(&mut runner, altar);
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![puzzlebox],
        },
    );
    choose_red(&mut runner, 1);
    assert_mana_payment(&runner, P0);
    assert_eq!(zone(&runner, puzzlebox), Zone::Graveyard);
    assert_eq!(pool(&runner, P0), 2);
    act(&mut runner, GameAction::PassPriority);
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![shock, puzzlebox],
            },
        );
    }
    assert_eq!(pool(&runner, P0), 0);
    assert!(tapped(&runner, fiend));
    assert_eq!(zone(&runner, puzzlebox), Zone::Exile);
    finishes(&mut runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard, "2/2 with -2/-2");
}

/// P0 has 9 life, a Forest and `tombs` Ancient Tombs ("{T}: Add {C}{C}. This land deals 2 damage
/// to you.") under Urza's Armor and Furnace of Rath, and announces Corrosive Gale ({X}{G/P}).
struct GaleBoard {
    runner: GameRunner,
    gale: ObjectId,
    tombs: Vec<ObjectId>,
    forest: ObjectId,
    armor: ObjectId,
}

fn corrosive_gale_from_ancient_tombs(tombs: usize) -> GaleBoard {
    let mut scenario = table(2);
    scenario.with_life(P0, 9);
    let tombs = (0..tombs)
        .map(|_| put(&mut scenario, P0, "Ancient Tomb"))
        .collect();
    let forest = put(&mut scenario, P0, "Forest");
    let armor = put(&mut scenario, P0, "Urza's Armor");
    put(&mut scenario, P0, "Furnace of Rath");
    let gale = scenario
        .add_spell_to_hand_from_oracle(P0, "Corrosive Gale", false, CORROSIVE_GALE)
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{G/P}"))
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, gale, CastPaymentMode::Manual, &[]);
    GaleBoard {
        runner,
        gale,
        tombs,
        forest,
        armor,
    }
}

/// CR 119.4 + CR 601.2b + CR 616.1: X = 8 takes the Tombs' eight mana and the Forest's {G}. Each
/// Tomb deals 2 → 1 → 2 damage with the Armor first, which leaves 1 life. X = 9 would need 2
/// more life for {G/P}.
#[test]
fn the_highest_x_counts_the_damage_of_sources_that_ask() {
    let GaleBoard {
        mut runner,
        gale,
        tombs,
        forest,
        armor,
    } = corrosive_gale_from_ancient_tombs(4);
    let WaitingFor::ChooseXValue {
        player: P0, max, ..
    } = runner.state().waiting_for
    else {
        panic!("no X to choose: {:?}", runner.state().waiting_for);
    };
    assert_eq!(max, 8);
    act(&mut runner, GameAction::ChooseX { value: 8 });
    assert_mana_payment(&runner, P0);
    for tomb in tombs {
        tap(&mut runner, tomb);
        apply_first(&mut runner, P0, armor);
        assert_mana_payment(&runner, P0);
    }
    tap(&mut runner, forest);
    assert_eq!((runner.life(P0), pool(&runner, P0)), (1, 9));
    act(&mut runner, GameAction::PassPriority);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::PhyrexianPayment { .. }
    ) {
        act(
            &mut runner,
            GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana],
            },
        );
    }
    assert_priority(&runner, P0);
    assert_eq!(zone(&runner, gale), Zone::Stack);
    assert_eq!(on_stack(&runner, "Corrosive Gale"), 1);
    assert_eq!((runner.life(P0), pool(&runner, P0)), (1, 0));
    finishes(&mut runner);
}

/// Announcing X tries each Tomb a bounded number of times: every further Tomb costs no more
/// copies of the game than the one before it.
#[test]
fn announcing_x_copies_the_game_in_proportion_to_the_sources_that_ask() {
    let copies = [2, 3, 4].map(|tombs| {
        perf_counters::reset();
        corrosive_gale_from_ancient_tombs(tombs);
        perf_counters::snapshot().state_clone_for_legality
    });
    assert!(
        copies[0] > 0,
        "the announcement tried the Tombs: {copies:?}"
    );
    assert!(
        copies[2].saturating_sub(copies[1]) <= copies[1].saturating_sub(copies[0]),
        "{copies:?}"
    );
}

// ---------------------------------------------------------------------------
// A prevented event
// ---------------------------------------------------------------------------

/// CR 601.2i: how often a spell became cast in these events.
fn times_cast(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::SpellCast { .. }))
        .count()
}

/// CR 615.6 + CR 615.7: P0 resolved Healing Salve ("Choose one — • Target player gains 3 life. •
/// Prevent the next 3 damage that would be dealt to any target this turn.") on themself and has
/// Furnace of Rath. The Forge's damage is prevented in either order, 1 → 0 or 1 → 2 → 0. The
/// Forge finishes first, and Ash Zealot is cast only when P0 has finished paying.
#[test]
fn a_spell_waits_for_a_forge_whose_damage_is_prevented() {
    for furnace_first in [false, true] {
        let mut scenario = table(2);
        let forge = put(&mut scenario, P0, "Battlefield Forge");
        put(&mut scenario, P0, "Mountain");
        let furnace = put(&mut scenario, P0, "Furnace of Rath");
        let salve = hold(&mut scenario, P0, "Healing Salve");
        let zealot = hold(&mut scenario, P0, "Ash Zealot");
        float(&mut scenario, P0, &[ManaType::White]);
        let mut runner = scenario.build();
        cast(&mut runner, salve, CastPaymentMode::Auto, &[]);
        act(&mut runner, GameAction::SelectModes { indices: vec![1] });
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            },
        );
        assert_eq!(on_stack(&runner, "Healing Salve"), 1);
        resolve_the_stack(&mut runner);
        assert_eq!(pool(&runner, P0), 0);

        cast(&mut runner, zealot, CastPaymentMode::Auto, &[]);
        assert_mana_payment(&runner, P0);
        tap_forge_for_red(&mut runner, forge);
        assert_asked_for_an_order(&runner, P0);
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            unreachable!("asserted above");
        };
        let index = candidates
            .iter()
            .position(|candidate| (candidate.source_id == furnace) == furnace_first)
            .expect("the effect is one of the two");
        let events = act(&mut runner, GameAction::ChooseReplacement { index });
        assert_mana_payment(&runner, P0);
        assert_eq!(runner.life(P0), 20);
        assert_eq!(times_cast(&events), 0, "P0 is still paying");
        assert_eq!(
            (pool_of(&runner, P0, ManaType::Red), pool(&runner, P0)),
            (1, 1)
        );

        let events = act(&mut runner, GameAction::PassPriority);
        assert_priority(&runner, P0);
        assert_eq!(times_cast(&events), 1);
        assert_eq!(on_stack(&runner, "Ash Zealot"), 1);
        assert_eq!(pool(&runner, P0), 0);
        finishes(&mut runner);
        assert_eq!(zone(&runner, zealot), Zone::Battlefield);
    }
}

// ---------------------------------------------------------------------------
// Saved games
// ---------------------------------------------------------------------------

fn save(runner: &GameRunner) -> serde_json::Value {
    let mut state = runner.state().clone();
    state.capture_rng_word_pos();
    serde_json::to_value(PersistedGameState::capture(state)).expect("the game is saved")
}

fn load(save: serde_json::Value) -> Result<GameRunner, String> {
    serde_json::from_value::<PersistedGameState>(save)
        .map_err(|err| err.to_string())?
        .into_game_state()
        .map(GameRunner::from_state)
        .map_err(|err| err.to_string())
}

/// Save the game and go on with the loaded one.
fn save_and_load(runner: &mut GameRunner) {
    let asked = runner.state().waiting_for.clone();
    *runner = load(save(runner)).expect("the saved game loads");
    assert_eq!(runner.state().waiting_for, asked);
}

#[test]
fn a_game_saved_at_a_tie_goes_on_after_loading() {
    let (mut runner, puzzlebox) = board(true, false);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    save_and_load(&mut runner);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    finishes_at_priority(&mut runner, puzzlebox, kept);
}

/// Saved at both questions: the order, and then the tie.
#[test]
fn a_game_saved_at_the_order_question_goes_on_after_loading() {
    let (mut runner, puzzlebox) = board(true, true);
    tap_for_red(&mut runner, puzzlebox);
    save_and_load(&mut runner);
    assert_asked_for_an_order(&runner, P0);
    next_d20s(&mut runner, 3, |dice| {
        dice[0] < dice[1] && dice[1] == dice[2]
    });
    act(&mut runner, GameAction::ChooseReplacement { index: 0 });
    save_and_load(&mut runner);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    finishes_at_priority(&mut runner, puzzlebox, kept);
}

#[test]
fn a_game_saved_at_a_tie_in_a_payment_goes_on_after_loading() {
    let (mut runner, key, puzzlebox) = paying_by_hand(2);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    save_and_load(&mut runner);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_mana_payment(&runner, P0);
    act(&mut runner, GameAction::PassPriority);
    assert_priority(&runner, P0);
    assert_eq!(on_stack(&runner, "Voltaic Key"), 1);
    assert_eq!(pool(&runner, P0), 0);
    finishes(&mut runner);
    assert_eq!(zone(&runner, key), Zone::Battlefield);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

#[test]
fn a_game_saved_at_a_tie_at_an_offer_goes_on_after_loading() {
    let (mut runner, puzzlebox) = at_dawn_of_hope();
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    save_and_load(&mut runner);
    let (kept, _) = ignore_a_die(&mut runner, P0);
    assert_offer(&runner, P0);
    let cards = hand(&runner, P0);
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    assert_eq!(pool(&runner, P0), 0, "{{2}} was paid");
    assert_eq!(hand(&runner, P0), cards + 1);
    finishes(&mut runner);
    assert_eq!(counters(&runner, puzzlebox, "charge"), u32::from(kept));
}

/// A parked mana ability that doesn't say where its later instructions start can't be finished,
/// so the save is refused instead of loaded into a game that sticks.
#[test]
fn a_parked_mana_ability_without_its_boundary_is_refused() {
    let (mut runner, puzzlebox) = board(true, false);
    next_roll_ties(&mut runner);
    tap_for_red(&mut runner, puzzlebox);
    let mut saved = save(&runner);
    assert!(load(saved.clone()).is_ok());
    saved["state"]["pending_cost_move_resume"]["ManaAbilityPayment"]["cursor"]["activation"]
        .as_object_mut()
        .expect("a mana ability is parked")
        .remove("tail")
        .expect("the stage says where its later instructions start");
    let refused = load(saved).err().expect("the save is refused");
    assert!(refused.contains("tail"), "{refused}");
}

/// The version before this one never parked a mana ability here, and its saves need no change.
#[test]
fn a_game_saved_at_priority_by_the_previous_version_loads() {
    let (mut runner, puzzlebox) = board(false, false);
    let mut saved = save(&runner);
    saved["state"]["resolution_state_version"] = 35.into();
    runner = load(saved).expect("the save loads");
    let results = rolled(&tap_for_red(&mut runner, puzzlebox));
    finishes_at_priority(&mut runner, puzzlebox, results[0]);
}

// ---------------------------------------------------------------------------
// Work
// ---------------------------------------------------------------------------

/// Copies of the game made while P0's castable spells are listed. P0 has `lands` lands called
/// `land` and the given effect, and holds Ash Zealot and Darksteel Ingot.
fn copies_for_castable_spells(land: &str, lands: usize, effect: Option<&str>) -> u64 {
    copies_with_a_library(land, lands, effect, &[])
}

/// The same, with these cards of P0's in the library.
fn copies_with_a_library(land: &str, lands: usize, effect: Option<&str>, library: &[&str]) -> u64 {
    let mut scenario = table(2);
    for card in library {
        add(&mut scenario, P0, card, Zone::Library);
    }
    let lands: Vec<ObjectId> = (0..lands).map(|_| put(&mut scenario, P0, land)).collect();
    if let Some(effect) = effect {
        put(&mut scenario, P0, effect);
    }
    hold(&mut scenario, P0, "Ash Zealot");
    hold(&mut scenario, P0, "Darksteel Ingot");
    let mut runner = scenario.build();
    for land in lands {
        untap_with_counters(&mut runner, land, 3);
    }
    perf_counters::reset();
    assert_eq!(offered(&runner).len(), 2);
    perf_counters::snapshot().state_clone_for_legality
}

/// A mana ability is tried on a copy of the game only when something after its mana could ask.
#[test]
fn only_sources_that_could_ask_are_tried_on_a_copy() {
    assert_eq!(
        copies_for_castable_spells("Mountain", 10, Some("Furnace of Rath")),
        0
    );
    for land in ["Battlefield Forge", "Gemstone Mine"] {
        assert_eq!(copies_for_castable_spells(land, 10, None), 0, "{land}");
    }
    // CR 106.3: Mana Reflection changes the mana, not the damage that follows it.
    assert_eq!(
        copies_for_castable_spells("Battlefield Forge", 10, Some("Mana Reflection")),
        0
    );
    // One copy for each more land.
    for (land, effect) in [
        ("Battlefield Forge", "Furnace of Rath"),
        ("Gemstone Mine", "Rest in Peace"),
    ] {
        let [five, ten] =
            [5, 10].map(|lands| copies_for_castable_spells(land, lands, Some(effect)));
        assert!(five > 0, "{land} is tried");
        assert!(ten <= five + 5, "{land}: {five} copies for 5, {ten} for 10");
    }
}

/// CR 113.6: Doubling Season in the library doesn't double anything, so no Forge is tried.
#[test]
fn an_effect_in_the_library_doesnt_make_sources_be_tried_on_a_copy() {
    assert_eq!(
        copies_with_a_library("Battlefield Forge", 10, None, &["Doubling Season"]),
        0
    );
}

/// A land's name, and its text when it isn't in the card fixture.
type Land = (&'static str, Option<&'static str>);

const MOUNTAIN: Land = ("Mountain", None);
const MINE: Land = ("Gemstone Mine", None);
const BOG: Land = ("Peat Bog", None);
const DEPTHS: Land = ("Rootwater Depths", Some(ROOTWATER_DEPTHS));

#[derive(Clone, Copy)]
enum Tapped {
    EverySecond,
    All,
}

/// P0 controls `lands`, some of them tapped, and the given effect, and holds four spells that
/// cost seven mana or more. Each Mine and Bog has three counters.
fn unaffordable_spells(
    lands: &[Land],
    which: Tapped,
    effect: Option<&str>,
) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = table(2);
    let lands: Vec<ObjectId> = lands
        .iter()
        .map(|&(name, text)| match text {
            Some(text) => scenario.add_land_from_oracle(P0, name, text).id(),
            None => put(&mut scenario, P0, name),
        })
        .collect();
    if let Some(effect) = effect {
        put(&mut scenario, P0, effect);
    }
    for spell in [
        "Time Stretch",
        "Plague Wind",
        "Enormous Baloth",
        "Coalition Victory",
    ] {
        hold(&mut scenario, P0, spell);
    }
    let mut runner = scenario.build();
    for (index, &land) in lands.iter().enumerate() {
        untap_with_counters(&mut runner, land, 3);
        let land = runner.state_mut().objects.get_mut(&land).expect("the land");
        land.tapped = match which {
            Tapped::EverySecond => index % 2 == 1,
            Tapped::All => true,
        };
    }
    (runner, lands)
}

/// Copies of the game made while all of P0's legal actions are listed. Each untapped land can be
/// used, and no spell can be cast.
fn copies_for_unaffordable_spells(lands: &[Land], which: Tapped, effect: Option<&str>) -> u64 {
    let (runner, lands) = unaffordable_spells(lands, which, effect);
    perf_counters::reset();
    let (actions, _, by_object) = legal_actions_full(runner.state());
    let copies = perf_counters::snapshot().state_clone_for_legality;
    assert!(!actions
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { .. })));
    for land in lands {
        assert_eq!(by_object.contains_key(&land), !tapped(&runner, land));
    }
    copies
}

/// CR 611.2a + CR 701.21a: with no effect that watches a sacrifice, nothing after the mana of
/// these lands can ask, so they cost no more than basic lands.
#[test]
fn lands_that_cant_ask_are_copied_no_more_than_basic_lands() {
    let copies = |lands: &[Land]| copies_for_unaffordable_spells(lands, Tapped::EverySecond, None);
    let mixed = copies(&[MINE, MINE, MINE, MINE, DEPTHS, DEPTHS, DEPTHS, DEPTHS]);
    let basic = copies(&[MOUNTAIN; 8]);
    assert!(mixed <= basic, "{mixed} copies, {basic} for basic lands");
}

/// No printed card can make Rootwater Depths ask, because no effect replaces what follows its
/// mana. No printed card has the text with the added scry, which stands in for an instruction that
/// asks by itself. The nearest is Under-Construction Skyscraper at level 8 ("{T}: Add {W}, {B},
/// {G}, or {C}. Scry 1.").
#[test]
fn a_land_is_copied_only_when_what_follows_its_mana_could_ask() {
    const SCRYING_DEPTHS: Land = (
        "Rootwater Depths",
        Some("{T}: Add {C}.\n{T}: Add {U} or {B}. This land doesn't untap during your next untap step. Scry 1."),
    );
    let peace = Some("Rest in Peace");
    for (land, effect, could_ask) in [
        (MINE, None, false),
        (BOG, None, false),
        (DEPTHS, None, false),
        (MINE, peace, true),
        (BOG, peace, true),
        (DEPTHS, peace, false),
        (SCRYING_DEPTHS, None, true),
    ] {
        let [copies, basic] = [land, MOUNTAIN]
            .map(|land| copies_for_unaffordable_spells(&[land; 4], Tapped::EverySecond, effect));
        assert_eq!(
            copies > basic,
            could_ask,
            "{land:?} with {effect:?}: {copies} copies, {basic} for basic lands"
        );
    }
}

/// CR 118.3: a tapped land can't pay {T}, so whether it could ask doesn't matter.
#[test]
fn tapped_lands_that_could_ask_arent_copied() {
    let lands = [MINE, MINE, BOG, BOG];
    let copies = copies_for_unaffordable_spells(&lands, Tapped::All, Some("Rest in Peace"));
    assert_eq!(copies, 0);
}
