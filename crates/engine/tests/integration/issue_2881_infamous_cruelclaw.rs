//! Issue #2881 — The Infamous Cruelclaw's combat-damage trigger must exile from
//! the top of the controller's library until a nonland card is exiled, then
//! offer to cast that card by discarding a card instead of paying its mana cost.
//!
//! Oracle:
//!   Menace
//!   Whenever The Infamous Cruelclaw deals combat damage to a player, exile cards
//!   from the top of your library until you exile a nonland card. You may cast that
//!   card by discarding a card rather than paying its mana cost.
//!
//! Root cause: `ExileFromTopUntil` resolved `TargetFilter::Controller` against
//! `scoped_player` (the damaged player on combat-damage triggers) instead of
//! the ability controller's library per CR 109.5.

use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{AbilityCost, Effect, QuantityExpr};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::run_combat;

fn put_on_library_top(
    state: &mut engine::types::game_state::GameState,
    obj_id: ObjectId,
    owner: PlayerId,
) {
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(state, obj_id, Zone::Library, &mut events);
    let player = state.players.iter_mut().find(|p| p.id == owner).unwrap();
    player.library.retain(|id| *id != obj_id);
    player.library.insert(0, obj_id);
}

const CRUELCLAW_ORACLE: &str = "Menace\n\
Whenever The Infamous Cruelclaw deals combat damage to a player, exile cards \
from the top of your library until you exile a nonland card. You may cast that \
card by discarding a card rather than paying its mana cost.";

/// CR 510.2 + CR 603.2 + CR 701.13a: unblocked combat damage exiles from the
/// controller's library until a nonland is hit, even though the trigger stamps
/// the damaged player as `scoped_player`.
#[test]
fn infamous_cruelclaw_combat_damage_exiles_until_nonland() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let cruelclaw = scenario
        .add_creature_from_oracle(P0, "The Infamous Cruelclaw", 3, 3, CRUELCLAW_ORACLE)
        .id();

    // Library top → bottom: Island, Island, Lightning Bolt (nonland stop).
    let island1 = scenario.add_basic_land(P0, ManaColor::Blue);
    let island2 = scenario.add_basic_land(P0, ManaColor::Blue);
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();

    let mut runner = scenario.build();
    put_on_library_top(runner.state_mut(), bolt, P0);
    put_on_library_top(runner.state_mut(), island2, P0);
    put_on_library_top(runner.state_mut(), island1, P0);

    assert!(
        !runner.state().objects[&cruelclaw]
            .trigger_definitions
            .is_empty(),
        "Cruelclaw must install combat-damage trigger"
    );
    let execute = runner.state().objects[&cruelclaw].trigger_definitions[0]
        .definition
        .execute
        .as_ref()
        .expect("trigger execute");
    let cast = execute
        .sub_ability
        .as_ref()
        .expect("optional cast sub-ability");
    let Effect::CastFromZone {
        alt_ability_cost, ..
    } = cast.effect.as_ref()
    else {
        panic!("expected CastFromZone sub-ability, got {:?}", cast.effect);
    };
    assert!(
        matches!(
            alt_ability_cost,
            Some(AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                ..
            })
        ),
        "expected discard alt cost on cast offer, got {alt_ability_cost:?}"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].library.len(),
        3,
        "precondition: three cards on library top"
    );

    run_combat(&mut runner, vec![cruelclaw], vec![]);
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&island1].zone,
        Zone::Exile,
        "first exiled card (land) must leave library"
    );
    assert_eq!(
        runner.state().objects[&island2].zone,
        Zone::Exile,
        "second exiled card (land) must leave library"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "nonland hit must be exiled"
    );
}

const BISMUTH_ORACLE: &str = "Devoid (This card has no color.)\n\
Menace\n\
Whenever this creature deals combat damage to a player, that player exiles cards \
from the top of their library until they exile a nonland card. You may cast that \
card by paying life equal to the spell's mana value rather than paying its mana cost.";

fn db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture must load")
}

/// Run combat with `attacker` unblocked and drive its damage trigger until it
/// opens its cast offer, or finishes without one.
fn attack_until_offer(runner: &mut engine::game::scenario::GameRunner, attacker: ObjectId) {
    use engine::types::actions::GameAction;
    use engine::types::game_state::WaitingFor;

    run_combat(runner, vec![attacker], vec![]);
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer { .. } => return,
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_holding_team().expect("pass priority");
            }
            _ => return,
        }
    }
}

fn open_offer_card(runner: &engine::game::scenario::GameRunner) -> Option<ObjectId> {
    use engine::types::game_state::{CastOfferKind, WaitingFor};
    match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
            ..
        } => Some(*hit_card),
        _ => None,
    }
}

/// CR 608.2g + CR 118.9 (issue #778): Cruelclaw's discard cast is offered while
/// the trigger resolves; accepting discards a card instead of paying mana, and
/// declining leaves the card exiled with nothing to cast it later.
#[test]
fn infamous_cruelclaw_casts_by_discarding_during_resolution() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::actions::{CastChoice, GameAction};
    use engine::types::game_state::WaitingFor;

    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let cruelclaw = scenario
            .add_creature_from_oracle(P0, "The Infamous Cruelclaw", 3, 3, CRUELCLAW_ORACLE)
            .id();
        let island = scenario.add_real_card(P0, "Island", Zone::Library, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        let fodder = scenario.add_card_to_hand(P0, "Discard Fodder");
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
        put_on_library_top(runner.state_mut(), bears, P0);
        put_on_library_top(runner.state_mut(), island, P0);

        attack_until_offer(&mut runner, cruelclaw);
        assert_eq!(
            open_offer_card(&runner),
            Some(bears),
            "the discard cast is offered while the trigger resolves, found {:?}",
            runner.state().waiting_for
        );
        let choice = if accept {
            CastChoice::Cast
        } else {
            CastChoice::Decline
        };
        runner
            .act(GameAction::GraveyardPaidCastChoice { choice })
            .expect("answer the offer");
        if accept {
            let WaitingFor::PayCost { choices, .. } = runner.state().waiting_for.clone() else {
                panic!(
                    "accepting asks which card to discard, found {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(choices, vec![fodder]);
            runner
                .act(GameAction::SelectCards {
                    cards: vec![fodder],
                })
                .expect("discard to pay the alternative cost");
        }
        runner.advance_until_stack_empty();

        if accept {
            assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
            assert_eq!(
                runner.state().objects[&fodder].zone,
                Zone::Graveyard,
                "the cast discards a card instead of paying mana"
            );
        } else {
            let bears = &runner.state().objects[&bears];
            assert_eq!(bears.zone, Zone::Exile);
            assert!(
                bears.casting_permissions.is_empty(),
                "no permission may outlive the declined offer, found {:?}",
                bears.casting_permissions
            );
            assert_eq!(runner.state().objects[&fodder].zone, Zone::Hand);
        }
    }
}

/// CR 608.2g + CR 118.9 + CR 119.4 (issue #778): Bismuth Mindrender's controller
/// casts the damaged player's exiled card during the trigger's resolution by
/// paying life equal to its mana value.
#[test]
fn bismuth_mindrender_casts_by_paying_life_during_resolution() {
    use engine::game::scenario::P1;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::actions::{CastChoice, GameAction};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bismuth = scenario
        .add_creature_from_oracle(P0, "Bismuth Mindrender", 5, 4, BISMUTH_ORACLE)
        .id();
    let island = scenario.add_real_card(P1, "Island", Zone::Library, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    put_on_library_top(runner.state_mut(), bears, P1);
    put_on_library_top(runner.state_mut(), island, P1);

    attack_until_offer(&mut runner, bismuth);
    assert_eq!(
        open_offer_card(&runner),
        Some(bears),
        "the life cast is offered while the trigger resolves, found {:?}",
        runner.state().waiting_for
    );
    let life_before = runner.state().players[P0.0 as usize].life;
    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the life cast");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        life_before - 2,
        "the cast pays life equal to its mana value"
    );
    let bears = &runner.state().objects[&bears];
    assert_eq!(bears.zone, Zone::Battlefield);
    assert_eq!(bears.controller, P0);
}
