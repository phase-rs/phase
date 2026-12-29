//! Back for Seconds — "Bargain (You may sacrifice an artifact, enchantment,
//! or token as you cast this spell.) Return up to two target creature cards
//! from your graveyard to your hand. If this spell was bargained, you may put
//! one of those cards with mana value 4 or less onto the battlefield instead
//! of putting it into your hand." (CR 702.166a + CR 614.1a + CR 608.2c).
//!
//! The graveyard stages one MV-2 creature and one MV-5 creature. Unbargained,
//! both return to hand with no further prompts. Bargained, the instead-branch
//! offers only the MV-2 card for the battlefield; the MV-5 card stays in hand.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const BACK_FOR_SECONDS: &str = "Bargain (You may sacrifice an artifact, enchantment, or token as you cast this spell.)\nReturn up to two target creature cards from your graveyard to your hand. If this spell was bargained, you may put one of those cards with mana value 4 or less onto the battlefield instead of putting it into your hand.";

struct BackBoard {
    cheap: ObjectId,
    pricey: ObjectId,
    fodder: ObjectId,
    spell: ObjectId,
}

fn flood_mana(runner: &mut GameRunner) {
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for ty in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Green,
        ManaType::Red,
        ManaType::Colorless,
    ] {
        for _ in 0..12 {
            pool.add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
        }
    }
}

fn setup() -> (GameRunner, BackBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut cheap_builder = scenario.add_creature_to_graveyard(P0, "Cheap Creature", 2, 2);
    cheap_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: 2,
    });
    let cheap = cheap_builder.id();
    let mut pricey_builder = scenario.add_creature_to_graveyard(P0, "Pricey Creature", 5, 5);
    pricey_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: 5,
    });
    let pricey = pricey_builder.id();
    let fodder = scenario
        .add_artifact_from_oracle(P0, "Fodder Trinket", "")
        .id();
    let mut spell_builder = scenario.add_spell_to_hand(P0, "Back for Seconds", false);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        generic: 3,
    });
    spell_builder.from_oracle_text_with_keywords(&["bargain"], BACK_FOR_SECONDS);
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    (
        runner,
        BackBoard {
            cheap,
            pricey,
            fodder,
            spell,
        },
    )
}

/// Drive the resolving spell to quiescence: pass priorities, accept the
/// instead-choice, and pick the offered card for the battlefield.
fn resolve_with_battlefield_pick(runner: &mut GameRunner, pick: ObjectId) {
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the instead-choice");
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    vec![pick],
                    "only the MV-capped card is offered for the battlefield, got {cards:?}"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("put the capped card onto the battlefield");
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
    }
    panic!("spell never finished resolving");
}

/// Unbargained: both targets return to hand, nothing hits the battlefield, and
/// no instead-prompt ever appears.
#[test]
fn back_for_seconds_unbargained_returns_both_to_hand() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .decline_optional()
        .commit();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Hand,
        "cheap target returns to hand"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "pricey target returns to hand"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Bargained: the MV-2 card is offered for the battlefield instead of hand
/// while the MV-5 card stays in hand — the cap, not the choice, excludes it.
#[test]
fn back_for_seconds_bargained_puts_only_the_capped_card_onto_the_battlefield() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    assert_eq!(
        runner.state().objects[&board.fodder].zone,
        Zone::Graveyard,
        "bargain sacrifices the artifact"
    );
    resolve_with_battlefield_pick(&mut runner, board.cheap);

    assert_eq!(
        runner.state().objects[&board.cheap].zone,
        Zone::Battlefield,
        "capped card enters the battlefield instead of hand"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "over-cap card stays in hand"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}
