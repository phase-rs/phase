//! Back for Seconds — "Bargain (You may sacrifice an artifact, enchantment,
//! or token as you cast this spell.) Return up to two target creature cards
//! from your graveyard to your hand. If this spell was bargained, you may put
//! one of those cards with mana value 4 or less onto the battlefield instead
//! of putting it into your hand." (CR 702.166a + CR 614.1a + CR 608.2c).
//!
//! The graveyard stages one MV-2 creature and one MV-5 creature. Unbargained,
//! both return to hand with no further prompts. Bargained, the instead-branch
//! offers only the MV-2 card for the battlefield; the MV-5 card stays in hand.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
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
        shards: vec![ManaCostShard::Black],
        generic: 2,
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

/// CR 614.1a: "instead of putting it into your hand" moves the chosen card
/// directly from graveyard to battlefield (never through hand), so the move
/// emits a single `ZoneChanged { from: Graveyard, to: Battlefield }` event.
#[test]
fn back_for_seconds_moves_chosen_card_directly_from_graveyard_to_battlefield() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();

    let mut zone_moves: Vec<(ObjectId, Option<Zone>, Zone)> = Vec::new();
    for _ in 0..30 {
        let step_events = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let mut evs = runner.act(GameAction::PassPriority).expect("pass").events;
                if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                    && !runner.state().stack.is_empty()
                {
                    evs.extend(runner.act(GameAction::PassPriority).expect("pass").events);
                }
                evs
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the instead-choice")
                    .events
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, vec![board.cheap]);
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![board.cheap],
                    })
                    .expect("put the capped card onto the battlefield")
                    .events
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        };
        for ev in step_events {
            if let GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } = ev
            {
                zone_moves.push((object_id, from, to));
            }
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
    }

    let cheap_moves: Vec<_> = zone_moves
        .iter()
        .filter(|(id, _, _)| *id == board.cheap)
        .map(|(_, from, to)| (*from, *to))
        .collect();
    assert_eq!(
        cheap_moves,
        vec![(Some(Zone::Graveyard), Zone::Battlefield)],
        "chosen card must make one direct graveyard→battlefield move, got {cheap_moves:?}"
    );
    assert_eq!(
        runner.state().objects[&board.pricey].zone,
        Zone::Hand,
        "pricey should move to hand; zone_moves={zone_moves:?}"
    );
}

/// CR 614.1a + Grafdigger's Cage: because the chosen card enters from the
/// graveyard (not hand), an opponent's Grafdigger's Cage prevents it from
/// entering the battlefield — it stays in the graveyard while the other target
/// returns to hand.
#[test]
fn back_for_seconds_blocked_by_grafdiggers_cage() {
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
    scenario.add_artifact_from_oracle(
        P1,
        "Grafdigger's Cage",
        "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.",
    );
    let mut spell_builder = scenario.add_spell_to_hand(P0, "Back for Seconds", false);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 2,
    });
    spell_builder.from_oracle_text_with_keywords(&["bargain"], BACK_FOR_SECONDS);
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);

    runner
        .cast(spell)
        .target_objects(&[cheap, pricey])
        .accept_optional()
        .sacrifice_with(&[fodder])
        .commit();
    resolve_with_battlefield_pick(&mut runner, cheap);

    assert_eq!(
        runner.state().objects[&cheap].zone,
        Zone::Graveyard,
        "Grafdigger's Cage stops the creature card from entering from the graveyard"
    );
    assert_eq!(
        runner.state().objects[&pricey].zone,
        Zone::Hand,
        "unchosen target still returns to hand"
    );
}

/// Bargained, declining the "you may" sends both targets straight to hand.
#[test]
fn back_for_seconds_bargained_decline_returns_both_to_hand() {
    let (mut runner, board) = setup();
    runner
        .cast(board.spell)
        .target_objects(&[board.cheap, board.pricey])
        .accept_optional()
        .sacrifice_with(&[board.fodder])
        .commit();
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the instead-choice");
            }
            other => panic!("unexpected pause when declining instead-choice, got {other:?}"),
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
    }
    assert_eq!(runner.state().objects[&board.cheap].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&board.pricey].zone, Zone::Hand);
}
