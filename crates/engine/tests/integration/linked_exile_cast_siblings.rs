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
//!      from the graveyard (production: 5 exiled with CastCost links);
//!      V12b drives the granted trigger's inner text directly against a
//!      CastCost-linked pile and picks Sol Ring during resolution.
//! (V13) Shell of the Last Kappa: the exile ability exiles a Bolt that
//!      targets P0; next turn the sacrifice ability offers it from the
//!      sacrifice-LKI pool and it is cast during resolution.
//! (N9a-c) Smuggler's Buggy: accept+pick casts and bounces; decline casts
//!      nothing and stays; a hidden land opens no offer at all.
//! (N9d) Smirking Spelljacker: a 2-card pile offers with decline, then a
//!      later attack picks 1 of the 2.
//! (N9e) Spell Queller: the exiled card's OWNER (P1) gets the LTB offer.
//! (N9f-g) Living Lore: sacrifice, then offer, then pick — plus both
//!      decline legs.
//! (N9h) Allure of the Unknown: the full chain diverts to the library
//!      route (Zone::Library pick) — the new gate never fires.

use std::collections::BTreeSet;

use engine::ai_support::candidate_actions_exact;
use engine::game::casting::spell_objects_available_to_cast;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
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

/// V12a: Skyway Robber escapes from the graveyard (Uro
/// `issue_3281_uro_escape` pattern): 5 synthetic fodder exiled with CastCost
/// links keyed to Skyway, Skyway on the battlefield. The fodder is synthetic
/// (exiled as cost, identity never read — B37). Escape production ONLY — the
/// granted trigger leg is the V12b half of the test below (direct inner
/// text, since the escapes-with wrapper is
/// `Unimplemented{effect_structure}`).
#[test]
fn skyway_robber_escapes_with_five_exiled_and_links() {
    use engine::types::game_state::PayCostKind;
    use engine::types::zones::ExileCostSourceZone;

    let Some(db) = shared_card_db() else {
        return;
    };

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
    let cast_cost_links = runner
        .state()
        .exile_links
        .iter()
        .filter(|link| {
            link.source_id == skyway
                && link.kind == ExileLinkKind::CastCost
                && fodder.contains(&link.exiled_id)
        })
        .count();
    assert_eq!(
        cast_cost_links, 5,
        "all five fodder carry CastCost links keyed to Skyway"
    );
}

/// V12a + V12b: Skyway Robber, split in two because the escapes-with wrapper
/// is `Unimplemented{effect_structure}` per card-data, so the escaped bird's
/// granted trigger never fires and the trigger leg drives the inner text
/// directly (documented here, not hidden).
///
/// V12a (escape production, Uro pattern): Skyway escapes from the graveyard —
/// 5 fodder exiled with CastCost links keyed to Skyway, Skyway on the
/// battlefield. The fodder is synthetic (exiled as cost, identity never
/// read — B37).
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
    let cast_cost_links = runner
        .state()
        .exile_links
        .iter()
        .filter(|link| {
            link.source_id == skyway
                && link.kind == ExileLinkKind::CastCost
                && fodder.contains(&link.exiled_id)
        })
        .count();
    assert_eq!(
        cast_cost_links, 5,
        "all five fodder carry CastCost links keyed to Skyway"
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

/// N9a: the Buggy hits, the offer OPENS with decline, Bolt is picked and
/// cast during resolution — then the Buggy bounces to hand (the if-you-do
/// rider). Post-resolution P1 sits at 12 (Buggy 5 + Bolt 3).
#[test]
fn smugglers_buggy_accept_pick_casts_and_bounces() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, buggy, bolt) = buggy_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![buggy], vec![]);
    accept_attack_offer(&mut runner, P0, buggy);

    // The offer opens with decline (the old auto-cast opens no prompt).
    let WaitingFor::EffectZoneChoice {
        cards,
        min_count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "offer == exactly {{Bolt}}");
    assert_eq!(min_count, 0, "the pick is skippable");
    assert!(up_to, "the pick is up-to");

    // Pick Bolt, target P1: [Bolt] on the stack with priority.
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

/// N9b: declining the Buggy's offer casts nothing and does NOT bounce —
/// the rider is gated on the cast. Same board as N9a.
#[test]
fn smugglers_buggy_decline_casts_nothing_and_stays() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let (mut runner, buggy, bolt) = buggy_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![buggy], vec![]);
    accept_attack_offer(&mut runner, P0, buggy);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "the offer opens before the decline");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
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

/// N9c: the Buggy hides a land face down with a look link admitting P0. No
/// prompt opens at all — neither the optional nor the pick — because the
/// land fails the Cast request (probe suppression), not because P0 can't
/// see it: the reach-guard asserts the look link admits P0 structurally.
///
/// Seeding mirrors `HideawayConceal`'s production outcome (face-down flip +
/// look link) in the single-push form, since the upgrade path is
/// `pub(crate)`-only.
#[test]
fn smugglers_buggy_hidden_land_opens_no_offer() {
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
                panic!("no offer opens for a hidden land");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens for a hidden land");
            }
            other => panic!("unexpected prompt for a hidden land: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current"
    );
    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Exile,
        "the land stays exiled"
    );
    assert_eq!(
        runner.state().objects[&buggy].zone,
        Zone::Battlefield,
        "the Buggy stays on the battlefield"
    );
}

/// N9d: the Spelljacker holds two P1-owned spells. Attack 1 offers both
/// with decline — and the decline casts nothing; next turn, Attack 2 picks
/// Divination (target-free) and casts it during resolution while Bolt stays
/// exiled and grantless (pick-1, not both).
#[test]
fn smirking_spelljacker_offer_decline_then_pick_one_of_two() {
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

    // Attack 1: the 2-card offer opens (the old path grants lingering with
    // no prompt) — decline it.
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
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
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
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

    // Attack 2 (next P0 turn): accept, pick Divination — [Divination] on
    // the stack with priority, Bolt still exiled and grantless.
    to_next_p0_precombat_main(&mut runner);
    run_combat(&mut runner, vec![jacker], vec![]);
    accept_attack_offer(&mut runner, P0, jacker);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "the re-offer still names both cards");
    runner
        .act(GameAction::SelectCards {
            cards: vec![divination],
        })
        .expect("pick Divination");
    assert_pick_on_stack(&runner, jacker, divination);

    // Post-resolution: Divination drew 2; Bolt stays exiled and grantless.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Graveyard,
        "the picked Divination resolved"
    );
    assert!(
        runner.state().players[0].hand.len() >= 2,
        "Divination drew two cards"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "Bolt stays exiled (pick-1, not both)"
    );
    assert!(
        runner.state().objects[&bolt].casting_permissions.is_empty(),
        "Bolt carries no lingering grant"
    );
}

/// N9e: Queller leaves and the exiled Divination's OWNER (P1) — not
/// Queller's controller — gets the LTB offer, picks it, and casts it
/// during resolution (P1's hand grows by 2).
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

    // The opened offer names P1 (a P0-performer bug prompts P0).
    let WaitingFor::EffectZoneChoice { player, cards, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "the offer names the owner P1");
    assert_eq!(cards, vec![divination], "offer == exactly {{Divination}}");

    // P1 picks Divination (target-free): [Divination] on the stack with
    // priority.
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
        "the picked Divination resolved"
    );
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

/// N9f: Lore hits, the sacrifice is accepted (Lore dies), the cast offer
/// OPENS with decline, Bolt is picked and cast during resolution.
/// Post-resolution P1 sits at 16 (Lore 1 via the live CDA on exiled MV 1 +
/// Bolt 3) and Lore sits in P0's graveyard. The board forces a full
/// layer evaluation after pushing the seed link so the CDA re-reads it
/// (without it the stored P/T is a stale 0/0 and SBA kills her before
/// combat).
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

    // The cast choice follows the sacrifice: accept it.
    let WaitingFor::OptionalEffectChoice {
        player, source_id, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the cast choice goes to Lore's controller");
    assert_eq!(source_id, lore, "the cast choice comes from Lore");
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the cast");
    // CR 608.2: Lore is sacrificed but its trigger still resolves from the
    // carrier — the offer opens mid-resolution.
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

    // The offer opens with decline (the old auto-cast opens no prompt).
    let WaitingFor::EffectZoneChoice {
        cards,
        min_count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "offer == exactly {{Bolt}}");
    assert_eq!(min_count, 0, "the pick is skippable");
    assert!(up_to, "the pick is up-to");

    // Pick Bolt, target P1: [Bolt] on the stack with priority.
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

/// N9g: both Lore decline legs cast nothing. Runner A declines the
/// sacrifice (Lore lives, pile intact); Runner B sacrifices but declines
/// the cast pick (Lore dies, Bolt stays exiled and grantless).
#[test]
fn living_lore_decline_legs_cast_nothing() {
    let Some(db) = shared_card_db() else {
        return;
    };

    // Runner A: decline the sacrifice choice.
    let (mut runner, lore, bolt) = lore_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![lore], vec![]);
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
                    .expect("decline the sacrifice");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens after a sacrifice decline");
            }
            other => panic!("unexpected prompt while declining Lore: {other:?}"),
        }
    }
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

    // Runner B: accept the sacrifice, decline the cast pick.
    let (mut runner, lore, bolt) = lore_board_with_exiled_bolt(db);
    run_combat(&mut runner, vec![lore], vec![]);
    accept_lore_sacrifice(&mut runner, lore);
    assert_eq!(
        runner.state().objects[&lore].zone,
        Zone::Graveyard,
        "Lore was sacrificed"
    );
    let WaitingFor::OptionalEffectChoice { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast choice, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the cast");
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
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the empty pick"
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
        "the empty pick writes no grants"
    );
}

/// N9h: Allure of the Unknown's full chain diverts to the library route —
/// the new gate never fires. The tail's post-accept pick names
/// Zone::Library (a Zone::Exile pick would mean the gate fired; no pick at
/// all would mean the tail never ran), offering exactly {Shock}.
///
/// Depends-on (pre-existing defects, out of scope): the middle's wrong_zone
/// (#13077; Bolt lands in P0's hand via ChangeZoneAll instead of staying
/// exiled) and the chosen-opponent performer routing (#13078; every prompt
/// names P0, the measured performer, instead of the derived P1). When both
/// land, rewrite this as a derived migration pin: P1 prompted, the exiled
/// card cast
/// during resolution. N9f is the migration pin for this exact stamp (bare
/// free Cast DuringResolution) — Allure's tail is the identical stamp,
/// unreachable only because of the misparsed middle.
///
/// No hand/library zone-count assertions: the middles are defect-tainted.
#[test]
fn allure_of_the_unknown_full_chain_diverts_to_library_route() {
    use engine::types::ability::ChoiceType;

    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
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

    // Accept the tail's optional (reach-guard: proves the tail RAN).
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    panic!("Allure never reached its tail");
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0, "every prompt names P0 (measured)");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the tail");
                break;
            }
            other => panic!("unexpected prompt while driving the tail: {other:?}"),
        }
    }

    // The post-accept pick names Zone::Library (1128 diversion — a
    // Zone::Exile pick would mean the new gate fired) offering exactly
    // {Shock} (lands excluded by `compute_hand_pick_eligible`).
    let WaitingFor::EffectZoneChoice {
        player,
        zone,
        cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the tail pick, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "every prompt names P0 (measured)");
    assert_eq!(zone, Zone::Library, "the tail pick diverts to the library");
    assert_eq!(cards, vec![shock], "the tail pick offers exactly {{Shock}}");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the tail pick");

    // Decline: stack empty + Priority. No zone-count assertions.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the decline"
    );
}
