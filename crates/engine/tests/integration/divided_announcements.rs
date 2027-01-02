//! CR 601.2d: which clause's amount is divided, and which target each share belongs to.
//! An "instead" clause (Fight with Fire kicked, Shatterskull Smashing with X of 6 or
//! more) divides its own amount as the spell is cast; a "when you do" clause (Death to
//! Our Enemies) divides as its trigger is put on the stack.
//!
//! Verbatim Oracle text (Scryfall).

use crate::support::shared_card_db;
use engine::game::effects::preview_announced_damage_division;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const FIGHT_WITH_FIRE: &str = "Kicker {5}{R} (You may pay an additional {5}{R} as you cast this spell.)\nFight with Fire deals 5 damage to target creature. If this spell was kicked, it deals 10 damage divided as you choose among any number of targets instead. (Those targets can include players and planeswalkers.)";
const SHATTERSKULL_SMASHING: &str = "Shatterskull Smashing deals X damage divided as you choose among up to two target creatures and/or planeswalkers. If X is 6 or more, Shatterskull Smashing deals twice X damage divided as you choose among them instead.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const REGROWTH: &str = "Return target card from your graveyard to your hand.";
const DEATH_TO_OUR_ENEMIES: &str = "Whenever you cast a noncreature spell, create a tapped Treasure token and put a plan counter on this enchantment.\nWhen the fourth plan counter is put on this enchantment, sacrifice it. When you do, it deals 7 damage divided as you choose among one or two targets.";
const ARC_LIGHTNING: &str =
    "Arc Lightning deals 3 damage divided as you choose among one, two, or three targets.";
const REMEDY: &str = "Prevent the next 5 damage that would be dealt this turn to any number of targets, divided as you choose.";
const BLESSINGS_OF_NATURE: &str = "Distribute four +1/+1 counters among any number of target creatures.\nMiracle {G} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const REDIRECT: &str = "You may choose new targets for target spell.";
const DISPLAY_OF_POWER: &str = "This spell can't be copied.\nCopy any number of target instant and/or sorcery spells. You may choose new targets for the copies.";
const SWARM_INTELLIGENCE: &str = "Whenever you cast an instant or sorcery spell, you may copy that spell. You may choose new targets for the copy.";
const HESITATION: &str =
    "When a player casts a spell, sacrifice this enchantment and counter that spell.";
const FURNACE_OF_RATH: &str = "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const TORBRAN: &str = "If a red source you control would deal damage to an opponent or a permanent an opponent controls, it deals that much damage plus 2 instead.";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

fn red(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    unsummon: ObjectId,
    twincast: ObjectId,
    regrowth: ObjectId,
    display_of_power: ObjectId,
    walls: Vec<ObjectId>,
}

fn board(name: &str, text: &str, cost: ManaCost, mana: usize) -> Board {
    board_in(GameScenario::new(), name, text, cost, mana)
}

fn board_in(
    mut scenario: GameScenario,
    name: &str,
    text: &str,
    cost: ManaCost,
    mana: usize,
) -> Board {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, red(mana));
    let walls = (0..3)
        .map(|_| scenario.add_creature(P1, "Wall", 0, 20).id())
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(cost)
        .id();
    let mut free = |name: &str, text: &str| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(ManaCost::generic(0))
            .id()
    };
    let unsummon = free("Unsummon", UNSUMMON);
    let twincast = free("Twincast", TWINCAST);
    let regrowth = free("Regrowth", REGROWTH);
    let display_of_power = free("Display of Power", DISPLAY_OF_POWER);
    Board {
        runner: scenario.build(),
        spell,
        unsummon,
        twincast,
        regrowth,
        display_of_power,
        walls,
    }
}

fn announce(runner: &mut GameRunner, spell: ObjectId) {
    announce_paid(runner, spell, CastPaymentMode::Auto);
}

fn announce_paid(runner: &mut GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode,
        })
        .expect("the cast is legal");
}

fn fight_with_fire(kicked: bool) -> Board {
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    };
    let mut board = board("Fight with Fire", FIGHT_WITH_FIRE, cost, 9);
    announce(&mut board.runner, board.spell);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the kicker is declared before targets, got {:?}",
        board.runner.state().waiting_for
    );
    board
        .runner
        .act(GameAction::DecideOptionalCost {
            index: usize::from(!kicked),
        })
        .expect("the kicker choice is legal");
    board
}

fn shatterskull_smashing(x: u32) -> Board {
    shatterskull_smashing_paid(x, CastPaymentMode::Auto)
}

fn shatterskull_smashing_paid(x: u32, payment_mode: CastPaymentMode) -> Board {
    shatterskull_smashing_in(GameScenario::new(), x, payment_mode)
}

fn shatterskull_smashing_in(
    scenario: GameScenario,
    x: u32,
    payment_mode: CastPaymentMode,
) -> Board {
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
        generic: 0,
    };
    let mut board = board_in(
        scenario,
        "Shatterskull Smashing",
        SHATTERSKULL_SMASHING,
        cost,
        x as usize + 2,
    );
    announce_x(&mut board.runner, board.spell, x, payment_mode);
    board
}

fn announce_x(runner: &mut GameRunner, spell: ObjectId, x: u32, payment_mode: CastPaymentMode) {
    announce_paid(runner, spell, payment_mode);
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("X can be paid");
}

fn choose_targets(runner: &mut GameRunner, offered: usize, targets: &[TargetRef]) {
    let mut chosen = targets.iter().cloned();
    while let WaitingFor::TargetSelection { target_slots, .. }
    | WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    {
        assert_eq!(target_slots.len(), offered, "target slots offered");
        runner
            .act(GameAction::ChooseTarget {
                target: chosen.next(),
            })
            .expect("the target is legal");
    }
    assert_eq!(chosen.next(), None, "every target is chosen");
}

fn divide(runner: &mut GameRunner, offered: usize, division: &[(TargetRef, u32)]) {
    let targets: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    choose_targets(runner, offered, &targets);
    let WaitingFor::DistributeAmong {
        total,
        targets: asked,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the division must be asked for, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*total, division.iter().map(|(_, share)| share).sum::<u32>());
    assert_eq!(*asked, targets);
    runner
        .act(GameAction::DistributeAmong {
            distribution: division.to_vec(),
        })
        .expect("the division is legal");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "nothing else is asked for, got {:?}",
        runner.state().waiting_for
    );
}

fn marked(runner: &GameRunner, walls: &[ObjectId]) -> Vec<u32> {
    walls
        .iter()
        .map(|id| runner.state().objects[id].damage_marked(Reader::Outside))
        .collect()
}

fn shares(targets: &[ObjectId], amounts: &[u32]) -> Vec<(TargetRef, u32)> {
    targets
        .iter()
        .map(|&id| TargetRef::Object(id))
        .zip(amounts.iter().copied())
        .collect()
}

#[test]
fn kicked_fight_with_fire_divides_ten_among_any_targets() {
    let Board {
        mut runner, walls, ..
    } = fight_with_fire(true);
    let mut division = shares(&walls, &[4, 3]);
    division.push((TargetRef::Player(P1), 3));
    divide(&mut runner, 5, &division);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0, "kicked");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [4, 3, 0]);
    assert_eq!(runner.life(P1), 17);
}

#[test]
fn kicked_fight_with_fire_without_targets_deals_no_damage() {
    let Board {
        mut runner, walls, ..
    } = fight_with_fire(true);
    choose_targets(&mut runner, 5, &[]);
    assert_eq!(runner.state().stack.len(), 1, "the spell is on the stack");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [0, 0, 0]);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 20));
}

#[test]
fn unkicked_fight_with_fire_deals_five_to_one_creature() {
    let Board {
        mut runner, walls, ..
    } = fight_with_fire(false);
    choose_targets(&mut runner, 1, &[TargetRef::Object(walls[0])]);
    assert_eq!(runner.state().stack.len(), 1, "no division is asked for");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [5, 0, 0]);
}

#[test]
fn an_illegal_target_takes_its_share_with_it() {
    let boards = [
        (fight_with_fire(true), 5, [6, 4]),
        (shatterskull_smashing(6), 2, [5, 7]),
    ];
    for (mut board, offered, amounts) in boards {
        let runner = &mut board.runner;
        divide(runner, offered, &shares(&board.walls, &amounts));
        runner
            .cast(board.unsummon)
            .target_object(board.walls[1])
            .commit();
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&board.walls[1]].zone, Zone::Hand);
        assert_eq!(marked(runner, &board.walls), [amounts[0], 0, 0]);
    }
}

#[test]
fn shatterskull_smashing_divides_twice_x_from_six_on() {
    for (x, amounts) in [(5, [1, 4]), (6, [5, 7])] {
        let Board {
            mut runner, walls, ..
        } = shatterskull_smashing(x);
        divide(&mut runner, 2, &shares(&walls, &amounts));
        runner.advance_until_stack_empty();
        assert_eq!(marked(&runner, &walls), [amounts[0], amounts[1], 0]);
    }
}

/// CR 115.7f: the copy keeps the original division, whatever its new targets.
#[test]
fn copied_shatterskull_smashing_keeps_the_doubled_division() {
    let Board {
        mut runner,
        spell,
        twincast,
        walls,
        ..
    } = shatterskull_smashing(6);
    divide(&mut runner, 2, &shares(&walls, &[5, 7]));
    runner.cast(twincast).target_object(spell).commit();
    runner.resolve_top();
    let mut retargeted = false;
    while let WaitingFor::CopyRetarget {
        target_slots,
        current_slot,
        ..
    } = &runner.state().waiting_for
    {
        let moved = target_slots[*current_slot].current == Some(TargetRef::Object(walls[1]));
        retargeted |= moved;
        runner
            .act(GameAction::ChooseTarget {
                target: moved.then_some(TargetRef::Object(walls[2])),
            })
            .expect("the copy's target choice is legal");
    }
    assert!(retargeted, "the copy's 7-share target changed");
    runner.resolve_top();
    assert_eq!(marked(&runner, &walls), [5, 0, 7]);
    runner.resolve_top();
    assert_eq!(marked(&runner, &walls), [10, 7, 7]);
}

/// CR 400.7: the X of an earlier cast says nothing about the next one.
#[test]
fn recast_shatterskull_smashing_reads_its_own_x() {
    for (first, second, amounts) in [(6, 2, [1, 1]), (2, 6, [5, 7])] {
        let mut board = shatterskull_smashing(first);
        let runner = &mut board.runner;
        choose_targets(runner, 2, &[]);
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&board.spell].zone, Zone::Graveyard);
        let regrowth = board.regrowth;
        runner.cast(regrowth).target_object(board.spell).resolve();
        assert_eq!(runner.state().objects[&board.spell].zone, Zone::Hand);
        for unit in red(second as usize + 2) {
            runner.state_mut().players[0].mana_pool.add(unit);
        }
        announce_x(runner, board.spell, second, CastPaymentMode::Auto);
        divide(runner, 2, &shares(&board.walls, &amounts));
        runner.advance_until_stack_empty();
        assert_eq!(marked(runner, &board.walls), [amounts[0], amounts[1], 0]);
    }
}

#[test]
fn death_to_our_enemies_divides_seven_as_its_trigger_goes_on_the_stack() {
    let (mut runner, wall) = death_to_our_enemies_trigger();
    let division = [(TargetRef::Object(wall), 3), (TargetRef::Player(P1), 4)];
    divide(&mut runner, 2, &division);
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &[wall]), [3]);
    assert_eq!(runner.life(P1), 16);
}

/// Death to Our Enemies is sacrificed, and its trigger's targets are to be chosen.
/// Returns P1's creature too.
fn death_to_our_enemies_trigger() -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall = scenario.add_creature(P1, "Wall", 0, 20).id();
    let plan = scenario
        .add_enchantment_from_oracle(P0, "Death to Our Enemies", DEATH_TO_OUR_ENEMIES)
        .id();
    scenario.with_counter(plan, CounterType::Generic("plan".to_string()), 3);
    let reach_through_mists = scenario
        .add_spell_to_hand_from_oracle(P0, "Reach Through Mists", true, "Draw a card.")
        .with_mana_cost(ManaCost::generic(0))
        .id();
    scenario.with_library_top(P0, &["Forest", "Forest"]);
    let mut runner = scenario.build();
    announce(&mut runner, reach_through_mists);
    for _ in 0..12 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_both_players();
    }
    assert_eq!(runner.state().objects[&plan].zone, Zone::Graveyard);
    (runner, wall)
}

/// CR 400.7 + CR 608.2b: a creature that left and came back is a new object. Chosen
/// again for another share, it gets that share and not the one lost with the old object,
/// and changing that target again moves only that share (CR 115.7f). A save v0.153.0 made
/// before the creature left gives the same results.
#[test]
fn a_returned_creature_gets_only_the_share_it_is_chosen_for_again() {
    for saved_by_v0_153_0 in [false, true] {
        let dealt = |retargets| {
            let (mut runner, creatures) = blink_and_retarget(
                ("Arc Lightning", ARC_LIGHTNING, 3),
                [1, 2],
                retargets,
                saved_by_v0_153_0,
            );
            runner.advance_until_stack_empty();
            marked(&runner, &creatures)
        };
        assert_eq!(dealt(1), [2, 0, 0]);
        assert_eq!(dealt(2), [0, 0, 2]);
    }
}

#[test]
fn a_returned_creature_gets_only_the_counters_it_is_chosen_for_again() {
    for (retargets, expected) in [(1, [3, 0, 0]), (2, [0, 0, 3])] {
        let (mut runner, creatures) = blink_and_retarget(
            ("Blessings of Nature", BLESSINGS_OF_NATURE, 3),
            [1, 3],
            retargets,
            false,
        );
        runner.advance_until_stack_empty();
        let counters: Vec<_> = creatures
            .iter()
            .map(|id| {
                let counters = runner.state().objects[id].counters(Reader::Outside);
                counters.get(&CounterType::Plus1Plus1).copied().unwrap_or(0)
            })
            .collect();
        assert_eq!(counters, expected);
    }
}

/// Each creature is dealt 3 by a Lightning Bolt, less its Remedy shield (CR 615.7).
#[test]
fn a_returned_creature_is_shielded_only_by_the_remedy_share_it_is_chosen_for_again() {
    for (retargets, expected) in [(1, [1, 3, 3]), (2, [3, 3, 1])] {
        let (mut runner, creatures) =
            blink_and_retarget(("Remedy", REMEDY, 5), [3, 2], retargets, false);
        runner.advance_until_stack_empty();
        let bolts: Vec<_> = runner.state().players[0]
            .hand
            .iter()
            .copied()
            .filter(|id| runner.state().objects[id].name == "Lightning Bolt")
            .collect();
        assert_eq!(bolts.len(), creatures.len());
        for (bolt, &creature) in bolts.into_iter().zip(&creatures) {
            runner.cast(bolt).target_object(creature).resolve();
        }
        assert_eq!(marked(&runner, &creatures), expected);
    }
}

/// Divides the spell among the first two of three creatures, blinks the first, and has
/// Redirect move the second share to the blinked creature and then, with a second
/// Redirect, on to the third. Leaves the spell on the stack.
fn blink_and_retarget(
    (name, text, offered): (&str, &str, usize),
    amounts: [u32; 2],
    retargets: usize,
    saved_by_v0_153_0: bool,
) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creatures: Vec<_> = (0..3)
        .map(|_| scenario.add_creature(P0, "Wall", 0, 20).id())
        .collect();
    let mut free = |name: &str, text: &str| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(ManaCost::generic(0))
            .id()
    };
    let spell = free(name, text);
    let cloudshift = free("Cloudshift", CLOUDSHIFT);
    let redirects = [free("Redirect", REDIRECT), free("Redirect", REDIRECT)];
    for _ in &creatures {
        free("Lightning Bolt", LIGHTNING_BOLT);
    }
    let mut runner = scenario.build();

    announce(&mut runner, spell);
    let mut division = shares(&creatures, &amounts);
    let targets: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    choose_targets(&mut runner, offered, &targets);
    // An answer may list the shares in any order.
    division.reverse();
    runner
        .act(GameAction::DistributeAmong {
            distribution: division.clone(),
        })
        .expect("the division is legal");
    if saved_by_v0_153_0 {
        let save = v0_153_0_save(runner.state(), &division);
        runner = GameRunner::from_state(restore(save).expect("the save restores"));
    }
    runner.cast(cloudshift).target_object(creatures[0]).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&creatures[0]].zone,
        Zone::Battlefield
    );
    let new_targets = [creatures[0], creatures[2]];
    for (redirect, new_target) in redirects.into_iter().zip(new_targets).take(retargets) {
        runner.cast(redirect).target_object(spell).commit();
        runner.resolve_top();
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("Redirect is optional");
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![None, Some(TargetRef::Object(new_target))],
            })
            .expect("the new target is legal");
    }
    (runner, creatures)
}

/// The save v0.153.0 wrote with the divided spell alone on the stack or being paid for:
/// the shares as the player listed them, and no record of their order.
fn v0_153_0_save(state: &GameState, submitted: &[(TargetRef, u32)]) -> serde_json::Value {
    let mut save = serde_json::to_value(PersistedGameState::capture(state.clone()))
        .expect("the game serializes");
    let ability = match state.waiting_for {
        WaitingFor::ManaPayment { .. } => &mut save["state"]["pending_cast"]["ability"],
        _ => &mut save["state"]["stack"][0]["kind"]["data"]["ability"],
    };
    divided_by_v0_153_0(ability, submitted);
    save
}

fn divided_by_v0_153_0(ability: &mut serde_json::Value, submitted: &[(TargetRef, u32)]) {
    let ability = ability.as_object_mut().expect("the spell is announced");
    ability
        .remove("distribution_order")
        .expect("this version records the order");
    let shares = serde_json::to_value(submitted).expect("the shares serialize");
    ability.insert("distribution".to_string(), shares);
}

fn restore(save: serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(save)
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .map_err(|error| error.to_string())?
        .finalize_immediately()
        .map_err(|error| error.to_string())
}

fn assert_shares_refused(save: serde_json::Value) {
    let error = restore(save).expect_err("the shares can't be used");
    assert!(
        error.contains("RESTORE_INCOMPATIBLE_DIVIDED_SHARES"),
        "{error}"
    );
}

/// CR 400.7: v0.153.0 kept only the object with each share, so a save it made after one
/// object came to hold two different shares can't say which is which, and is refused.
#[test]
fn a_v0_153_0_save_with_two_shares_for_one_creature_is_refused() {
    let (runner, creatures) =
        blink_and_retarget(("Arc Lightning", ARC_LIGHTNING, 3), [1, 2], 1, false);
    let returned = creatures[0];
    let merged = shares(&[returned, returned], &[1, 2]);
    assert_shares_refused(v0_153_0_save(runner.state(), &merged));
}

/// v0.153.0 divided X and not twice X. A single target is dealt the whole amount either
/// way. Two shares of the wrong amount can't be made right, so that save is refused.
#[test]
fn a_shatterskull_smashing_v0_153_0_divided_by_x_deals_twice_x_or_is_refused() {
    let mut board = shatterskull_smashing(6);
    divide(&mut board.runner, 2, &shares(&board.walls[..1], &[12]));
    let old = v0_153_0_save(board.runner.state(), &shares(&board.walls[..1], &[6]));
    let mut runner = GameRunner::from_state(restore(old).expect("the save restores"));
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &board.walls), [12, 0, 0]);

    let mut board = shatterskull_smashing(6);
    divide(&mut board.runner, 2, &shares(&board.walls, &[9, 3]));
    let halves = shares(&board.walls, &[4, 2]);
    assert_shares_refused(v0_153_0_save(board.runner.state(), &halves));
}

/// A save whose shares add up past `u32::MAX` is refused, also where they wrap to the
/// divided amount. The same saves restore with the shares they were made with.
#[test]
fn a_save_whose_shares_overflow_is_refused() {
    let mut smashing = shatterskull_smashing(6);
    divide(&mut smashing.runner, 2, &shares(&smashing.walls, &[9, 3]));
    let mut lightning = board("Arc Lightning", ARC_LIGHTNING, ManaCost::generic(3), 3);
    announce(&mut lightning.runner, lightning.spell);
    divide(&mut lightning.runner, 3, &shares(&lightning.walls, &[2, 1]));

    for (board, wrapping, dealt) in [
        (smashing, [u32::MAX, 13], [9, 3, 0]),
        (lightning, [u32::MAX, 4], [2, 1, 0]),
    ] {
        let state = board.runner.state();
        let wrapping = shares(&board.walls, &wrapping);
        assert_shares_refused(v0_153_0_save(state, &wrapping));

        let current = serde_json::to_value(PersistedGameState::capture(state.clone()))
            .expect("the game serializes");
        let mut overflowing = current.clone();
        overflowing["state"]["stack"][0]["kind"]["data"]["ability"]["distribution"] =
            serde_json::to_value(&wrapping).expect("the shares serialize");
        assert_shares_refused(overflowing);

        let mut runner = GameRunner::from_state(restore(current).expect("the save restores"));
        runner.advance_until_stack_empty();
        assert_eq!(marked(&runner, &board.walls), dealt);
    }
}

/// The place of every ability's division in `value`, as JSON pointers.
fn division_paths(value: &serde_json::Value, path: &str) -> Vec<String> {
    let children: Vec<(String, &serde_json::Value)> = match value {
        serde_json::Value::Object(fields) => fields
            .iter()
            .map(|(key, child)| (key.replace('~', "~0").replace('/', "~1"), child))
            .collect(),
        serde_json::Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, child)| (index.to_string(), child))
            .collect(),
        _ => Vec::new(),
    };
    // The journal's record of the player's answer has shares too, but no effect reads them.
    let own = value.get("effect").is_some() && value["distribution"].is_array();
    own.then(|| format!("{path}/distribution"))
        .into_iter()
        .chain(
            children
                .iter()
                .flat_map(|(key, child)| division_paths(child, &format!("{path}/{key}"))),
        )
        .collect()
}

/// Refuses the game of `runner` with any one of its saved divisions overflowing, though
/// it wraps to the right total, and restores it unedited with every share as it was. The
/// divisions are at least in the places `held` names.
fn assert_each_held_division_is_checked(runner: &GameRunner, held: &[&str]) -> GameRunner {
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the game serializes");
    let paths = division_paths(&save, "");
    for place in held {
        assert!(
            paths.iter().any(|path| path.contains(place)),
            "no division in {place}: {paths:?}"
        );
    }
    for path in &paths {
        let mut overflowing = save.clone();
        let division = overflowing.pointer_mut(path).expect("the path is saved");
        let mut shares: Vec<(TargetRef, u32)> =
            serde_json::from_value(division.clone()).expect("the shares are readable");
        let total: u32 = shares.iter().map(|(_, share)| share).sum();
        assert!(shares.len() > 1, "{path} has one share");
        for (index, (_, share)) in shares.iter_mut().enumerate() {
            *share = match index {
                0 => u32::MAX,
                1 => total + 1,
                _ => 0,
            };
        }
        *division = serde_json::to_value(&shares).expect("the shares serialize");
        let Err(error) = restore(overflowing) else {
            panic!("{path} is not checked");
        };
        assert!(
            error.contains("RESTORE_INCOMPATIBLE_DIVIDED_SHARES") && error.contains("overflows"),
            "{path}: {error}"
        );
    }
    let restored = restore(save.clone()).expect("the save restores");
    let again = serde_json::to_value(PersistedGameState::capture(restored.clone()))
        .expect("the game serializes");
    for path in &paths {
        assert_eq!(again.pointer(path), save.pointer(path), "{path}");
    }
    GameRunner::from_state(restored)
}

fn arc_lightning_in(scenario: GameScenario, payment_mode: CastPaymentMode) -> Board {
    let cost = ManaCost::generic(3);
    let mut board = board_in(scenario, "Arc Lightning", ARC_LIGHTNING, cost, 3);
    announce_paid(&mut board.runner, board.spell, payment_mode);
    board
}

/// An ordinary division has no amount that a restore could correct, so its shares are
/// checked as they are decoded: while the spell is paid for, for a copy still waiting for
/// its targets, and for the spell that copy is made from.
#[test]
fn an_overflowing_arc_lightning_is_refused_while_paid_for_and_while_copied() {
    let Board {
        mut runner, walls, ..
    } = arc_lightning_in(GameScenario::new(), CastPaymentMode::Manual);
    choose_targets(&mut runner, 3, &[walls[1], walls[0]].map(TargetRef::Object));
    runner
        .act(GameAction::DistributeAmong {
            distribution: shares(&[walls[1], walls[0]], &[2, 1]),
        })
        .expect("the division is legal");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    let mut runner = assert_each_held_division_is_checked(&runner, &["/pending_cast/"]);
    runner
        .act(GameAction::PassPriority)
        .expect("the floating mana pays");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [1, 2, 0]);

    let Board {
        mut runner,
        spell,
        display_of_power,
        walls,
        ..
    } = arc_lightning_in(GameScenario::new(), CastPaymentMode::Auto);
    divide(&mut runner, 3, &shares(&walls, &[2, 1]));
    runner.cast(display_of_power).target_object(spell).commit();
    runner.resolve_top();
    let mut runner = assert_each_held_division_is_checked(
        &runner,
        &["/state/stack/", "/staged_copies/", "/spell_copy_sources/"],
    );
    for wall in [walls[2], walls[1]] {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(wall)),
            })
            .expect("the copy may have another first target");
    }
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [2, 2, 2]);
}

/// CR 608.2h: Swarm Intelligence copies the record of an Arc Lightning that Hesitation
/// countered.
#[test]
fn an_overflowing_arc_lightning_is_refused_after_it_is_countered() {
    let mut scenario = GameScenario::new();
    scenario.add_enchantment_from_oracle(P0, "Swarm Intelligence", SWARM_INTELLIGENCE);
    scenario.add_enchantment_from_oracle(P1, "Hesitation", HESITATION);
    let Board {
        mut runner,
        spell,
        walls,
        ..
    } = arc_lightning_in(scenario, CastPaymentMode::Auto);
    divide(&mut runner, 3, &shares(&walls, &[2, 1]));
    runner.resolve_top();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);

    let mut runner = assert_each_held_division_is_checked(&runner, &["/departed_stack_spells/"]);
    runner.resolve_top();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("Swarm Intelligence's copy is optional");
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("the copy may keep its targets");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [2, 1, 0]);
}

/// CR 601.2d: divided counters and prevention are checked like damage, and so is the
/// division of a triggered ability (CR 603.3d), with a player among its targets.
#[test]
fn an_overflowing_division_is_refused_for_every_unit_and_for_a_trigger() {
    let free = ManaCost::generic(0);
    let mut remedy = board("Remedy", REMEDY, free.clone(), 0);
    announce(&mut remedy.runner, remedy.spell);
    let slots = offered_targets(&remedy.runner);
    divide(&mut remedy.runner, slots, &shares(&remedy.walls, &[3, 2]));
    assert_each_held_division_is_checked(&remedy.runner, &["/state/stack/"]);

    let mut blessings = board("Blessings of Nature", BLESSINGS_OF_NATURE, free, 0);
    announce(&mut blessings.runner, blessings.spell);
    let slots = offered_targets(&blessings.runner);
    let division = shares(&blessings.walls, &[1, 2, 1]);
    divide(&mut blessings.runner, slots, &division);
    let mut runner = assert_each_held_division_is_checked(&blessings.runner, &["/state/stack/"]);
    runner.advance_until_stack_empty();
    for (wall, power) in blessings.walls.iter().zip([1, 2, 1]) {
        assert_eq!(
            runner.state().objects[wall].power(Reader::Outside),
            Some(power)
        );
    }

    let (mut runner, wall) = death_to_our_enemies_trigger();
    let division = [(TargetRef::Player(P1), 4), (TargetRef::Object(wall), 3)];
    divide(&mut runner, 2, &division);
    let mut runner = assert_each_held_division_is_checked(&runner, &["/state/stack/"]);
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &[wall]), [3]);
    assert_eq!(runner.life(P1), 16);
}

fn offered_targets(runner: &GameRunner) -> usize {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots.len(),
        other => panic!("targets must be asked for, got {other:?}"),
    }
}

/// v0.153.0 dealt the whole amount to each of several targets. A save it made while that
/// damage waits for the order of two replacement effects is refused. A single target's
/// damage is already right.
#[test]
fn a_shatterskull_smashing_v0_153_0_saved_dealing_its_damage_is_refused_with_two_targets() {
    let dealing = |divided: &[u32], old: &[u32]| {
        let mut scenario = GameScenario::new();
        scenario.add_enchantment_from_oracle(P0, "Furnace of Rath", FURNACE_OF_RATH);
        scenario.add_creature_from_oracle(P0, "Torbran, Thane of Red Fell", 2, 4, TORBRAN);
        let Board {
            mut runner, walls, ..
        } = shatterskull_smashing_in(scenario, 6, CastPaymentMode::Auto);
        divide(&mut runner, 2, &shares(&walls, divided));
        runner.resolve_top();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        let mut save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
            .expect("the game serializes");
        let ability = &mut save["state"]["resolving_stack_entry"]["kind"]["data"]["ability"];
        divided_by_v0_153_0(ability, &shares(&walls, old));
        save
    };
    assert_shares_refused(dealing(&[9, 3], &[4, 2]));
    restore(dealing(&[12], &[6])).expect("the single target's damage goes on");
}

/// Shatterskull Smashing with X of 6 is countered by Hesitation. Returns the save
/// v0.153.0 wrote then, its shares `old`, and the walls. The trigger of Swarm
/// Intelligence, if P0 has it, is still to resolve.
fn countered_shatterskull_smashing(
    swarm_intelligence: bool,
    divided: &[u32],
    old: &[u32],
) -> (serde_json::Value, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    if swarm_intelligence {
        scenario.add_enchantment_from_oracle(P0, "Swarm Intelligence", SWARM_INTELLIGENCE);
    }
    scenario.add_enchantment_from_oracle(P1, "Hesitation", HESITATION);
    let Board {
        mut runner,
        spell,
        walls,
        ..
    } = shatterskull_smashing_in(scenario, 6, CastPaymentMode::Auto);
    divide(&mut runner, 2, &shares(&walls, divided));
    runner.resolve_top();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), usize::from(swarm_intelligence));

    let mut save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the game serializes");
    let records = save["state"]["departed_stack_spells"][spell.0.to_string()]
        .as_object_mut()
        .expect("the countered spell is recorded");
    assert_eq!(records.len(), 1);
    for record in records.values_mut() {
        let ability = &mut record["entry"]["kind"]["data"]["ability"];
        divided_by_v0_153_0(ability, &shares(&walls, old));
    }
    (save, walls)
}

/// CR 608.2h + CR 707.10: the copy of a spell that was countered has the division that
/// spell had. Two shares of X are refused while a copy can still be made of them.
#[test]
fn a_copy_of_a_countered_shatterskull_smashing_v0_153_0_saved_deals_twice_x_or_is_refused() {
    let (save, walls) = countered_shatterskull_smashing(true, &[12], &[6]);
    let mut runner = GameRunner::from_state(restore(save).expect("the save restores"));
    runner.resolve_top();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("Swarm Intelligence's copy is optional");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("the copy may keep its target");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [12, 0, 0]);

    let (save, _) = countered_shatterskull_smashing(true, &[9, 3], &[4, 2]);
    assert_shares_refused(save);
    let (save, _) = countered_shatterskull_smashing(false, &[9, 3], &[4, 2]);
    restore(save).expect("nothing copies the countered spell");
}

/// Gives the copy an effect has staged, and the record of the spell it copies, the
/// division `submitted` as that release saved it.
fn divide_copies_by_v0_153_0(save: &mut serde_json::Value, submitted: &[(TargetRef, u32)]) {
    let repeat = save["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .expect("the frames serialize")
        .iter_mut()
        .map(|frame| &mut frame["data"])
        .find(|data| data["staged_copies"].is_array())
        .expect("the copy is staged");
    for carrier in ["staged_copies", "spell_copy_sources"] {
        let held = &mut repeat[carrier][0]["entry"]["kind"]["data"]["ability"];
        divided_by_v0_153_0(held, submitted);
    }
}

/// The save was made while the copy's target was being chosen: the spell on the stack, the
/// copy and the record it is made from all hold X.
#[test]
fn a_copy_v0_153_0_staged_of_a_shatterskull_smashing_deals_twice_x() {
    let Board {
        mut runner,
        spell,
        display_of_power,
        walls,
        ..
    } = shatterskull_smashing(6);
    divide(&mut runner, 2, &shares(&walls[..1], &[12]));
    runner.cast(display_of_power).target_object(spell).commit();
    runner.resolve_top();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
        "{:?}",
        runner.state().waiting_for
    );

    let old = shares(&walls[..1], &[6]);
    let mut save = v0_153_0_save(runner.state(), &old);
    divide_copies_by_v0_153_0(&mut save, &old);

    let mut runner = GameRunner::from_state(restore(save).expect("the save restores"));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(walls[1])),
        })
        .expect("the copy may have another target");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [12, 12, 0]);
}

/// CR 707.10 + CR 800.4a: the spell's owner left the game while its first copy's target was
/// being chosen, so Twinning Staff's additional copy is made from the record of the spell.
#[test]
fn a_copy_made_from_a_shatterskull_smashing_record_v0_153_0_saved_deals_twice_x() {
    const P2: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    let walls = [(); 3].map(|()| scenario.add_creature(P1, "Wall", 0, 20).id());
    let smashing = scenario
        .add_spell_to_hand_from_oracle(P2, "Shatterskull Smashing", false, SHATTERSKULL_SMASHING)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let display = scenario
        .add_spell_to_hand_from_oracle(P0, "Display of Power", true, DISPLAY_OF_POWER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    scenario.with_mana_pool(P2, red(8));
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P2;
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P2 };

    announce_x(&mut runner, smashing, 6, CastPaymentMode::Auto);
    divide(&mut runner, 2, &shares(&walls[..1], &[12]));
    runner.act(GameAction::PassPriority).expect("pass to P0");
    runner.cast(display).target_object(smashing).commit();
    runner.resolve_top();
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes at the first copy's prompt");
    assert!(runner.state().stack.is_empty(), "the spell left with P2");

    let mut save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the game serializes");
    divide_copies_by_v0_153_0(&mut save, &shares(&walls[..1], &[6]));
    let mut runner = GameRunner::from_state(restore(save).expect("the save restores"));
    for wall in [walls[1], walls[2]] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::CopyRetarget { player: P0, .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(wall)),
            })
            .expect("each copy may have another target");
    }
    assert_eq!(
        runner.state().stack.len(),
        2,
        "both copies are on the stack"
    );
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &walls), [0, 12, 12]);
}

#[test]
fn a_shatterskull_smashing_v0_153_0_saved_while_paying_deals_twice_x() {
    let mut board = shatterskull_smashing_paid(6, CastPaymentMode::Manual);
    choose_targets(&mut board.runner, 2, &[TargetRef::Object(board.walls[0])]);
    let runner = &mut board.runner;
    runner
        .act(GameAction::DistributeAmong {
            distribution: shares(&board.walls[..1], &[12]),
        })
        .expect("the division is legal");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    let old = v0_153_0_save(runner.state(), &shares(&board.walls[..1], &[6]));
    let mut runner = GameRunner::from_state(restore(old).expect("the save restores"));
    runner
        .act(GameAction::PassPriority)
        .expect("the floating mana pays");
    runner.advance_until_stack_empty();
    assert_eq!(marked(&runner, &board.walls), [12, 0, 0]);
}

/// That release also kept the X of the card's previous cast (here 2) until this one was
/// paid. A save made while targets are chosen asks for twice this X too.
#[test]
fn a_v0_153_0_prompt_to_divide_x_asks_for_twice_x() {
    for saved_at_division in [false, true] {
        let mut board = shatterskull_smashing(6);
        let targets = [board.walls[0], board.walls[1]].map(TargetRef::Object);
        if saved_at_division {
            choose_targets(&mut board.runner, 2, &targets);
        }
        let state = board.runner.state().clone();
        let mut old =
            serde_json::to_value(PersistedGameState::capture(state)).expect("the game serializes");
        old["state"]["objects"][board.spell.0.to_string()]["cost_x_paid"] = 2.into();
        if saved_at_division {
            let total = &mut old["state"]["waiting_for"]["data"]["total"];
            assert_eq!(*total, 12);
            *total = 6.into();
        }
        let mut runner = GameRunner::from_state(restore(old).expect("the save restores"));
        if !saved_at_division {
            choose_targets(&mut runner, 2, &targets);
        }
        runner
            .act(GameAction::DistributeAmong {
                distribution: shares(&board.walls, &[8, 4]),
            })
            .expect("the division of twice X is legal");
        runner.advance_until_stack_empty();
        assert_eq!(marked(&runner, &board.walls), [8, 4, 0]);
    }
}

/// The AI compares divisions on a preview of the resolution, which must read the
/// division on the clause that divides.
#[test]
fn kicked_fight_with_fire_previews_each_share() {
    let Board {
        mut runner, walls, ..
    } = fight_with_fire(true);
    let division = shares(&walls, &[6, 4]);
    let targets: Vec<_> = division.iter().map(|(target, _)| target.clone()).collect();
    choose_targets(&mut runner, 5, &targets);
    let preview = preview_announced_damage_division(runner.state(), &division)
        .expect("the division can be previewed");
    let dealt = |id: ObjectId| preview.objects[&id].damage_marked(Reader::Outside);
    assert_eq!([dealt(walls[0]), dealt(walls[1])], [6, 4]);
}
