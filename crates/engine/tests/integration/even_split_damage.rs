//! Damage "divided evenly, rounded down" (Fireball, Dwarven Catapult) asks for no
//! division as the spell is cast. Each recipient still there as it resolves is dealt the
//! same share (CR 608.2h).
//!
//! Verbatim Oracle text (Scryfall).

use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.";
const DWARVEN_CATAPULT: &str = "Dwarven Catapult deals X damage divided evenly, rounded down, among all creatures target opponent controls.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const RANGERS_GUILE: &str = "Target creature you control gets +1/+1 and gains hexproof until end of turn. (It can't be the target of spells or abilities your opponents control.)";
const CAROM: &str = "The next 1 damage that would be dealt to target creature this turn is dealt to another target creature instead.\nDraw a card.";
const MANA: usize = 20;

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    unsummon: ObjectId,
    guile: ObjectId,
    carom: ObjectId,
    /// Three creatures of one opponent, then the caster's and the other opponent's.
    creatures: Vec<ObjectId>,
}

fn board(name: &str, is_instant: bool, text: &str) -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..MANA)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let creatures = [P1, P1, P1, P0, PlayerId(2)]
        .map(|player| {
            scenario
                .add_creature(player, "Indomitable Ancients", 2, 10)
                .id()
        })
        .to_vec();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_library_top(P0, &["Mountain"]);
    let mut in_hand = |player, name: &str, text: &str, cost| {
        scenario
            .add_spell_to_hand_from_oracle(player, name, true, text)
            .with_mana_cost(cost)
            .id()
    };
    let unsummon = in_hand(P0, "Unsummon", UNSUMMON, ManaCost::generic(0));
    let guile = in_hand(P1, "Ranger's Guile", RANGERS_GUILE, ManaCost::generic(0));
    let carom = in_hand(P0, "Carom", CAROM, ManaCost::generic(0));
    Board {
        runner: scenario.build(),
        spell,
        unsummon,
        guile,
        carom,
        creatures,
    }
}

/// Announces `spell` for `x` with `targets`. No prompt follows the last of them.
fn cast(runner: &mut GameRunner, spell: ObjectId, x: u32, targets: &[TargetRef]) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is legal");
    let mut chosen = targets.iter().cloned();
    loop {
        let action = match runner.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: x },
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: chosen.next(),
            },
            _ => break,
        };
        runner.act(action).expect("the announcement is legal");
    }
    assert_eq!(chosen.next(), None, "every target is chosen");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no division is asked for, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
}

fn fireball(x: u32, targets: usize) -> Board {
    let mut board = board("Fireball", false, FIREBALL);
    let targets: Vec<_> = board.creatures[..targets]
        .iter()
        .map(|&id| TargetRef::Object(id))
        .collect();
    cast(&mut board.runner, board.spell, x, &targets);
    board
}

fn dwarven_catapult(x: u32) -> Board {
    let mut board = board("Dwarven Catapult", true, DWARVEN_CATAPULT);
    cast(&mut board.runner, board.spell, x, &[TargetRef::Player(P1)]);
    board
}

fn mana_spent(runner: &GameRunner) -> usize {
    MANA - runner.state().players[0].mana_pool.total()
}

/// Resolves the stack and returns the damage marked on each creature.
fn dealt(board: &mut Board) -> Vec<u32> {
    board.runner.advance_until_stack_empty();
    board
        .creatures
        .iter()
        .map(|id| board.runner.state().objects[id].damage_marked(Reader::Outside))
        .collect()
}

/// Ruling: "if X is 5 and you choose three target creatures, Fireball has a total cost of
/// {7}{R} [...] it deals 1 damage to each of them."
#[test]
fn fireball_divides_evenly_without_asking() {
    let mut board = fireball(5, 3);
    assert_eq!(mana_spent(&board.runner), 8);
    assert_eq!(dealt(&mut board), [1, 1, 1, 0, 0]);
}

/// Ruling: "The division involves only targets that are still legal as Fireball resolves."
#[test]
fn fireball_divides_among_the_targets_still_legal() {
    let mut board = fireball(6, 3);
    let (unsummon, creature) = (board.unsummon, board.creatures[0]);
    board.runner.cast(unsummon).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 3, 3, 0, 0]);

    // CR 608.2b: still on the battlefield, but no longer a legal target.
    let mut board = fireball(6, 3);
    let (guile, creature) = (board.guile, board.creatures[0]);
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("the opponent may respond");
    board.runner.cast(guile).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 3, 3, 0, 0]);
}

/// Ruling: "You can target more than X creatures. However, if the number of legal targets
/// at the time Fireball resolves is greater than X, none of them will be dealt any damage."
#[test]
fn fireball_may_have_more_targets_than_damage() {
    assert_eq!(dealt(&mut fireball(2, 3)), [0, 0, 0, 0, 0]);
    let mut board = fireball(2, 3);
    let (unsummon, creature) = (board.unsummon, board.creatures[0]);
    board.runner.cast(unsummon).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 1, 1, 0, 0]);
}

/// CR 614.9: a redirection of the next 1 damage makes the shares one batch with it. The
/// damage is divided once.
#[test]
fn fireball_is_divided_once_when_damage_is_redirected() {
    let mut board = board("Fireball", false, FIREBALL);
    let creatures = board.creatures.clone();
    board
        .runner
        .cast(board.carom)
        .target_objects(&[creatures[0], creatures[2]])
        .resolve();
    let targets = [creatures[0], creatures[1]].map(TargetRef::Object);
    cast(&mut board.runner, board.spell, 6, &targets);
    assert_eq!(dealt(&mut board), [2, 3, 1, 0, 0]);
}

/// The damage a Fireball on the stack will deal is known, so the AI does not spend
/// another removal spell on a creature it kills.
#[test]
fn fireball_on_the_stack_forecasts_each_share() {
    let board = fireball(6, 2);
    let state = board.runner.state();
    let entry = state.stack.last().expect("Fireball is on the stack");
    let reach = stack_entry_node_reach(state, entry);
    let shares: Vec<_> = board.creatures[..3]
        .iter()
        .map(|&id| reach[0].damage_to(&TargetRef::Object(id)))
        .collect();
    assert_eq!(shares, [Some(3), Some(3), None]);
}

/// Rulings: "Count the number of creatures on resolution of the spell"; "If the targeted
/// opponent controls more than X creatures, no damage will be dealt to any of them."
#[test]
fn dwarven_catapult_divides_among_the_targeted_opponents_creatures_as_it_resolves() {
    let mut board = dwarven_catapult(7);
    assert_eq!(mana_spent(&board.runner), 8);
    assert_eq!(dealt(&mut board), [2, 2, 2, 0, 0]);

    let mut board = dwarven_catapult(7);
    let (unsummon, creature) = (board.unsummon, board.creatures[0]);
    board.runner.cast(unsummon).target_object(creature).commit();
    assert_eq!(dealt(&mut board), [0, 3, 3, 0, 0]);

    assert_eq!(dealt(&mut dwarven_catapult(2)), [0, 0, 0, 0, 0]);
}
