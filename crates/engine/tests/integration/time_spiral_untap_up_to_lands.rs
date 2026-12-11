//! Issue #11960 — Time Spiral asked for a land target when cast.
//!
//! Oracle text: "Exile Time Spiral. Each player shuffles their hand and
//! graveyard into their library, then draws seven cards. You untap up to six
//! lands."
//!
//! Ruling: "You choose which lands to untap as the spell resolves. They aren't
//! targeted, and they don't have to be lands that you control."
//!
//! CR 115.10a: without the word "target" the lands are not targets, so nothing
//! is announced while casting. CR 608.2d: the choice is made while the effect
//! is applied. CR 109.5: "you" is the spell's controller, who makes that
//! choice. CR 701.26b: each chosen tapped land is rotated back upright.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TIME_SPIRAL: &str = "Exile Time Spiral. Each player shuffles their hand and graveyard into their library, then draws seven cards. You untap up to six lands.";

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    p0_lands: Vec<ObjectId>,
    p1_lands: Vec<ObjectId>,
}

impl Board {
    fn all_lands(&self) -> Vec<ObjectId> {
        let mut lands: Vec<ObjectId> = self
            .p0_lands
            .iter()
            .chain(&self.p1_lands)
            .copied()
            .collect();
        lands.sort_unstable_by_key(|id| id.0);
        lands
    }
}

/// Four tapped Islands for P0 and three for P1 (seven eligible lands, one more
/// than the spell's maximum), seven library cards per player, and six blue
/// mana floating for the cast.
fn build() -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Time Spiral", false, TIME_SPIRAL)
        .id();
    let p0_lands: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let p1_lands: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_basic_land(P1, ManaColor::Blue))
        .collect();
    for player in [P0, P1] {
        for _ in 0..7 {
            scenario.add_card_to_library_top(player, "Library Card");
        }
    }
    scenario.with_mana_pool(
        P0,
        (0..6)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );

    let mut runner = scenario.build();
    for land in p0_lands.iter().chain(&p1_lands) {
        runner.state_mut().objects.get_mut(land).unwrap().tapped = true;
    }
    Board {
        runner,
        spell,
        p0_lands,
        p1_lands,
    }
}

/// Casts Time Spiral with no declared targets and asserts the resolution
/// prompt: P0 chooses up to six lands from every land on the battlefield.
fn cast_and_expect_untap_prompt(board: &mut Board) {
    let all_lands = board.all_lands();
    let outcome = board.runner.cast(board.spell).resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        effect_kind,
        zone,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "Time Spiral must park on its untap choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0, "the caster chooses the lands");
    assert_eq!(*effect_kind, EffectKind::Untap);
    assert_eq!(*zone, Zone::Battlefield);
    assert_eq!((*count, *min_count, *up_to), (6, 0, true));
    let mut offered = cards.clone();
    offered.sort_unstable_by_key(|id| id.0);
    assert_eq!(
        offered, all_lands,
        "every land on the battlefield is offered, whoever controls it"
    );
}

fn assert_resolved(board: &GameRunner, spell: ObjectId) {
    let state = board.state();
    assert!(state.stack.is_empty(), "Time Spiral finished resolving");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the game returns to priority, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&spell].zone, Zone::Exile);
}

#[test]
fn time_spiral_untaps_chosen_lands_of_any_controller_on_resolution() {
    let mut board = build();
    cast_and_expect_untap_prompt(&mut board);

    let all_lands = board.all_lands();
    assert!(
        board
            .runner
            .act(GameAction::SelectCards {
                cards: all_lands.clone(),
            })
            .is_err(),
        "untapping seven lands exceeds \"up to six\""
    );
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { .. }
    ));

    let chosen = [board.p0_lands[0], board.p1_lands[0]];
    board
        .runner
        .act(GameAction::SelectCards {
            cards: chosen.to_vec(),
        })
        .expect("untapping one land per player is a legal answer");

    for land in &all_lands {
        assert_eq!(
            board.runner.state().objects[land].tapped,
            !chosen.contains(land),
            "only the chosen lands untap"
        );
    }
    assert_resolved(&board.runner, board.spell);
    for player in [0, 1] {
        assert_eq!(
            board.runner.state().players[player].hand.len(),
            7,
            "each player draws seven cards"
        );
    }
}

#[test]
fn time_spiral_untap_choice_accepts_no_lands() {
    let mut board = build();
    cast_and_expect_untap_prompt(&mut board);

    board
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("\"up to six\" admits untapping no lands");

    for land in board.all_lands() {
        assert!(
            board.runner.state().objects[&land].tapped,
            "no land untaps when none is chosen"
        );
    }
    assert_resolved(&board.runner, board.spell);
}
