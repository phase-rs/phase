//! Divine Sacrament prints two ongoing bonuses. The one under Threshold applies
//! only while its controller has seven or more cards in their graveyard.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const DIVINE_SACRAMENT: &str = "White creatures get +1/+1.\nThreshold — White creatures get an additional +1/+1 as long as there are seven or more cards in your graveyard.";
const CREMATE: &str = "Exile target card from a graveyard.\nDraw a card.";
const SHOCK: &str = "Shock deals 2 damage to any target.";

struct Board {
    /// Savannah Lions (white, 2/1) of P0 and of P1.
    lions: [ObjectId; 2],
    /// Grizzly Bears (green, 2/2) of P0.
    bears: ObjectId,
    /// The cards that start in the graveyards of P0 and of P1.
    graveyards: [Vec<ObjectId>; 2],
}

impl Board {
    /// P0's main phase on turn 2. Both players have lands for the spells the
    /// tests give them, and cards to draw.
    fn new(scenario: &mut GameScenario, graveyard_sizes: [usize; 2]) -> Self {
        scenario.at_phase(Phase::PreCombatMain);
        for (player, colors) in [
            (
                P0,
                &[
                    ManaColor::White,
                    ManaColor::White,
                    ManaColor::Black,
                    ManaColor::Black,
                ][..],
            ),
            (P1, &[ManaColor::Red, ManaColor::Black][..]),
        ] {
            for &color in colors {
                scenario.add_basic_land(player, color);
            }
            for _ in 0..4 {
                scenario.add_land_to_library_top(player, "Plains");
            }
        }
        let lions = [P0, P1].map(|player| {
            scenario
                .add_creature(player, "Savannah Lions", 2, 1)
                .with_subtypes(vec!["Cat"])
                .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
                .id()
        });
        let bears = scenario
            .add_creature(P0, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let [p0_cards, p1_cards] = graveyard_sizes;
        let graveyards = [(P0, p0_cards), (P1, p1_cards)].map(|(player, cards)| {
            (0..cards)
                .map(|_| scenario.add_land_to_graveyard(player, "Plains").id())
                .collect()
        });
        Self {
            lions,
            bears,
            graveyards,
        }
    }

    /// Both Savannah Lions have the size `lions`, and Grizzly Bears, which is
    /// not white, keeps its own.
    #[track_caller]
    fn assert_sizes(&self, runner: &GameRunner, graveyard_sizes: [usize; 2], lions: (i32, i32)) {
        let state = runner.state();
        assert_eq!(
            [P0, P1].map(|player| state.players[player.0 as usize].graveyard.len()),
            graveyard_sizes,
            "cards in the graveyards of P0 and P1"
        );
        let size = |id: ObjectId| {
            let object = &state.objects[&id];
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside),
            )
        };
        let expected = (Some(lions.0), Some(lions.1));
        assert_eq!(
            self.lions.map(size),
            [expected, expected],
            "Savannah Lions of P0 and P1"
        );
        assert_eq!(size(self.bears), (Some(2), Some(2)), "Grizzly Bears");
    }
}

fn divine_sacrament_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_to_hand_from_oracle(P0, "Divine Sacrament", DIVINE_SACRAMENT)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}{W}"))
        .id()
}

fn instant_in_hand(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

/// P0, the active player, passes priority so that P1 can cast a spell.
#[track_caller]
fn give_priority_to_p1(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
}

/// Pass priority, declaring no attackers or blockers, until `turn` begins.
fn drive_to_turn(runner: &mut GameRunner, turn: u32) {
    for _ in 0..200 {
        if runner.state().turn_number == turn {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]),
            WaitingFor::DeclareBlockers { .. } => runner.declare_blockers(&[]),
            other => panic!("unexpected prompt before turn {turn}: {other:?}"),
        }
        .expect("the driver's action is legal");
    }
    panic!("turn {turn} never began");
}

/// CR 109.5: "your graveyard" is the graveyard of Divine Sacrament's controller.
/// CR 611.3a: a static ability's effect is not locked in, so the bonus comes and
/// goes with the number of cards.
#[test]
fn the_second_bonus_follows_its_controllers_graveyard() {
    let mut scenario = GameScenario::new();
    let board = Board::new(&mut scenario, [6, 7]);
    let sacrament = divine_sacrament_in_hand(&mut scenario);
    let p0_cremate = instant_in_hand(&mut scenario, P0, "Cremate", "{B}", CREMATE);
    let p1_cremate = instant_in_hand(&mut scenario, P1, "Cremate", "{B}", CREMATE);
    let mut runner = scenario.build();

    runner.cast(sacrament).resolve();
    board.assert_sizes(&runner, [6, 7], (3, 2));

    // CR 404.1: a resolved Cremate goes to its owner's graveyard, so each one
    // moves the seventh card to the other side.
    runner
        .cast(p0_cremate)
        .target_object(board.graveyards[1][0])
        .resolve();
    board.assert_sizes(&runner, [7, 6], (4, 3));

    give_priority_to_p1(&mut runner);
    runner
        .cast(p1_cremate)
        .target_object(board.graveyards[0][0])
        .resolve();
    board.assert_sizes(&runner, [6, 7], (3, 2));
}

/// The bonus belongs to the enchantment, not to the turn it was cast on.
#[test]
fn the_second_bonus_lasts_into_later_turns() {
    let mut scenario = GameScenario::new();
    let board = Board::new(&mut scenario, [7, 0]);
    let sacrament = divine_sacrament_in_hand(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(sacrament).resolve();
    board.assert_sizes(&runner, [7, 0], (4, 3));

    drive_to_turn(&mut runner, 3);
    assert_eq!(runner.state().active_player, P1);
    board.assert_sizes(&runner, [7, 0], (4, 3));

    drive_to_turn(&mut runner, 4);
    assert_eq!(runner.state().active_player, P0);
    board.assert_sizes(&runner, [7, 0], (4, 3));
}

/// Ruling, 2022-12-08: nonlethal damage already dealt to a white creature may
/// become lethal if the number of cards in your graveyard falls below seven.
#[test]
fn damage_becomes_lethal_when_the_count_drops_below_seven() {
    let mut scenario = GameScenario::new();
    let board = Board::new(&mut scenario, [7, 0]);
    let sacrament = divine_sacrament_in_hand(&mut scenario);
    let shock = instant_in_hand(&mut scenario, P1, "Shock", "{R}", SHOCK);
    let cremate = instant_in_hand(&mut scenario, P1, "Cremate", "{B}", CREMATE);
    let mut runner = scenario.build();
    let [damaged_lions, _] = board.lions;

    runner.cast(sacrament).resolve();

    give_priority_to_p1(&mut runner);
    let after_shock = runner.cast(shock).target_object(damaged_lions).resolve();
    after_shock.assert_zone(&[damaged_lions], Zone::Battlefield);
    assert_eq!(after_shock.damage_marked(damaged_lions), 2);
    after_shock.assert_power_toughness(damaged_lions, 4, 3);

    give_priority_to_p1(&mut runner);
    let after_cremate = runner
        .cast(cremate)
        .target_object(board.graveyards[0][0])
        .resolve();
    // CR 704.5g: without the second bonus its toughness is 2, so the 2 damage
    // already marked on it is lethal.
    after_cremate.assert_zone(&[damaged_lions], Zone::Graveyard);
}
