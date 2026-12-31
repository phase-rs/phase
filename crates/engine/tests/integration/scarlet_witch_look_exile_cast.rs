//! Scarlet Witch, Chaotic Avenger: "Whenever Scarlet Witch deals combat damage
//! to a player, look at the top two cards of your library, then exile them
//! face down. Then you may cast a Hero or noncreature spell from among cards
//! exiled with Scarlet Witch without paying its mana cost."
//!
//! CR 406.3 + CR 608.2g: the look-then-exile-then-cast chain. The look latches
//! so the controller keeps examining the face-down exiles; the cast tail
//! offers exactly one card from the source's LIVE pile as the trigger
//! resolves, and the picked spell lands on the stack while the trigger
//! still resolves (from the carrier). Rows:
//!
//! (V1) First hit, accept: the offer is exactly {Bolt, Shock} with the
//!      exactly-one tail (count 1, up_to); picking Bolt puts [Bolt] on
//!      the stack with priority; post-resolution P1 is at 14 and Shock
//!      sits grantless in exile — no lingering permission is written.
//! (V2) Sorcery leg: Divination + Bolt top the library; picking the
//!      sorcery puts [Divination] on the stack with priority and P0's
//!      hand grows by 2 (R120).
//! (V3) Two hits, cross-resolution pile: hit 1 exiles Bolt + Shock and casts
//!      Shock; hit 2 exiles two lands and offers exactly {Bolt}; declining
//!      leaves the pile intact.
//! (V4) Control change: P1's hit offers exactly P1's exiles (P0's stay
//!      P1-blind); the mirror re-offers exactly P0's exiles (P1's stay
//!      P0-blind) and exiles nothing new from P0's empty library.
//! (V5) Two Scarlets: each trigger's offer is scoped to its own source's
//!      pile (R26/R93).
//! (V6) Declines and the empty library: an empty pick, an optional decline,
//!      and a hit with an empty library all cast nothing.
//! (V10) Optionals through the pick: a free X spell casts with X=0 (Blaze),
//!      and kicker stays payable through the pick (Into the Roil).
//! (F2) The cast prompt hides face-down eligibility from opponents: P1's
//!      filtered `waiting_for` shows neither which face-down cards are
//!      eligible nor how many; the controller's view stays intact.
//! (F1) The "Hero or noncreature" filter judges the prospective spell: a
//!      face-down Bears is excluded while Bolt stays selectable.
//! (F1r6) Hidden-pool indistinguishability: zero-castable and one-castable
//!      face-down piles project identically to seated opponents and
//!      unseated observers across both the optional offer and the
//!      cast-selection prompt, while the chooser keeps full legal options.
//!
//! All Scarlets here are non-legendary stand-ins (no `.as_legendary()` —
//! B40): V5 fields two copies, so the legend rule must never engage.

use engine::game::casting::spell_objects_available_to_cast;
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::{drain_order_triggers_with_identity, process_triggers};
use engine::game::visibility::filter_state_for_viewer;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::run_combat;
use crate::support::shared_card_db;

const SCARLET_ORACLE: &str = "Flying\nWhenever Scarlet Witch deals combat damage to a player, look at the top two cards of your library, then exile them face down. Then you may cast a Hero or noncreature spell from among cards exiled with Scarlet Witch without paying its mana cost.";

/// Re-seat `ids` (top-first) above everything else in `player`'s library.
///
/// `add_real_card` appends to the library bottom while the `_top` land pushes
/// prepend, so a stack with real spells above stocked lands needs one setup
/// re-seat. Setup scaffolding only: every caller asserts the re-seated order
/// through a setup guard before attacking.
fn reseat_library_top(runner: &mut GameRunner, player: PlayerId, ids: &[ObjectId]) {
    for id in ids {
        runner.state_mut().players[player.0 as usize]
            .library
            .retain(|kept| kept != id);
    }
    for id in ids.iter().rev() {
        runner.state_mut().players[player.0 as usize]
            .library
            .push_front(*id);
    }
}

/// CR 607.1c: the pile's live membership — links the source still holds whose
/// card is still in exile. A cast-away link (Shock resolving to the graveyard)
/// reads stale here, exactly as the offer pool reads it.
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

/// Move `id` to `to` through the production zone-change pipeline (the request an
/// effect builds), collect triggers off its events, and keep the events.
/// File-local copy of the `aura_explicit_host_entry_legality` helper (B33: no
/// cross-file import); V4 stages Control Magic through it.
fn move_and_trigger(runner: &mut GameRunner, id: ObjectId, to: Zone, events: &mut Vec<GameEvent>) {
    let mut moved = Vec::new();
    assert!(
        !move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::effect(id, to, id),
            &mut moved
        ),
        "the setup move must terminate"
    );
    assert_eq!(runner.state().objects[&id].zone, to, "the setup move lands");
    process_triggers(runner.state_mut(), &moved);
    events.extend(moved);
}

/// Drive Scarlet's trigger from wherever `run_combat` left it to the cast
/// offer: order triggers, pass priority through the exile + conceal steps,
/// accept the `OptionalEffectChoice`, and return with the `EffectZoneChoice`
/// current. Panics on any other prompt — no silent prompt is ever skipped.
fn accept_scarlet_offer(runner: &mut GameRunner, player: PlayerId, scarlet: ObjectId) {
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
                assert_eq!(source_id, scarlet, "the offer comes from Scarlet Witch");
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
                        ) && entry.source_id == scarlet),
                    "the still-resolving trigger holds the carrier at the offer"
                );
                return;
            }
            other => panic!("unexpected prompt while driving Scarlet's trigger: {other:?}"),
        }
    }
    panic!("the trigger never reached its cast offer");
}

/// Drive Scarlet's trigger to the cast offer and decline it. Returns with the
/// trigger resolved and priority current.
fn decline_scarlet_offer(runner: &mut GameRunner, player: PlayerId, scarlet: ObjectId) {
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice {
                player: offer_player,
                source_id,
                ..
            } => {
                assert_eq!(offer_player, player, "the offer goes to the attacker");
                assert_eq!(source_id, scarlet, "the offer comes from Scarlet Witch");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the cast");
            }
            other => panic!("unexpected prompt while driving Scarlet's trigger: {other:?}"),
        }
    }
    panic!("the trigger never finished resolving");
}

/// V1: the first hit exiles Bolt + Shock face down, then offers exactly those
/// two with the exactly-one tail; picking Bolt puts [Bolt] on the stack
/// with priority. A snapshot-bound pool fails on the offer (the
/// trigger-time snapshot is empty on the first hit); a lingering driver
/// fails on the stack (nothing is cast during resolution).
#[test]
fn scarlet_witch_accept_casts_one_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup guard: both spells top the library (order-free: both are exiled).
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert_eq!(top_two.len(), 2, "two spells top the library");
    assert!(
        top_two.contains(&bolt) && top_two.contains(&shock),
        "Bolt + Shock top the library"
    );
    assert!(
        runner
            .state()
            .exile_links
            .iter()
            .all(|link| link.source_id != scarlet),
        "the linked pile starts empty on the first hit"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);

    // The offer: exactly the two just-exiled spells, with the exactly-one tail.
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        zone,
        source_id,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the offer goes to Scarlet's controller");
    assert_eq!(source_id, scarlet, "the offer comes from Scarlet Witch");
    assert_eq!(zone, Zone::Exile, "the offer reads the exile pile");
    assert_eq!(
        (count, min_count, up_to),
        (1, 0, true),
        "the tail enforces exactly one (up-to-one)"
    );
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&bolt) && cards.contains(&shock),
        "offer == exactly {{Bolt, Shock}}, got {cards:?}"
    );

    // Reach guards: both exiled face down, live-linked, P0-lookable.
    for id in [bolt, shock] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "both top cards are exiled"
        );
        assert!(
            runner.state().objects[&id].face_down,
            "exiled cards are face down (CR 406.3)"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        2,
        "both exiles link to Scarlet"
    );
    let view = filter_state_for_viewer(runner.state(), P0);
    assert!(
        view.objects[&bolt].display_visible_to_viewer
            && view.objects[&shock].display_visible_to_viewer,
        "the controller examines the exiled cards"
    );
    let opponent_view = filter_state_for_viewer(runner.state(), P1);
    assert!(
        !opponent_view.objects[&bolt].display_visible_to_viewer
            && !opponent_view.objects[&shock].display_visible_to_viewer,
        "the opponent cannot examine the exiled cards"
    );

    // Nothing is castable from exile yet: no lingering grant was written.
    assert!(
        spell_objects_available_to_cast(runner.state(), P0).is_empty(),
        "no lingering permission precedes the pick"
    );

    // Pick Bolt, target P1: [Bolt] on the stack with priority (the
    // still-resolving trigger lives in the carrier — asserted at the
    // offer — never in `state.stack`).
    runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("pick Bolt");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Bolt needs a target, got {:?}", runner.state().waiting_for);
    };
    // The trigger is still resolving while the pick is announced.
    assert!(
        runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .is_some_and(
                |entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
                    && entry.source_id == scarlet
            ),
        "the still-resolving trigger holds the carrier mid-announcement"
    );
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

    // No lingering permission was written: Shock stays a plain exiled card.
    assert!(
        runner.state().objects[&shock]
            .casting_permissions
            .is_empty(),
        "Shock carries no lingering grant"
    );

    // Post-resolution: Bolt resolved for 3 after 3 combat; Shock grantless.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 14, "Bolt resolved for 3 after 3 combat");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Graveyard,
        "the cast Bolt resolves to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Exile,
        "the unpicked Shock stays exiled"
    );
    assert!(
        runner.state().objects[&shock]
            .casting_permissions
            .is_empty(),
        "Shock carries no lingering grant after resolution"
    );
}

/// Park the game at the end of P0's turn, so the next two `advance_to_phase`
/// calls reach P1's, then P0's, precombat main (CR 500.1: beginning,
/// precombat main, combat, postcombat main, ending, in order). File-local
/// copy of the `summon_esper_valigarmanda_9213` helper with the
/// turn-structure cite corrected (the source's 714.3c names Saga lore
/// counters — bleed-over from that file's Saga subject).
fn park_for_next_p0_precombat_main(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.turn_number = 1;
    state.active_player = P0;
    state.phase = Phase::End;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
}

/// Advance to P0's next precombat main through production turn structure
/// (untap, upkeep, draw). Verbatim copy of the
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

/// P1 attacks with one creature, unblocked: the local combat driver for P1's
/// hit (the shared `run_combat` hardcodes P1 as the defender). Bounded
/// passes to the damage step — attackers priority, blockers, blockers
/// priority — then damage is dealt as the damage step begins and damage
/// triggers surface as OrderTriggers for the accept-helper. Never passes
/// blindly (an unbounded loop runs through damage into the trigger) and
/// never calls `combat_damage` (it drains trigger resolutions).
fn run_p1_combat(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("declare attackers");
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).expect("declare blockers");
    }
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }
}

/// V3: hit 1 exiles Bolt + Shock and casts Shock; hit 2 exiles two lands and
/// offers exactly {Bolt} from the cross-resolution pile; declining the second
/// offer leaves the pile intact. A batch-only pool fails on hit 2 (Bolt is
/// not in hit 2's batch); a gods-eye pool fails on the lands.
#[test]
fn scarlet_second_hit_offers_prior_pile() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Lands first (each `_top` push prepends), then the spells (real cards
    // append), then one re-seat: final stack top-to-bottom is
    // [Bolt, Shock, LandDrawn, LandA, LandB].
    let land_b = scenario.add_land_to_library_top(P0, "V3 Land B").id();
    let land_a = scenario.add_land_to_library_top(P0, "V3 Land A").id();
    let land_drawn = scenario.add_land_to_library_top(P0, "V3 Land Drawn").id();
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    // P1's draw-filler (B42): P1 draws during the turn advance below.
    scenario.add_land_to_library_top(P1, "V3 P1 Draw");
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    reseat_library_top(&mut runner, P0, &[bolt, shock]);

    // Setup guard: the exact stack, top-first.
    let stack_order: Vec<ObjectId> = runner.state().library_of(P0).iter().copied().collect();
    assert_eq!(
        stack_order,
        vec![bolt, shock, land_drawn, land_a, land_b],
        "library stacks [Bolt, Shock, LandDrawn, LandA, LandB]"
    );

    // Hit 1: offer {Bolt, Shock}, cast Shock at P1.
    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the hit-1 cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "hit-1 offer == exactly two cards");
    assert!(
        cards.contains(&bolt) && cards.contains(&shock),
        "hit-1 offer == exactly {{Bolt, Shock}}, got {cards:?}"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![shock] })
        .expect("pick Shock");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Shock needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "hit 1 resolves to an empty stack"
    );
    // 3 combat + 2 Shock.
    assert_eq!(runner.life(P1), 15, "Shock resolved for 2 after 3 combat");
    assert_eq!(
        runner.state().objects[&shock].zone,
        Zone::Graveyard,
        "the cast Shock resolves to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Exile,
        "the unpicked Bolt stays exiled"
    );
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        1,
        "Shock's link reads stale after it left exile"
    );

    // Advance: P0's draw consumes LandDrawn; P1's draw consumes its filler.
    to_next_p0_precombat_main(&mut runner);
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert_eq!(
        top_two,
        vec![land_a, land_b],
        "hit-2 top is LandA + LandB after the draw"
    );

    // Hit 2: two lands exiled; the offer is exactly {Bolt}.
    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the hit-2 cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "hit-2 offer == exactly {{Bolt}}");
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        3,
        "Bolt + two lands live-linked"
    );

    // Decline at the pick: the pile stays intact.
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "hit 2 resolves to an empty stack"
    );
    for id in [bolt, land_a, land_b] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the declined pile stays exiled"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        3,
        "the declined pile stays linked"
    );
}

/// V4: Scarlet changes controllers mid-game. P1's hit offers exactly P1's
/// exiles (P0's stay P1-blind); once control returns to P0, P0's hit offers
/// exactly P0's exiles (P1's stay P0-blind) and exiles nothing new from P0's
/// empty library. A look-blind pool fails both offers; a batch-bound pool
/// fails the mirror (nothing was exiled that resolution).
#[test]
fn scarlet_control_change_excludes_unlookable() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // P0: [Bolt, Shock, MirrorDraw] — the filler sits beneath the spells and
    // is consumed by P0's mirror-advance draw (B42), so P0's library is empty
    // at the mirror and the trigger exiles nothing new.
    scenario.add_land_to_library_top(P0, "V4 Mirror Draw");
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    // P1: [DrawFiller, Divination, Opt] — the filler is pushed last so it
    // sits on top and is consumed by P1's first draw.
    let divination = scenario.add_real_card(P1, "Divination", Zone::Library, db);
    let opt = scenario.add_real_card(P1, "Opt", Zone::Library, db);
    scenario.add_land_to_library_top(P1, "V4 P1 Draw");
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    // Control Magic waits in P1's hand until hit 1 is done, then steals
    // Scarlet through production attach + layers.
    let control_magic = scenario.add_real_card(P1, "Control Magic", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    reseat_library_top(&mut runner, P0, &[bolt, shock]);

    // Setup guards: the exact stacks, top-first.
    let p0_stack: Vec<ObjectId> = runner.state().library_of(P0).iter().copied().collect();
    assert_eq!(p0_stack.len(), 3, "P0 stacks two spells over one filler");
    assert_eq!(&p0_stack[0..2], &[bolt, shock], "Bolt + Shock top P0");
    let p1_stack: Vec<ObjectId> = runner.state().library_of(P1).iter().copied().collect();
    assert_eq!(p1_stack.len(), 3, "P1 stacks one filler over two spells");
    assert_eq!(
        &p1_stack[1..3],
        &[divination, opt],
        "Divination + Opt sit under P1's filler"
    );

    // Hit 1 (P0): exile Bolt + Shock, decline the offer; the pile stays intact.
    run_combat(&mut runner, vec![scarlet], vec![]);
    decline_scarlet_offer(&mut runner, P0, scarlet);
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        2,
        "hit 1 links Bolt + Shock"
    );

    // Control change, then P1's next precombat main through production turn
    // structure: P1's untap frees Scarlet, sickness clears (control predates
    // P1's turn), and P1's draw consumes the filler. Control moves through
    // a real Control Magic (production attach + layers) — a bare
    // `.controller = P1` write reverts to P0 at the next layer
    // recalculation (measured).
    let mut events = Vec::new();
    move_and_trigger(&mut runner, control_magic, Zone::Battlefield, &mut events);
    attach_to(runner.state_mut(), control_magic, scarlet);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&scarlet].controller,
        P1,
        "Control Magic gives P1 Scarlet"
    );
    park_for_next_p0_precombat_main(&mut runner);
    // No priority passes here: they would carry P1's turn past PreCombatMain
    // into BeginCombat on the empty stack.
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1, "P1's turn begins");
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    let p1_top: Vec<ObjectId> = runner.state().library_of(P1).iter().copied().collect();
    assert_eq!(
        p1_top,
        vec![divination, opt],
        "P1's draw consumed the filler"
    );
    assert!(
        !runner.state().objects[&scarlet].tapped,
        "P1's untap frees Scarlet"
    );

    // P1's hit: exiles Divination + Opt; the offer is exactly those two —
    // P0's Bolt + Shock are P1-blind and excluded.
    run_p1_combat(&mut runner, scarlet);
    accept_scarlet_offer(&mut runner, P1, scarlet);
    let WaitingFor::EffectZoneChoice { player, cards, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected P1's cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "the offer goes to P1");
    assert_eq!(cards.len(), 2, "P1's offer == exactly two cards");
    assert!(
        cards.contains(&divination) && cards.contains(&opt),
        "P1's offer == exactly {{Divination, Opt}}, got {cards:?}"
    );
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        4,
        "both hits link to the same source"
    );
    // Reach guard: P0's exiles stay linked but P1-blind; P1's are P1-seen.
    let p1_view = filter_state_for_viewer(runner.state(), P1);
    assert!(
        !p1_view.objects[&bolt].display_visible_to_viewer
            && !p1_view.objects[&shock].display_visible_to_viewer,
        "P1 cannot examine P0's exiles"
    );
    assert!(
        p1_view.objects[&divination].display_visible_to_viewer
            && p1_view.objects[&opt].display_visible_to_viewer,
        "P1 examines P1's own exiles"
    );
    // Decline at the pick: both piles stay intact.
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the pick");
    runner.advance_until_stack_empty();
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        4,
        "the declined piles stay linked"
    );

    // Mirror: Control Magic leaves (control back to P0), then P0's next
    // precombat main DIRECTLY (no park — a park would route a spurious P1
    // turn through here). P0's draw consumes MirrorDraw, so P0's library is
    // empty at the mirror.
    events.clear();
    move_and_trigger(&mut runner, control_magic, Zone::Graveyard, &mut events);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&scarlet].controller,
        P0,
        "losing Control Magic returns Scarlet to P0"
    );
    for _ in 0..4 {
        runner.advance_to_phase(Phase::PreCombatMain);
        if runner.state().active_player == P0 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
    }
    assert_eq!(runner.state().active_player, P0, "P0's turn begins");
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(
        runner.state().library_of(P0).is_empty(),
        "P0's library is empty at the mirror"
    );
    assert!(
        !runner.state().objects[&scarlet].tapped,
        "P0's untap frees Scarlet"
    );

    // Mirror hit: the trigger exiles nothing new, and the offer reads the
    // live pile minus P1's P0-blind exiles — exactly {Bolt, Shock}.
    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the mirror cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "mirror offer == exactly two cards");
    assert!(
        cards.contains(&bolt) && cards.contains(&shock),
        "mirror offer == exactly {{Bolt, Shock}}, got {cards:?}"
    );
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        4,
        "the mirror exiled nothing new"
    );

    // The mirror offer casts: pick Bolt, target P1, [Bolt] with priority.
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
}

/// V2: the sorcery leg. Divination + Bolt top the library (two draw-fillers
/// beneath feed Divination's draw, B42); picking the sorcery puts
/// [Divination] on the stack with priority and P0's hand grows by 2 — a
/// sorcery is castable during resolution (R120), not only at sorcery timing.
#[test]
fn scarlet_witch_sorcery_casts_during_resolution() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_land_to_library_top(P0, "V2 Draw B");
    scenario.add_land_to_library_top(P0, "V2 Draw A");
    let divination = scenario.add_real_card(P0, "Divination", Zone::Library, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    reseat_library_top(&mut runner, P0, &[divination, bolt]);

    // Setup guard: the sorcery and Bolt top the library, fillers beneath.
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert_eq!(
        top_two,
        vec![divination, bolt],
        "Divination + Bolt top the library"
    );
    assert_eq!(
        runner.state().library_of(P0).len(),
        4,
        "two draw-fillers sit beneath"
    );
    assert!(
        runner.state().players[0].hand.is_empty(),
        "P0's hand starts empty"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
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

    // Pick the sorcery (target-free): [Divination] on the stack with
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

    // Post-resolution: Divination drew 2 (R120 — sorcery timing waived).
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        2,
        "Divination drew two cards"
    );
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Graveyard,
        "the cast Divination resolves to the graveyard"
    );
    assert_eq!(runner.life(P1), 17, "3 combat, no burn this hit");
}

/// V5: two Scarlets attack together; each trigger's offer is scoped to its
/// own source's pile (R26/R93). Both offers are declined at the pick, so no
/// target steps run and nothing is cast — the offered sets alone prove the
/// scoping, computed per-trigger from `ExileLink.source_id`, order-free.
#[test]
fn linked_exile_pick_scoped_to_source() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Library, db);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Library, db);
    // Non-legendary stand-ins (B40): two copies must never see ChooseLegend.
    let scarlet_a = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let scarlet_b = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup guard: all four spells stack top-first in add order.
    let stack_order: Vec<ObjectId> = runner.state().library_of(P0).iter().copied().collect();
    assert_eq!(
        stack_order,
        vec![bolt, shock, divination, opt],
        "the library stacks [Bolt, Shock, Divination, Opt]"
    );

    run_combat(&mut runner, vec![scarlet_a, scarlet_b], vec![]);

    // Resolve both triggers: accept each optional, assert the offer equals
    // that trigger's own source pile, decline at the pick.
    let mut offers_seen = 0;
    for _ in 0..128 {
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
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(player, P0, "each offer goes to the attacker");
                assert!(
                    source_id == scarlet_a || source_id == scarlet_b,
                    "each offer comes from a Scarlet"
                );
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the cast");
                let WaitingFor::EffectZoneChoice {
                    player: offer_player,
                    source_id: offer_source,
                    cards,
                    ..
                } = runner.state().waiting_for.clone()
                else {
                    panic!(
                        "expected the cast offer, got {:?}",
                        runner.state().waiting_for
                    );
                };
                assert_eq!(offer_player, P0, "the offer goes to the attacker");
                assert_eq!(
                    offer_source, source_id,
                    "the offer comes from the resolving trigger's source"
                );
                // The offer is exactly this source's own pile — order-free.
                let own_pile: Vec<ObjectId> = runner
                    .state()
                    .exile_links
                    .iter()
                    .filter(|link| link.source_id == source_id)
                    .map(|link| link.exiled_id)
                    .collect();
                assert_eq!(own_pile.len(), 2, "each source exiled two cards");
                assert_eq!(cards.len(), 2, "each offer names two cards");
                assert!(
                    cards.iter().all(|id| own_pile.contains(id)),
                    "offer {cards:?} == own pile {own_pile:?}"
                );
                offers_seen += 1;
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("decline the pick");
            }
            other => panic!("unexpected prompt while driving two Scarlets: {other:?}"),
        }
    }
    assert_eq!(offers_seen, 2, "both triggers offered");
    assert!(runner.state().stack.is_empty(), "both triggers resolved");

    // Nothing was cast: all four stay exiled, two per source.
    for id in [bolt, shock, divination, opt] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "nothing was cast"
        );
        assert!(
            runner.state().objects[&id].casting_permissions.is_empty(),
            "no lingering grants were written"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet_a)
            + live_linked_exile_count(runner.state(), scarlet_b),
        4,
        "four live links across the two piles"
    );
}

/// Build a V1-shaped board: Scarlet plus Bolt + Shock topping P0's library.
/// Fresh per leg — no board is shared across legs.
fn v1_shaped_board(
    db: &'static engine::database::card_db::CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, scarlet, bolt, shock)
}

/// V6 (legs 1–2): declining casts nothing. An empty pick at the offer and an
/// optional decline both end with an empty stack, priority, zero grants, and
/// both spells still exiled. Today's accept path grants (no offer exists),
/// so both legs fail on the base.
#[test]
fn scarlet_witch_declines_cast_nothing() {
    let Some(db) = shared_card_db() else {
        return;
    };

    // Leg 1: accept the optional, then pick nothing at the offer.
    let (mut runner, scarlet, bolt, shock) = v1_shaped_board(db);
    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "the offer opens before the empty pick");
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
    for id in [bolt, shock] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the declined spells stay exiled"
        );
        assert!(
            runner.state().objects[&id].casting_permissions.is_empty(),
            "the empty pick writes no grants"
        );
    }

    // Leg 2: decline the optional itself — no offer ever opens.
    let (mut runner, scarlet, bolt, shock) = v1_shaped_board(db);
    run_combat(&mut runner, vec![scarlet], vec![]);
    decline_scarlet_offer(&mut runner, P0, scarlet);
    assert!(
        runner.state().stack.is_empty(),
        "the decline resolves to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the decline"
    );
    for id in [bolt, shock] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "the declined spells stay exiled"
        );
        assert!(
            runner.state().objects[&id].casting_permissions.is_empty(),
            "the decline writes no grants"
        );
    }
}

/// V6 (leg 3): a hit with an empty library looks at nothing, links nothing,
/// and opens no offer — the gate's empty exit. Reach-guards: the trigger
/// resolved (3 combat damage landed), nothing is exiled, and no prompt ever
/// names a choice.
#[test]
fn scarlet_witch_empty_library_hit_offers_nothing() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let _ = db;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    assert!(
        runner.state().library_of(P0).is_empty(),
        "P0's library starts empty"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);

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
                panic!("no offer opens on an empty library");
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("no pick opens on an empty library");
            }
            other => panic!("unexpected prompt on an empty library: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current"
    );
    assert_eq!(runner.life(P1), 17, "3 combat damage landed");
    assert_eq!(
        live_linked_exile_count(runner.state(), scarlet),
        0,
        "nothing was linked"
    );
}

/// V10 (Blaze leg): an X spell cast free chooses X=0. Blaze tops the library
/// with Shock beneath; picking Blaze targets P1 with no ChooseX step, and
/// post-resolution P1 sits at 17 (Scarlet damage only — any X>0 would put P1
/// below 17) with Blaze in the graveyard (R35/R46).
#[test]
fn scarlet_witch_free_x_spell_casts_with_x_zero() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blaze = scenario.add_real_card(P0, "Blaze", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup guard: Blaze on top, Shock beneath.
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert_eq!(top_two, vec![blaze, shock], "Blaze tops the library");

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&blaze) && cards.contains(&shock),
        "offer == exactly {{Blaze, Shock}}, got {cards:?}"
    );

    // Pick Blaze: targets P1 with no ChooseX step (X=0, R35/R46).
    runner
        .act(GameAction::SelectCards { cards: vec![blaze] })
        .expect("pick Blaze");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "Blaze needs a target (X defaults to 0), got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, blaze, "the picked spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );

    // Post-resolution: X=0 dealt nothing; Scarlet's 3 is the only damage.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 17, "Scarlet damage only — X was 0");
    assert_eq!(
        runner.state().objects[&blaze].zone,
        Zone::Graveyard,
        "Blaze resolves to the graveyard"
    );
}

/// V10 (Roil leg): kicker stays payable through the pick. Into the Roil +
/// Shock top the library (one filler beneath feeds the kicked draw, B42);
/// P1 fields a vanilla Bear as the bounce target and P0 fields two Islands
/// for the {1}{U} kicker. Picking Roil targets the Bear, elects kicker
/// post-targets, and auto-pays it; post-resolution the Bear sits in P1's
/// hand and P0's hand grew by 1 (the kicked draw).
#[test]
fn scarlet_witch_kicker_payable_through_the_pick() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_land_to_library_top(P0, "V10 Roil Draw");
    let roil = scenario.add_real_card(P0, "Into the Roil", Zone::Library, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let bear = scenario
        .add_creature_from_oracle(P1, "P1 Bear", 2, 2, "")
        .id();
    // Kicker mana must survive into combat (a pool would empty on the way
    // in, leaving kicker unofferable — measured), so the {1}{U} comes from
    // two Islands tapped at payment.
    let mut islands = Vec::new();
    for i in 0..2 {
        islands.push(
            scenario
                .add_land_from_oracle(P0, &format!("V10 Island {i}"), "{T}: Add {U}.")
                .id(),
        );
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    reseat_library_top(&mut runner, P0, &[roil, shock]);

    // Setup guards: Roil + Shock top P0's library over the draw filler.
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert_eq!(top_two, vec![roil, shock], "Roil + Shock top the library");
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "the Bear starts on P1's battlefield"
    );
    assert!(
        runner.state().players[0].hand.is_empty(),
        "P0's hand starts empty"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "offer == exactly two cards");
    assert!(
        cards.contains(&roil) && cards.contains(&shock),
        "offer == exactly {{Roil, Shock}}, got {cards:?}"
    );

    // Pick Roil: target the Bear, elect kicker post-targets (Auto payment
    // taps the Islands with no ManaPayment prompt — measured), then [Roil]
    // on the stack with priority.
    runner
        .act(GameAction::SelectCards { cards: vec![roil] })
        .expect("pick Roil");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Roil needs a target, got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bear)],
        })
        .expect("target the Bear");
    let WaitingFor::OptionalCostChoice { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "kicker is offered post-targets, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("elect kicker");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1, "only the picked spell is on the stack");
    assert_eq!(stack[0].id, roil, "the picked spell goes on the stack");
    assert!(
        matches!(&stack[0].kind, StackEntryKind::Spell { .. }),
        "the pick is a spell on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the announcement"
    );
    // Payment proof: kicker's {1}{U} tapped both Islands.
    for id in &islands {
        assert!(
            runner.state().objects[id].tapped,
            "kicker tapped the Islands"
        );
    }

    // Post-resolution: the Bear bounced and the kicked draw drew 1.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Hand,
        "Roil returned the Bear to P1's hand"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        1,
        "the kicked Roil drew one card"
    );
}

/// F2 (Closes-when, face-down leg): CR 406.3 — the review's example shape.
/// Bolt + Island top the library; the hit exiles both face down but only
/// Bolt is offered (a land can't be cast). The opponent's filtered
/// `waiting_for` shows NEITHER which face-down card is eligible (Bolt's id
/// is gone) NOR how many (bounds zeroed); the controller's filtered view
/// keeps the full offer. (The land carries the one-of-two shape; a
/// face-down Bears is excluded by the CR 406.3b prospective reading — the
/// F1 test below.)
#[test]
fn scarlet_cast_prompt_hides_face_down_eligibility_from_opponents() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup guard: Bolt + Island top the library.
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert!(
        top_two.contains(&bolt) && top_two.contains(&island),
        "Bolt + Island top the library"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);

    // The unfiltered offer: exactly {Bolt} (the land uncastable), bounds 1/0.
    let WaitingFor::EffectZoneChoice {
        cards,
        count,
        min_count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "offer == exactly {{Bolt}}");
    assert_eq!((count, min_count), (1, 0), "the tail bounds exist to hide");
    assert!(
        runner.state().objects[&bolt].face_down && runner.state().objects[&island].face_down,
        "both exiles sit face down"
    );

    // The controller's filtered view keeps the full offer.
    let own_view = filter_state_for_viewer(runner.state(), P0);
    let WaitingFor::EffectZoneChoice {
        cards: own_cards,
        count: own_count,
        ..
    } = own_view.waiting_for.clone()
    else {
        panic!(
            "the chooser keeps the cast prompt, got {:?}",
            own_view.waiting_for
        );
    };
    assert_eq!(own_cards, vec![bolt], "the chooser sees the eligible card");
    assert_eq!(own_count, 1, "the chooser sees the bound");

    // The opponent's filtered view hides which AND how many.
    let opponent_view = filter_state_for_viewer(runner.state(), P1);
    let WaitingFor::EffectZoneChoice {
        cards: foe_cards,
        count: foe_count,
        min_count: foe_min,
        ..
    } = opponent_view.waiting_for.clone()
    else {
        panic!(
            "the opponent still sees a prompt shape, got {:?}",
            opponent_view.waiting_for
        );
    };
    assert!(
        foe_cards.is_empty(),
        "the opponent sees no eligible ids, got {foe_cards:?}"
    );
    assert_eq!(
        (foe_count, foe_min),
        (0, 0),
        "the opponent sees no eligible count"
    );
}

/// F1 (Closes-when): CR 406.3b — the "Hero or noncreature" filter judges
/// the PROSPECTIVE spell's actual characteristics, not the face-down
/// exiles' typeless zone state. Bolt + Bears top the library; the hit
/// exiles both face down but only Bolt is offered — the Bears, a creature
/// spell with no Hero subtype, is excluded. Picking Bolt proves the offer
/// functions (P1 falls to 14 after 3 combat + Bolt 3).
#[test]
fn scarlet_cast_offer_excludes_face_down_non_hero_creature() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Setup guard: Bolt + Bears top the library.
    let top_two: Vec<ObjectId> = runner
        .state()
        .library_of(P0)
        .iter()
        .take(2)
        .copied()
        .collect();
    assert!(
        top_two.contains(&bolt) && top_two.contains(&bears),
        "Bolt + Bears top the library"
    );

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);

    // The offer: exactly {Bolt}; the face-down Bears is excluded.
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the cast offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![bolt], "offer == exactly {{Bolt}}");
    assert!(
        runner.state().objects[&bolt].face_down && runner.state().objects[&bears].face_down,
        "both exiles sit face down"
    );

    // The offer functions: pick Bolt, target P1.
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

    // Post-resolution: Bolt dealt 3 after 3 combat.
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "resolution reaches an empty stack"
    );
    assert_eq!(runner.life(P1), 14, "Bolt resolved for 3 after 3 combat");
}

/// F1 (round 3): CR 406.3 — a pending `ModalFaceChoice` for a face-down
/// exiled split card (`Fire // Ice`) keeps its object id and card id for the
/// authorized chooser (P0), and redacts both to opaque zeros for opponents
/// (P1) and unseated viewers through both direct filters and
/// `ClientGameStateRef::wrap`.
#[test]
fn scarlet_modal_face_choice_redacts_hidden_card_for_opponents_and_unseated() {
    use engine::game::derived_views::ClientGameStateRef;
    use engine::game::visibility::filter_state_for_unseated_viewer;
    use engine::types::identifiers::CardId;

    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fire_ice = scenario.add_real_card(P0, "Fire", Zone::Library, db);
    let land = scenario.add_land_to_library_top(P0, "F1r3 Fill").id();
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    reseat_library_top(&mut runner, P0, &[fire_ice, land]);

    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);

    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!("expected cast offer, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(cards, vec![fire_ice]);

    // Selecting Fire // Ice opens ModalFaceChoice while it is still face down in exile.
    runner
        .act(GameAction::SelectCards {
            cards: vec![fire_ice],
        })
        .expect("pick Fire // Ice");
    let WaitingFor::ModalFaceChoice {
        object_id: raw_id,
        card_id: raw_card_id,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ModalFaceChoice for Fire // Ice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(raw_id, fire_ice);
    assert_ne!(raw_card_id, CardId(0));

    // Authorized chooser keeps real object_id and card_id.
    for view in [
        filter_state_for_viewer(runner.state(), P0),
        ClientGameStateRef::wrap(runner.state(), Some(P0))
            .state()
            .clone(),
    ] {
        let WaitingFor::ModalFaceChoice {
            object_id, card_id, ..
        } = view.waiting_for
        else {
            panic!("chooser keeps ModalFaceChoice, got {:?}", view.waiting_for);
        };
        assert_eq!(object_id, fire_ice);
        assert_eq!(card_id, raw_card_id);
    }

    // Opponent and unseated projections hide both private ids AND the
    // face-dependent prompt variant (CR 406.3 + CR 406.3a), exposing only that
    // the chooser has a pending decision.
    for view in [
        filter_state_for_viewer(runner.state(), P1),
        filter_state_for_unseated_viewer(runner.state()),
        ClientGameStateRef::wrap(runner.state(), Some(P1))
            .state()
            .clone(),
        ClientGameStateRef::wrap(runner.state(), None)
            .state()
            .clone(),
    ] {
        assert_eq!(
            view.waiting_for,
            WaitingFor::Priority { player: P0 },
            "observer must see ordinary priority without face-dependent metadata"
        );
        assert!(
            !view.allows_cancel_cast,
            "observer must not see cancel-cast affordance for a hidden face choice"
        );
    }

    // Chooser can still elect a face and resolve Fire.
    runner
        .act(GameAction::ChooseModalFace { back_face: false })
        .expect("choose Fire");
    let WaitingFor::TargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!("Fire needs target(s), got {:?}", runner.state().waiting_for);
    };
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target P1 with Fire (slot 0)");
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("decline optional second target for Fire (slot 1)");
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Player(P1), 2)],
        })
        .expect("distribute 2 damage to P1 with Fire");
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 15, "Fire dealt 2 after 3 combat");
}

/// F6 (round 3): CR 406.3b + CR 607.2a — Scarlet Witch offers both a printed
/// Hero creature (`Agent 13, Sharon Carter`) and a legal noncreature
/// (`Lightning Bolt`) from her own pile, while excluding a non-Hero creature
/// (`Grizzly Bears`) and an unrelated same-source exile (Agatha's Soul
/// Cauldron granting Intrepid Paleontologist's exile ability to Scarlet Witch).
#[test]
fn scarlet_offers_hero_and_noncreature_excludes_bear_and_same_source_grant() {
    use engine::game::game_object::ExileSupplier;
    use engine::types::ability::{AbilityProvenance, Effect};
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

    const PALEONTOLOGIST_ORACLE: &str = "{T}: Add one mana of any color.\n\
        {2}: Exile target card from a graveyard.\n\
        You may cast Dinosaur creature spells from among cards you own exiled with this creature.";
    const CAULDRON_ORACLE: &str =
        "You may spend mana as though it were mana of any color to activate abilities of creatures you control.\n\
        Creatures you control with +1/+1 counters on them have all activated abilities of all creature cards exiled with Agatha's Soul Cauldron.\n\
        {T}: Exile target card from a graveyard. When a creature card is exiled this way, put a +1/+1 counter on target creature you control.";

    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hero = scenario.add_real_card(P0, "Agent 13, Sharon Carter", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let p0_draw_fill = scenario.add_land_to_library_top(P0, "F6 P0 Turn Draw").id();
    let filler_land = scenario.add_land_to_library_top(P0, "F6 Filler Land").id();
    scenario.add_land_to_library_top(P1, "F6 P1 Turn Draw");
    let granted_shock = scenario.add_real_card(P1, "Shock", Zone::Graveyard, db);
    let donor = scenario
        .add_creature_to_graveyard(P0, "Intrepid Paleontologist", 2, 2)
        .with_subtypes(vec!["Human", "Druid"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .from_oracle_text(PALEONTOLOGIST_ORACLE)
        .id();
    let cauldron = scenario
        .add_artifact_from_oracle(P0, "Agatha's Soul Cauldron", CAULDRON_ORACLE)
        .as_legendary()
        .id();
    let scarlet = scenario
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Cauldron exiles donor and grants its exile ability to Scarlet Witch.
    let is_exile = |effect: &Effect| {
        matches!(
            effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                ..
            }
        )
    };
    let cauldron_exile = runner.state().objects[&cauldron]
        .abilities
        .iter()
        .position(|def| is_exile(&def.effect))
        .expect("Cauldron exile ability");
    let activate_target =
        |runner: &mut GameRunner, source: ObjectId, idx: usize, target: ObjectId| {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: source,
                    ability_index: idx,
                    payment_mode: Default::default(),
                })
                .expect("activate");
            for _ in 0..8 {
                match runner.state().waiting_for.clone() {
                    WaitingFor::TargetSelection { .. } => {
                        runner
                            .act(GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(target)),
                            })
                            .expect("target");
                    }
                    WaitingFor::Priority { .. } => break,
                    other => panic!("unexpected prompt activating: {other:?}"),
                }
            }
            let top = runner.state().stack.back().expect("stack entry").id;
            for _ in 0..6 {
                if !runner.state().stack.iter().any(|e| e.id == top) {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("resolve");
            }
        };
    activate_target(&mut runner, cauldron, cauldron_exile, donor);
    let WaitingFor::TriggerTargetSelection { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected reflexive trigger, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(scarlet)),
        })
        .expect("target Scarlet");
    let top = runner
        .state()
        .stack
        .back()
        .expect("reflexive stack entry")
        .id;
    for _ in 0..6 {
        if !runner.state().stack.iter().any(|e| e.id == top) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("resolve reflexive");
    }
    let granted_idx = (0..runner.state().objects[&scarlet].abilities.len())
        .find(|&i| {
            let obj = &runner.state().objects[&scarlet];
            is_exile(&obj.abilities[i].effect)
                && obj.activated_ability_provenance(i) == AbilityProvenance::Granted
        })
        .expect("Scarlet carries granted exile ability");
    activate_target(&mut runner, scarlet, granted_idx, granted_shock);
    assert_eq!(runner.state().objects[&granted_shock].zone, Zone::Exile);
    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.exiled_id == granted_shock
                && link.source_id == scarlet
                && link.supplier.is_some_and(ExileSupplier::is_granted)
        }),
        "same-source granted Shock sits on Scarlet's ledger with Granted supplier"
    );

    // Hit 1: [Hero, Bears] exiled face down -> offers {Hero}, excludes Bears & granted Shock.
    reseat_library_top(
        &mut runner,
        P0,
        &[hero, bears, p0_draw_fill, bolt, filler_land],
    );
    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected cast offer on hit 1, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, vec![hero], "hit 1 offers only the Hero creature");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline hit 1");
    runner.advance_until_stack_empty();

    // Advance to next P0 main; Hit 2: [Bolt, filler_land] exiled face down ->
    // Scarlet's own pile now holds {Hero, Bears, Bolt, filler_land}, offering
    // {Hero, Bolt} while excluding Bears and same-source granted Shock.
    runner.state_mut().active_player = P0;
    runner.state_mut().phase = Phase::End;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.pass_both_players();
    for _ in 0..4 {
        runner.advance_to_phase(Phase::PreCombatMain);
        if runner.state().active_player == P0 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            runner.declare_attackers(&[]).expect("P1 does not attack");
        }
    }
    run_combat(&mut runner, vec![scarlet], vec![]);
    accept_scarlet_offer(&mut runner, P0, scarlet);
    let WaitingFor::EffectZoneChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected cast offer on hit 2, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2, "hit 2 offers Hero + Bolt, got {cards:?}");
    assert!(
        cards.contains(&hero) && cards.contains(&bolt),
        "hit 2 offers both Hero and Bolt, got {cards:?}"
    );
    assert!(!cards.contains(&bears), "non-Hero Bears stays excluded");
    assert!(
        !cards.contains(&granted_shock),
        "same-source granted Shock stays excluded"
    );
}

/// Drive Scarlet's trigger from wherever `run_combat` left it to the
/// `OptionalEffectChoice` WITHOUT deciding it, so paired histories can
/// snapshot the pending offer. Panics on any other prompt — no silent
/// prompt is ever skipped.
fn drive_to_scarlet_offer(runner: &mut GameRunner, player: PlayerId, scarlet: ObjectId) {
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
                assert_eq!(source_id, scarlet, "the offer comes from Scarlet Witch");
                return;
            }
            other => panic!("unexpected prompt while driving Scarlet's trigger: {other:?}"),
        }
    }
    panic!("the trigger never reached its cast offer");
}

/// Assert two paired histories project identically to unauthorized viewers:
/// the seated opponent's and the unseated observer's `waiting_for`, through
/// both the direct filters and `ClientGameStateRef::wrap`, plus the public
/// face-up surface (life, battlefield, exile membership and concealment,
/// stack depth, cancel affordance).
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
        "no spell is announced in either history"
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

/// F1 (round 6): CR 406.3 — a hidden linked-exile pool with zero castable
/// cards projects identically to one with a single castable card, for
/// seated opponents and unseated observers, across BOTH the optional offer
/// and the cast-selection prompt. History A exiles Bolt + Island (pool
/// {Bolt}); history B exiles Island + Island with Bolt still in the
/// library (pool {}). The chooser keeps full legal options in both: A
/// casts Bolt onto the stack, while B's empty pick resolves cleanly with
/// nothing cast and the pile intact.
#[test]
fn scarlet_hidden_pool_zero_vs_one_castable_projects_identically() {
    let Some(db) = shared_card_db() else {
        return;
    };

    // History A: Bolt + Island top the library — the pool holds {Bolt}.
    let mut scenario_a = GameScenario::new();
    scenario_a.at_phase(Phase::PreCombatMain);
    let bolt_a = scenario_a.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let island_a = scenario_a.add_real_card(P0, "Island", Zone::Library, db);
    let scarlet_a = scenario_a
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let mut runner_a = scenario_a.build();
    engine::game::rehydrate_game_from_card_db(runner_a.state_mut(), db);
    reseat_library_top(&mut runner_a, P0, &[bolt_a, island_a]);

    // History B: Island + Island top the library with Bolt still inside —
    // the pool holds {}. Added in the same positional order so object ids
    // align with history A; the extra Bolt sits below the look window.
    let mut scenario_b = GameScenario::new();
    scenario_b.at_phase(Phase::PreCombatMain);
    let island_b0 = scenario_b.add_real_card(P0, "Island", Zone::Library, db);
    let island_b1 = scenario_b.add_real_card(P0, "Island", Zone::Library, db);
    let scarlet_b = scenario_b
        .add_creature_from_oracle(P0, "Scarlet Witch, Chaotic Avenger", 3, 3, SCARLET_ORACLE)
        .id();
    let bolt_b = scenario_b.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let mut runner_b = scenario_b.build();
    engine::game::rehydrate_game_from_card_db(runner_b.state_mut(), db);
    reseat_library_top(&mut runner_b, P0, &[island_b0, island_b1]);

    // Setup guards: the looks exile exactly the staged pairs.
    for (runner, top) in [
        (&runner_a, vec![bolt_a, island_a]),
        (&runner_b, vec![island_b0, island_b1]),
    ] {
        let actual: Vec<ObjectId> = runner
            .state()
            .library_of(P0)
            .iter()
            .take(2)
            .copied()
            .collect();
        assert_eq!(actual, top, "the staged pair tops the library");
    }
    assert_eq!(
        runner_b.state().objects[&bolt_b].zone,
        Zone::Library,
        "history B keeps Bolt in the library"
    );

    run_combat(&mut runner_a, vec![scarlet_a], vec![]);
    run_combat(&mut runner_b, vec![scarlet_b], vec![]);
    drive_to_scarlet_offer(&mut runner_a, P0, scarlet_a);
    drive_to_scarlet_offer(&mut runner_b, P0, scarlet_b);

    // Both histories exiled exactly two cards face down.
    for (runner, pair) in [
        (&runner_a, [bolt_a, island_a]),
        (&runner_b, [island_b0, island_b1]),
    ] {
        for id in pair {
            assert_eq!(
                runner.state().objects[&id].zone,
                Zone::Exile,
                "the looked-at card sits in exile"
            );
            assert!(
                runner.state().objects[&id].face_down,
                "the looked-at card sits face down"
            );
        }
    }

    // The pending optional offers project identically.
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());

    // Accept both offers: the cast selections open in both histories.
    for runner in [&mut runner_a, &mut runner_b] {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept the cast");
    }
    let WaitingFor::EffectZoneChoice { .. } = runner_a.state().waiting_for.clone() else {
        panic!(
            "history A reaches the cast selection, got {:?}",
            runner_a.state().waiting_for
        );
    };
    let WaitingFor::EffectZoneChoice { .. } = runner_b.state().waiting_for.clone() else {
        panic!(
            "history B reaches the cast selection, got {:?}",
            runner_b.state().waiting_for
        );
    };

    // The pending cast selections project identically.
    assert_unauthorized_projections_match(runner_a.state(), runner_b.state());

    // The chooser keeps full legal options: history A offers exactly {Bolt}.
    let own_a = filter_state_for_viewer(runner_a.state(), P0);
    let WaitingFor::EffectZoneChoice {
        cards: own_cards_a, ..
    } = own_a.waiting_for.clone()
    else {
        panic!(
            "the chooser keeps the cast prompt, got {:?}",
            own_a.waiting_for
        );
    };
    assert_eq!(own_cards_a, vec![bolt_a], "history A offers exactly Bolt");
    let own_b = filter_state_for_viewer(runner_b.state(), P0);
    let WaitingFor::EffectZoneChoice {
        cards: own_cards_b, ..
    } = own_b.waiting_for.clone()
    else {
        panic!(
            "the chooser keeps the cast prompt, got {:?}",
            own_b.waiting_for
        );
    };
    assert!(
        own_cards_b.is_empty(),
        "history B offers nothing, got {own_cards_b:?}"
    );

    // History A casts Bolt onto the stack, targeting P1.
    runner_a
        .act(GameAction::SelectCards {
            cards: vec![bolt_a],
        })
        .expect("pick Bolt");
    runner_a
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    assert_eq!(runner_a.state().stack.len(), 1, "Bolt sits on the stack");
    assert_eq!(
        runner_a.state().stack[0].id,
        bolt_a,
        "the pick was announced"
    );

    // History B's empty pick resolves cleanly: nothing is cast, the pile
    // stays exiled and linked, and priority returns.
    runner_b
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the empty pick");
    runner_b.advance_until_stack_empty();
    assert!(
        runner_b.state().stack.is_empty(),
        "history B resolves to an empty stack"
    );
    assert!(
        matches!(runner_b.state().waiting_for, WaitingFor::Priority { .. }),
        "priority is current after the empty pick"
    );
    for id in [island_b0, island_b1] {
        assert_eq!(
            runner_b.state().objects[&id].zone,
            Zone::Exile,
            "the uncastable pile stays exiled"
        );
    }
    assert_eq!(
        live_linked_exile_count(runner_b.state(), scarlet_b),
        2,
        "the uncastable pile stays linked"
    );
    assert_eq!(runner_b.life(P1), 17, "only combat damage landed");
}
