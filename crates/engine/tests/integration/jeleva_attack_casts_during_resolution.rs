//! Jeleva, Nephalia's Scourge + Kylox's Voltstrider: the seeded-pile legs of
//! the during-resolution single-card cast.
//!
//! CR 608.2g + CR 607.1c: unlike Scarlet Witch (whose own exile step stocks
//! the pile mid-resolution), these piles are seeded before combat and the
//! attack trigger offers from the live linked pile:
//!
//! (V7) Jeleva attacks with Divination + Bolt + Grizzly Bears exiled: the
//!      offer is exactly {Divination, Bolt} (the type gate drops Bears);
//!      picking Divination puts [trigger, Divination] on the stack. A
//!      decline leg casts nothing later, and an all-land pile opens no
//!      prompt at all.
//! (V8) Kylox attacks paid: with {R} pooled, Shock + Divination are offered
//!      (Bears ineligible), Shock is picked and paid, and post-resolution
//!      Shock sits on the bottom of P0's library (the any-color rider).
//! (V11) Kylox with a 1-card pile: the offer still OPENS (with decline) —
//!      a 1-card pool is offered, never auto-cast.

use engine::game::casting::spell_objects_available_to_cast;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{ExileLink, ExileLinkKind, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::run_combat;
use crate::support::shared_card_db;

const JELEVA_ORACLE: &str = "Flying\nWhen Jeleva enters, each player exiles the top X cards of their library, where X is the amount of mana spent to cast Jeleva.\nWhenever Jeleva attacks, you may cast an instant or sorcery spell from among cards exiled with Jeleva without paying its mana cost.";

const KYLOX_ORACLE: &str = "Flying, vigilance, haste\nKylox's Voltstrider can't be blocked by creatures with power 2 or less.\nCollect evidence 6: This vehicle becomes an artifact creature until end of turn. (To collect evidence 6, exile cards with total mana value 6 or greater from your graveyard.)\nWhenever Kylox's Voltstrider attacks, you may cast an instant or sorcery spell from among cards exiled with Kylox's Voltstrider, and mana of any type can be spent to cast it.\nCrew 2";

/// Seed `card` (already in exile) as linked to `source` via a face-up
/// `TrackedBySource` link, and assert the link is live. Setup scaffolding:
/// every caller asserts the seeded pile through a setup guard.
fn link_exiled_card(runner: &mut GameRunner, source: ObjectId, card: ObjectId) {
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: card,
        source_id: source,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });
    assert_eq!(
        runner.state().objects[&card].zone,
        Zone::Exile,
        "seeded pile cards sit in exile"
    );
}

/// CR 607.1c: the pile's live membership — links the source still holds whose
/// card is still in exile.
fn live_linked_exile_count(state: &GameState, source: ObjectId) -> usize {
    state
        .exile_links
        .iter()
        .filter(|link| link.source_id == source)
        .filter(|link| {
            state
                .objects
                .get(&link.exiled_id)
                .is_some_and(|obj| obj.zone == Zone::Exile)
        })
        .count()
}

/// Drive an attack trigger from wherever `run_combat` left it to the cast
/// offer and accept it. Returns with the `EffectZoneChoice` current. Panics
/// on any other prompt — no silent prompt is ever skipped.
fn accept_attack_offer(runner: &mut GameRunner, player: PlayerId, source: ObjectId) {
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("the trigger never reached its cast offer");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice {
                player: offer_player,
                source_id,
                ..
            } => {
                assert_eq!(offer_player, player, "the offer goes to the attacker");
                assert_eq!(source_id, source, "the offer comes from the attacker");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
                return;
            }
            other => panic!("unexpected prompt while driving the attack: {other:?}"),
        }
    }
    panic!("the trigger never reached its cast offer");
}

/// V7: Jeleva attacks with Divination + Bolt + Grizzly Bears exiled. The
/// offer is exactly {Divination, Bolt} — the type gate drops Bears — and
/// picking the target-free Divination puts [trigger, Divination] on the
/// stack. A typer-blind pool fails on Bears; a lingering driver fails on the
/// stack (nothing is cast during resolution).
#[test]
fn jeleva_attack_casts_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    let jeleva = scenario
        .add_creature_from_oracle(P0, "Jeleva, Nephalia's Scourge", 1, 3, JELEVA_ORACLE)
        .as_legendary()
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [divination, bolt, bears] {
        link_exiled_card(&mut runner, jeleva, card);
    }

    // Setup guard: all three live-linked to Jeleva.
    assert_eq!(
        live_linked_exile_count(runner.state(), jeleva),
        3,
        "Divination + Bolt + Bears link to Jeleva"
    );

    run_combat(&mut runner, vec![jeleva], vec![]);
    accept_attack_offer(&mut runner, P0, jeleva);

    // The offer: exactly the two spells — the type gate drops Bears.
    let WaitingFor::EffectZoneChoice { player, cards, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the offer goes to Jeleva's controller");
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&divination) && cards.contains(&bolt),
        "offer == exactly {{Divination, Bolt}}, got {cards:?}"
    );

    // Pick Divination (target-free): [trigger, Divination] on the stack.
    runner
        .act(GameAction::SelectCards {
            cards: vec![divination],
        })
        .expect("pick Divination");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2, "trigger below, picked spell on top");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::TriggeredAbility { .. })
            && stack[0].source_id == jeleva,
        "the still-resolving trigger stays below"
    );
    assert_eq!(stack[1].id, divination, "the picked spell goes on top");
    assert!(
        matches!(&stack[1].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
}

/// Build a V7-shaped board: Jeleva plus Divination + Bolt + Grizzly Bears
/// exiled and linked. Fresh per leg — no board is shared across legs.
fn v7_shaped_board(
    db: &'static engine::database::card_db::CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    let jeleva = scenario
        .add_creature_from_oracle(P0, "Jeleva, Nephalia's Scourge", 1, 3, JELEVA_ORACLE)
        .as_legendary()
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [divination, bolt, bears] {
        link_exiled_card(&mut runner, jeleva, card);
    }
    (runner, jeleva, divination, bolt, bears)
}

/// V7 (decline leg): declining Jeleva's offer casts nothing later (R63) —
/// the pile sits grantless in exile and nothing is castable from it.
#[test]
fn jeleva_decline_casts_nothing_later() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, jeleva, divination, bolt, bears) = v7_shaped_board(db);
    assert_eq!(
        live_linked_exile_count(runner.state(), jeleva),
        3,
        "all three link to Jeleva"
    );

    run_combat(&mut runner, vec![jeleva], vec![]);
    accept_attack_offer(&mut runner, P0, jeleva);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "the offer opens before the decline");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );

    // Nothing later (R63): the pile sits grantless, nothing castable.
    for id in [divination, bolt, bears] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the declined pile stays exiled"
        );
        assert!(
            runner.state().objects[&id].casting_permissions.is_empty(),
            "the decline writes no grants"
        );
    }
    assert!(
        spell_objects_available_to_cast(runner.state(), P0).is_empty(),
        "nothing is castable from exile after the decline"
    );
}

/// V7 (ineligible-pile leg, N9c form): a pile of two lands opens NO prompt —
/// neither the optional nor the pick (`exiled_card_link_is_empty` suppresses
/// the offer). The stack empties, priority is current, and the lands stay
/// exiled. Lands via `add_land_to_exile` (B26: Land-typed, so the residual
/// judges them as lands rather than matching them as typeless).
#[test]
fn jeleva_ineligible_pile_opens_no_prompt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let _ = db;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land_a = scenario.add_land_to_exile(P0, "V7 Land A").id();
    let land_b = scenario.add_land_to_exile(P0, "V7 Land B").id();
    let jeleva = scenario
        .add_creature_from_oracle(P0, "Jeleva, Nephalia's Scourge", 1, 3, JELEVA_ORACLE)
        .as_legendary()
        .id();
    let mut runner = scenario.build();
    for card in [land_a, land_b] {
        link_exiled_card(&mut runner, jeleva, card);
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), jeleva),
        2,
        "both lands link to Jeleva"
    );

    run_combat(&mut runner, vec![jeleva], vec![]);

    // Drive to quiescence: no optional and no offer may ever open.
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                panic!("no offer opens for an ineligible pile");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens for an ineligible pile");
            }
            other => panic!("unexpected prompt for an ineligible pile: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current"
    );
    for id in [land_a, land_b] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the ineligible lands stay exiled"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), jeleva),
        2,
        "the ineligible pile stays linked"
    );
}

/// V8: Kylox attacks paid. With {R} pooled, Shock + Divination are offered
/// (Divination proves the sorcery leg is offered; Bears are ineligible);
/// Shock is picked and paid, and post-resolution Shock sits on the bottom of
/// P0's library — the any-color rider fires (a graveyard Shock would mean
/// the rider was dropped).
#[test]
fn kylox_paid_pick_casts_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Exile, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    // Kept a creature (no Vehicle surgery): it attacks natively. Collect
    // evidence + Crew are covered by the existing Kylox tests, not this row.
    let kylox = scenario
        .add_creature_from_oracle(P0, "Kylox's Voltstrider", 4, 4, KYLOX_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [shock, divination, bears] {
        link_exiled_card(&mut runner, kylox, card);
    }

    // Setup guard: all three live-linked to Kylox.
    assert_eq!(
        live_linked_exile_count(runner.state(), kylox),
        3,
        "Shock + Divination + Bears link to Kylox"
    );

    run_combat(&mut runner, vec![kylox], vec![]);
    accept_attack_offer(&mut runner, P0, kylox);

    // The paid offer: exactly the two payable spells — Bears ineligible.
    let WaitingFor::EffectZoneChoice { player, cards, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the offer goes to Kylox's controller");
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&shock) && cards.contains(&divination),
        "offer == exactly {{Shock, Divination}}, got {cards:?}"
    );

    // Pick Shock, target P1, pay {R}: [trigger, Shock] on the stack.
    runner
        .act(GameAction::SelectCards { cards: vec![shock] })
        .expect("pick Shock");
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    })
                    .expect("target P1");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay {R} from the pool");
            }
            WaitingFor::Priority { .. } if runner.state().stack.len() == 2 => break,
            other => panic!("unexpected prompt while casting Shock: {other:?}"),
        }
    }
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "Shock's {R} left the pool empty"
    );
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2, "trigger below, picked spell on top");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::TriggeredAbility { .. })
            && stack[0].source_id == kylox,
        "the still-resolving trigger stays below"
    );
    assert_eq!(stack[1].id, shock, "the picked spell goes on top");

    // Post-resolution: Shock dealt 2 after 4 combat, then bottomed itself
    // via the any-color rider; Divination stays exiled and grantless.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 14, "Shock resolved for 2 after 4 combat");
    assert_eq!(
        runner.state().library_of(P0).back(),
        Some(&shock),
        "Shock sits on the bottom of P0's library (rider fired)"
    );
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Exile,
        "the unpicked Divination stays exiled"
    );
    assert!(
        runner.state().objects[&divination]
            .casting_permissions
            .is_empty(),
        "Divination carries no lingering grant"
    );
}

/// V11: Kylox with a 1-card pile still OPENS the offer (with decline) — a
/// 1-card pool is offered, never auto-cast. Declining emits exactly one
/// `EffectResolved` completion and casts nothing.
#[test]
fn kylox_single_card_offer_opens_and_declines() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let kylox = scenario
        .add_creature_from_oracle(P0, "Kylox's Voltstrider", 4, 4, KYLOX_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    link_exiled_card(&mut runner, kylox, divination);
    assert_eq!(
        live_linked_exile_count(runner.state(), kylox),
        1,
        "Divination links to Kylox"
    );

    run_combat(&mut runner, vec![kylox], vec![]);

    // Drive to the offer, collecting every act's events.
    let mut events = Vec::new();
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("the trigger never reached its cast offer");
                }
                let result = runner.act(GameAction::PassPriority).expect("pass priority");
                events.extend(result.events);
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                let result = runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
                events.extend(result.events);
                break;
            }
            other => panic!("unexpected prompt while driving Kylox: {other:?}"),
        }
    }

    // The offer opens on a 1-card pool — with decline (never auto-cast).
    let WaitingFor::EffectZoneChoice {
        cards,
        min_count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer on a 1-card pool, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![divination], "the 1-card pool is offered");
    assert_eq!(min_count, 0, "the pick is skippable");
    assert!(up_to, "the pick is up-to");
    let result = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
    events.extend(result.events);
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );

    // Exactly one completion for Kylox's cast — and nothing was cast.
    let completions = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::CastFromZone,
                    source_id,
                    ..
                } if *source_id == kylox
            )
        })
        .count();
    assert_eq!(
        completions, 1,
        "one EffectResolved completion, got {events:?}"
    );
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Exile,
        "the declined Divination stays exiled"
    );
    assert!(
        spell_objects_available_to_cast(runner.state(), P0).is_empty(),
        "nothing is castable from exile after the decline"
    );
}
