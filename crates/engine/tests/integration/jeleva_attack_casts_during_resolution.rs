//! Jeleva, Nephalia's Scourge + Kylox's Voltstrider: the seeded-pile legs of
//! the during-resolution single-card cast.
//!
//! CR 608.2g + CR 607.1c: unlike Scarlet Witch (whose own exile step stocks
//! the pile mid-resolution), these piles are seeded before combat and the
//! attack trigger offers from the live linked pile:
//!
//! (V7) Jeleva attacks with Divination + Bolt + Grizzly Bears exiled: the
//!      offer is exactly {Divination, Bolt} (the type gate drops Bears);
//!      picking Divination puts [Divination] on the stack with priority. A
//!      decline leg casts nothing later, and an all-land pile opens no
//!      prompt at all.
//! (V8) Kylox attacks paid: with a Mountain for Shock's {R}, Shock +
//!      Divination are offered (Bears ineligible), Shock is picked and
//!      paid, and post-resolution Shock sits on the bottom of P0's
//!      library (the bottom-of-library rider).
//! (V11) Kylox with a 1-card pile: the offer still OPENS (with decline) —
//!      a 1-card pool is offered, never auto-cast.
//! (F3) A Cauldron-granted Paleontologist activation exiling Bolt is NOT
//!      offered by Jeleva's attack trigger (foreign supplier), while her
//!      own ETB exiles still are.
//! (F4) Jeleva offers Stomp (the Adventure half of a linked Bonecrusher
//!      Giant); Kaho X=2 offers Fire // Ice.
//! (F2) A fully face-up pile stays visible to everyone: P1's filtered
//!      `waiting_for` keeps the offered ids and bounds.

use engine::game::casting::spell_objects_available_to_cast;
use engine::game::combat::AttackTarget;
use engine::game::game_object::ExileSupplier;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{AbilityProvenance, Effect, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{ExileLink, ExileLinkKind, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const JELEVA_ORACLE: &str = "Flying\nWhen Jeleva enters, each player exiles the top X cards of their library, where X is the amount of mana spent to cast Jeleva.\nWhenever Jeleva attacks, you may cast an instant or sorcery spell from among cards exiled with Jeleva without paying its mana cost.";

const KYLOX_ORACLE: &str = "Collect evidence 6: This Vehicle becomes an artifact creature until end of turn.\nWhenever this Vehicle attacks, you may cast an instant or sorcery spell from among cards exiled with it. If that spell would be put into a graveyard, put it on the bottom of its owner's library instead.\nCrew 2";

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

/// File-local combat driver: `main.rs`'s `rules::run_combat` is unavailable
/// in this shard (shard_4 declares no `rules` module), so this follows the
/// in-shard convention (Klaw `drive_combat_and_drain`): declare by hand from
/// PreCombatMain priority, order any attack triggers, and stop with the
/// trigger on the stack for the accept-helper. Unlike `rules::run_combat` it
/// never drains an offer-bearing trigger — blockers and damage never run
/// here, and no test in this file needs them.
fn run_combat(
    runner: &mut GameRunner,
    attacker_ids: Vec<ObjectId>,
    _blocker_assignments: Vec<(ObjectId, ObjectId)>,
) {
    // Pass into combat: some boards open a beginning-of-combat priority
    // window, others land on DeclareAttackers directly — drive until the
    // declare prompt (bounded; every pass is explicit so a stall panics
    // loudly instead of declaring from the wrong window).
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority into combat");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "combat opens at DeclareAttackers"
    );
    let attacks: Vec<_> = attacker_ids
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner
        .act(GameAction::DeclareAttackers {
            attacks,
            bands: vec![],
        })
        .expect("DeclareAttackers should succeed");
    while matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        let n = if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
            triggers.len()
        } else {
            0
        };
        runner
            .act(GameAction::OrderTriggers {
                order: (0..n).collect(),
            })
            .expect("OrderTriggers should succeed");
    }
    assert!(
        !runner.state().stack.is_empty(),
        "an attack trigger waits on the stack"
    );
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
                // CR 608.2: the resolving trigger lives in the resolution
                // carrier while it resolves (never in `state.stack`) — the
                // offer opens mid-resolution.
                assert!(
                    runner
                        .state()
                        .resolving_stack_entry
                        .as_ref()
                        .is_some_and(|entry| matches!(
                            &entry.kind,
                            StackEntryKind::TriggeredAbility { .. }
                        ) && entry.source_id == source),
                    "the still-resolving trigger holds the carrier at the offer"
                );
                return;
            }
            other => panic!("unexpected prompt while driving the attack: {other:?}"),
        }
    }
    panic!("the trigger never reached its cast offer");
}

/// V7: Jeleva attacks with Divination + Bolt + Grizzly Bears exiled. The
/// offer is exactly {Divination, Bolt} — the type gate drops Bears — and
/// picking the target-free Divination puts [Divination] on the stack with
/// priority. A typer-blind pool fails on Bears; a lingering driver fails on
/// the stack (nothing is cast during resolution).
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

    // Pick Divination (target-free): [Divination] on the stack with
    // priority (the still-resolving trigger lives in the carrier —
    // asserted at the offer — never in `state.stack`).
    runner
        .act(GameAction::SelectCards {
            cards: vec![divination],
        })
        .expect("pick Divination");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(
        stack[0].id, divination,
        "the picked spell goes on the stack"
    );
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );
}

/// F4 (Closes-when, Jeleva leg): CR 709.3a — the clause's legs are judged per
/// spell face. A linked Bonecrusher Giant is offered for its Stomp half
/// (whole-card MV 3 with an instant Adventure half; the creature face never
/// matches the instant-or-sorcery legs), alongside the linked Divination,
/// while Grizzly Bears stay excluded. Picking the Giant casts Stomp during
/// resolution (targeting P1); post-resolution P1 sits at 18 (Stomp 2 — the
/// attack trigger resolves before combat damage).
#[test]
fn jeleva_attack_offers_stomp_off_a_linked_giant() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Exile, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    let jeleva = scenario
        .add_creature_from_oracle(P0, "Jeleva, Nephalia's Scourge", 1, 3, JELEVA_ORACLE)
        .as_legendary()
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [giant, divination, bears] {
        link_exiled_card(&mut runner, jeleva, card);
    }

    // Setup guard: all three live-linked to Jeleva.
    assert_eq!(
        live_linked_exile_count(runner.state(), jeleva),
        3,
        "Giant + Divination + Bears link to Jeleva"
    );

    run_combat(&mut runner, vec![jeleva], vec![]);
    accept_attack_offer(&mut runner, P0, jeleva);

    // The offer: the Giant (via Stomp) + Divination; Bears excluded.
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&giant) && cards.contains(&divination),
        "offer == exactly {{Giant, Divination}}, got {cards:?}"
    );

    // Pick the Giant: Stomp (the only matching face) is elected, targets
    // P1, and goes on the stack during resolution.
    runner
        .act(GameAction::SelectCards { cards: vec![giant] })
        .expect("pick the Giant");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Stomp needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, giant, "the Stomp half goes on the stack");

    // Post-resolution: Stomp dealt 2 (combat damage still pending).
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 18, "Stomp resolved for 2");
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Exile,
        "the cast Adventure returns to exile"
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

/// V8: Kylox attacks paid. With a Mountain for Shock's {R}, Shock +
/// Divination are offered (Divination proves the sorcery leg is offered;
/// Bears are ineligible); Shock is picked and paid, and post-resolution
/// Shock sits on the bottom of P0's library — the bottom-of-library rider
/// fires (a graveyard Shock would mean the rider was dropped).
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
    // Red mana must survive into combat (a pool would empty on the way in),
    // so Shock's {R} is paid by tapping this Mountain at ManaPayment.
    let mountain = scenario
        .add_land_from_oracle(P0, "V8 Mountain", "{T}: Add {R}.")
        .id();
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

    // The paid offer: exactly the two spells — Bears ineligible.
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

    // Pick Shock, target P1, pay {R} by tapping the Mountain: [Shock] on
    // the stack with priority (the trigger resolves from the carrier).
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
                    .expect("tap the Mountain for Shock's {R}");
            }
            WaitingFor::Priority { .. } if runner.state().stack.len() == 1 => break,
            other => panic!("unexpected prompt while casting Shock: {other:?}"),
        }
    }
    assert!(
        runner.state().objects[&mountain].tapped,
        "Shock's red cost tapped the Mountain"
    );
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, shock, "the picked spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );

    // Post-resolution: Shock dealt 2 (no combat damage — the drive stops
    // after the cast resolves), then bottomed itself via the
    // bottom-of-library rider; Divination stays exiled and grantless.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.life(P1),
        18,
        "Shock resolved for 2 (combat never reached damage)"
    );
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

// --- F3: the Cauldron-grant setup (B33 file-local copies of the
// `assimilate_linked_ability_pair.rs` model: oracle consts + drivers). ---

const F3_PALEONTOLOGIST: &str = "{T}: Add one mana of any color.\n\
     {2}: Exile target card from a graveyard.\n\
     You may cast Dinosaur creature spells from among cards you own exiled with this creature. \
     If you cast a spell this way, that creature enters with a finality counter on it. (If a \
     creature with a finality counter on it would die, exile it instead.)";

const F3_CAULDRON: &str =
    "You may spend mana as though it were mana of any color to activate abilities of creatures \
     you control.\n\
     Creatures you control with +1/+1 counters on them have all activated abilities of all \
     creature cards exiled with Agatha's Soul Cauldron.\n\
     {T}: Exile target card from a graveyard. When a creature card is exiled this way, put a \
     +1/+1 counter on target creature you control.";

fn f3_cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// Activate `source`'s ability at `index`, answering a target prompt with
/// `target`, and leave it on the stack (it has not resolved).
fn f3_activate_on_stack(runner: &mut GameRunner, source: ObjectId, index: usize, target: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: Default::default(),
        })
        .expect("activation is accepted");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("target choice");
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected prompt while activating: {other:?}"),
        }
    }
    panic!("activation did not reach priority");
}

/// Both players pass until the original top entry leaves the stack.
fn f3_resolve_one(runner: &mut GameRunner) {
    let top_id = runner.state().stack.back().expect("a stack entry").id;
    for _ in 0..6 {
        if !runner.state().stack.iter().any(|entry| entry.id == top_id) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("the top stack object did not resolve");
}

/// The index of the activated ability of `source` whose effect satisfies `pick`.
fn f3_ability_index(
    runner: &GameRunner,
    source: ObjectId,
    pick: impl Fn(&Effect) -> bool,
) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|def| pick(&def.effect))
        .expect("the object has the activated ability")
}

fn f3_is_exile(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChangeZone {
            destination: Zone::Exile,
            ..
        }
    )
}

/// F3 (Closes-when): CR 607.2a — Jeleva's attack trigger reads the pile of
/// her printed ETB pair, not the raw ledger. Agatha's Soul Cauldron grants
/// Intrepid Paleontologist's "{2}: Exile target card from a graveyard" to
/// the real, cast Jeleva (X = 4); the granted activation exiles Bolt from
/// P1's graveyard (supplier `Granted`), while her own ETB exiles Divination
/// (P0) + Shock (P1) off the tops. On the attack, the offer names her own
/// exiles — and NOT the granted Bolt, though Bolt is an otherwise-castable
/// instant. Picking Divination proves the offer functions.
#[test]
fn jeleva_attack_does_not_offer_a_granted_ability_exile() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jeleva = scenario.add_real_card(P0, "Jeleva, Nephalia's Scourge", Zone::Hand, db);
    // ETB takes the top 4 of each library (X = 4): Divination + Shock are
    // her own exiles; the two spare P0 lands feed Divination's draw (B42).
    scenario.add_land_to_library_top(P0, "F3 P0 Spare B");
    scenario.add_land_to_library_top(P0, "F3 P0 Spare A");
    scenario.add_land_to_library_top(P0, "F3 P0 Filler C");
    scenario.add_land_to_library_top(P0, "F3 P0 Filler B");
    scenario.add_land_to_library_top(P0, "F3 P0 Filler A");
    let divination = scenario.add_real_card(P0, "Divination", Zone::Library, db);
    scenario.add_land_to_library_top(P1, "F3 P1 Filler C");
    scenario.add_land_to_library_top(P1, "F3 P1 Filler B");
    scenario.add_land_to_library_top(P1, "F3 P1 Filler A");
    let shock = scenario.add_real_card(P1, "Shock", Zone::Library, db);
    let granted_bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db);
    let paleontologist = scenario
        .add_creature_to_graveyard(P0, "Intrepid Paleontologist", 2, 2)
        .with_subtypes(vec!["Human", "Druid"])
        .with_mana_cost(f3_cost(&[ManaCostShard::Green], 1))
        .from_oracle_text(F3_PALEONTOLOGIST)
        .id();
    let cauldron = scenario
        .add_artifact_from_oracle(P0, "Agatha's Soul Cauldron", F3_CAULDRON)
        .as_legendary()
        .with_mana_cost(f3_cost(&[], 2))
        .id();
    let _other_recipient = scenario
        .add_creature(P0, "F3 Bystander", 1, 1)
        .with_mana_cost(f3_cost(&[ManaCostShard::Green], 1))
        .id();
    // Jeleva {1}{U}{B}{R} + the granted {2} activation.
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .to_vec(),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // Setup scaffolding: `add_real_card` appends to the library's bottom,
    // so lift Divination + Shock to the tops the ETB exiles from.
    for (player_idx, top) in [(0usize, divination), (1usize, shock)] {
        let library = &mut runner.state_mut().players[player_idx].library;
        library.retain(|&id| id != top);
        library.insert(0, top);
    }

    // Cast Jeleva (X = 4): her ETB exiles the top 4 of each library.
    runner.cast(jeleva).resolve();
    assert_eq!(
        runner.state().objects[&jeleva].zone,
        Zone::Battlefield,
        "Jeleva resolved"
    );
    for id in [divination, shock] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "her own ETB exiled the top cards"
        );
    }
    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.exiled_id == divination
                && link.source_id == jeleva
                && !matches!(link.supplier, Some(ExileSupplier::Granted))
        }),
        "her own exile links under her printed pair: {:?}",
        runner.state().exile_links
    );

    // The Cauldron exiles the donor, then the reflexive trigger grants the
    // counter (and the exile ability) to Jeleva.
    let cauldron_exile = f3_ability_index(&runner, cauldron, f3_is_exile);
    f3_activate_on_stack(&mut runner, cauldron, cauldron_exile, paleontologist);
    f3_resolve_one(&mut runner);
    assert_eq!(
        runner.state().objects[&paleontologist].zone,
        Zone::Exile,
        "the donor is exiled with the Cauldron"
    );
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Cauldron's reflexive trigger must ask for a creature: {:?}",
            runner.state().waiting_for
        );
    };
    let offered = &target_slots[selection.current_slot].legal_targets;
    assert!(offered.contains(&TargetRef::Object(jeleva)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(jeleva)),
        })
        .expect("target Jeleva with the reflexive trigger");
    f3_resolve_one(&mut runner);
    let granted_index = f3_ability_index(&runner, jeleva, f3_is_exile);
    assert_eq!(
        runner.state().objects[&jeleva].activated_ability_provenance(granted_index),
        AbilityProvenance::Granted,
        "Jeleva carries the granted exile ability"
    );

    // The granted activation exiles Bolt: same ledger, foreign supplier.
    f3_activate_on_stack(&mut runner, jeleva, granted_index, granted_bolt);
    f3_resolve_one(&mut runner);
    assert_eq!(
        runner.state().objects[&granted_bolt].zone,
        Zone::Exile,
        "the granted activation exiled Bolt"
    );
    let supplier = runner
        .state()
        .exile_links
        .iter()
        .find(|link| link.exiled_id == granted_bolt && link.source_id == jeleva)
        .expect("the granted exile links under Jeleva")
        .supplier;
    assert!(
        matches!(supplier, Some(ExileSupplier::Granted)),
        "the granted exile carries the Granted supplier, got {supplier:?}"
    );

    // Attack: the offer names her own exiles, never the granted Bolt.
    runner
        .state_mut()
        .objects
        .get_mut(&jeleva)
        .unwrap()
        .summoning_sick = false;
    run_combat(&mut runner, vec![jeleva], vec![]);
    accept_attack_offer(&mut runner, P0, jeleva);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&divination) && cards.contains(&shock),
        "her own ETB exiles are offered, got {cards:?}"
    );
    assert!(
        !cards.contains(&granted_bolt),
        "the granted-ability exile is NOT offered, got {cards:?}"
    );

    // The offer functions: pick Divination (target-free).
    runner
        .act(GameAction::SelectCards {
            cards: vec![divination],
        })
        .expect("pick Divination");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == divination),
        "Divination is on the stack, got {:?}",
        runner.state().stack
    );
}

/// F2 (Closes-when, face-up leg): a fully face-up pile stays visible to
/// everyone. V7's seeded pile (Divination + Bolt + Bears, all face up)
/// offers {Divination, Bolt}; P1's filtered `waiting_for` keeps the
/// offered ids AND the bounds — the F2 redaction fires only when a
/// face-down candidate sits in the offer.
#[test]
fn jeleva_face_up_offer_stays_visible_to_opponents() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, jeleva, divination, bolt, bears) = v7_shaped_board(db);

    // Setup guard: the pile sits face up in exile, all three linked.
    for card in [divination, bolt, bears] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "seeded pile cards sit in exile"
        );
        assert!(
            !runner.state().objects[&card].face_down,
            "the seeded pile sits face up"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), jeleva),
        3,
        "all three link to Jeleva"
    );

    run_combat(&mut runner, vec![jeleva], vec![]);
    accept_attack_offer(&mut runner, P0, jeleva);

    // The unfiltered offer: exactly {Divination, Bolt}.
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&divination) && cards.contains(&bolt),
        "offer == exactly {{Divination, Bolt}}, got {cards:?}"
    );

    // Both seats' filtered views keep the offered ids and the bounds.
    for viewer in [P0, P1] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        let WaitingFor::EffectZoneChoice {
            cards: seen,
            count,
            min_count,
            ..
        } = view.waiting_for.clone()
        else {
            panic!(
                "seat {viewer:?} keeps the cast prompt, got {:?}",
                view.waiting_for
            );
        };
        assert_eq!(seen.len(), 2, "seat {viewer:?} sees two offered cards");
        assert!(
            seen.contains(&divination) && seen.contains(&bolt),
            "seat {viewer:?} sees {{Divination, Bolt}}, got {seen:?}"
        );
        assert_eq!(
            (count, min_count),
            (1, 0),
            "seat {viewer:?} sees the bounds"
        );
    }
}

/// F2 (round 3): CR 400.7 + CR 607.2a — a card exiled with Jeleva that leaves
/// exile and returns under the same `ObjectId` (via Pull from Eternity +
/// Cremate, advancing its incarnation) is a new object and MUST be excluded from
/// Jeleva's attack offer, while a spell that stayed in Jeleva's exile remains
/// offered.
#[test]
fn jeleva_excludes_reexiled_card_from_linked_offer() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Real Jeleva {1}{U}{B}{R} (X = 4 mana spent): exiles top 4 from each library.
    let jeleva = scenario.add_real_card(P0, "Jeleva, Nephalia's Scourge", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let mut p0_fill = Vec::new();
    for i in 0..4 {
        p0_fill.push(
            scenario
                .add_land_to_library_top(P0, &format!("F2 P0 Fill {i}"))
                .id(),
        );
    }
    for i in 0..6 {
        scenario.add_land_to_library_top(P1, &format!("F2 P1 Fill {i}"));
    }
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
    let cremate = scenario.add_real_card(P0, "Cremate", Zone::Hand, db);
    scenario.add_land_from_oracle(P0, "F2 Plains", "{T}: Add {W}.");
    scenario.add_land_from_oracle(P0, "F2 Swamp", "{T}: Add {B}.");
    // {1}{U}{B}{R} for Jeleva (spent in PreCombatMain; Plains/Swamp pay {W}/{B} in combat).
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Put [Bolt, Shock, p0_fill...] on top of P0's library so X=4 exiles both.
    {
        let lib = &mut runner.state_mut().players[0].library;
        lib.retain(|id| *id != bolt && *id != shock);
        lib.push_front(shock);
        lib.push_front(bolt);
    }

    // Cast Jeleva and resolve her ETB trigger so both Bolt and Shock link under her.
    runner.cast(jeleva).commit();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty()
                    && runner.state().objects[&jeleva].zone == Zone::Battlefield
                {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving Jeleva: {other:?}"),
        }
    }
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&jeleva].zone, Zone::Battlefield);

    // Attack with Jeleva: stop while her attack trigger sits on the stack.
    runner
        .state_mut()
        .objects
        .get_mut(&jeleva)
        .unwrap()
        .summoning_sick = false;
    run_combat(&mut runner, vec![jeleva], vec![]);
    assert!(
        !runner.state().stack.is_empty(),
        "Jeleva's attack trigger waits on the stack"
    );

    // CR 400.7 public-action witness: Pull from Eternity + Cremate move Bolt
    // out of exile and back under the same ObjectId, advancing incarnation.
    let before_incarnation = runner.state().objects[&bolt].incarnation;
    runner.cast(pull).target_object(bolt).commit();
    for _ in 0..8 {
        if runner.state().objects[&bolt].zone == Zone::Graveyard {
            break;
        }
        runner.act(GameAction::PassPriority).expect("resolve Pull");
    }
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    runner.cast(cremate).target_object(bolt).commit();
    for _ in 0..8 {
        if runner.state().objects[&bolt].zone == Zone::Exile {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("resolve Cremate");
    }
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(
        runner.state().objects[&bolt].incarnation > before_incarnation,
        "CR 400.7: returning Bolt to exile must advance its incarnation"
    );

    // Now resolve Jeleva's attack trigger: Shock is offered, returned Bolt is NOT.
    accept_attack_offer(&mut runner, P0, jeleva);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&shock),
        "Shock stayed in Jeleva's exile and must be offered, got {cards:?}"
    );
    assert!(
        !cards.contains(&bolt),
        "returned Bolt is a new object (CR 400.7) and must NOT be offered, got {cards:?}"
    );

    // Prove the offer functions: cast Shock at P1.
    runner
        .act(GameAction::SelectCards { cards: vec![shock] })
        .expect("pick Shock");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == shock),
        "Shock is on the stack"
    );
}
