//! Sibling pins for the during-resolution linked-exile cast: plural windows,
//! escape-exile pools, sacrifice-LKI pools, and the migrated "you may cast
//! the exiled card" family.
//!
//! CR 608.2g + CR 607.1c: each row drives a different pool through the same
//! merged gate and asserts the during-resolution pick:
//!
//! (V9) Forger's Foundry: "any number" opens a free-cast window over the
//!      ledger; Bolt then Divination are cast during resolution, Shock is
//!      left exiled and uncastable, and post-resolution casts are
//!      impossible (R126).
//! (V9b) Forger's Foundry decline-all: declining the first window offer
//!      matches skipping the effect (nothing cast, pile intact+uncastable,
//!      no stranded prompt/mana); pins the export row's `optional: false`.
//! (V12) Skyway Robber, split in two because the escapes-with wrapper is
//!      `Unimplemented{effect_structure}` per card-data: V12a escapes Skyway
//!      from the graveyard (production: 5 exiled, NO links — Skyway has no
//!      typed 'exiled with' reader yet, CR 607.2q); V12b drives the granted
//!      trigger's inner text directly against a CastCost-linked pile and
//!      picks Sol Ring during resolution.
//! (V13) Shell of the Last Kappa: the exile ability exiles a Bolt that
//!      targets P0; next turn the sacrifice ability offers it from the
//!      sacrifice-LKI pool and it is cast during resolution.
//! (N9a-c) Smuggler's Buggy: accept+window-cast casts and bounces (the
//!      if-you-do rider fires); a castless close casts nothing and stays; a
//!      hidden land opens a masked zero-candidate window (F1 round 6).
//! (N9d) Smirking Spelljacker: CR 607.3 multi-cast — a 2-card pile casts
//!      none, then one of two; N9d-ii casts BOTH during one resolution.
//! (N9e) Spell Queller: the exiled card's OWNER (P1) gets the LTB window;
//!      N9e-ii: two owners are each offered only their own card.
//! (N9f-g) Living Lore: sacrifice, then window-cast — plus both decline
//!      legs (sacrifice decline; window close).
//! (N9h) Allure of the Unknown: the full chain resolves the window tail
//!      silently (empty pile — no window, no diversion, no grant) — the
//!      new gate never fires.
//! (F2) Smuggler's Buggy, Hideaway doubled by Panharmonicon: the combat
//!      window over two face-down exiles shows the chooser both cards
//!      while an unauthorized viewer sees neither ids nor count in
//!      either vector.
//! (F1r7) Smuggler's Buggy hidden-batch lifecycle: paired three-card
//!      face-down piles ({Bolt, Shock, Shock} vs {Bolt, Shock, Island})
//!      project identically to unauthorized viewers at the optional offer,
//!      the initial window, and every re-offer — including the
//!      zero-candidate re-offer over the hidden batch — while the chooser
//!      keeps full legal options.
//! (F1r8) Printed Hideaway empty-branch coverage: paired Panharmonicon-
//!      doubled histories ({Bolt, Shock} vs {Bolt, Island}) cast the common
//!      Bolt through the real ETB triggers and DigChoice picks; the second
//!      prompt ({Shock} vs {}) projects identically to unauthorized viewers,
//!      declines cleanly, and settles in both.
//! (F1r9) One offer decision: the {Bolt, Shock, Island} hidden pile opens at
//!      entry, re-opens on a cancelled Bolt (resume re-offer), re-opens
//!      empty over the hidden Island after both casts (success re-offer),
//!      and closes on decline with the Island still exiled face down.

use std::collections::BTreeSet;

use engine::ai_support::candidate_actions_exact;
use engine::game::casting::spell_objects_available_to_cast;
use engine::game::combat::AttackTarget;
use engine::game::game_object::ExileSupplier;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, ExileLink, ExileLinkKind, GameState, LookGrant, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BUGGY_ORACLE: &str = "Hideaway 4 (When this artifact enters, look at the top four cards of your library, exile one face down, then put the rest on the bottom in a random order.)\nWhenever this Vehicle deals combat damage to a player, you may cast the exiled card without paying its mana cost. If you do, return this Vehicle to its owner's hand.\nCrew 2";

const F2_PANHARMONICON: &str = "If an artifact or creature entering causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.";

const SPELLJACKER_ORACLE: &str = "Flash\nFlying\nWhen this creature enters, exile target spell an opponent controls.\nWhenever this creature attacks, if a card is exiled with it, you may cast the exiled card without paying its mana cost.";

const QUELLER_ORACLE: &str = "Flash\nFlying\nWhen this creature enters, exile target spell with mana value 4 or less.\nWhen this creature leaves the battlefield, the exiled card's owner may cast that card without paying its mana cost.";

const LORE_ORACLE: &str = "As this creature enters, exile an instant or sorcery card from your graveyard.\nLiving Lore's power and toughness are each equal to the exiled card's mana value.\nWhenever this creature deals combat damage, you may sacrifice it. If you do, you may cast the exiled card without paying its mana cost.";

const FORGERY_ORACLE: &str = "{T}: Add {U}. When you spend this mana to cast an instant or sorcery spell with mana value 3 or less, you may exile that spell instead of putting it into its owner's graveyard as it resolves.\n{3}{U}{U}, {T}: You may cast any number of spells from among cards exiled with this artifact without paying their mana costs. Activate only as a sorcery.";

const SKYWAY_INNER_ORACLE: &str = "Whenever this creature deals combat damage to a player, you may cast an artifact, instant, or sorcery spell from among cards exiled with this creature without paying its mana cost.";

const SHELL_ORACLE: &str = "{3}, {T}: Exile target instant or sorcery spell that targets you. (The spell has no effect.)\n{3}, {T}, Sacrifice Shell of the Last Kappa: You may cast a spell from among cards exiled with Shell of the Last Kappa without paying its mana cost.";

const GRIPTIDE: &str = "Put target creature on top of its owner's library.";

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
/// in-shard convention (Klaw `drive_combat_and_drain`,
/// printed_damage_prevention `run_combat`): declare by hand from PreCombatMain
/// priority, order any attack triggers, and — when no attack trigger fired —
/// run through blockers to the damage step. Stops with triggers pending (an
/// attack trigger on the stack, or damage `OrderTriggers`) for the
/// accept-helper; unlike `rules::run_combat` it never drains an
/// offer-bearing trigger. All call sites pass no blockers.
fn run_combat(
    runner: &mut GameRunner,
    attacker_ids: Vec<ObjectId>,
    blocker_assignments: Vec<(ObjectId, ObjectId)>,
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
    if !runner.state().stack.is_empty() {
        // An attack trigger waits on the stack; the accept-helper drives it.
        return;
    }
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("pass attackers priority");
        runner
            .act(GameAction::PassPriority)
            .expect("pass attackers priority");
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner
            .act(GameAction::DeclareBlockers {
                assignments: blocker_assignments,
            })
            .expect("DeclareBlockers should succeed");
    }
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("pass blockers priority");
        runner
            .act(GameAction::PassPriority)
            .expect("pass blockers priority");
    }
    // Damage is dealt as the damage step begins (turn-based); damage
    // triggers surface as OrderTriggers for the accept-helper.
}

/// Drive an attack/damage trigger from wherever `run_combat` left it to the
/// cast offer and accept it. Returns with the `EffectZoneChoice` current.
/// Panics on any other prompt — no silent prompt is ever skipped.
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

/// Assert the picked spell sits alone on the stack with priority current.
/// The still-resolving trigger lives in the resolution carrier at the
/// offer (asserted by `accept_attack_offer`), never in `state.stack` — so
/// the announced pick is the stack's only entry. `_source` keeps call
/// sites naming the resolving trigger.
fn assert_pick_on_stack(runner: &GameRunner, _source: ObjectId, pick: ObjectId) {
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, pick, "the picked spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );
}

/// Park the game at the end of P0's turn, so the next two `advance_to_phase`
/// calls reach P1's, then P0's, precombat main (CR 500.1: beginning,
/// precombat main, combat, postcombat main, ending, in order). File-local
/// copy of the `summon_esper_valigarmanda_9213` helper (B33: no cross-file
/// import) with the turn-structure cite corrected (the source's 714.3c
/// names Saga lore counters — bleed-over from that file's Saga subject).
fn park_for_next_p0_precombat_main(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.turn_number = 1;
    state.active_player = P0;
    state.phase = Phase::End;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
}

/// Advance to P0's next precombat main through production turn structure
/// (untap, upkeep, draw). File-local copy of the
/// `summon_esper_valigarmanda_9213` helper: P1 attacks with nothing on the
/// way through. Every library that draws on this path is seeded with a
/// draw-filler land (B42) — an empty draw would eliminate the drawer
/// (CR 704.5b), not merely pass.
fn to_next_p0_precombat_main(runner: &mut GameRunner) {
    park_for_next_p0_precombat_main(runner);
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.pass_both_players();
    for _ in 0..4 {
        runner.advance_to_phase(Phase::PreCombatMain);
        if runner.state().active_player == P0 && runner.state().phase == Phase::PreCombatMain {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("P1 does not attack");
            }
            _ => panic!("next P0 main stopped at {:?}", runner.state().waiting_for),
        }
    }
    panic!("next P0 main was not reached");
}

/// V9: Forger's Foundry's "any number" opens a free-cast window over the
/// ledger. Bolt is cast first (targets P1), then Divination; the window is
/// closed with Shock still exiled — and Shock stays uncastable, during and
/// after resolution (R126: the window can't wait).
#[test]
fn forgers_foundry_window_casts_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B42: Divination's draw needs two cards beneath (tolerated, unasserted
    // beyond the hand count that proves Divination resolved).
    scenario.add_land_to_library_top(P0, "V9 Draw B");
    scenario.add_land_to_library_top(P0, "V9 Draw A");
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Exile, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let foundry = scenario
        .add_artifact_from_oracle(P0, "Forger's Foundry", FORGERY_ORACLE)
        .id();
    for i in 0..5 {
        scenario.add_land_from_oracle(P0, &format!("Island {i}"), "{T}: Add {U}.");
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // The first ability's exile clause is Unimplemented per card-data, so the
    // pile is seeded directly (same gap pattern as the Skyway split).
    for card in [bolt, shock, divination] {
        link_exiled_card(&mut runner, foundry, card);
    }

    // Setup guard: all three live-linked to the Foundry.
    assert_eq!(
        live_linked_exile_count(runner.state(), foundry),
        3,
        "Bolt + Shock + Divination link to the Foundry"
    );

    // Activate the window ability (found by effect match, Kaho pattern) and
    // pay {3}{U}{U} by tapping the five Islands.
    let ability_index = runner.state().objects[&foundry]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("the Foundry has a cast-from-exile activated ability");
    // Manual activation drive (Kaho `activate_kaho` pattern): `.resolve()`
    // settles the activation synchronously, but the window must be driven
    // by hand.
    runner
        .act(GameAction::ActivateAbility {
            source_id: foundry,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the window ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("tap Islands for {3}{U}{U}");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.len() == 1,
        "the activation waits on the stack"
    );

    // Resolve the activation: the window offers all three.
    runner.act(GameAction::PassPriority).expect("pass priority");
    runner.act(GameAction::PassPriority).expect("pass priority");
    let WaitingFor::CastOffer {
        player,
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the free-cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the window offers to the Foundry's controller");
    assert_eq!(candidates.len(), 3, "candidates == all three pile cards");
    assert!(
        candidates.contains(&bolt)
            && candidates.contains(&shock)
            && candidates.contains(&divination),
        "candidates == {{Bolt, Shock, Divination}}, got {candidates:?}"
    );

    // First cast: Bolt, targeting P1 — then the window re-offers.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("cast Bolt from the window");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Stack,
        "Bolt is on the stack during resolution"
    );
    let WaitingFor::CastOffer {
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the window re-offers after the first cast, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        candidates.contains(&divination) && candidates.contains(&shock),
        "the re-offer names the still-exiled cards, got {candidates:?}"
    );
    assert!(
        !candidates.contains(&bolt),
        "the cast Bolt is no longer offered"
    );

    // Second cast: Divination (target-free) — then close the window.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("cast Divination from the window");
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Stack,
        "Divination is on the stack during resolution"
    );
    let WaitingFor::CastOffer { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the window re-offers after the second cast, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the window");

    // Post-resolution: Bolt dealt 3, Divination drew 2, and Shock — still
    // exiled — is uncastable (R126: the window can't wait).
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 17, "Bolt resolved for 3");
    assert_eq!(
        runner.state().players[0].hand.len(),
        2,
        "Divination drew two cards"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "Shock stays exiled"
    );
    assert!(
        !spell_objects_available_to_cast(runner.state(), P0).contains(&shock),
        "Shock is uncastable after the window closed"
    );
}

/// V9b (fix round 8): declining Forger's Foundry's window on the FIRST offer
/// behaves identically to skipping the ability's effect: same end state, no
/// stranded prompts, no stranded mana.
///
/// The export row carries `optional: false` because `assemble_effect_chain`'s
/// `is_resolution_window_cast_from_zone` suppression withholds the upfront
/// `OptionalEffectChoice` the printed "You may" would otherwise set — the
/// window's own accept/decline IS that "may" (CR 608.2d choice announced while
/// applying the effect; WotC ruling 2024-04-12: "You choose which spells (if
/// any) to cast as Forger's Foundry's last ability resolves"). Restoring
/// `optional: true` would prompt twice for one choice. The only delta versus
/// never activating is the paid activation cost (costs are paid on activation,
/// identically in both worlds).
#[test]
fn forgers_foundry_window_decline_all_matches_skip() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Exile, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let foundry = scenario
        .add_artifact_from_oracle(P0, "Forger's Foundry", FORGERY_ORACLE)
        .id();
    for i in 0..5 {
        scenario.add_land_from_oracle(P0, &format!("Island {i}"), "{T}: Add {U}.");
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [bolt, shock, divination] {
        link_exiled_card(&mut runner, foundry, card);
    }

    // Setup guard: all three live-linked to the Foundry.
    assert_eq!(
        live_linked_exile_count(runner.state(), foundry),
        3,
        "Bolt + Shock + Divination link to the Foundry"
    );
    let p0_life = runner.life(P0);
    let p1_life = runner.life(P1);

    // The parsed ability carries the export shape: a source-linked window
    // with NO upfront optional gate.
    let ability_index = runner.state().objects[&foundry]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("the Foundry has a cast-from-exile activated ability");
    assert!(
        !runner.state().objects[&foundry].abilities[ability_index].optional,
        "the window's own decline IS the printed 'may': no upfront OptionalEffectChoice"
    );

    // Activate and pay {3}{U}{U} (V9 drive).
    runner
        .act(GameAction::ActivateAbility {
            source_id: foundry,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the window ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("tap Islands for {3}{U}{U}");
    }

    // Resolve the activation: the FIRST prompt is the window itself — no
    // OptionalEffectChoice precedes it.
    runner.act(GameAction::PassPriority).expect("pass priority");
    runner.act(GameAction::PassPriority).expect("pass priority");
    let WaitingFor::CastOffer {
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the first prompt is the window itself, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 3, "candidates == all three pile cards");

    // The AI sees the decline as a legal action.
    let decline = GameAction::FreeCastWindowChoice { selection: None };
    assert!(
        candidate_actions_exact(runner.state())
            .into_iter()
            .map(|c| c.action)
            .any(|action| action == decline),
        "candidate_actions_exact enumerates the window decline"
    );

    // Decline the first offer: the whole window is skipped.
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("decline the window");

    // End state == skipping the effect: nothing cast, pile intact and
    // uncastable, no stranded prompt, no stranded mana.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no stranded prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.life(P0), p0_life, "P0 life unchanged");
    assert_eq!(runner.life(P1), p1_life, "P1 life unchanged");
    assert!(runner.state().players[0].hand.is_empty(), "nothing drawn");
    for card in [bolt, shock, divination] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "the declined pile stays exiled"
        );
        assert!(
            !spell_objects_available_to_cast(runner.state(), P0).contains(&card),
            "the declined pile is uncastable after the window closed"
        );
    }
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "no stranded mana on P0"
    );
    assert!(
        runner.state().players[1].mana_pool.is_empty(),
        "no stranded mana on P1"
    );
}

/// F3 sibling (round 2): CR 607.2a — an ACTIVATED SourceLinked window
/// screens the live ledger by the resolving ability's provenance, like the
/// during-resolution pool. The Foundry's pile holds the V9b trio plus a
/// Bears linked with a `Granted` supplier (the value a granted activation's
/// exile records — cf. the Jeleva/Kaho Cauldron tests); the window offers
/// exactly the trio, never the granted Bears, though Bears is an
/// otherwise-castable creature spell. Declining settles with the pile
/// intact.
#[test]
fn forgers_foundry_window_excludes_granted_ability_exile() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Exile, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    let foundry = scenario
        .add_artifact_from_oracle(P0, "Forger's Foundry", FORGERY_ORACLE)
        .id();
    for i in 0..5 {
        scenario.add_land_from_oracle(P0, &format!("Island {i}"), "{T}: Add {U}.");
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [bolt, shock, divination] {
        link_exiled_card(&mut runner, foundry, card);
    }
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: bears,
        source_id: foundry,
        kind: ExileLinkKind::TrackedBySource,
        supplier: Some(ExileSupplier::Granted),
    });

    // Setup guard: all four live-linked to the Foundry.
    assert_eq!(
        live_linked_exile_count(runner.state(), foundry),
        4,
        "the trio + Bears link to the Foundry"
    );

    // Activate and pay {3}{U}{U} (V9 drive).
    let ability_index = runner.state().objects[&foundry]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("the Foundry has a cast-from-exile activated ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: foundry,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the window ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("tap Islands for {3}{U}{U}");
    }

    // Resolve the activation: the window offers the trio, never the
    // granted Bears.
    runner.act(GameAction::PassPriority).expect("pass priority");
    runner.act(GameAction::PassPriority).expect("pass priority");
    let WaitingFor::CastOffer {
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the free-cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 3, "candidates == the trio, not four");
    assert!(
        candidates.contains(&bolt)
            && candidates.contains(&shock)
            && candidates.contains(&divination),
        "candidates == {{Bolt, Shock, Divination}}, got {candidates:?}"
    );
    assert!(
        !candidates.contains(&bears),
        "the granted-ability exile is NOT offered, got {candidates:?}"
    );

    // Decline and settle: the pile stays exiled and uncastable.
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("decline the window");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    for card in [bolt, shock, divination, bears] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "the declined pile stays exiled"
        );
        assert!(
            !spell_objects_available_to_cast(runner.state(), P0).contains(&card),
            "the declined pile is uncastable after the window closed"
        );
    }
}

/// V12a (F6 Closes-when): Uro, Titan of Nature's Wrath escapes from the
/// graveyard, exiling five other cards — and writes NO "exiled with" links
/// for them. CR 607.2q links cost exiles only when the permanent "has an
/// ability that refers to cards 'exiled with [this object]'"; Uro has no
/// such reader, so the battlefield shows no pile (no ghost card, no badge).
/// The fodder is synthetic (exiled as cost, identity never read — B37).
///
/// The escape drive mirrors `issue_3281_uro_escape` (real card, {G}{G}{U}{U}
/// pooled, PayCost exile-five pause). Uro's enters triggers resolve on the
/// way: the sacrifice-unless-escaped sees the escape and spares him, and the
/// gain/draw/land trigger draws (B42: a stocked library) with its "you may
/// put a land" declined. Life +3 and the draw prove the ETBs resolved rather
/// than stalled.
#[test]
fn uro_escape_writes_no_links_without_an_exiled_with_reader() {
    use engine::types::game_state::PayCostKind;
    use engine::types::zones::ExileCostSourceZone;

    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let uro = scenario.add_real_card(P0, "Uro, Titan of Nature's Wrath", Zone::Graveyard, db);
    let ring_fodder = scenario.add_artifact_to_graveyard(P0, "Sol Ring").id();
    let bolt_fodder = scenario
        .add_spell_to_graveyard(P0, "Lightning Bolt", true)
        .id();
    let div_fodder = scenario
        .add_spell_to_graveyard(P0, "Divination", false)
        .id();
    let filler_a = scenario
        .add_creature_to_graveyard(P0, "Escape Filler A", 1, 1)
        .id();
    let filler_b = scenario
        .add_creature_to_graveyard(P0, "Escape Filler B", 1, 1)
        .id();
    // B42: Uro's enters trigger draws a card — an empty draw would eliminate
    // P0 (CR 704.5b), not merely pass.
    scenario.add_land_to_library_top(P0, "V12a Draw B");
    scenario.add_land_to_library_top(P0, "V12a Draw A");
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let fodder = vec![ring_fodder, bolt_fodder, div_fodder, filler_a, filler_b];

    // Setup guard: Uro is castable via escape with 5 other cards.
    assert!(
        spell_objects_available_to_cast(runner.state(), P0).contains(&uro),
        "Uro is castable via escape"
    );
    let card_id = runner.state().objects[&uro].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: uro,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Uro escape cast enters the pipeline");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count,
        choices,
        ..
    } = result.waiting_for
    else {
        panic!(
            "escape must pause to exile five other graveyard cards, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(count, 5, "escape exiles five others");
    assert!(!choices.contains(&uro), "Uro can't exile itself");
    assert!(
        fodder.iter().all(|id| choices.contains(id)),
        "all five fodder are exilable"
    );
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exile the five fodder");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Uro is on the stack via escape"
    );

    // Resolve the escape plus both enters triggers: pass priority, drain
    // trigger ordering, and decline the "you may put a land" (P0 holds no
    // land — the probe may also suppress the prompt outright).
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
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the land drop");
            }
            other => panic!("unexpected prompt while resolving Uro: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "the escape and both enters triggers resolved"
    );
    assert_eq!(
        runner.state().objects[&uro].zone,
        Zone::Battlefield,
        "the escaped Uro resolved to the battlefield (sacrifice-unless-escaped spared him)"
    );
    // Reach guards: the gain/draw trigger resolved (life +3, drew the filler).
    assert_eq!(runner.life(P0), 23, "Uro's trigger gained 3 life");
    assert_eq!(
        runner.state().players[0].hand.len(),
        1,
        "Uro's trigger drew a card"
    );

    // The pin: all five fodder sit exiled, and NONE of them links to Uro —
    // no CastCost links, no TrackedBySource links, no pile of any kind.
    for id in &fodder {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Exile,
            "the escape fodder sits exiled"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), uro),
        0,
        "a permanent without an 'exiled with' ability shows no pile for its escape cost"
    );
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .all(|link| link.source_id != uro),
        "the escape wrote no links keyed to Uro at all"
    );
}

/// V12a + V12b: Skyway Robber, split in two because the escapes-with wrapper
/// is `Unimplemented{effect_structure}` per card-data, so the escaped bird's
/// granted trigger never fires and the trigger leg drives the inner text
/// directly (documented here, not hidden).
///
/// V12a (escape production, F6): Skyway escapes from the graveyard — 5
/// fodder exiled, Skyway on the battlefield — and writes NO links: the
/// escapes-with reader is still `Unimplemented`, so CR 607.2q admits no
/// pile. (Skyway's links belong with the escapes-with implementation, not
/// the cost pipeline.) The fodder is synthetic (exiled as cost, identity
/// never read — B37).
///
/// V12b (granted trigger): the inner trigger text against a CastCost-linked
/// pile of Sol Ring + Bolt + Divination + Grizzly Bears offers exactly the
/// three spells (Bears' creature type drops them) and casts Sol Ring during
/// resolution. The pile is real (B37: Bears' type is load-bearing).
#[test]
fn skyway_robber_escape_pick_casts_during_resolution() {
    use engine::types::game_state::PayCostKind;
    use engine::types::zones::ExileCostSourceZone;

    let Some(db) = shared_card_db() else {
        return;
    };

    // V12a: escape Skyway from the graveyard.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skyway = scenario.add_real_card(P0, "Skyway Robber", Zone::Graveyard, db);
    let ring_fodder = scenario.add_artifact_to_graveyard(P0, "Sol Ring").id();
    let bolt_fodder = scenario
        .add_spell_to_graveyard(P0, "Lightning Bolt", true)
        .id();
    let div_fodder = scenario
        .add_spell_to_graveyard(P0, "Divination", false)
        .id();
    let filler_a = scenario
        .add_creature_to_graveyard(P0, "Escape Filler A", 1, 1)
        .id();
    let filler_b = scenario
        .add_creature_to_graveyard(P0, "Escape Filler B", 1, 1)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let fodder = vec![ring_fodder, bolt_fodder, div_fodder, filler_a, filler_b];

    // Setup guard: Skyway is castable via escape with 5 other cards.
    assert!(
        spell_objects_available_to_cast(runner.state(), P0).contains(&skyway),
        "Skyway is castable via escape"
    );
    let card_id = runner.state().objects[&skyway].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: skyway,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Skyway escape cast enters the pipeline");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count,
        choices,
        ..
    } = result.waiting_for
    else {
        panic!(
            "escape must pause to exile five other graveyard cards, got {:?}",
            result.waiting_for
        );
    };
    assert_eq!(count, 5, "escape exiles five others");
    assert!(!choices.contains(&skyway), "Skyway can't exile itself");
    assert!(
        fodder.iter().all(|id| choices.contains(id)),
        "all five fodder are exilable"
    );
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exile the five fodder");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Skyway is on the stack via escape"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&skyway].zone,
        Zone::Battlefield,
        "the escaped Skyway resolved to the battlefield"
    );
    // F6: no typed 'exiled with' reader (escapes-with is Unimplemented),
    // so the escape writes no links — the pile stays empty.
    for id in &fodder {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Exile,
            "the escape fodder sits exiled"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), skyway),
        0,
        "Skyway's reader-less escape shows no pile for its cost exiles"
    );
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .all(|link| link.source_id != skyway),
        "the escape wrote no links keyed to Skyway at all"
    );

    // V12b: the granted trigger's inner text against a CastCost-linked pile.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Exile, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Exile, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    let skyway = scenario
        .add_creature_from_oracle(P0, "Skyway Robber", 3, 3, SKYWAY_INNER_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CastCost links (NOT TrackedBySource): the escape-exile pool.
    for card in [ring, bolt, divination, bears] {
        runner.state_mut().exile_links.push(ExileLink {
            exiled_id: card,
            source_id: skyway,
            kind: ExileLinkKind::CastCost,
            supplier: None,
        });
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "seeded pile cards sit in exile"
        );
    }

    // Setup guard: all four live-linked to Skyway.
    assert_eq!(
        live_linked_exile_count(runner.state(), skyway),
        4,
        "Ring + Bolt + Divination + Bears link to Skyway"
    );

    run_combat(&mut runner, vec![skyway], vec![]);
    accept_attack_offer(&mut runner, P0, skyway);

    // The offer: exactly the three spells — the type gate drops Bears.
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 3, "offer == exactly three cards");
    assert!(
        cards.contains(&ring) && cards.contains(&bolt) && cards.contains(&divination),
        "offer == exactly {{Sol Ring, Bolt, Divination}}, got {cards:?}"
    );

    // Pick Sol Ring (target-free): [Sol Ring] on the stack with priority.
    runner
        .act(GameAction::SelectCards { cards: vec![ring] })
        .expect("pick Sol Ring");
    assert_pick_on_stack(&runner, skyway, ring);

    // Post-resolution: Sol Ring resolved to the battlefield; the rest sit
    // exiled and grantless.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&ring].zone,
        Zone::Battlefield,
        "Sol Ring resolved to the battlefield"
    );
    for id in [bolt, divination, bears] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the unpicked pile stays exiled"
        );
        assert!(
            runner.state().objects[&id].casting_permissions.is_empty(),
            "no lingering grants were written"
        );
    }
}

/// Build the V13 board through the exile production: Shell + 3
/// mana-producing Islands + {R} pooled + a real Bolt in hand. P0 casts Bolt
/// targeting P0, then activates Shell's exile ability on the Bolt spell;
/// after resolving, Bolt sits exiled and linked to Shell. Returns the runner
/// at P0's next precombat main (untap freed Shell), with the Bolt's id.
fn shell_board_with_exiled_bolt(
    db: &'static engine::database::card_db::CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B42: the turn advance below draws for both players (tolerated,
    // unasserted).
    scenario.add_land_to_library_top(P0, "V13 P0 Draw");
    scenario.add_land_to_library_top(P1, "V13 P1 Draw");
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let shell = scenario
        .add_artifact_from_oracle(P0, "Shell of the Last Kappa", SHELL_ORACLE)
        .id();
    for i in 0..3 {
        scenario.add_land_from_oracle(P0, &format!("Island {i}"), "{T}: Add {U}.");
    }
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // P0 casts Bolt targeting P0 (self-target keeps the row in the P0
    // harness; the exile filter keys on target == controller).
    runner.cast(bolt).target_player(P0).commit();
    for _ in 0..16 {
        if runner.state().stack.len() == 1
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(runner.state().stack.len(), 1, "Bolt waits on the stack");
    let bolt_spell = runner.state().stack[0].id;

    // Activate Shell's exile ability (the non-CastFromZone ability) on the
    // Bolt spell, pay {3} via the Islands, and resolve: Bolt is exiled.
    let exile_index = runner.state().objects[&shell]
        .abilities
        .iter()
        .position(|def| !matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("Shell has an exile ability");
    runner
        .activate(shell, exile_index)
        .target_objects(&[bolt_spell])
        .resolve();
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("tap Islands for {3}");
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Shell's exile ability exiled the Bolt"
    );
    // Reach-guard (B39): Bolt is linked to Shell.
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .any(|link| link.exiled_id == bolt && link.source_id == shell),
        "Bolt is linked to Shell"
    );

    // Next P0 precombat main: untap frees Shell for the sacrifice ability.
    to_next_p0_precombat_main(&mut runner);
    assert_eq!(
        runner.state().objects[&shell].zone,
        Zone::Battlefield,
        "Shell survived to the next turn"
    );
    assert!(!runner.state().objects[&shell].tapped, "untap freed Shell");
    (runner, shell, bolt)
}

/// Drive Shell's sacrifice ability to its cast offer and accept it. Returns
/// with the `EffectZoneChoice` current.
fn accept_shell_sacrifice_offer(runner: &mut GameRunner, shell: ObjectId) {
    let sac_index = runner.state().objects[&shell]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("Shell has a sacrifice cast ability");
    // Manual activation drive (Kaho `activate_kaho` pattern): `.resolve()`
    // settles the activation synchronously, but the offer must be driven
    // by hand.
    runner
        .act(GameAction::ActivateAbility {
            source_id: shell,
            ability_index: sac_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the sacrifice ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("tap Islands for {3}");
    }
    assert_eq!(
        runner.state().objects[&shell].zone,
        Zone::Graveyard,
        "sacrificing Shell paid the cost"
    );
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("the activation never reached its cast offer");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(player, P0, "the offer goes to Shell's controller");
                // The source left as a cost: the offer names Shell's id via
                // the sacrifice LKI, not a live battlefield object.
                assert_eq!(source_id, shell, "the offer comes from Shell");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
                // CR 608.2: the resolving activation lives in the resolution
                // carrier while it resolves (never in `state.stack`) — the
                // offer opens mid-resolution.
                assert!(
                    runner
                        .state()
                        .resolving_stack_entry
                        .as_ref()
                        .is_some_and(|entry| matches!(
                            &entry.kind,
                            StackEntryKind::ActivatedAbility { .. }
                        ) && entry.source_id == shell),
                    "the still-resolving activation holds the carrier at the offer"
                );
                return;
            }
            other => panic!("unexpected prompt while driving Shell: {other:?}"),
        }
    }
    panic!("the activation never reached its cast offer");
}

/// V13: Shell's sacrifice ability offers the exiled Bolt from the
/// sacrifice-LKI pool and casts it during resolution. Bolt lands on the
/// stack with its source in the graveyard; post-resolution P1 sits at 17
/// and Bolt sits in the graveyard.
#[test]
fn shell_of_the_last_kappa_sacrifice_pick_casts_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, shell, bolt) = shell_board_with_exiled_bolt(db);
    accept_shell_sacrifice_offer(&mut runner, shell);

    // The offer: exactly the exiled Bolt.
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "offer == exactly {{Bolt}}");

    // Pick Bolt, target P1: [Bolt] with priority — Shell in the graveyard,
    // the activation resolving from the carrier.
    runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("pick Bolt");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, bolt, "the picked spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );
    assert_eq!(
        runner.state().objects[&shell].zone,
        Zone::Graveyard,
        "the source sits in the graveyard during resolution"
    );

    // Post-resolution: Bolt dealt 3 and resolved to the graveyard.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 17, "Bolt resolved for 3");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "Bolt resolves to the graveyard"
    );
}

/// V13 (decline legs): declining the sacrifice offer — at the optional or
/// at the pick — casts nothing and Bolt stays exiled. (Bolt's TargetSelection
/// re-selection is Valigarmanda-precedented, and a target-free contingency
/// could never execute through the exile production (B38) — so Bolt is the
/// only pile card.)
#[test]
fn shell_of_the_last_kappa_declines_keep_bolt_exiled() {
    let Some(db) = shared_card_db() else {
        return;
    };

    // Leg 1: decline the optional itself — no offer ever opens.
    let (mut runner, shell, bolt) = shell_board_with_exiled_bolt(db);
    let sac_index = runner.state().objects[&shell]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::CastFromZone { .. }))
        .expect("Shell has a sacrifice cast ability");
    // Manual activation drive (Kaho pattern — `.resolve()` settles
    // synchronously, but the optional must be driven by hand).
    runner
        .act(GameAction::ActivateAbility {
            source_id: shell,
            ability_index: sac_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the sacrifice ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("tap Islands for {3}");
    }
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the cast");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens after an optional decline");
            }
            other => panic!("unexpected prompt while declining Shell: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "the decline writes no grants"
    );

    // Leg 2: accept the optional, then pick nothing at the offer.
    let (mut runner, shell, bolt) = shell_board_with_exiled_bolt(db);
    accept_shell_sacrifice_offer(&mut runner, shell);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "the offer opens before the empty pick");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the empty pick resolves to an empty stack"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "the empty pick writes no grants"
    );
}

/// Build the N9a/N9b board: Buggy (a 5/5 creature — kept a creature so it
/// attacks natively; Hideaway ETB + Crew inert on setup placement, Kaho
/// precedent) plus a real Bolt exiled face-up and linked.
fn buggy_board_with_exiled_bolt(
    db: &'static engine::database::card_db::CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    // Kept a creature (no Vehicle surgery): it attacks natively.
    let buggy = scenario
        .add_creature_from_oracle(P0, "Smuggler's Buggy", 5, 5, BUGGY_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    link_exiled_card(&mut runner, buggy, bolt);
    assert_eq!(
        live_linked_exile_count(runner.state(), buggy),
        1,
        "Bolt links to the Buggy"
    );
    (runner, buggy, bolt)
}

/// N9a (F1): the Buggy hits, the "you may" is accepted, and the CR 607.3
/// source-linked window offers Bolt — cast during resolution, then the Buggy
/// bounces to hand (the if-you-do rider fires on the window cast).
/// Post-resolution P1 sits at 12 (Buggy 5 + Bolt 3).
#[test]
fn smugglers_buggy_accept_window_casts_and_bounces() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, buggy, bolt) = buggy_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![buggy], vec![]);
    accept_attack_offer(&mut runner, P0, buggy);

    // The window opens over exactly {Bolt}, uncapped (CR 607.3).
    let WaitingFor::CastOffer { player, kind } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "P0 casts from the window");
    let engine::types::game_state::CastOfferKind::FreeCastWindow {
        candidates,
        remaining_casts,
        ..
    } = kind
    else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates, vec![bolt], "window == exactly {{Bolt}}");
    assert_eq!(remaining_casts, None, "the window is uncapped");

    // Cast Bolt, target P1: [Bolt] on the stack with priority.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("cast Bolt from the window");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert_pick_on_stack(&runner, buggy, bolt);

    // Post-resolution: Bolt dealt 3 after 5 combat, and the Buggy bounced.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 12, "Bolt resolved for 3 after 5 combat");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "Bolt resolves to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&buggy].zone,
        Zone::Hand,
        "the Buggy bounced to P0's hand (rider fired)"
    );
}

/// N9b (F1): closing the Buggy's window without casting casts nothing
/// and does NOT bounce — the rider is gated on the cast. Same board as N9a.
#[test]
fn smugglers_buggy_close_window_casts_nothing_and_stays() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, buggy, bolt) = buggy_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![buggy], vec![]);
    accept_attack_offer(&mut runner, P0, buggy);
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(
        candidates,
        vec![bolt],
        "the window opens before the decline"
    );
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the window without casting");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the decline"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "the decline writes no grants"
    );
    assert_eq!(
        runner.state().objects[&buggy].zone,
        Zone::Battlefield,
        "the Buggy stays on the battlefield (no bounce without a cast)"
    );
}

/// N9c (F1 round 6): the Buggy hides a land face down with a look link
/// admitting P0. The land fails the Cast request, but CR 406.3 keeps BOTH
/// prompts open anyway — skipping them would disclose that no castable
/// card exists. The optional is accepted, the window opens with zero
/// candidates over the one-card hidden batch, and closing it casts
/// nothing: the land stays exiled and linked, the Buggy stays (the
/// if-you-do rider never fires), and unauthorized viewers see the same
/// masked window they would see over a castable pile.
///
/// Seeding mirrors `HideawayConceal`'s production outcome (face-down flip +
/// look link) in the single-push form, since the upgrade path is
/// `pub(crate)`-only.
#[test]
fn smugglers_buggy_hidden_land_opens_masked_offer() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let _ = db;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_land_to_exile(P0, "Hidden Land").id();
    let buggy = scenario
        .add_creature_from_oracle(P0, "Smuggler's Buggy", 5, 5, BUGGY_ORACLE)
        .id();
    let mut runner = scenario.build();

    // Conceal the land: face-down flip + a look link admitting P0.
    let incarnation = runner.state().objects[&buggy].incarnation;
    runner
        .state_mut()
        .objects
        .get_mut(&land)
        .expect("the land exists")
        .face_down = true;
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: land,
        source_id: buggy,
        kind: ExileLinkKind::HideawayLookable {
            grant: LookGrant::SourceController,
            lookers: BTreeSet::from([P0]),
            source_incarnation: incarnation,
        },
        supplier: None,
    });

    // Reach-guard: the land IS lookable to P0 (structural) — so the
    // suppression below proves castability-gating, not blindness.
    let lookable_to_p0 = runner.state().exile_links.iter().any(|link| {
        link.exiled_id == land
            && link.source_id == buggy
            && matches!(
                &link.kind,
                ExileLinkKind::HideawayLookable { lookers, .. } if lookers.contains(&P0)
            )
    });
    assert!(
        lookable_to_p0,
        "the hidden land is lookable to P0 via the look link"
    );
    assert_eq!(
        live_linked_exile_count(runner.state(), buggy),
        1,
        "the land links to the Buggy"
    );

    run_combat(&mut runner, vec![buggy], vec![]);
    accept_attack_offer(&mut runner, P0, buggy);

    // The window opens with zero candidates over the one-card hidden batch.
    let WaitingFor::CastOffer { player, kind } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "P0 casts from the window");
    let CastOfferKind::FreeCastWindow {
        candidates,
        member_pool,
        zones,
        ..
    } = kind
    else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert!(
        candidates.is_empty(),
        "the hidden land is no candidate, got {candidates:?}"
    );
    assert_eq!(
        member_pool,
        vec![land],
        "the hidden batch member is retained"
    );
    assert_eq!(zones, vec![Zone::Exile], "the window stays exile-scoped");

    // Unauthorized viewers see the masked window: neither ids nor count in
    // either vector — the same projection a castable pile produces.
    let foe_view = filter_state_for_viewer(runner.state(), P1);
    let WaitingFor::CastOffer { kind, .. } = foe_view.waiting_for.clone() else {
        panic!(
            "the opponent still sees a window shape, got {:?}",
            foe_view.waiting_for
        );
    };
    let CastOfferKind::FreeCastWindow {
        candidates: foe_candidates,
        member_pool: foe_pool,
        ..
    } = kind
    else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert!(
        foe_candidates.is_empty() && foe_pool.is_empty(),
        "the opponent sees neither ids nor count"
    );

    // Closing the window casts nothing and leaves everything in place.
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the window without casting");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the decline"
    );
    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Exile,
        "the land stays exiled"
    );
    assert!(
        runner.state().objects[&land].face_down,
        "the land stays face down"
    );
    assert_eq!(
        live_linked_exile_count(runner.state(), buggy),
        1,
        "the land stays linked"
    );
    assert_eq!(
        runner.state().objects[&buggy].zone,
        Zone::Battlefield,
        "the Buggy stays on the battlefield (no bounce without a cast)"
    );
}

/// F2 (Closes-when, round 2): CR 406.3 — the source-linked cast window
/// over face-down exiles suppresses BOTH the eligible ids AND the count
/// for an unauthorized viewer. Panharmonicon doubles the Buggy's real
/// Hideaway ETB (two triggers on the stack): Bolt + Shock are exiled face
/// down with P0 admitted as looker. The combat trigger's window offers
/// both; P0's filtered view keeps both vectors intact while P1's shows
/// neither ids nor count in either. Casting Bolt proves the window
/// functions (P1 falls to 12 after 5 combat + Bolt 3; the Buggy bounces).
#[test]
fn smugglers_buggy_doubled_hideaway_window_hides_count_from_opponents() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let mut lands = Vec::new();
    for i in 0..6 {
        lands.push(
            scenario
                .add_land_to_library_top(P0, &format!("F2 Fill {i}"))
                .id(),
        );
    }
    // Cast the real printed Smuggler's Buggy ({4}, Vehicle, Crew 2), with
    // Grizzly Bears ready to crew it next turn and draw-fillers for both seats.
    let buggy = scenario.add_real_card(P0, "Smuggler's Buggy", Zone::Hand, db);
    let crewer = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let p0_draw = scenario.add_land_to_library_top(P0, "F2 P0 Turn Draw").id();
    scenario.add_land_to_library_top(P1, "F2 P1 Turn Draw");
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    scenario.add_artifact_from_oracle(P0, "Panharmonicon", F2_PANHARMONICON);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup scaffolding: exact top-first order — P0's turn draw sits above
    // the two Hideaway slices: [Bolt, L0..L2] and [Shock, L3..L5] (the first
    // trigger's rest goes to the bottom).
    {
        let library = &mut runner.state_mut().players[0].library;
        library.clear();
        library.extend([
            bolt, lands[0], lands[1], lands[2], shock, lands[3], lands[4], lands[5], p0_draw,
        ]);
    }
    let top_four: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(4)
        .copied()
        .collect();
    assert_eq!(
        top_four,
        vec![bolt, lands[0], lands[1], lands[2]],
        "the first Hideaway looks at Bolt + three fills"
    );

    // Cast the Buggy: Panharmonicon doubles Hideaway — two triggers wait.
    runner.cast(buggy).commit();
    for _ in 0..8 {
        if runner.state().stack.len() == 2 {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while casting the Buggy: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Hideaway triggered twice (Panharmonicon)"
    );

    // Answer both Hideaway picks: Bolt first, Shock second.
    let mut picks = vec![bolt, shock];
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                let pick = picks.remove(0);
                assert!(
                    cards.contains(&pick),
                    "reach-guard: the Hideaway pick offers the planned card"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("exile the planned card face down");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while hiding cards: {other:?}"),
        }
    }
    assert!(picks.is_empty(), "both Hideaway triggers hid a card");
    for hidden in [bolt, shock] {
        assert_eq!(
            runner.state().objects[&hidden].zone,
            Zone::Exile,
            "the hidden card sits in exile"
        );
        assert!(
            runner.state().objects[&hidden].face_down,
            "the hidden card sits face down"
        );
        assert!(
            runner.state().exile_links.iter().any(|link| {
                link.exiled_id == hidden
                    && link.source_id == buggy
                    && matches!(
                        &link.kind,
                        ExileLinkKind::HideawayLookable { lookers, .. }
                            if lookers.contains(&P0)
                    )
            }),
            "the hidden card is lookable to P0 via the look link"
        );
    }

    // Move to P0's next turn so summoning sickness clears naturally, crew the
    // printed Vehicle with Grizzly Bears (Crew 2), and attack through public
    // actions to open the window over both face-down cards.
    to_next_p0_precombat_main(&mut runner);
    for creature_ids in [vec![], vec![crewer]] {
        runner
            .act(GameAction::CrewVehicle {
                vehicle_id: buggy,
                creature_ids,
            })
            .expect("crew Smuggler's Buggy");
    }
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&buggy]
            .card_types
            .core_types
            .contains(&engine::types::card_type::CoreType::Creature),
        "crewed Smuggler's Buggy is a creature"
    );
    run_combat(&mut runner, vec![buggy], vec![]);
    accept_attack_offer(&mut runner, P0, buggy);
    let WaitingFor::CastOffer { player, kind } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "P0 casts from the window");
    let CastOfferKind::FreeCastWindow {
        candidates,
        member_pool,
        remaining_casts,
        ..
    } = kind
    else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates.len(), 2, "the window offers both hidden cards");
    assert!(
        candidates.contains(&bolt) && candidates.contains(&shock),
        "candidates == {{Bolt, Shock}}, got {candidates:?}"
    );
    assert_eq!(member_pool.len(), 2, "the member pool holds both cards");
    assert!(
        member_pool.contains(&bolt) && member_pool.contains(&shock),
        "member_pool == {{Bolt, Shock}}, got {member_pool:?}"
    );
    assert_eq!(remaining_casts, None, "the window is uncapped");

    // The chooser's filtered view keeps both vectors intact.
    let own_view = filter_state_for_viewer(runner.state(), P0);
    let WaitingFor::CastOffer { kind: own_kind, .. } = own_view.waiting_for.clone() else {
        panic!(
            "the chooser keeps the cast window, got {:?}",
            own_view.waiting_for
        );
    };
    let CastOfferKind::FreeCastWindow {
        candidates: own_candidates,
        member_pool: own_pool,
        ..
    } = own_kind
    else {
        panic!("the chooser keeps a free-cast window, got {own_kind:?}");
    };
    assert_eq!(
        own_candidates.len(),
        2,
        "the chooser sees both eligible cards"
    );
    assert!(
        own_candidates.contains(&bolt) && own_candidates.contains(&shock),
        "the chooser sees the eligible ids, got {own_candidates:?}"
    );
    assert_eq!(own_pool.len(), 2, "the chooser sees the member pool");

    // The unauthorized viewer sees neither ids nor count in either vector.
    let foe_view = filter_state_for_viewer(runner.state(), P1);
    let WaitingFor::CastOffer { kind: foe_kind, .. } = foe_view.waiting_for.clone() else {
        panic!(
            "the opponent still sees a prompt shape, got {:?}",
            foe_view.waiting_for
        );
    };
    let CastOfferKind::FreeCastWindow {
        candidates: foe_candidates,
        member_pool: foe_pool,
        ..
    } = foe_kind
    else {
        panic!("the opponent sees a free-cast window, got {foe_kind:?}");
    };
    assert!(
        foe_candidates.is_empty(),
        "the opponent sees no eligible ids, got {foe_candidates:?}"
    );
    assert!(
        foe_pool.is_empty(),
        "the opponent sees no member pool, got {foe_pool:?}"
    );
    // Unseated observers also see neither ids nor count in either vector.
    let unseated_view = engine::game::visibility::filter_state_for_unseated_viewer(runner.state());
    let WaitingFor::CastOffer {
        kind:
            CastOfferKind::FreeCastWindow {
                candidates: unseated_candidates,
                member_pool: unseated_pool,
                ..
            },
        ..
    } = unseated_view.waiting_for.clone()
    else {
        panic!(
            "unseated viewer sees a free-cast window, got {:?}",
            unseated_view.waiting_for
        );
    };
    assert!(unseated_candidates.is_empty());
    assert!(unseated_pool.is_empty());

    // The window functions: cast Bolt at P1, close the re-offer, settle.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("cast Bolt from the window");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, bolt, "the picked spell goes on the stack");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "the window re-offers Shock, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the re-offered window");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 12, "Bolt resolved for 3 after 5 combat");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "Bolt resolves to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "the uncast Shock stays exiled"
    );
    assert_eq!(
        runner.state().objects[&buggy].zone,
        Zone::Hand,
        "the Buggy bounced to P0's hand (rider fired)"
    );
}

/// Build the printed Buggy + Panharmonicon board with the Hideaway slices
/// staged top-first: [Bolt, L0..L2] then [`second_name`, L3..L5] above P0's
/// turn draw. Creation order is fixed so paired histories align object ids.
/// Returns the runner, the Buggy, its crewer, Bolt, the second pick, and the
/// six fills.
fn printed_hideaway_board(
    db: &engine::database::card_db::CardDatabase,
    second_name: &str,
) -> (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    Vec<ObjectId>,
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let second = scenario.add_real_card(P0, second_name, Zone::Library, db);
    let mut lands = Vec::new();
    for i in 0..6 {
        lands.push(
            scenario
                .add_land_to_library_top(P0, &format!("F8 Fill {i}"))
                .id(),
        );
    }
    let buggy = scenario.add_real_card(P0, "Smuggler's Buggy", Zone::Hand, db);
    let crewer = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let p0_draw = scenario.add_land_to_library_top(P0, "F8 P0 Turn Draw").id();
    scenario.add_land_to_library_top(P1, "F8 P1 Turn Draw");
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    scenario.add_artifact_from_oracle(P0, "Panharmonicon", F2_PANHARMONICON);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        let library = &mut runner.state_mut().players[0].library;
        library.clear();
        library.extend([
            bolt, lands[0], lands[1], lands[2], second, lands[3], lands[4], lands[5], p0_draw,
        ]);
    }
    (runner, buggy, crewer, bolt, second, lands)
}

/// Cast the printed Buggy, answer both doubled Hideaway picks in order, crew
/// with `crewer`, and attack unblocked — stopping at the initial cast window.
/// Panics on any other prompt — no silent prompt is ever skipped.
fn drive_printed_hideaway_to_window(
    runner: &mut GameRunner,
    buggy: ObjectId,
    crewer: ObjectId,
    picks: [ObjectId; 2],
) {
    runner.cast(buggy).commit();
    for _ in 0..8 {
        if runner.state().stack.len() == 2 {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while casting the Buggy: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Hideaway triggered twice (Panharmonicon)"
    );

    let mut picks = picks.to_vec();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                let pick = picks.remove(0);
                assert!(
                    cards.contains(&pick),
                    "reach-guard: the Hideaway pick offers the planned card"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("exile the planned card face down");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while hiding cards: {other:?}"),
        }
    }
    assert!(picks.is_empty(), "both Hideaway triggers hid a card");

    to_next_p0_precombat_main(runner);
    for creature_ids in [vec![], vec![crewer]] {
        runner
            .act(GameAction::CrewVehicle {
                vehicle_id: buggy,
                creature_ids,
            })
            .expect("crew Smuggler's Buggy");
    }
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&buggy]
            .card_types
            .core_types
            .contains(&engine::types::card_type::CoreType::Creature),
        "crewed Smuggler's Buggy is a creature"
    );
    run_combat(runner, vec![buggy], vec![]);
    accept_attack_offer(runner, P0, buggy);
}

/// F1 (round 8): CR 406.3 — the printed Hideaway path honors the
/// private-offer rule at the EMPTY re-offer. Paired Panharmonicon-doubled
/// histories hide {Bolt, Shock} (history A) vs {Bolt, Island} (history B)
/// through the real ETB triggers and DigChoice picks. Both cast the common
/// Bolt; the second prompt offers {Shock} vs {} over the same public state
/// yet still opens in both, projects identically to seated opponents and
/// unseated observers, and the authorized player declines it in both before
/// each history settles (Bolt resolves, the remainder stays exiled face down
/// and linked, the Buggy bounces). With the empty-window rule reverted,
/// history B closes instead of re-offering and the projections diverge.
#[test]
fn smugglers_buggy_printed_hideaway_empty_reoffer_projects_identically() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner_a, buggy_a, crewer_a, bolt_a, shock_a, lands_a) =
        printed_hideaway_board(db, "Shock");
    let (mut runner_b, buggy_b, crewer_b, bolt_b, land_b, lands_b) =
        printed_hideaway_board(db, "Island");

    // Setup guards: the first Hideaway looks at Bolt + three fills in both.
    for (runner, bolt, lands, label) in [
        (&runner_a, bolt_a, &lands_a, "history A"),
        (&runner_b, bolt_b, &lands_b, "history B"),
    ] {
        let top_four: Vec<ObjectId> = runner
            .state()
            .library_of(P0)
            .iter()
            .take(4)
            .copied()
            .collect();
        assert_eq!(
            top_four,
            vec![bolt, lands[0], lands[1], lands[2]],
            "{label}: the first Hideaway looks at Bolt + three fills"
        );
    }

    drive_printed_hideaway_to_window(&mut runner_a, buggy_a, crewer_a, [bolt_a, shock_a]);
    drive_printed_hideaway_to_window(&mut runner_b, buggy_b, crewer_b, [bolt_b, land_b]);

    // Both histories hid exactly their staged pairs, face down and lookable.
    for (runner, buggy, pair, label) in [
        (&runner_a, buggy_a, [bolt_a, shock_a], "history A"),
        (&runner_b, buggy_b, [bolt_b, land_b], "history B"),
    ] {
        for hidden in pair {
            assert_eq!(
                runner.state().objects[&hidden].zone,
                Zone::Exile,
                "{label}: the hidden card sits in exile"
            );
            assert!(
                runner.state().objects[&hidden].face_down,
                "{label}: the hidden card sits face down"
            );
            assert!(
                runner.state().exile_links.iter().any(|link| {
                    link.exiled_id == hidden
                        && link.source_id == buggy
                        && matches!(
                            &link.kind,
                            ExileLinkKind::HideawayLookable { lookers, .. }
                                if lookers.contains(&P0)
                        )
                }),
                "{label}: the hidden card is lookable to P0 via the look link"
            );
        }
    }

    // The initial windows open over both hidden cards in both histories:
    // {Bolt, Shock} vs {Bolt} (the Island fails the Cast request).
    for (runner, bolt, extra, label) in [
        (&runner_a, bolt_a, Some(shock_a), "history A"),
        (&runner_b, bolt_b, None, "history B"),
    ] {
        let WaitingFor::CastOffer { player, kind } = runner.state().waiting_for.clone() else {
            panic!(
                "{label}: expected the cast window, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0, "{label}: P0 casts from the window");
        let CastOfferKind::FreeCastWindow {
            candidates,
            member_pool,
            remaining_casts,
            ..
        } = kind
        else {
            panic!("{label}: expected a free-cast window, got {kind:?}");
        };
        let mut expected = vec![bolt];
        if let Some(extra) = extra {
            expected.push(extra);
        }
        assert_eq!(
            candidates.len(),
            expected.len(),
            "{label}: the window offers its castables"
        );
        for id in &expected {
            assert!(
                candidates.contains(id),
                "{label}: the window offers {id:?}, got {candidates:?}"
            );
        }
        assert_eq!(
            member_pool.len(),
            2,
            "{label}: the member pool holds both cards"
        );
        assert_eq!(remaining_casts, None, "{label}: the window is uncapped");
    }

    // The pending initial windows project identically.
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());

    // Both histories cast the common Bolt: the second prompt opens over
    // {Shock} vs {} — the empty side stays open because the Island hides
    // the batch — and still projects identically.
    cast_window_spell_at_p1(&mut runner_a, bolt_a, "history A second prompt");
    cast_window_spell_at_p1(&mut runner_b, bolt_b, "history B second prompt");
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());
    assert_eq!(
        window_candidates_for_viewer(runner_a.state(), P0),
        vec![shock_a],
        "history A offers exactly Shock"
    );
    assert!(
        window_candidates_for_viewer(runner_b.state(), P0).is_empty(),
        "history B offers nothing over the hidden batch"
    );
    let WaitingFor::CastOffer { kind, .. } = runner_b.state().waiting_for.clone() else {
        panic!(
            "history B still holds a window prompt, got {:?}",
            runner_b.state().waiting_for
        );
    };
    let CastOfferKind::FreeCastWindow {
        candidates,
        member_pool,
        ..
    } = kind
    else {
        panic!("history B still holds a free-cast window, got {kind:?}");
    };
    assert!(candidates.is_empty(), "history B offers zero candidates");
    assert!(
        member_pool.contains(&land_b),
        "the hidden Island keeps the batch open, got {member_pool:?}"
    );

    // The authorized player declines the second prompt in both histories.
    for runner in [&mut runner_a, &mut runner_b] {
        runner
            .act(GameAction::FreeCastWindowChoice { selection: None })
            .expect("decline the second offer");
    }

    // Each history settles separately: Bolt resolves publicly in both.
    runner_a.advance_until_stack_empty();
    runner_b.advance_until_stack_empty();
    assert!(
        runner_a.state().stack.is_empty() && runner_b.state().stack.is_empty(),
        "both histories resolve to an empty stack"
    );
    assert_eq!(runner_a.life(P1), 12, "history A: 5 combat + Bolt resolved");
    assert_eq!(runner_b.life(P1), 12, "history B: 5 combat + Bolt resolved");
    for (runner, bolt, label) in [
        (&runner_a, bolt_a, "history A"),
        (&runner_b, bolt_b, "history B"),
    ] {
        assert_eq!(
            runner.state().objects[&bolt].zone,
            Zone::Graveyard,
            "{label}: Bolt resolves to the graveyard"
        );
    }
    for (runner, rest, buggy, label) in [
        (&runner_a, shock_a, buggy_a, "history A"),
        (&runner_b, land_b, buggy_b, "history B"),
    ] {
        assert_eq!(
            runner.state().objects[&rest].zone,
            Zone::Exile,
            "{label}: the uncast remainder stays exiled"
        );
        assert!(
            runner.state().objects[&rest].face_down,
            "{label}: the uncast remainder stays face down"
        );
        assert_eq!(
            live_linked_exile_count(runner.state(), buggy),
            1,
            "{label}: the uncast remainder stays linked"
        );
        assert_eq!(
            runner.state().objects[&buggy].zone,
            Zone::Hand,
            "{label}: the Buggy bounced (a cast happened)"
        );
    }
}

/// N9d (F1): the Spelljacker holds two P1-owned spells (the doubled-ETB
/// product). CR 607.3 reads "the exiled card" as EACH: Attack 1 closes the
/// window with none cast; next turn, Attack 2 casts Divination (target-free)
/// during resolution, then closes the re-offered window while Bolt stays
/// exiled and grantless. (Both-cast is the test below.)
#[test]
fn smirking_spelljacker_window_casts_none_then_one_of_two() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B42: P0 draws once on the turn advance, then twice to Divination; P1
    // draws once on the advance (tolerated, unasserted).
    scenario.add_land_to_library_top(P0, "N9d P0 Draw 3");
    scenario.add_land_to_library_top(P0, "N9d P0 Draw 2");
    scenario.add_land_to_library_top(P0, "N9d P0 Draw 1");
    scenario.add_land_to_library_top(P1, "N9d P1 Draw");
    // P1-owned (faithful to the "spell an opponent controls" ETB surface).
    let divination = scenario.add_real_card(P1, "Divination", Zone::Exile, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Exile, db);
    let jacker = scenario
        .add_creature_from_oracle(P0, "Smirking Spelljacker", 3, 3, SPELLJACKER_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [divination, bolt] {
        link_exiled_card(&mut runner, jacker, card);
    }

    // Setup guard: both live-linked to the Spelljacker.
    assert_eq!(
        live_linked_exile_count(runner.state(), jacker),
        2,
        "Divination + Bolt link to the Spelljacker"
    );
    assert!(
        runner.state().players[0].hand.is_empty(),
        "P0's hand starts empty"
    );

    // Attack 1: the 2-card window opens (the old path grants lingering
    // with no prompt) — close it without casting.
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow {
        candidates,
        remaining_casts,
        ..
    } = kind
    else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates.len(), 2, "window == exactly two cards");
    assert!(
        candidates.contains(&divination) && candidates.contains(&bolt),
        "window == exactly {{Divination, Bolt}}, got {candidates:?}"
    );
    assert_eq!(remaining_casts, None, "the window is uncapped");
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the window without casting");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    for id in [divination, bolt] {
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

    // Attack 2 (next P0 turn): accept, cast Divination — [Divination] on
    // the stack with priority — then close the re-offered window while
    // Bolt stays exiled and grantless (one of two).
    to_next_p0_precombat_main(&mut runner);
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates.len(), 2, "the re-offer still names both cards");
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("cast Divination");
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Stack,
        "Divination is on the stack during resolution"
    );

    // The window re-offers over Bolt alone at once (casts accumulate on the
    // stack while the window stays open) — close it.
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the re-offered window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates, vec![bolt], "the re-offer names only Bolt");
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the re-offered window");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );

    // Post-resolution: Divination drew 2; Bolt stays exiled and grantless.
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Graveyard,
        "the cast Divination resolved"
    );
    assert!(
        runner.state().players[0].hand.len() >= 2,
        "Divination drew two cards"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled (one of two cast)"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "Bolt carries no lingering grant"
    );
}

/// N9d-ii (F1 Closes-when): the doubled-ETB product — two spells exiled with
/// the Spelljacker — may BOTH be cast during one attack-trigger resolution
/// (CR 607.3: "the exiled card" is EACH exiled card). P0 casts Divination
/// then Bolt (targeting P1); both resolve; P1 takes Bolt's 3 (the attack
/// trigger resolves before combat damage, so the jacker's 3 is still
/// pending) and P0 draws 2.
#[test]
fn smirking_spelljacker_window_casts_both_during_one_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B42: P0 draws once on the turn advance, then twice to Divination.
    scenario.add_land_to_library_top(P0, "N9d-ii P0 Draw 3");
    scenario.add_land_to_library_top(P0, "N9d-ii P0 Draw 2");
    scenario.add_land_to_library_top(P0, "N9d-ii P0 Draw 1");
    // P1-owned (faithful to the "spell an opponent controls" ETB surface).
    let divination = scenario.add_real_card(P1, "Divination", Zone::Exile, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Exile, db);
    let jacker = scenario
        .add_creature_from_oracle(P0, "Smirking Spelljacker", 3, 3, SPELLJACKER_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [divination, bolt] {
        link_exiled_card(&mut runner, jacker, card);
    }

    // Setup guard: both live-linked to the Spelljacker.
    assert_eq!(
        live_linked_exile_count(runner.state(), jacker),
        2,
        "Divination + Bolt link to the Spelljacker"
    );

    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates.len(), 2, "window == exactly two cards");

    // First cast: Divination (target-free) — the window re-offers Bolt.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("cast Divination");
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the re-offered window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates, vec![bolt], "the re-offer names only Bolt");

    // Second cast: Bolt targeting P1 — the window exhausts (no re-offer).
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("cast Bolt");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "no third offer: the window exhausted, got {:?}",
        runner.state().waiting_for
    );

    // Post-resolution: both resolved during that one trigger.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Graveyard,
        "Divination resolved"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "Bolt resolved"
    );
    assert!(
        runner.state().players[0].hand.len() >= 2,
        "Divination drew two cards"
    );
    assert_eq!(
        runner.life(P1),
        17,
        "Bolt resolved for 3 (combat damage still pending)"
    );
}

/// F5 (round 3): CR 607.3 — doubled enters triggers produced by real
/// Panharmonicon + printed Smirking Spelljacker feed both exiled cards into
/// the attack window (zero hand-seeded links). Attack 1 closes with none cast;
/// Attack 2 casts one and closes; Attack 3's fresh doubled-ETB board casts both
/// during a single attack-trigger resolution.
#[test]
fn smirking_spelljacker_panharmonicon_etb_casts_none_one_or_both() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let build_doubled_board = || {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // P0 draws on turn advance + up to 2 from Divination.
        for i in 0..4 {
            scenario.add_land_to_library_top(P0, &format!("F5 P0 Draw {i}"));
        }
        scenario.add_land_to_library_top(P1, "F5 P1 Draw 1");
        scenario.add_land_to_library_top(P1, "F5 P1 Draw 2");
        let divination = scenario.add_real_card(P1, "Divination", Zone::Hand, db);
        let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        scenario.add_artifact_from_oracle(P0, "Panharmonicon", F2_PANHARMONICON);
        // Printed Smirking Spelljacker ({4}{U}, Flash, 3/3).
        let jacker = scenario
            .add_creature_to_hand_from_oracle(P0, "Smirking Spelljacker", 3, 3, SPELLJACKER_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Blue],
                generic: 4,
            })
            .id();
        scenario.with_mana_pool(
            P1,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ],
        );
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ],
        );
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

        // Give P1 the active turn so P1 holds priority to cast Divination + Bolt,
        // and P0 flashes in Spelljacker in response.
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        runner.cast(divination).commit();
        // P1 retains priority to cast Bolt? Pass? Wait: Divination is a sorcery,
        // so cast Bolt (instant) while Divination is on the stack!
        runner.cast(bolt).target_player(P0).commit();
        assert_eq!(
            runner.state().stack.len(),
            2,
            "P1 has two spells on the stack"
        );

        // P1 passes priority to P0; P0 flashes in Smirking Spelljacker!
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes priority");
        runner.cast(jacker).commit();
        // Resolve Spelljacker: Panharmonicon puts two ETB triggers on the stack.
        let mut target_picks = vec![divination, bolt];
        for _ in 0..32 {
            match runner.state().waiting_for.clone() {
                WaitingFor::OrderTriggers { .. } => {
                    drain_order_triggers_with_identity(runner.state_mut());
                }
                WaitingFor::TriggerTargetSelection { .. } => {
                    let pick = target_picks.remove(0);
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(pick)),
                        })
                        .expect("target P1 spell on stack");
                }
                WaitingFor::Priority { .. } => {
                    if runner.state().stack.is_empty() {
                        break;
                    }
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                other => panic!("unexpected prompt during doubled Spelljacker ETB: {other:?}"),
            }
        }
        assert!(target_picks.is_empty(), "both ETB triggers picked a target");
        assert_eq!(runner.state().objects[&jacker].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&divination].zone, Zone::Exile);
        assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
        assert_eq!(
            live_linked_exile_count(runner.state(), jacker),
            2,
            "both links were produced by the real doubled ETB trigger"
        );
        (runner, jacker, divination, bolt)
    };

    // Case 1: none, then one.
    let (mut runner, jacker, divination, bolt) = build_doubled_board();
    to_next_p0_precombat_main(&mut runner);
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    let WaitingFor::CastOffer {
        kind: CastOfferKind::FreeCastWindow { candidates, .. },
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected cast window, got {:?}", runner.state().waiting_for);
    };
    assert!(candidates.contains(&divination) && candidates.contains(&bolt));
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("decline both");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&divination].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);

    to_next_p0_precombat_main(&mut runner);
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("cast Divination");
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("decline Bolt");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&divination].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);

    // Case 2: both during one resolution.
    let (mut runner, jacker, divination, bolt) = build_doubled_board();
    to_next_p0_precombat_main(&mut runner);
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("cast Divination");
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("cast Bolt");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&divination].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(
        runner.life(P1),
        17,
        "Bolt resolved for 3 during attack trigger"
    );
}

/// N9e (F1): Queller leaves and the exiled Divination's OWNER (P1) — not
/// Queller's controller — gets the LTB "may", accepts, and casts from the
/// CR 607.3 source-linked window during resolution (P1's hand grows by 2).
#[test]
fn spell_queller_owner_gets_the_offer() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B42: P1 draws twice to Divination (tolerated, unasserted beyond the
    // hand count that proves the owner cast it).
    scenario.add_land_to_library_top(P1, "N9e P1 Draw B");
    scenario.add_land_to_library_top(P1, "N9e P1 Draw A");
    let divination = scenario.add_real_card(P1, "Divination", Zone::Exile, db);
    let queller = scenario
        .add_creature_from_oracle(P0, "Spell Queller", 2, 3, QUELLER_ORACLE)
        .id();
    let griptide = scenario
        .add_spell_to_hand_from_oracle(P0, "Griptide", true, GRIPTIDE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    link_exiled_card(&mut runner, queller, divination);

    // Setup guard: Divination links to the Queller; P1's hand starts empty.
    assert_eq!(
        live_linked_exile_count(runner.state(), queller),
        1,
        "Divination links to the Queller"
    );
    assert!(
        runner.state().players[1].hand.is_empty(),
        "P1's hand starts empty"
    );

    // P0 casts Griptide on the Queller: it leaves, the LTB triggers.
    runner.cast(griptide).target_objects(&[queller]).commit();
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("the LTB trigger never fired");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(queller)],
                    })
                    .expect("target the Queller");
            }
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                // The LTB's offer goes to the OWNER (P1), not P0.
                assert_eq!(player, P1, "the offer goes to the card's owner");
                assert_eq!(source_id, queller, "the offer comes from the Queller");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
                // CR 608.2: the resolving LTB trigger lives in the
                // resolution carrier while it resolves (never in
                // `state.stack`) — the offer opens mid-resolution.
                assert!(
                    runner
                        .state()
                        .resolving_stack_entry
                        .as_ref()
                        .is_some_and(|entry| matches!(
                            &entry.kind,
                            StackEntryKind::TriggeredAbility { .. }
                        ) && entry.source_id == queller),
                    "the still-resolving trigger holds the carrier at the offer"
                );
                break;
            }
            other => panic!("unexpected prompt while driving the LTB: {other:?}"),
        }
    }
    assert!(
        runner.state().objects[&queller].zone != Zone::Battlefield,
        "the Queller left the battlefield"
    );

    // The opened window names P1 (a P0-performer bug prompts P0).
    let WaitingFor::CastOffer { player, kind } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "the window names the owner P1");
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(
        candidates,
        vec![divination],
        "window == exactly {{Divination}}"
    );

    // P1 casts Divination (target-free) from the window: [Divination] on
    // the stack, and the window exhausts (no re-offer).
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("cast Divination");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the cast spell is on the stack");
    assert_eq!(stack[0].id, divination, "the cast spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the cast is a spell on the stack"
    );
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "no re-offer: the window exhausted, got {:?}",
        runner.state().waiting_for
    );

    // Post-resolution: the owner drew 2 (the owner actually cast it).
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.state().players[1].hand.len(), 2, "P1 drew two cards");
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Graveyard,
        "the cast Divination resolved"
    );
}

/// N9e-ii (F1): a doubled Queller LTB exiles two spells with DIFFERENT
/// owners — P0's Bolt and P1's Divination. CR 607.3 reads "the exiled card"
/// as EACH: each owner's "may" opens a window offering ONLY that owner's
/// card, and both cast during the one LTB resolution (P0's Bolt burns P1,
/// P1's Divination draws 2).
#[test]
fn spell_queller_each_owner_casts_only_their_own() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // B42: P1 draws twice to Divination.
    scenario.add_land_to_library_top(P1, "N9e-ii P1 Draw B");
    scenario.add_land_to_library_top(P1, "N9e-ii P1 Draw A");
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let divination = scenario.add_real_card(P1, "Divination", Zone::Exile, db);
    let queller = scenario
        .add_creature_from_oracle(P0, "Spell Queller", 2, 3, QUELLER_ORACLE)
        .id();
    let griptide = scenario
        .add_spell_to_hand_from_oracle(P0, "Griptide", true, GRIPTIDE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [bolt, divination] {
        link_exiled_card(&mut runner, queller, card);
    }

    // Setup guard: both live-linked to the Queller.
    assert_eq!(
        live_linked_exile_count(runner.state(), queller),
        2,
        "Bolt + Divination link to the Queller"
    );

    // P0 casts Griptide on the Queller: it leaves, the LTB triggers, and
    // the per-owner fanout offers each owner only their own card.
    runner.cast(griptide).target_objects(&[queller]).commit();
    let mut saw_p0_window = false;
    let mut saw_p1_window = false;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() && saw_p0_window && saw_p1_window {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            // The cast builder completes Griptide's targeting, so the only
            // target prompt is Bolt's.
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    })
                    .expect("Bolt targets P1");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the owner's may");
                assert!(
                    player == P0 || player == P1,
                    "the may goes to an owner, got {player:?}"
                );
            }
            WaitingFor::CastOffer { player, kind } => {
                let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } =
                    kind
                else {
                    panic!("expected a free-cast window, got {kind:?}");
                };
                // Each owner is offered ONLY their own card.
                if player == P0 {
                    assert_eq!(candidates, vec![bolt], "P0's window == {{Bolt}}");
                    saw_p0_window = true;
                    runner
                        .act(GameAction::FreeCastWindowChoice {
                            selection: Some(bolt),
                        })
                        .expect("P0 casts Bolt");
                } else {
                    assert_eq!(
                        candidates,
                        vec![divination],
                        "P1's window == {{Divination}}"
                    );
                    saw_p1_window = true;
                    runner
                        .act(GameAction::FreeCastWindowChoice {
                            selection: Some(divination),
                        })
                        .expect("P1 casts Divination");
                }
            }
            other => panic!("unexpected prompt while driving the LTB: {other:?}"),
        }
    }
    assert!(saw_p0_window, "P0 was offered their Bolt");
    assert!(saw_p1_window, "P1 was offered their Divination");

    // Post-resolution: Bolt burned P1 and Divination drew P1 two cards.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "Bolt resolved"
    );
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Graveyard,
        "Divination resolved"
    );
    assert_eq!(runner.life(P1), 17, "Bolt burned P1 for 3");
    assert_eq!(runner.state().players[1].hand.len(), 2, "P1 drew two cards");
}

/// Build the N9f/N9g board: Living Lore (1/1 base + the live CDA — the
/// exiled Bolt's MV 1 makes it 1/1, coinciding with base) plus a real Bolt
/// exiled face-up and linked. The pile is seeded directly because the
/// as-enters exile is `Unimplemented` (same gap pattern as Forger's).
///
/// Depends-on: the CDA shape. If the CDA proves broken, the fallback is the
/// V12b inner-trigger drive (direct trigger text, documented there).
fn lore_board_with_exiled_bolt(
    db: &'static engine::database::card_db::CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let lore = scenario
        .add_creature_from_oracle(P0, "Living Lore", 1, 1, LORE_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    link_exiled_card(&mut runner, lore, bolt);
    // Reach-guard (B39): Bolt is linked to Lore before combat.
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .any(|link| link.exiled_id == bolt && link.source_id == lore),
        "Bolt is linked to Lore"
    );
    // CDA-live scaffolding (measured): Lore's CDA reads the seeded link
    // (Bolt MV 1 → 1/1), but the link is pushed after the build-time layer
    // pass, so the stored P/T is a stale 0/0 and SBA kills her on the
    // first pass. Force a full evaluation (the test-reserved path — a
    // plain flush is a no-op on a clean lattice) so the CDA re-reads the
    // link before combat.
    engine::game::layers::evaluate_layers(runner.state_mut());
    (runner, lore, bolt)
}

/// Drive Lore's damage trigger through the sacrifice choice: accept it and
/// return with Lore sacrificed. Panics on any other prompt.
fn accept_lore_sacrifice(runner: &mut GameRunner, lore: ObjectId) {
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("the trigger never reached its sacrifice choice");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(player, P0, "the sacrifice choice goes to Lore's controller");
                assert_eq!(source_id, lore, "the sacrifice choice comes from Lore");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the sacrifice");
                return;
            }
            other => panic!("unexpected prompt while driving Lore: {other:?}"),
        }
    }
    panic!("the trigger never reached its sacrifice choice");
}

/// N9f (F1): Lore hits, the sacrifice is accepted (Lore dies), and the
/// CR 607.3 source-linked window opens directly (the nested "you may cast"
/// carries no second prompt — the window's own decline is that "may").
/// Bolt is cast during resolution. Post-resolution P1 sits at 16 (Lore 1
/// via the live CDA on exiled MV 1 + Bolt 3) and Lore sits in P0's
/// graveyard. The board forces a full layer evaluation after pushing the
/// seed link so the CDA re-reads it (without it the stored P/T is a stale
/// 0/0 and SBA kills her before combat).
#[test]
fn living_lore_sacrifice_offer_casts_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, lore, bolt) = lore_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![lore], vec![]);
    accept_lore_sacrifice(&mut runner, lore);
    assert_eq!(
        runner.state().objects[&lore].zone,
        Zone::Graveyard,
        "Lore was sacrificed"
    );

    // The window opens directly after the sacrifice (no second prompt).
    // CR 608.2: Lore is sacrificed but its trigger still resolves from the
    // carrier — the window opens mid-resolution.
    assert!(
        runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .is_some_and(
                |entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
                    && entry.source_id == lore
            ),
        "the still-resolving trigger holds the carrier at the offer"
    );
    let WaitingFor::CastOffer { player, kind } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the window goes to Lore's controller");
    let engine::types::game_state::CastOfferKind::FreeCastWindow {
        candidates,
        remaining_casts,
        ..
    } = kind
    else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates, vec![bolt], "window == exactly {{Bolt}}");
    assert_eq!(remaining_casts, None, "the window is uncapped");

    // Cast Bolt, target P1: [Bolt] on the stack with priority.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("cast Bolt");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert_pick_on_stack(&runner, lore, bolt);

    // Post-resolution: Bolt dealt 3 after 1 combat; Lore stays dead.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 16, "Bolt resolved for 3 after 1 combat");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "Bolt resolves to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&lore].zone,
        Zone::Graveyard,
        "Lore stays sacrificed"
    );
}

/// N9g (F1): both Lore decline legs cast nothing. Runner A declines the
/// sacrifice (Lore lives, pile intact); Runner B sacrifices but closes the
/// window without casting (Lore dies, Bolt stays exiled and grantless).
#[test]
fn living_lore_decline_legs_cast_nothing() {
    let Some(db) = shared_card_db() else {
        return;
    };

    // Runner A: decline the sacrifice choice.
    let (mut runner, lore, bolt) = lore_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![lore], vec![]);
    // F5: the sacrifice offer must actually open — without this count the
    // runner passes if the trigger never offers at all.
    let mut saw_sacrifice_offer = 0;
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
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0, "the sacrifice is offered to P0");
                saw_sacrifice_offer += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the sacrifice");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens after a sacrifice decline");
            }
            WaitingFor::CastOffer { .. } => {
                panic!("no window opens after a sacrifice decline");
            }
            other => panic!("unexpected prompt while declining Lore: {other:?}"),
        }
    }
    assert_eq!(
        saw_sacrifice_offer, 1,
        "the sacrifice was offered exactly once"
    );
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    assert_eq!(
        runner.state().objects[&lore].zone,
        Zone::Battlefield,
        "Lore survives the declined sacrifice"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "the decline writes no grants"
    );

    // Runner B: accept the sacrifice, close the window without casting.
    let (mut runner, lore, bolt) = lore_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![lore], vec![]);
    accept_lore_sacrifice(&mut runner, lore);
    assert_eq!(
        runner.state().objects[&lore].zone,
        Zone::Graveyard,
        "Lore was sacrificed"
    );
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast window, got {:?}",
            runner.state().waiting_for
        );
    };
    let engine::types::game_state::CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("expected a free-cast window, got {kind:?}");
    };
    assert_eq!(candidates, vec![bolt], "the window opens before the close");
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("close the window without casting");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the close resolves to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the close"
    );
    assert_eq!(
        runner.state().objects[&lore].zone,
        Zone::Graveyard,
        "Lore stays sacrificed"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "the close writes no grants"
    );
}

/// N9h: Allure of the Unknown's full chain resolves its SourceLinked window
/// tail SILENTLY — the new gate never fires. The tail is the uncapped
/// CR 607.3 window with `optional: false` (no upfront "you may" prompt),
/// but the misparsed middle (wrong_zone #13077) moved Bolt to P0's hand, so
/// the linked-exile pile is empty at the tail: the window arm's empty-batch
/// exclusion skips the CastOffer, and the `last_revealed` library fallback
/// applies only to non-window drivers — so no CastOffer, no EffectZoneChoice
/// (neither a Zone::Exile gate pick nor a Zone::Library diversion), and no
/// grant is written.
///
/// Depends-on (pre-existing defects, out of scope): the middle's wrong_zone
/// (#13077; Bolt lands in P0's hand via ChangeZoneAll instead of staying
/// exiled) and the chosen-opponent performer routing (#13078; every prompt
/// names P0, the measured performer, instead of the derived P1). When both
/// land, rewrite this as the migration pin for Allure's window tail: P1
/// prompted, the exiled card offered through the window and cast during
/// resolution.
///
/// Reach-guard: Allure itself reaches the graveyard (the tail is the last
/// link, so the spell completing proves the tail ran), and Bolt sits in P0's
/// hand (the measured wrong_zone — the pile-empty premise the silence rests
/// on).
///
/// No other hand/library zone-count assertions: the middles are
/// defect-tainted.
#[test]
fn allure_of_the_unknown_full_chain_leaves_window_unfired() {
    use engine::types::ability::ChoiceType;

    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let _shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    for i in 0..4 {
        scenario.add_land_to_library_top(P0, &format!("Allure Land {i}"));
    }
    let allure = scenario.add_real_card(P0, "Allure of the Unknown", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup guard: all six top the library (order-free — all are revealed).
    assert_eq!(
        runner.state().library_of(P0).len(),
        6,
        "Bolt + Shock + 4 lands fill the library"
    );

    // F7 / F3 (round 4): reparse the complete printed Oracle text of Allure of
    // the Unknown directly through `phase_parser::parse_oracle_text` (not the
    // committed fixture row) so reverting the parser stamp fails this test even
    // with `a.jsonl:233` untouched. Pre-existing `wrong_zone` and
    // chosen-opponent gaps remain outside this driver-only claim.
    {
        const ALLURE_ORACLE: &str = "Reveal the top six cards of your library. An opponent exiles a nonland card from among them, then you put the rest into your hand. That opponent may cast the exiled card without paying its mana cost.";
        let parsed = engine::parser::parse_oracle_text(
            ALLURE_ORACLE,
            "Allure of the Unknown",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let mut cursor = Some(&parsed.abilities[0]);
        let mut found_tail = None;
        while let Some(def) = cursor {
            if let Effect::CastFromZone {
                target,
                without_paying_mana_cost,
                mode,
                driver,
                ..
            } = def.effect.as_ref()
            {
                found_tail = Some((target.clone(), *without_paying_mana_cost, *mode, *driver));
                break;
            }
            cursor = def.sub_ability.as_deref();
        }
        let (target, without_paying, mode, driver) =
            found_tail.expect("reparsed Allure chain must end with the CastFromZone tail");
        assert_eq!(
            target,
            engine::types::ability::TargetFilter::ExiledBySource,
            "reparsed Allure tail must bind ExiledBySource"
        );
        assert!(
            without_paying,
            "reparsed Allure tail must cast without paying mana cost"
        );
        assert_eq!(mode, engine::types::ability::CardPlayMode::Cast);
        assert_eq!(
            driver,
            engine::types::ability::CastFromZoneDriver::ResolutionWindow {
                bounds: engine::types::ability::ResolutionCastWindow {
                    pool: engine::types::ability::ResolutionCastPool::SourceLinked,
                    ..Default::default()
                },
            },
            "reparsed Allure tail must carry the SourceLinked ResolutionWindow driver"
        );
    }

    // Cast Allure (target-free) and resolve: RevealTop 6 runs automatically.
    runner.cast(allure).commit();
    let mut saw_opponent_choice = false;
    let mut saw_exile_selection = false;
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("Allure never reached its opponent choice");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::NamedChoice {
                player,
                choice_type,
                options,
                ..
            } => {
                // Choose Opponent: P1 is the sole legal option in 2-seat —
                // but the prompt names P0 (measured performer defect).
                assert_eq!(player, P0, "every prompt names P0 (measured)");
                assert_eq!(choice_type, ChoiceType::opponent());
                assert_eq!(options, vec!["1".to_string()], "P1 is the sole option");
                runner
                    .act(GameAction::ChooseOption {
                        choice: "1".to_string(),
                    })
                    .expect("choose P1");
                saw_opponent_choice = true;
                break;
            }
            other => panic!("unexpected prompt while resolving Allure: {other:?}"),
        }
    }
    assert!(saw_opponent_choice, "the opponent choice opened");

    // The exile selection: answered as P0 (measured performer), picking
    // Bolt. (The ChangeZoneAll middle then moves Bolt to P0's hand — the
    // measured wrong_zone, NOT asserted as desired.)
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(player, P0, "every prompt names P0 (measured)");
                assert!(cards.contains(&bolt), "Bolt is exilable, got {cards:?}");
                runner
                    .act(GameAction::SelectCards { cards: vec![bolt] })
                    .expect("exile Bolt");
                saw_exile_selection = true;
                break;
            }
            other => panic!("unexpected prompt at the exile selection: {other:?}"),
        }
    }
    assert!(saw_exile_selection, "the exile selection opened");

    // The tail: drive to an empty stack, forbidding every cast-route prompt
    // (the non-interference contract — the gate never fires for Allure).
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                panic!("no upfront optional: the window tail is optional:false");
            }
            WaitingFor::CastOffer { .. } => {
                panic!("no window opens: the pile is empty at the tail");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens: neither the gate nor the library diversion fires");
            }
            other => panic!("unexpected prompt while driving the tail: {other:?}"),
        }
    }

    // Silence: stack empty + Priority, Allure resolved, Bolt in hand via the
    // measured wrong_zone, and no grant written.
    assert!(
        runner.state().stack.is_empty(),
        "the chain resolves to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the silence"
    );
    assert_eq!(
        runner.state().objects[&allure].zone,
        Zone::Graveyard,
        "reach-guard: Allure resolved, so its tail ran"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Hand,
        "measured wrong_zone: Bolt in hand, so the pile is empty at the tail"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "the silence writes no grants"
    );
}

/// F2 (round 4): CR 607.5 + CR 201.5b — Myr Welder imprints Shell of the Last
/// Kappa and acquires BOTH of Shell's activated abilities as part of the same
/// effect. Shell's acquired exile ability exiles P1's Lightning Bolt targeting
/// P0; on the next turn, Shell's acquired sacrifice+cast ability sacrifices
/// Myr Welder and offers ONLY Bolt (excluding Welder's own unrelated imprint
/// exile, Shell itself), and casts Bolt during resolution.
#[test]
fn myr_welder_imprinted_shell_casts_own_exiled_bolt_and_excludes_imprint() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_land_to_library_top(P0, "F2r4 P0 Draw");
    scenario.add_land_to_library_top(P1, "F2r4 P1 Draw");
    let welder = scenario.add_real_card(P0, "Myr Welder", Zone::Battlefield, db);
    let shell = scenario.add_real_card(P0, "Shell of the Last Kappa", Zone::Graveyard, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    // {R} for P1's Bolt; {3} twice (Turn 1 exile + Turn 2 cast) via three Wastes.
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    for i in 0..3 {
        scenario.add_land_from_oracle(P0, &format!("F2r4 Waste {i}"), "{T}: Add {C}.");
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Imprint Shell of the Last Kappa onto Myr Welder (Welder's printed pair).
    let imprint_idx = runner.state().objects[&welder]
        .abilities
        .iter()
        .position(|def| {
            matches!(
                &*def.effect,
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    ..
                }
            )
        })
        .expect("Myr Welder has its imprint ability");
    runner
        .state_mut()
        .objects
        .get_mut(&welder)
        .unwrap()
        .summoning_sick = false;
    runner
        .act(GameAction::ActivateAbility {
            source_id: welder,
            ability_index: imprint_idx,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate imprint");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(shell)),
            })
            .expect("target Shell in graveyard");
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&shell].zone, Zone::Exile);
    engine::game::layers::evaluate_layers(runner.state_mut());

    let welder_exile_idx = (0..runner.state().objects[&welder].abilities.len())
        .find(|&i| {
            let obj = &runner.state().objects[&welder];
            i != imprint_idx
                && matches!(
                    &*obj.abilities[i].effect,
                    Effect::ChangeZone {
                        destination: Zone::Exile,
                        ..
                    }
                )
        })
        .expect("Myr Welder gained Shell's exile ability");
    let welder_cast_idx = (0..runner.state().objects[&welder].abilities.len())
        .find(|&i| {
            matches!(
                &*runner.state().objects[&welder].abilities[i].effect,
                Effect::CastFromZone { .. }
            )
        })
        .expect("Myr Welder gained Shell's cast ability");

    // Untap Welder, let P1 cast Bolt targeting P0, and exile Bolt with the
    // acquired Shell exile ability.
    runner.state_mut().objects.get_mut(&welder).unwrap().tapped = false;
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(bolt).target_player(P0).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P0");
    runner
        .act(GameAction::ActivateAbility {
            source_id: welder,
            ability_index: welder_exile_idx,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate acquired Shell exile ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay {3}");
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bolt)),
            })
            .expect("target P1's Bolt on stack");
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.source_id == welder
                && link.exiled_id == bolt
                && matches!(link.supplier, Some(ExileSupplier::GrantedFrom { .. }))
        }),
        "Bolt carries GrantedFrom provenance, got {:?}",
        runner.state().exile_links
    );

    // Next P0 main: untaps Welder + Wastes; activate Shell's acquired
    // sacrifice+cast ability. Must offer ONLY Bolt (not Welder's imprint Shell).
    to_next_p0_precombat_main(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: welder,
            ability_index: welder_cast_idx,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate acquired Shell cast ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay {3}");
    }
    let mut saw_offer = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept acquired Shell offer");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    vec![bolt],
                    "acquired Shell cast must offer ONLY Bolt, excluding Welder's imprint"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![bolt] })
                    .expect("pick Bolt");
                saw_offer = true;
                break;
            }
            other => panic!("unexpected prompt activating acquired Shell cast: {other:?}"),
        }
    }
    assert!(saw_offer, "acquired Shell cast offer opened");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1 with Bolt");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&welder].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&shell].zone, Zone::Exile);
    assert_eq!(runner.life(P1), 17, "Bolt resolved for 3 during resolution");
}

/// F2 (round 5): CR 607.5 + CR 201.5b — Grell Philosopher grants itself the
/// activated abilities of an opponent's Shell of the Last Kappa until end of
/// turn. Using the acquired exile ability exiles P1's Bolt targeting P0;
/// untapping with Twiddle and activating the acquired sacrifice+cast ability
/// from the SAME transient grant offers and casts Bolt. A later, separate
/// Grell upkeep grant of the same Shell gets a distinct transient effect id
/// and must NOT offer the first grant's exiled Bolt.
#[test]
fn grell_philosopher_same_grant_casts_bolt_but_separate_grant_excludes_it() {
    let Some(db) = shared_card_db() else {
        return;
    };

    // Helper: set up P0 with Grell Philosopher in hand (ETB targets P1's Shell),
    // Twiddle in hand, and mana; P1 with Shell of the Last Kappa on battlefield
    // and Lightning Bolt in hand. Returns (runner, grell, shell, bolt, twiddle).
    let build_board = |include_twiddle: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for i in 0..3 {
            scenario.add_land_to_library_top(P0, &format!("F2r5 P0 Draw {i}"));
            scenario.add_land_to_library_top(P1, &format!("F2r5 P1 Draw {i}"));
        }
        let grell = scenario.add_real_card(P0, "Grell Philosopher", Zone::Hand, db);
        let shell = scenario.add_real_card(P1, "Shell of the Last Kappa", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        let twiddle =
            include_twiddle.then(|| scenario.add_real_card(P0, "Twiddle", Zone::Hand, db));
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        // Grell {2}{U} + Twiddle {U} (if used) + 6 blue/colorless from Islands/Wastes.
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ],
        );
        for i in 0..7 {
            scenario.add_land_from_oracle(P0, &format!("F2r5 Island {i}"), "{T}: Add {U}.");
        }
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

        // Cast Grell Philosopher; its ETB grants Shell's activated abilities until EOT.
        runner.cast(grell).commit();
        for _ in 0..16 {
            match runner.state().waiting_for.clone() {
                WaitingFor::OrderTriggers { .. } => {
                    drain_order_triggers_with_identity(runner.state_mut());
                }
                WaitingFor::TriggerTargetSelection { .. } => {
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(shell)),
                        })
                        .expect("target P1's Shell");
                }
                WaitingFor::Priority { .. } => {
                    if runner.state().stack.is_empty()
                        && runner.state().objects[&grell].zone == Zone::Battlefield
                    {
                        break;
                    }
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                other => panic!("unexpected prompt casting Grell: {other:?}"),
            }
        }
        runner
            .state_mut()
            .objects
            .get_mut(&grell)
            .unwrap()
            .summoning_sick = false;
        let exile_idx = (0..runner.state().objects[&grell].abilities.len())
            .find(|&i| {
                matches!(
                    &*runner.state().objects[&grell].abilities[i].effect,
                    Effect::ChangeZone {
                        destination: Zone::Exile,
                        ..
                    }
                )
            })
            .expect("Grell gained Shell's exile ability");
        let cast_idx = (0..runner.state().objects[&grell].abilities.len())
            .find(|&i| {
                matches!(
                    &*runner.state().objects[&grell].abilities[i].effect,
                    Effect::CastFromZone { .. }
                )
            })
            .expect("Grell gained Shell's cast ability");

        // P1 casts Bolt targeting P0; Grell exiles Bolt using the acquired Shell ability.
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes to P1");
        runner.cast(bolt).target_player(P0).commit();
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes to P0");
        runner
            .act(GameAction::ActivateAbility {
                source_id: grell,
                ability_index: exile_idx,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Grell's acquired Shell exile ability");
        while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            runner.act(GameAction::PassPriority).expect("pay {3}");
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(bolt)),
                })
                .expect("target P1's Bolt");
        }
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
        assert!(
            runner.state().exile_links.iter().any(|link| {
                link.source_id == grell
                    && link.exiled_id == bolt
                    && matches!(
                        link.supplier,
                        Some(ExileSupplier::GrantedFrom {
                            origin: engine::game::game_object::GrantedExileOrigin::TransientEffect(
                                _
                            ),
                            ..
                        })
                    )
            }),
            "Bolt carries TransientEffect GrantedFrom provenance, got {:?}",
            runner.state().exile_links
        );
        (runner, grell, shell, bolt, twiddle, cast_idx)
    };

    // Case A (same transient grant): untap with Twiddle, sacrifice Grell, offer + cast Bolt.
    let (mut runner, grell, _shell, bolt, twiddle, cast_idx) = build_board(true);
    let twiddle = twiddle.unwrap();
    runner.cast(twiddle).target_object(grell).commit();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Twiddle's may tap or untap");
            }
            WaitingFor::ChooseOneOfBranch {
                branch_descriptions,
                ..
            } => {
                let index = branch_descriptions
                    .iter()
                    .position(|d| d.eq_ignore_ascii_case("untap"))
                    .expect("Twiddle offers untap");
                runner
                    .act(GameAction::ChooseBranch { index })
                    .expect("choose untap");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve Twiddle");
            }
            other => panic!("unexpected prompt resolving Twiddle: {other:?}"),
        }
    }
    assert!(
        !runner.state().objects[&grell].tapped,
        "Twiddle untapped Grell"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: grell,
            ability_index: cast_idx,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Grell's acquired Shell cast ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay {3}");
    }
    let mut saw_offer = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept acquired Shell offer");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert_eq!(cards, vec![bolt], "same transient grant offers Bolt");
                runner
                    .act(GameAction::SelectCards { cards: vec![bolt] })
                    .expect("pick Bolt");
                saw_offer = true;
                break;
            }
            other => panic!("unexpected prompt activating Grell's Shell cast: {other:?}"),
        }
    }
    assert!(saw_offer, "same transient grant opened Bolt cast offer");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1 with Bolt");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&grell].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), 17, "Bolt resolved for 3");

    // Case B (separate transient grant of the same Shell): advance to next P0
    // main so the first grant expired at cleanup and Grell's upkeep trigger
    // installed a second grant with a new transient effect id — must NOT offer Bolt.
    let (mut runner, grell, shell, bolt, _twiddle, _cast_idx) = build_board(false);
    park_for_next_p0_precombat_main(&mut runner);
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(shell)),
                    })
                    .expect("target P1's Shell on upkeep");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("P1 does not attack");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().active_player == P0
                    && runner.state().phase == Phase::PreCombatMain
                    && runner.state().stack.is_empty()
                {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("advance turn");
            }
            other => panic!("unexpected prompt advancing to Grell upkeep grant: {other:?}"),
        }
    }
    let second_cast_idx = (0..runner.state().objects[&grell].abilities.len())
        .find(|&i| {
            matches!(
                &*runner.state().objects[&grell].abilities[i].effect,
                Effect::CastFromZone { .. }
            )
        })
        .expect("Grell gained Shell's cast ability again on upkeep");
    runner
        .act(GameAction::ActivateAbility {
            source_id: grell,
            ability_index: second_cast_idx,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate second transient grant's Shell cast ability");
    while matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay {3}");
    }
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                panic!("separate transient grant must NOT offer the first grant's Bolt");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                panic!(
                    "separate transient grant must NOT offer the first grant's Bolt, got {cards:?}"
                );
            }
            other => panic!("unexpected prompt resolving second grant's cast: {other:?}"),
        }
    }
    assert_eq!(runner.state().objects[&grell].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(runner.state().objects[&bolt].casting_permissions.is_empty());
}

/// Assert two paired histories project identically to unauthorized viewers:
/// the seated opponent's and the unseated observer's `waiting_for`, through
/// both the direct filters and `ClientGameStateRef::wrap`, plus the public
/// face-up surface (life, battlefield, exile membership and concealment,
/// stack depth, cancel affordance). File-local copy of the scarlet shard's
/// helper (B33: no cross-file import); the stack message reflects that
/// window casts are announced publicly mid-lifecycle here.
fn assert_unauthorized_projections_match(a: &GameState, b: &GameState) {
    use engine::game::derived_views::ClientGameStateRef;
    use engine::game::visibility::filter_state_for_unseated_viewer;

    let foe_a = filter_state_for_viewer(a, P1);
    let foe_b = filter_state_for_viewer(b, P1);
    assert_eq!(
        foe_a.waiting_for, foe_b.waiting_for,
        "seated opponents see the same prompt"
    );
    let obs_a = filter_state_for_unseated_viewer(a);
    let obs_b = filter_state_for_unseated_viewer(b);
    assert_eq!(
        obs_a.waiting_for, obs_b.waiting_for,
        "unseated observers see the same prompt"
    );
    let wrap_foe_a = ClientGameStateRef::wrap(a, Some(P1)).state().clone();
    let wrap_foe_b = ClientGameStateRef::wrap(b, Some(P1)).state().clone();
    assert_eq!(
        wrap_foe_a.waiting_for, wrap_foe_b.waiting_for,
        "the seated wire sees the same prompt"
    );
    let wrap_obs_a = ClientGameStateRef::wrap(a, None).state().clone();
    let wrap_obs_b = ClientGameStateRef::wrap(b, None).state().clone();
    assert_eq!(
        wrap_obs_a.waiting_for, wrap_obs_b.waiting_for,
        "the unseated wire sees the same prompt"
    );

    let life_a: Vec<(PlayerId, i32)> = foe_a.players.iter().map(|p| (p.id, p.life)).collect();
    let life_b: Vec<(PlayerId, i32)> = foe_b.players.iter().map(|p| (p.id, p.life)).collect();
    assert_eq!(life_a, life_b, "life totals stay public and equal");
    assert_eq!(
        foe_a.battlefield, foe_b.battlefield,
        "the battlefield stays public and equal"
    );
    assert_eq!(
        foe_a.exile, foe_b.exile,
        "exile membership stays public and equal"
    );
    for id in foe_a.exile.iter() {
        assert_eq!(
            foe_a.objects[id].face_down, foe_b.objects[id].face_down,
            "exile concealment stays public and equal"
        );
    }
    assert_eq!(
        foe_a.stack.len(),
        foe_b.stack.len(),
        "the announced stack stays public and equal"
    );
    assert_eq!(
        foe_a.allows_cancel_cast, obs_a.allows_cancel_cast,
        "the cancel affordance agrees across unauthorized views"
    );
    assert_eq!(
        foe_a.allows_cancel_cast, foe_b.allows_cancel_cast,
        "the cancel affordance stays equal"
    );
}

/// Seed `card` (already in exile) as linked to `source` via a face-down
/// `HideawayLookable` link admitting P0. N9c shape mirroring
/// `HideawayConceal`'s production outcome (face-down flip + look link).
fn link_exiled_card_face_down(runner: &mut GameRunner, source: ObjectId, card: ObjectId) {
    let incarnation = runner.state().objects[&source].incarnation;
    runner
        .state_mut()
        .objects
        .get_mut(&card)
        .expect("the pile card exists")
        .face_down = true;
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: card,
        source_id: source,
        kind: ExileLinkKind::HideawayLookable {
            grant: LookGrant::SourceController,
            lookers: BTreeSet::from([P0]),
            source_incarnation: incarnation,
        },
        supplier: None,
    });
}

/// Build a Buggy board whose three-card pile ({Bolt, Shock, `third`}) sits
/// exiled face down, linked to the Buggy and lookable to P0. Creation order
/// is fixed so paired histories align object ids. The Buggy rides as a 5/5
/// creature (N9a pattern), so no crew step is needed.
fn hidden_buggy_board(
    db: &engine::database::card_db::CardDatabase,
    third: &str,
) -> (GameRunner, ObjectId, [ObjectId; 3]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
    let second = scenario.add_real_card(P0, "Shock", Zone::Exile, db);
    let third = scenario.add_real_card(P0, third, Zone::Exile, db);
    let buggy = scenario
        .add_creature_from_oracle(P0, "Smuggler's Buggy", 5, 5, BUGGY_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for card in [bolt, second, third] {
        link_exiled_card_face_down(&mut runner, buggy, card);
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), buggy),
        3,
        "the three pile cards link to the Buggy"
    );
    (runner, buggy, [bolt, second, third])
}

/// Drive the Buggy's damage trigger from wherever `run_combat` left it to
/// the `OptionalEffectChoice` WITHOUT deciding it, so paired histories can
/// snapshot the pending offer. Panics on any other prompt — no silent
/// prompt is ever skipped.
fn drive_to_buggy_offer(runner: &mut GameRunner, player: PlayerId, buggy: ObjectId) {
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
                assert_eq!(source_id, buggy, "the offer comes from the Buggy");
                return;
            }
            other => panic!("unexpected prompt while driving the Buggy: {other:?}"),
        }
    }
    panic!("the trigger never reached its cast offer");
}

/// Cast `card` from the current window at P1 through the public actions
/// (V9 pattern). Panics unless the window re-offers afterwards — `label`
/// names the history and re-offer number for the failure message.
fn cast_window_spell_at_p1(runner: &mut GameRunner, card: ObjectId, label: &str) {
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(card),
        })
        .expect("cast the window spell");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "{label}: the window spell needs a target, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == card),
        "{label}: the cast spell sits on the stack"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { .. },
                ..
            }
        ),
        "{label}: the window re-offers, got {:?}",
        runner.state().waiting_for
    );
}

/// The current free-cast window's candidates from `viewer`'s filtered view.
/// Panics unless a window prompt is current.
fn window_candidates_for_viewer(state: &GameState, viewer: PlayerId) -> Vec<ObjectId> {
    let view = filter_state_for_viewer(state, viewer);
    let WaitingFor::CastOffer { kind, .. } = view.waiting_for.clone() else {
        panic!(
            "a window prompt is current for the viewer, got {:?}",
            view.waiting_for
        );
    };
    let CastOfferKind::FreeCastWindow { candidates, .. } = kind else {
        panic!("the prompt is a free-cast window, got {kind:?}");
    };
    candidates
}

/// F1 (round 7): CR 406.3 — the private-offer rule holds across the FULL
/// cast-offer lifecycle: the optional offer, the initial window, AND every
/// re-offer. History A hides {Bolt, Shock, Shock} (one castable card remains
/// at re-offer 2); history B hides {Bolt, Shock, Island} (zero castable
/// remain — the Island fails the Cast request but stays in the batch). Both
/// histories accept the optional, then cast Bolt, then Shock; at every
/// prompt along the way, seated opponents and unseated observers project
/// identically through both the direct filters and
/// `ClientGameStateRef::wrap`, while the chooser keeps full legal options.
/// History B's re-offer 2 opens with zero candidates over the hidden batch
/// (at REVIEWED_HEAD the window closed instead, disclosing that no castable
/// card remained). Afterwards history A casts its last Shock and the window
/// closes — nothing hidden remains, so no empty prompt opens
/// (anti-overcorrection pin) — while history B's decline closes cleanly
/// with the Island still exiled, face down, and linked.
#[test]
fn smugglers_buggy_hidden_batch_full_lifecycle_projects_identically() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner_a, buggy_a, [bolt_a, shock_a0, shock_a1]) = hidden_buggy_board(db, "Shock");
    let (mut runner_b, buggy_b, [bolt_b, shock_b, island_b]) = hidden_buggy_board(db, "Island");

    // Setup guards: both piles sit exiled face down.
    for (runner, pile) in [
        (&runner_a, [bolt_a, shock_a0, shock_a1]),
        (&runner_b, [bolt_b, shock_b, island_b]),
    ] {
        for id in pile {
            assert_eq!(
                runner.state().objects[&id].zone,
                Zone::Exile,
                "the pile card sits in exile"
            );
            assert!(
                runner.state().objects[&id].face_down,
                "the pile card sits face down"
            );
        }
    }

    run_combat(&mut runner_a, vec![buggy_a], vec![]);
    run_combat(&mut runner_b, vec![buggy_b], vec![]);
    drive_to_buggy_offer(&mut runner_a, P0, buggy_a);
    drive_to_buggy_offer(&mut runner_b, P0, buggy_b);

    // The pending optional offers project identically.
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());

    // Accept both optionals: the initial windows open in both histories.
    for runner in [&mut runner_a, &mut runner_b] {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept the cast");
    }
    for (runner, label) in [(&runner_a, "history A"), (&runner_b, "history B")] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::CastOffer {
                    kind: CastOfferKind::FreeCastWindow { .. },
                    ..
                }
            ),
            "{label}: the initial window opens, got {:?}",
            runner.state().waiting_for
        );
    }

    // The hidden batch member is retained even though no face admits it.
    for (runner, pool) in [
        (&runner_a, vec![bolt_a, shock_a0, shock_a1]),
        (&runner_b, vec![bolt_b, shock_b, island_b]),
    ] {
        let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
            panic!("the initial window is current");
        };
        let CastOfferKind::FreeCastWindow { member_pool, .. } = kind else {
            panic!("the prompt is a free-cast window");
        };
        assert_eq!(member_pool.len(), 3, "the batch retains all three");
        for id in pool {
            assert!(
                member_pool.contains(&id),
                "the batch retains {id:?}, got {member_pool:?}"
            );
        }
    }

    // Initial offer: identical unauthorized projections; the chooser keeps
    // {Bolt, Shock, Shock} vs {Bolt, Shock}.
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());
    assert_eq!(
        window_candidates_for_viewer(runner_a.state(), P0).len(),
        3,
        "history A offers all three pile cards"
    );
    for id in [bolt_a, shock_a0, shock_a1] {
        assert!(
            window_candidates_for_viewer(runner_a.state(), P0).contains(&id),
            "history A offers {id:?}"
        );
    }
    assert_eq!(
        window_candidates_for_viewer(runner_b.state(), P0).len(),
        2,
        "history B offers Bolt + Shock, not the Island"
    );
    for id in [bolt_b, shock_b] {
        assert!(
            window_candidates_for_viewer(runner_b.state(), P0).contains(&id),
            "history B offers {id:?}"
        );
    }

    // Both histories cast Bolt: re-offer 1 opens over {Shock, Shock} vs
    // {Shock} and projects identically.
    cast_window_spell_at_p1(&mut runner_a, bolt_a, "history A re-offer 1");
    cast_window_spell_at_p1(&mut runner_b, bolt_b, "history B re-offer 1");
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());
    for (runner, pool) in [
        (&runner_a, vec![shock_a0, shock_a1]),
        (&runner_b, vec![shock_b]),
    ] {
        let got = window_candidates_for_viewer(runner.state(), P0);
        assert_eq!(got.len(), pool.len(), "the re-offer keeps the remainder");
        for id in pool {
            assert!(got.contains(&id), "the re-offer keeps {id:?}");
        }
    }

    // Both histories cast Shock: re-offer 2 opens over {Shock} vs {} — the
    // empty side stays open because the Island hides the batch — and still
    // projects identically.
    cast_window_spell_at_p1(&mut runner_a, shock_a0, "history A re-offer 2");
    cast_window_spell_at_p1(&mut runner_b, shock_b, "history B re-offer 2");
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());
    assert_eq!(
        window_candidates_for_viewer(runner_a.state(), P0),
        vec![shock_a1],
        "history A offers exactly its last Shock"
    );
    assert!(
        window_candidates_for_viewer(runner_b.state(), P0).is_empty(),
        "history B offers nothing over the hidden batch"
    );
    let WaitingFor::CastOffer { kind, .. } = runner_b.state().waiting_for.clone() else {
        panic!("history B still holds a window prompt");
    };
    let CastOfferKind::FreeCastWindow {
        candidates,
        member_pool,
        ..
    } = kind
    else {
        panic!("history B still holds a free-cast window");
    };
    assert!(candidates.is_empty(), "history B offers zero candidates");
    assert!(
        member_pool.contains(&island_b),
        "the hidden Island keeps the batch open, got {member_pool:?}"
    );

    // History A casts its last Shock: every batch member sits on the stack,
    // so nothing hidden remains and the window closes with no empty prompt.
    runner_a
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(shock_a1),
        })
        .expect("cast the last Shock");
    runner_a
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert_eq!(
        runner_a.state().stack.len(),
        3,
        "all three pile spells sit on the stack"
    );
    assert!(
        matches!(runner_a.state().waiting_for, WaitingFor::Priority { .. }),
        "the window closes over the fully public batch, got {:?}",
        runner_a.state().waiting_for
    );

    // History B declines the empty re-offer: the window closes cleanly.
    runner_b
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("decline the empty re-offer");
    assert!(
        matches!(runner_b.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the decline, got {:?}",
        runner_b.state().waiting_for
    );
    assert_eq!(
        runner_b.state().stack.len(),
        2,
        "Bolt + Shock sit on the stack"
    );

    // Each history settles separately: the announced casts resolve publicly.
    runner_a.advance_until_stack_empty();
    runner_b.advance_until_stack_empty();
    assert!(
        runner_a.state().stack.is_empty() && runner_b.state().stack.is_empty(),
        "both histories resolve to an empty stack"
    );
    assert_eq!(
        runner_a.life(P1),
        8,
        "5 combat + Bolt + Shock + Shock resolved"
    );
    assert_eq!(runner_b.life(P1), 10, "5 combat + Bolt + Shock resolved");
    assert_eq!(
        runner_a.state().objects[&buggy_a].zone,
        Zone::Hand,
        "history A's Buggy bounced (a cast happened)"
    );
    assert_eq!(
        runner_b.state().objects[&buggy_b].zone,
        Zone::Hand,
        "history B's Buggy bounced (a cast happened)"
    );
    for id in [bolt_a, shock_a0, shock_a1, bolt_b, shock_b] {
        let runner = if [bolt_a, shock_a0, shock_a1].contains(&id) {
            &runner_a
        } else {
            &runner_b
        };
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Graveyard,
            "the cast spell resolves to the graveyard"
        );
    }
    assert_eq!(
        runner_b.state().objects[&island_b].zone,
        Zone::Exile,
        "the uncastable Island stays exiled"
    );
    assert!(
        runner_b.state().objects[&island_b].face_down,
        "the uncastable Island stays face down"
    );
    assert_eq!(
        live_linked_exile_count(runner_b.state(), buggy_b),
        1,
        "the uncastable Island stays linked"
    );
}

/// F1 (round 9): CR 406.3 + CR 601.2 — one offer decision governs the entry
/// open, the resume re-offer, AND the success re-offer over the same hidden
/// batch. The {Bolt, Shock, Island} pile opens at entry; choosing Bolt then
/// cancelling at target selection resumes the SAME window (the resume
/// re-offer re-opens with Bolt still offered — the one path with no
/// hidden-batch pin before this round); casting Bolt then Shock re-opens the
/// success re-offer with zero candidates over the hidden Island; declining
/// closes with the Island still exiled, face down, and linked.
#[test]
fn smugglers_buggy_hidden_batch_cancel_resume_reopens_one_decision() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, buggy, [bolt, shock, island]) = hidden_buggy_board(db, "Island");
    run_combat(&mut runner, vec![buggy], vec![]);
    drive_to_buggy_offer(&mut runner, P0, buggy);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the cast");

    // Entry: the window opens over {Bolt, Shock}; the Island hides in the batch.
    let got = window_candidates_for_viewer(runner.state(), P0);
    assert_eq!(got.len(), 2, "entry offers Bolt + Shock");
    for id in [bolt, shock] {
        assert!(got.contains(&id), "entry offers {id:?}");
    }

    // Resume: choose Bolt, cancel at target selection — the resume re-offer
    // re-opens the same window instead of closing it.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(bolt),
        })
        .expect("choose Bolt");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "Bolt needs a target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the Bolt cast");
    let got = window_candidates_for_viewer(runner.state(), P0);
    assert_eq!(got.len(), 2, "the resume re-offer keeps Bolt + Shock");
    for id in [bolt, shock] {
        assert!(got.contains(&id), "the resume re-offer keeps {id:?}");
    }
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "the cancelled Bolt returns to exile"
    );

    // Success: cast Bolt, cast Shock — the success re-offer opens with zero
    // candidates over the hidden Island.
    cast_window_spell_at_p1(&mut runner, bolt, "re-offer 1");
    cast_window_spell_at_p1(&mut runner, shock, "re-offer 2");
    assert!(
        window_candidates_for_viewer(runner.state(), P0).is_empty(),
        "the success re-offer holds zero candidates over the hidden batch"
    );
    let WaitingFor::CastOffer { kind, .. } = runner.state().waiting_for.clone() else {
        panic!("a window prompt is still current");
    };
    let CastOfferKind::FreeCastWindow { member_pool, .. } = kind else {
        panic!("the prompt is a free-cast window");
    };
    assert!(
        member_pool.contains(&island),
        "the hidden Island keeps the batch open, got {member_pool:?}"
    );

    // Decline closes; the pile settles with the Island still hidden.
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("decline the empty re-offer");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the decline, got {:?}",
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 10, "5 combat + Bolt + Shock resolved");
    assert_eq!(
        runner.state().objects[&buggy].zone,
        Zone::Hand,
        "the Buggy bounced (a cast happened)"
    );
    assert_eq!(
        runner.state().objects[&island].zone,
        Zone::Exile,
        "the uncastable Island stays exiled"
    );
    assert!(
        runner.state().objects[&island].face_down,
        "the uncastable Island stays face down"
    );
    assert_eq!(
        live_linked_exile_count(runner.state(), buggy),
        1,
        "the uncastable Island stays linked"
    );
}
