//! CR 805.5a: a player may act when their TEAM has priority, not only the
//! team's representative. In Two-Headed Giant the engine opens the team's
//! window on its representative (P0 / P2) and rotates it across unpassed
//! members as each passes; any living teammate (P1 / P3 included) may still
//! play lands, cast spells, and activate abilities on the team's turn.

use engine::ai_support;
use engine::game::casting::can_foretell_card;
use engine::game::combat::{AttackerInfo, CombatState};
use engine::game::derived_views::derive_views;
use engine::game::engine as game_engine;
use engine::game::game_object::RoomDoor;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::{pending_decision_bindings, DecisionBinding};
use engine::game::turns::start_next_turn;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn team_turn_board() -> GameScenario {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    sc
}

/// The teammate sees their own legal actions while the representative holds
/// the team's priority window.
#[test]
fn teammate_has_legal_actions_on_team_priority() {
    let mut sc = team_turn_board();
    let land = sc.add_land_to_hand(P1, "Forest").id();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            GameAction::PlayLand { object_id, .. } if *object_id == land
        )),
        "P1 must be offered their own land on the team's turn, got {actions:?}"
    );
}

/// The teammate's land play is accepted through the authenticated boundary
/// while the representative holds priority.
#[test]
fn teammate_land_play_accepted_on_team_priority() {
    let mut sc = team_turn_board();
    let land = sc.add_land_to_hand(P1, "Forest").id();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let card_id = runner.state().objects[&land].card_id;
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::PlayLand {
            object_id: land,
            card_id,
        },
    )
    .expect("teammate land play must be accepted on team priority");
    assert_eq!(
        runner.state().objects[&land].zone,
        engine::types::zones::Zone::Battlefield
    );
}

/// The teammate can cast an instant while the representative holds priority.
#[test]
fn teammate_instant_cast_accepted_on_team_priority() {
    use engine::types::ability::TargetRef;
    use engine::types::game_state::{CastPaymentMode, StackEntryKind};

    let mut sc = team_turn_board();
    let bolt = sc.add_bolt_to_hand(P1);
    let target = sc.add_creature(P2, "Target", 0, 8).id();
    sc.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let card_id = runner.state().objects[&bolt].card_id;
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("teammate cast must be accepted on team priority");
    // The cast parks on the teammate's own targeting step, not the
    // representative's.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == P1
        ),
        "teammate cast must park on P1 targeting, got {:?}",
        runner.state().waiting_for
    );
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(target)],
        },
    )
    .expect("teammate targeting accepted");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == bolt
            && matches!(entry.kind, StackEntryKind::Spell { .. })
            && entry.controller == P1),
        "teammate spell must reach the stack under P1 control"
    );
}

/// CR 805.5b: one teammate passing does not pass for the team. Both living
/// members must pass before priority leaves the team.
#[test]
fn team_pass_requires_both_teammates() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // First teammate passes: the team still holds priority.
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("representative pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0 || player == P1
        ),
        "team must retain priority until both members pass, got {:?}",
        runner.state().waiting_for
    );

    // Second teammate passes: now the opposing team receives priority.
    game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("teammate pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2 || player == P3
        ),
        "opposing team must receive priority after both teammates pass, got {:?}",
        runner.state().waiting_for
    );
}

/// Scryfall-verified Oracle for Ninja of the Deep Hours (J25 #108). NOTE: the
/// current Oracle uses "Whenever this creature deals combat damage to a
/// player" (the plan quoted the older "Whenever Ninja of the Deep Hours
/// deals ..."). The verified text below is used.
const NINJA_ORACLE: &str = "Ninjutsu {1}{U} ({1}{U}, Return an unblocked attacker you control to hand: Put this card onto the battlefield from your hand tapped and attacking.)\nWhenever this creature deals combat damage to a player, you may draw a card.";

fn teammate_ninjutsu_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::DeclareBlockers);
    let ninja = sc
        .add_creature_to_hand_from_oracle(P1, "Ninja of the Deep Hours", 2, 2, NINJA_ORACLE)
        .id();
    let attacker = sc.add_creature(P1, "P1 Saboteur", 1, 1).id();
    sc.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let shock = sc.add_real_card(P2, "Sudden Shock", Zone::Hand, db);
    sc.with_mana_pool(
        P2,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.state_mut().combat = Some(CombatState {
        attackers: vec![AttackerInfo::attacking_player(attacker, P2)],
        ..Default::default()
    });
    (runner, ninja, attacker, shock)
}

fn offers_ninjutsu_for(runner: &GameRunner, viewer: PlayerId, ninja: ObjectId) -> bool {
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), viewer);
    actions.iter().any(|a| {
        matches!(
            a,
            GameAction::ActivateNinjutsu {
                ninjutsu_object_id,
                ..
            } if *ninjutsu_object_id == ninja
        )
    })
}

/// CR 702.49a + CR 805.5a: the non-representative teammate may activate
/// ninjutsu from hand on the team's combat window, exactly as the
/// representative may.
#[test]
fn teammate_ninjutsu_offered_and_applies_on_team_priority() {
    let (mut runner, ninja, attacker, shock) = teammate_ninjutsu_board();
    assert!(
        runner.state().objects[&ninja]
            .base_keywords
            .iter()
            .any(|keyword| matches!(keyword, Keyword::Ninjutsu(_))),
        "premise: the parsed Ninja carries its printed ninjutsu keyword"
    );

    // Positive: the teammate is offered their own hand ninja.
    assert!(
        offers_ninjutsu_for(&runner, P1, ninja),
        "P1 must be offered their hand ninja on the team's combat window"
    );
    // Hostile (custody gate): the viewer enumeration is seat-agnostic — P0 can
    // SEE the team's offered actions — but P0 cannot ACTIVATE P1's ninja:
    // `activate_ninjutsu` rejects a card outside the actor's hand before any
    // cost or mutation (and separately rejects a non-owner).
    let rep_err = game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::ActivateNinjutsu {
            ninjutsu_object_id: ninja,
            creature_to_return: attacker,
        },
    )
    .expect_err("P0 must not activate P1's hand ninja");
    assert!(
        format!("{rep_err:?}").contains("not in hand or command zone"),
        "unexpected rejection (want the custody gate): {rep_err:?}"
    );
    assert_eq!(
        runner.state().objects[&ninja].zone,
        Zone::Hand,
        "the refused activation must leave the ninja in hand"
    );
    assert_eq!(
        runner.state().objects[&attacker].zone,
        Zone::Battlefield,
        "the refused activation must leave the attacker in combat"
    );

    // Combat-window scoping: outside DeclareBlockers/CombatDamage the timing
    // gate still withholds the offer — then restores it (reach-guard that the
    // gate body still runs across the phase flip).
    runner.state_mut().phase = Phase::PreCombatMain;
    assert!(
        !offers_ninjutsu_for(&runner, P1, ninja),
        "ninjutsu must not be offered outside its timing window"
    );
    runner.state_mut().phase = Phase::DeclareBlockers;
    assert!(
        offers_ninjutsu_for(&runner, P1, ninja),
        "reach-guard: restoring the combat window restores the offer"
    );

    // A printed split-second spell, cast through the pipeline, suppresses the
    // offer while it is on the stack; the combat-window positive above is the
    // paired reach-guard proving the gate body runs.
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "P2 must hold priority to cast, got {:?}",
        runner.state().waiting_for
    );
    let _committed = runner.cast(shock).target_player(P0).commit();
    runner
        .pass_holding_team()
        .expect("opposing team passes back");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "priority must return to the active representative, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), ["Sudden Shock"]);

    // Reach guards: the printed spell carries split second and is live on the
    // stack in the combat window.
    assert!(
        runner.state().objects[&shock]
            .keywords
            .iter()
            .any(|k| matches!(k, Keyword::SplitSecond)),
        "premise: the cast Sudden Shock carries split second"
    );
    assert!(
        engine::game::keywords::stack_has_split_second(runner.state()),
        "premise: split second is live on the stack"
    );
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);

    // Negative (offer): CR 702.61a + CR 702.49a — ninjutsu is an activated
    // ability that isn't a mana ability, so it can't be offered now.
    assert!(
        !offers_ninjutsu_for(&runner, P1, ninja),
        "CR 702.61a + CR 702.49a: ninjutsu must not be offered while Sudden Shock is on the stack"
    );
    // Negative (reducer): the activation is refused and mutates nothing.
    let err = game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::ActivateNinjutsu {
            ninjutsu_object_id: ninja,
            creature_to_return: attacker,
        },
    )
    .expect_err("CR 702.61a: ninjutsu can't be activated while Sudden Shock is on the stack");
    assert!(
        format!("{err:?}").contains("split second"),
        "unexpected rejection (want the split-second gate): {err:?}"
    );
    assert_eq!(
        runner.state().objects[&ninja].zone,
        Zone::Hand,
        "the refused activation must leave the ninja in hand"
    );
    assert_eq!(
        runner.state().objects[&attacker].zone,
        Zone::Battlefield,
        "the refused activation must leave the attacker in combat"
    );
    assert_eq!(runner.stack_names(), ["Sudden Shock"]);

    // The active team passes; all four have passed, so the Shock resolves.
    runner
        .pass_holding_team()
        .expect("active team passes; all four have passed");
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&shock].zone, Zone::Graveyard);
    // CR 117.4: only the top object resolves — the step does not end.
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    // CR 117.3b: the active player receives priority after the resolution.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "priority must return to the active player, got {:?}",
        runner.state().waiting_for
    );

    // Positive (restored): after a split-second spell resolves, ninjutsu is
    // offered again in the same step.
    assert!(
        offers_ninjutsu_for(&runner, P1, ninja),
        "the ninjutsu offer must return after Sudden Shock resolves"
    );

    // Apply through the authenticated boundary as the teammate.
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::ActivateNinjutsu {
            ninjutsu_object_id: ninja,
            creature_to_return: attacker,
        },
    )
    .expect("teammate ninjutsu activation must be accepted on team priority");
    assert_eq!(
        runner.state().objects[&attacker].zone,
        Zone::Hand,
        "the returned attacker is back in hand"
    );
    let ninja_obj = &runner.state().objects[&ninja];
    assert_eq!(ninja_obj.zone, Zone::Battlefield);
    assert!(ninja_obj.tapped, "the ninja enters tapped");
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat is still active");
    assert!(
        combat.attackers.iter().any(|a| a.object_id == ninja),
        "the ninja enters attacking"
    );
    assert!(
        !combat.attackers.iter().any(|a| a.object_id == attacker),
        "the returned attacker leaves combat"
    );
}

/// Scryfall-verified Oracle for Doomskar (KHM #009): "Destroy all
/// creatures.\nForetell {1}{W}{W} (During your turn, you may pay {2} and
/// exile this card from your hand face down. Cast it on a later turn for its
/// foretell cost.)" — identical to the in-repo foretell fixture.
const DOOMSKAR_ORACLE: &str = "Destroy all creatures.\nForetell {1}{W}{W} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";

/// CR 702.143a + CR 805.5a: a teammate may foretell on the team's turn.
#[test]
fn teammate_doomskar_foretell_accepted_on_team_priority() {
    let mut sc = team_turn_board();
    let doomskar = sc
        .add_spell_to_hand_from_oracle(P1, "Doomskar", false, DOOMSKAR_ORACLE)
        .id();
    let rep_doomskar = sc
        .add_spell_to_hand_from_oracle(P0, "Doomskar", false, DOOMSKAR_ORACLE)
        .id();
    let foe_doomskar = sc
        .add_spell_to_hand_from_oracle(P2, "Doomskar", false, DOOMSKAR_ORACLE)
        .id();
    let vanilla = sc.add_creature_to_hand(P1, "Vanilla Bear", 2, 2).id();
    for seat in [P0, P1, P2] {
        sc.with_mana_pool(
            seat,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ],
        );
    }
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    for (id, name) in [(doomskar, "P1"), (rep_doomskar, "P0"), (foe_doomskar, "P2")] {
        assert!(
            runner.state().objects[&id]
                .base_keywords
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Foretell(_))),
            "premise: the parsed {name} Doomskar carries its printed foretell keyword"
        );
    }

    // Positive: the teammate may foretell on the team's turn ...
    assert!(
        can_foretell_card(runner.state(), P1, doomskar),
        "P1 must be able to foretell on the team's turn"
    );
    // ... exactly as the representative may (reach-guard: the gate body runs,
    // not vacuously true for one seat).
    assert!(
        can_foretell_card(runner.state(), P0, rep_doomskar),
        "reach-guard: the representative may still foretell on its own turn"
    );
    // Hostile (team gate — P2 is funded, so only membership refuses): the
    // opponent may not foretell on P0's team turn.
    assert!(
        !can_foretell_card(runner.state(), P2, foe_doomskar),
        "P2 must not foretell on the opposing team's turn"
    );
    // Hostile (keyword gate): a card without foretell is not foretellable.
    assert!(
        !can_foretell_card(runner.state(), P1, vanilla),
        "a non-foretell card must not be foretellable"
    );

    let card_id = runner.state().objects[&doomskar].card_id;
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::Foretell {
            object_id: doomskar,
            card_id,
        },
    )
    .expect("teammate foretell must be accepted on team priority");
    let obj = &runner.state().objects[&doomskar];
    assert_eq!(obj.zone, Zone::Exile);
    assert!(obj.foretold, "the card is foretold in exile");
    assert!(obj.face_down, "the foretold card is exiled face down");
    assert!(
        !obj.casting_permissions.is_empty(),
        "the foretell permission is stamped"
    );
}

/// CR 805.5b: `pass_holding_team` skips already-passed teammates (never the
/// holder) and keeps the remaining passes' events.
#[test]
fn pass_holding_team_skips_passed_members_and_keeps_events() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // Pre-pass the representative through the authenticated boundary.
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("representative pass accepted");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the team must retain priority until every member passes, got {:?}",
        runner.state().waiting_for
    );
    let events = runner
        .pass_holding_team()
        .expect("the helper passes the rest of the holding team");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, GameEvent::PriorityPassed { .. })),
        "the teammate's pass events must be retained, got {events:?}"
    );

    // Hostile: the team still holds priority with every member's pass recorded
    // (CR 117.5: a trigger put on the stack hands priority back without
    // clearing them). The holder still holds priority, so its pass is
    // submitted (CR 117.3d) — a no-op here would leave every drain loop
    // spinning on an unchanged window. The team's pass completes and priority
    // leaves for the opposing team, without an error.
    let sc = team_turn_board();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.state_mut().priority_passes.insert(P0);
    runner.state_mut().priority_passes.insert(P1);
    let events = runner
        .pass_holding_team()
        .expect("a fully recorded team still passes without error");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, GameEvent::PriorityPassed { .. })),
        "the holder's pass must be submitted, got {events:?}"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player != P0 && player != P1
        ),
        "the window must leave the holding team, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 805.8: a whole-team controller's pass completes the team's pass — the
/// helper stops once the window leaves the team instead of submitting stale
/// passes into the next window, and keeps the events it collected.
#[test]
fn pass_holding_team_stops_when_a_controller_pass_leaves_the_team() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    // P2 controls the active team's decisions (CR 724): both members' passes
    // submit as P2, and P2's first pass records the whole team. Sync
    // re-derives the authorized submitter onto `priority_player`, as a
    // live controlled turn carries it.
    runner.state_mut().active_player = P0;
    runner.state_mut().turn_decision_controller = Some(P2);
    engine::game::public_state::sync_waiting_for(
        runner.state_mut(),
        &WaitingFor::Priority { player: P0 },
    );

    let events = runner
        .pass_holding_team()
        .expect("a controller-mapped window must complete");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, GameEvent::PriorityPassed { .. })),
        "the completing pass events must be kept, got {events:?}"
    );
    assert!(runner.state().priority_passes.contains(&P0));
    assert!(runner.state().priority_passes.contains(&P1));
    // The window advanced to the opposing team WITHOUT passing either head:
    // the helper stopped instead of submitting stale passes there.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "the team pass must advance to P2, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        !runner.state().priority_passes.contains(&P2),
        "P2 must not be passed by the helper's stale submission"
    );
    assert!(
        !runner.state().priority_passes.contains(&P3),
        "P3 must not be passed by the helper's stale submission"
    );
}

/// CR 805.8 + CR 724.5: a controller ON the controlled team answers the team's
/// windows with two passes, its own and then its teammate's. P0 controls its
/// teammate P1 (so P0 controls the team). P0's first pass records P0 and moves
/// the window to P1, which P0 answers. P0's second pass records P1, and the
/// team has passed. The same test pins the two shapes this must not change: an
/// opposing controller's bare pass records the whole team, and with no
/// controller the representative's repeat pass leaves the window on its
/// teammate (CR 805.5b).
#[test]
fn controller_on_the_team_passes_for_a_controlled_teammate() {
    let controlled_window = |controller: Option<PlayerId>| {
        let mut runner = team_turn_board().build();
        runner.state_mut().active_player = P0;
        runner.state_mut().turn_decision_controller = controller;
        engine::game::public_state::sync_waiting_for(
            runner.state_mut(),
            &WaitingFor::Priority { player: P0 },
        );
        runner
    };
    let holder = |runner: &GameRunner| match runner.state().waiting_for {
        WaitingFor::Priority { player } => player,
        ref other => panic!("expected a priority window, got {other:?}"),
    };

    // On-team controller: P0 controls the P0/P1 team.
    let mut runner = controlled_window(Some(P0));
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("P0 passes for itself");
    assert_eq!(passes_set(&runner), BTreeSet::from([P0]));
    assert_eq!(holder(&runner), P1, "reach guard: the window moves to P1");
    assert_eq!(
        pending_decision_bindings(runner.state()),
        vec![DecisionBinding {
            semantic_owner: P1,
            authorized_actor: P0,
        }],
        "reach guard: P0 answers P1's window"
    );
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("P0 passes for its controlled teammate");
    assert_eq!(
        passes_set(&runner),
        BTreeSet::from([P0, P1]),
        "P0's second pass is P1's"
    );
    assert_eq!(
        holder(&runner),
        P2,
        "the team has passed; P2's team is next"
    );

    // Opposing controller: P2's bare pass records the whole team.
    let mut runner = controlled_window(Some(P2));
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority)
        .expect("the opposing controller passes");
    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P1]));
    assert_eq!(holder(&runner), P2);

    // No controller: the representative's repeat pass is not P1's.
    let mut runner = controlled_window(None);
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("the representative passes");
    assert_eq!(holder(&runner), P1);
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("a repeat pass is accepted");
    assert_eq!(passes_set(&runner), BTreeSet::from([P0]));
    assert_eq!(holder(&runner), P1, "P1 still owes its own pass");
}

/// CR 805.5b + CR 805.8 + CR 724.5: seat-addressed passes preserve the named
/// seat. Bare submissions from the holding team choose holder-first, while
/// an opposing controller's bare submission records the whole team.
#[test]
fn pass_attribution_follows_the_addressing_mode() {
    use engine::game::interaction::bind_interaction_authority;
    use engine::game::turn_control::authorized_submitter_for_player;
    use engine::types::interaction::InteractionSessionId;

    #[derive(Clone, Copy, Debug)]
    enum EntryPath {
        Submitter,
        Seat,
        Interaction,
    }
    struct Row {
        name: &'static str,
        paths: &'static [EntryPath],
        controller: Option<PlayerId>,
        holder: PlayerId,
        passed: &'static [PlayerId],
        owner: PlayerId,
        expected_passes: &'static [PlayerId],
        next_holder: PlayerId,
    }
    let rows = [
        Row {
            name: "no controller, representative",
            paths: &[EntryPath::Submitter, EntryPath::Seat],
            controller: None,
            holder: P0,
            passed: &[],
            owner: P0,
            expected_passes: &[P0],
            next_holder: P1,
        },
        Row {
            name: "no controller, teammate",
            paths: &[EntryPath::Submitter, EntryPath::Seat],
            controller: None,
            holder: P1,
            passed: &[P0],
            owner: P1,
            expected_passes: &[P0, P1],
            next_holder: P2,
        },
        // The current-seat path cannot address the already-passed P0 while
        // P1 holds the window; this duplicate-pass row is submitter-only.
        Row {
            name: "no controller, repeat pass",
            paths: &[EntryPath::Submitter],
            controller: None,
            holder: P1,
            passed: &[P0],
            owner: P0,
            expected_passes: &[P0],
            next_holder: P1,
        },
        Row {
            name: "on-team controller, own window",
            paths: &[EntryPath::Submitter, EntryPath::Seat],
            controller: Some(P0),
            holder: P0,
            passed: &[],
            owner: P0,
            expected_passes: &[P0],
            next_holder: P1,
        },
        Row {
            name: "on-team controller, teammate window",
            paths: &[EntryPath::Submitter, EntryPath::Seat],
            controller: Some(P0),
            holder: P1,
            passed: &[P0],
            owner: P1,
            expected_passes: &[P0, P1],
            next_holder: P2,
        },
        Row {
            name: "off-team controller, bare pass",
            paths: &[EntryPath::Submitter],
            controller: Some(P2),
            holder: P0,
            passed: &[],
            owner: P0,
            expected_passes: &[P0, P1],
            next_holder: P2,
        },
        Row {
            name: "off-team controller, holder's slot",
            paths: &[EntryPath::Seat, EntryPath::Interaction],
            controller: Some(P2),
            holder: P0,
            passed: &[],
            owner: P0,
            expected_passes: &[P0],
            next_holder: P1,
        },
        Row {
            name: "off-team controller, non-holder's slot",
            paths: &[EntryPath::Interaction],
            controller: Some(P2),
            holder: P0,
            passed: &[],
            owner: P1,
            expected_passes: &[P1],
            next_holder: P0,
        },
        Row {
            name: "on-team controlled non-holder interaction",
            paths: &[EntryPath::Interaction],
            controller: Some(P0),
            holder: P0,
            passed: &[],
            owner: P1,
            expected_passes: &[P1],
            next_holder: P0,
        },
        Row {
            name: "on-team non-representative controller, own slot",
            paths: &[EntryPath::Interaction],
            controller: Some(P1),
            holder: P0,
            passed: &[],
            owner: P1,
            expected_passes: &[P1],
            next_holder: P0,
        },
        Row {
            name: "on-team non-representative controller, representative's slot",
            paths: &[
                EntryPath::Submitter,
                EntryPath::Seat,
                EntryPath::Interaction,
            ],
            controller: Some(P1),
            holder: P0,
            passed: &[],
            owner: P0,
            expected_passes: &[P0],
            next_holder: P1,
        },
    ];
    for row in rows {
        for &path in row.paths {
            let mut runner = team_turn_board().build();
            let state = runner.state_mut();
            state.active_player = P0;
            state.turn_decision_controller = row.controller;
            state.priority_passes.extend(row.passed.iter().copied());
            engine::game::public_state::sync_waiting_for(
                state,
                &WaitingFor::Priority { player: row.holder },
            );
            let context = format!("{}, {path:?}", row.name);
            assert_window(&runner, row.holder);
            assert_eq!(
                passes_set(&runner),
                row.passed.iter().copied().collect(),
                "reach guard: {context}"
            );
            let bindings = pending_decision_bindings(runner.state());
            for owner in [P0, P1]
                .into_iter()
                .filter(|seat| !row.passed.contains(seat))
            {
                assert!(
                    bindings.contains(&DecisionBinding {
                        semantic_owner: owner,
                        authorized_actor: row.controller.unwrap_or(owner),
                    }),
                    "reach guard: {context}, bindings {bindings:?}"
                );
            }
            let prior_ids = (row.controller == Some(P1) && matches!(path, EntryPath::Submitter))
                .then(|| {
                    bind_interaction_authority(
                        runner.state_mut(),
                        InteractionSessionId("pass-attribution".into()),
                    )
                    .expect("bind the priority slots before the submitter pass");
                    let slots = &runner.state().active_interaction_slots;
                    assert_eq!(slots.len(), 2, "reach guard: both team slots are bound");
                    slots
                        .iter()
                        .map(|slot| slot.interaction_id.clone())
                        .collect::<Vec<_>>()
                });
            let submitter = authorized_submitter_for_player(runner.state(), row.owner);
            let result = match path {
                EntryPath::Submitter => {
                    game_engine::apply(runner.state_mut(), submitter, GameAction::PassPriority)
                }
                EntryPath::Seat => {
                    game_engine::apply_as_current(runner.state_mut(), GameAction::PassPriority)
                }
                EntryPath::Interaction => game_engine::apply_interaction(
                    runner.state_mut(),
                    submitter,
                    row.owner,
                    GameAction::PassPriority,
                ),
            }
            .expect("the authorized pass is accepted");
            assert_eq!(
                passes_set(&runner),
                row.expected_passes.iter().copied().collect(),
                "{context}"
            );
            assert_window(&runner, row.next_holder);
            if let Some(prior_ids) = prior_ids {
                let slots = &runner.state().active_interaction_slots;
                assert_eq!(slots.len(), 2, "{context}: the team still has two slots");
                assert!(
                    slots
                        .iter()
                        .all(|slot| !prior_ids.contains(&slot.interaction_id)),
                    "{context}: the pass rotates all interaction IDs"
                );
            }
            // This event names the next priority holder, not the passing seat.
            let event_holders: Vec<_> = result
                .events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::PriorityPassed { player_id } => Some(*player_id),
                    _ => None,
                })
                .collect();
            assert_eq!(event_holders, vec![row.next_holder], "{context}");
        }
    }
}

/// CR 805.5b: an AI teammate's verified pass authorizes only that teammate.
/// P1's verified pass over an opposing spell must leave the human
/// representative P0 unpassed on the parked window and still able to
/// respond — the session records the semantic owner, never the
/// representative. Regression: recording the representative let P1's pass
/// authorize P0's automatic pass, so P0 never got to answer the Bolt.
#[test]
fn ai_teammate_verified_pass_leaves_representative_unpassed_and_able_to_respond() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    let counterspell = sc.add_real_card(P0, "Counterspell", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    let bolt = sc.add_bolt_to_hand(P2);
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let victim = sc.add_creature(P0, "Target", 0, 8).id();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // Hand priority to the opposing team so P2 can cast; the cast returns
    // priority to the active team's representative with the Bolt on the stack.
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "P2 must hold priority to cast, got {:?}",
        runner.state().waiting_for
    );
    let _committed = runner.cast(bolt).target_object(victim).commit();
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.controller == P2),
        "P2's Bolt must be on the stack"
    );
    // The cast leaves priority with the caster's team; pass it back so the
    // window parks on P0 with the Bolt still on the stack.
    runner
        .pass_holding_team()
        .expect("opposing team passes back");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.controller == P2),
        "the Bolt must survive the opposing team's passes"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "priority must return to the active representative, got {:?}",
        runner.state().waiting_for
    );

    // P1 (AI) takes the production verified-pass boundary.
    let contract = ai_support::AiDecisionContract::issue(runner.state(), P1);
    game_engine::apply_verified_ai_priority_pass(
        runner.state_mut(),
        P1,
        &contract,
        GameAction::PassPriority,
    )
    .expect("teammate verified pass must be accepted");

    // The pass is P1's alone: P0 stays unpassed on the parked window, and the
    // session records the semantic owner — never the representative.
    assert!(runner.state().priority_passes.contains(&P1));
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P1's verified pass must not pass for P0"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the window must stay parked on P0, got {:?}",
        runner.state().waiting_for
    );
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("the verified pass installs a rechecking session");
    assert!(
        session.verified_pass_owners.contains(&P1),
        "the session must record P1's authorization"
    );
    assert!(
        !session.verified_pass_owners.contains(&P0),
        "the session must not record P0 as verified"
    );

    // P0 can still respond: Counterspell over the Bolt is offered to P0.
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P0);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == counterspell
        )),
        "P0 must be offered Counterspell in response, got {actions:?}"
    );
}

#[test]
fn ai_verified_pass_of_a_controllers_own_slot_records_that_seat() {
    let (mut runner, _) = bolt_setup();
    runner.state_mut().turn_decision_controller = Some(P1);
    engine::game::public_state::sync_waiting_for(
        runner.state_mut(),
        &WaitingFor::Priority { player: P0 },
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        game_engine::verified_ai_stack_pass_player(runner.state(), &GameAction::PassPriority),
        Some(P0)
    );
    assert_eq!(
        pending_decision_bindings(runner.state()),
        [P0, P1].map(|semantic_owner| DecisionBinding {
            semantic_owner,
            authorized_actor: P1,
        })
    );
    let contract = ai_support::AiDecisionContract::issue(runner.state(), P1);
    assert_eq!(contract.authorized_actor, P1);
    game_engine::apply_verified_ai_priority_pass(
        runner.state_mut(),
        P1,
        &contract,
        GameAction::PassPriority,
    )
    .expect("the verified own-slot pass applies");

    assert_eq!(passes_set(&runner), BTreeSet::from([P1, P2, P3]));
    assert_window(&runner, P0);
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("the verified pass leaves a rechecking session");
    assert_eq!(session.verified_pass_owners, BTreeSet::from([P1]));
}

/// CR 709.5e + CR 805.5a: a teammate may unlock their own Room's door on the
/// team's turn while priority parks on the representative — the candidate
/// offer and the reducer validate agree. Regression: the offer went
/// team-aware while the validator still required the exact active player,
/// so the teammate's unlock was offered and then refused.
#[test]
fn teammate_room_unlock_offered_and_applies_on_team_priority() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    // Greenhouse {2}{G} // Rickety Gazebo {3}{G}: unlock the {2}{G} left door.
    let room = sc.add_real_card(P1, "Greenhouse", Zone::Battlefield, db);
    sc.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // Premise: fully locked on entry (neither half cast).
    assert!(
        !runner.state().objects[&room]
            .room_unlocks
            .unwrap_or_default()
            .is_unlocked(RoomDoor::Left),
        "premise: the left door starts locked"
    );
    // Offered to the teammate on the parked window.
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::UnlockRoomDoor { object_id, door }
                if *object_id == room && *door == RoomDoor::Left
        )),
        "P1 must be offered their Room's left door, got {actions:?}"
    );
    // Hostile (custody gate): the representative cannot unlock P1's Room.
    let rep_err = game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .expect_err("P0 must not unlock P1's Room");
    assert!(
        format!("{rep_err:?}").contains("controller"),
        "unexpected rejection (want the custody gate): {rep_err:?}"
    );

    // Applies as the teammate through the authenticated boundary.
    let before = runner.state().players[1].mana_pool.total();
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Left,
        },
    )
    .expect("teammate room unlock must be accepted on team priority");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ManaPayment { .. } => {
                game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
                    .expect("mana payment finalizes");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("settle passes");
            }
            other => panic!("unexpected prompt while unlocking: {other:?}"),
        }
    }
    assert!(
        runner.state().objects[&room]
            .room_unlocks
            .unwrap_or_default()
            .is_unlocked(RoomDoor::Left),
        "the left door must unlock"
    );
    assert_eq!(
        before - runner.state().players[1].mana_pool.total(),
        3,
        "CR 709.5e: the unlock pays the half's {{2}}{{G}}"
    );
}

// ===========================================================================
// Phase-2 (F3, PR #10984 r2): per-seat auto-pass + Resolve All ownership.
// Appended region: imports, VM-P1 helpers, rows VM-S1..VM-A1. Everything
// above this line is read-only for phase 2.
// ===========================================================================

use engine::types::ability::TargetRef;
use engine::types::actions::{ResolveAllConsentDecision, ResolveAllScope};
use engine::types::game_state::{
    AutoPassMode, AutoPassRequest, CastPaymentMode, FirstPass, StackResolutionPolicy, TurnBoundary,
};
use engine::types::phase::{PhaseStop, PhaseStopScope};
use std::collections::BTreeSet;

/// Staged object ids for the VM-P1 board.
struct BoltIds {
    /// P2's cast Bolt (on the stack after setup).
    bolt: ObjectId,
    /// P0's spare Bolt (clear-casts in S2/C1).
    p0_bolt: ObjectId,
    /// P1's spare Bolt (clear-cast in F2).
    p1_bolt: ObjectId,
    /// P1's Counterspell (deliberate cast in D1).
    p1_counterspell: ObjectId,
}

/// Stages the union of what the phase-2 rows need: P2 holds two printed
/// Bolts + 2 red (one to cast, one spare so P2 keeps a meaningful action
/// afterwards); P0 holds a Bolt + red; P1 holds a Bolt + red and
/// Counterspell + blue blue. Unused holdings are inert: the runner consults
/// preferences, never mere holdings. Returned pre-build for rows with
/// custom drive orders (R2); most rows use [`bolt_setup`] instead.
fn staged_bolt_scenario() -> (GameScenario, BoltIds) {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    let bolt = sc.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    sc.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    sc.with_mana_pool(
        P2,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let p0_bolt = sc.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let p1_bolt = sc.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let p1_counterspell = sc.add_real_card(P1, "Counterspell", Zone::Hand, db);
    sc.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    (
        sc,
        BoltIds {
            bolt,
            p0_bolt,
            p1_bolt,
            p1_counterspell,
        },
    )
}

/// Parks a fresh runner on P0's team window.
fn park_p0(runner: &mut GameRunner) {
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
}

/// VM-P1 shared board: P2 casts a printed Bolt at P0 through the pipeline,
/// then the opposing team hands priority back. Returns with `Priority{P0}`,
/// `passes == {P2, P3}`, `stack == [Bolt]`.
fn bolt_setup() -> (GameRunner, BoltIds) {
    let (sc, ids) = staged_bolt_scenario();
    let mut runner = sc.build();
    park_p0(&mut runner);
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "P2 must hold priority to cast, got {:?}",
        runner.state().waiting_for
    );
    let _committed = runner.cast(ids.bolt).target_player(P0).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    runner
        .pass_holding_team()
        .expect("opposing team passes back");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "priority must return to the active representative, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3]));
    (runner, ids)
}

/// Recorded passes as an exact set.
fn passes_set(runner: &GameRunner) -> BTreeSet<PlayerId> {
    runner.state().priority_passes.iter().copied().collect()
}

/// Begins a teammate's instant cast on a parked window through an explicit
/// apply (the fluent builder submits as the waiting player, so it cannot
/// cast a teammate's spell). The cast parks on the caster's targeting step;
/// [`teammate_cast_finish`] answers it.
fn teammate_cast_begin(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    game_engine::apply(
        runner.state_mut(),
        caster,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("teammate cast must be accepted on team priority");
}

/// Answers a begun teammate cast's targeting with `target` and finalizes a
/// pool payment if one surfaces.
fn teammate_cast_finish(runner: &mut GameRunner, caster: PlayerId, target: TargetRef) {
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                game_engine::apply(
                    runner.state_mut(),
                    caster,
                    GameAction::ChooseTarget {
                        target: Some(target.clone()),
                    },
                )
                .expect("teammate target must be accepted");
            }
            WaitingFor::ManaPayment { .. } => {
                game_engine::apply(runner.state_mut(), caster, GameAction::PassPriority)
                    .expect("pool payment finalizes");
            }
            _ => break,
        }
    }
}

/// Drives a teammate's instant cast on a parked window to commit.
fn teammate_cast(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId, target: TargetRef) {
    teammate_cast_begin(runner, caster, spell);
    teammate_cast_finish(runner, caster, target);
}

const SPELLJACK_ORACLE: &str = "Counter target spell. If that spell is countered this way, exile it instead of putting it into its owner's graveyard. You may play it without paying its mana cost for as long as it remains exiled. (If it has X in its mana cost, X is 0.)";

/// CR 112.2 + CR 603.2: the spell's owner stays the same when a teammate
/// casts it, so Nita triggers when her controller casts the exiled spell.
#[test]
fn nita_triggers_for_teammate_owned_spell_and_skips_own_spell() {
    use engine::game::casting::can_cast_object_now;
    use engine::types::ability::TargetRef;
    use engine::types::mana::{ManaCost, ManaCostShard};

    let mut scenario = team_turn_board();
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let nita = scenario.add_real_card(P0, "Nita, Forum Conciliator", Zone::Battlefield, db);
    let spelljack = scenario
        .add_spell_to_hand_from_oracle(P0, "Spelljack", true, SPELLJACK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Blue; 3],
        })
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Red],
        })
        .id();
    let target = scenario.add_vanilla(P2, 0, 8);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 6],
    );
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();

    teammate_cast(&mut runner, P1, bolt, TargetRef::Object(target));
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Stack);
    teammate_cast(&mut runner, P0, spelljack, TargetRef::Object(bolt));
    assert_eq!(runner.state().objects[&spelljack].zone, Zone::Stack);
    assert_eq!(
        runner.state().stack.len(),
        2,
        "casting the controller's own Spelljack must leave only the two spells"
    );
    runner.resolve_top();
    assert_eq!(runner.state().objects[&spelljack].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());

    let exiled_bolt = &runner.state().objects[&bolt];
    assert_eq!(exiled_bolt.zone, Zone::Exile);
    assert_eq!(exiled_bolt.owner, P1);
    assert!(can_cast_object_now(runner.state(), P0, bolt));
    let outcome = runner.cast(bolt).target_object(target).resolve();
    outcome.assert_zone(&[bolt], Zone::Graveyard);
    outcome.assert_stack_size(0);
    outcome.assert_power_toughness(nita, 3, 4);
}

// CR 108.3 + CR 601.2a: the recast spell keeps its owner and is controlled
// by the player casting it. Gonti awards the Treasure to that player.
fn gonti_with_spelljack(mut scenario: GameScenario, caster: PlayerId, owner: PlayerId) {
    use engine::types::mana::{ManaCost, ManaCostShard};

    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(
            P0,
            "Gonti, Night Minister",
            3,
            4,
            "Whenever a player casts a spell they don't own, that player creates a Treasure token.\nWhenever a creature deals combat damage to one of your opponents, its controller looks at the top card of that opponent's library and exiles it face down. They may play that card for as long as it remains exiled. Mana of any type can be spent to cast a spell this way.",
        )
        .as_legendary()
        .with_subtypes(vec!["Aetherborn", "Rogue"])
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black; 2],
        });
    let spelljack = scenario
        .add_spell_to_hand_from_oracle(caster, "Spelljack", true, SPELLJACK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Blue; 3],
        })
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            owner,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Red],
        })
        .id();
    let target = scenario.add_vanilla(P0, 0, 8);
    scenario.with_mana_pool(
        caster,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 6],
    );
    scenario.with_mana_pool(
        owner,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();

    teammate_cast(&mut runner, owner, bolt, TargetRef::Object(target));
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    if caster == P1 {
        runner
            .pass_holding_team()
            .expect("pass to Spelljack's caster");
    }
    teammate_cast(&mut runner, caster, spelljack, TargetRef::Object(bolt));
    let own_spell_stack = runner.stack_names();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&bolt].owner, owner);
    if caster == P1 {
        runner
            .pass_holding_team()
            .expect("pass to Lightning Bolt's new caster");
    }
    teammate_cast(&mut runner, caster, bolt, TargetRef::Object(target));
    assert_eq!(
        runner.stack_names(),
        ["Lightning Bolt", "Gonti, Night Minister"]
    );
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    let treasures: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Battlefield && obj.is_token && obj.name == "Treasure Token")
        .map(|obj| (obj.owner, obj.controller))
        .collect();
    assert_eq!(own_spell_stack, ["Lightning Bolt", "Spelljack"]);
    assert_eq!(treasures, [(caster, caster)]);
}

#[test]
fn gonti_rewards_casting_a_teammates_spell() {
    gonti_with_spelljack(team_turn_board(), P0, P1);
}

#[test]
fn gonti_rewards_opponent_casting_gonti_controllers_spell() {
    gonti_with_spelljack(GameScenario::new(), P1, P0);
}

/// VM-S1 (F3/D2.2): a teammate's direct auto-pass stores under the teammate's
/// own key, and the boundary runner consumes the teammate's own pass. CR
/// 805.5b: per-seat decision bookkeeping on a shared team turn.
#[test]
fn teammate_direct_auto_pass_stores_own_key_and_passes_own_seat() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    park_p0(&mut runner);

    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("teammate auto-pass install must be accepted");
    // Reach: accepted on the parked window with an empty stack.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the window must stay parked on P0, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "reach: the board stays bare"
    );
    // The preference is P1's alone.
    assert_eq!(
        runner.state().auto_pass.get(&P1),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "P1's install must store under P1"
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "P1's install must not store under P0"
    );
    // ... and the runner consumed P1's own pass.
    assert!(
        runner.state().priority_passes.contains(&P1),
        "P1's install must pass for P1"
    );
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P1's install must not pass for P0"
    );
    // Hostile: P0 still holds a live window with its own actions.
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P0);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, GameAction::PassPriority)),
        "P0 must still be offered its own pass, got {actions:?}"
    );
}

/// VM-S2 (F3/D2.2): a teammate's UntilStackEmpty on a nonempty stack
/// preserves the representative's live session and merges the teammate's own
/// key into the teardown baseline. CR 805.5b.
#[test]
fn teammate_until_stack_empty_preserves_session_and_merges_baseline() {
    let (mut runner, ids) = bolt_setup();
    // P0 clear-casts Bolt 2 at P2: passes clear, the stack grows to two, the
    // window stays with the caster.
    let life_p2_before = runner.state().players[2].life;
    let _committed = runner.cast(ids.p0_bolt).target_player(P2).commit();
    assert!(
        runner.state().priority_passes.is_empty(),
        "reach: the cast clears passes"
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach: two Bolts on the stack"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "reach: the caster keeps the window, got {:?}",
        runner.state().waiting_for
    );

    // P0 installs: canonical session {P0} + P0's immediate own pass.
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P0 install must be accepted");
    // Reach pre-P1-install: session live, window P1 (P0 passed), passes == {P0}.
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("reach: P0 install opens the session");
    assert_eq!(session.representatives, BTreeSet::from([P0]));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "reach: pre-P1-install window P1, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P0]));

    // P1 installs its own UntilStackEmpty.
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P1 install must be accepted");
    // Post: the install passes immediately for P1 (P1 holds its own window)
    // and the drive stops at P2's meaningful action with the session intact.
    assert_eq!(runner.state().stack.len(), 2, "nothing resolves on install");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "post: window P2, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P1]));
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("the session survives P1's install");
    assert_eq!(session.representatives, BTreeSet::from([P0]));
    assert!(
        matches!(
            runner.state().auto_pass.get(&P1),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 2,
                ..
            })
        ),
        "the live map holds P1's own key, got {:?}",
        runner.state().auto_pass.get(&P1)
    );
    assert!(
        session.auto_pass_overlay.baseline.contains_key(&P1),
        "the baseline merged P1's key"
    );
    assert_eq!(
        runner.state().players[2].life,
        life_p2_before,
        "reach: no Bolt resolved yet"
    );
}

/// VM-R1 (F3/D2.3): the runner drives an unpassed member from its own
/// preference. P0 passes manually; P1's inserted UntilStackEmpty carries the
/// round home and the Bolt resolves. CR 805.5b + CR 117.4.
#[test]
fn runner_drives_unpassed_teammate_by_own_preference() {
    let (mut runner, _) = bolt_setup();
    // Reach: the helper parked P0 with the opposing team passed and [Bolt].
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "reach: window P0, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3]));
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    // Direct insert: installing through apply would record P1's pass during
    // setup, but the beat needs P1 unpassed.
    runner.state_mut().auto_pass.insert(
        P1,
        AutoPassMode::UntilStackEmpty {
            initial_stack_len: 1,
            policy: StackResolutionPolicy::Committed,
        },
    );
    assert!(
        matches!(
            runner.state().auto_pass.get(&P1),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                ..
            })
        ),
        "reach: P1's own key live"
    );
    assert!(
        !runner.state().priority_passes.contains(&P1),
        "reach: P1 unpassed"
    );
    let life_p0_before = runner.state().players[0].life;

    // Beat: P0's manual pass. The runner must drive P1 from P1's preference,
    // not re-pass P0. (Both passes being accepted is the behavioral proof the
    // divergence latch gates nothing here.)
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    // The round completed: empty stack and Bolt damage on P0.
    assert!(
        runner.state().stack.is_empty(),
        "the Bolt must resolve, stack: {:?}",
        runner.stack_names()
    );
    assert_eq!(
        runner.state().players[0].life,
        life_p0_before - 3,
        "Bolt deals 3 to P0"
    );
}

/// VM-R2 (F3/D2.3): no cross-seat Exit shortcut. P3's standing preference
/// never passes P0's window: the handoff back records only its own seats.
/// Team 0 stays bare (no holdings, no preferences) so the base code's
/// session seam would drive P0 — the revert-failing beat.
#[test]
fn opposing_teammate_preference_never_passes_this_window() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    let bolt = sc.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    park_p0(&mut runner);
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    let _committed = runner.cast(bolt).target_player(P0).commit();
    // P3 installs its own UntilStackEmpty on the nonempty stack.
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P3 install must be accepted");

    // Beat: the handoff back to team 0.
    runner.pass_holding_team().expect("handoff back");
    // Discriminating assert first: the base session seam records P0 here.
    assert_eq!(
        passes_set(&runner),
        BTreeSet::from([P2, P3]),
        "only the handoff's own seats pass"
    );
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P0 must stay unpassed"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    // Reach: P3's own key live, window P0, team 0 bare of preferences.
    assert!(
        matches!(
            runner.state().auto_pass.get(&P3),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                ..
            })
        ),
        "reach: P3's own key live, got {:?}",
        runner.state().auto_pass
    );
    assert_eq!(
        runner.state().auto_pass.len(),
        1,
        "reach: bare-team premises"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "reach: window P0, got {:?}",
        runner.state().waiting_for
    );

    // Tail: P1 installs its own UntilStackEmpty; the runner drives P1 from
    // it while P0 stays unpassed.
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P1 install must be accepted");
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "tail: P1's own key live"
    );
    assert!(
        runner.state().priority_passes.contains(&P1),
        "tail: the runner drove P1 from its own preference"
    );
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "tail: P0 still unpassed"
    );
}

/// VM-R3 (F3/D2.3): the runner continues across a round boundary while its
/// passes grow, and terminates at the next team's bare seats. P3's pass
/// completes the round and advances the phase; P0/P1's boundary preferences
/// re-pass their team on the fresh window; P2's window stops the drive.
#[test]
fn runner_continues_across_round_boundary_stops_at_next_team() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    park_p0(&mut runner);
    // Direct inserts: installing through apply would self-record passes.
    runner.state_mut().auto_pass.insert(
        P0,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    runner.state_mut().auto_pass.insert(
        P1,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );
    runner.pass_holding_team().expect("team 0 passes");
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes");
    // Reach pre: {P0,P1,P2} with the window rotated to P3, who still owes.
    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P1, P2]));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P3
        ),
        "reach: window P3, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);

    // Beat: P3's pass completes the round and advances the phase.
    game_engine::apply(runner.state_mut(), P3, GameAction::PassPriority).expect("P3 passes");
    assert_eq!(
        passes_set(&runner),
        BTreeSet::from([P0, P1]),
        "the runner re-passed team 0 on the fresh window"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "the drive terminates at P2's bare window, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().phase,
        Phase::BeginCombat,
        "the completed round advanced the phase"
    );
    // Reach post: preferences live, no phase stops.
    assert!(
        runner.state().auto_pass.contains_key(&P0) && runner.state().auto_pass.contains_key(&P1),
        "reach: post prefs live"
    );
    assert!(
        runner.state().phase_stops.is_empty(),
        "reach: phase stops empty"
    );
}

/// VM-F2 (F3/D2.4): the resolution decrement tests the key itself — a
/// teammate's own baseline advances while the representative's overlay key
/// is skipped. CR 805.5b: overlay entries are exactly the session
/// representatives' keys.
#[test]
fn resolution_decrement_advances_teammate_key_skips_overlay() {
    let (mut runner, ids) = bolt_setup();
    // P1 clear-casts Bolt 2 at P3 through explicit teammate applies.
    teammate_cast(&mut runner, P1, ids.p1_bolt, TargetRef::Player(P3));
    // Reach: [B1, B2], Priority{P1}, passes cleared.
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Lightning Bolt"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "reach: the caster holds the window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "reach: the cast clears passes"
    );
    // P1 + P0 install their own UntilStackEmpty preferences. P1 installs
    // first, while the window is still its team's: after P0's install the
    // runner parks the window on P2, where P1 may no longer submit.
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P1 install must be accepted");
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P0 install must be accepted");
    assert!(
        runner.state().stack_resolution_session.is_some(),
        "reach: live session"
    );
    let life_p3_before = runner.state().players[3].life;

    // Complete the round manually: P2, P3 pass; B2 resolves; the cascade
    // stops at P2's meaningful action.
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes");
    game_engine::apply(runner.state_mut(), P3, GameAction::PassPriority).expect("P3 passes");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        runner.state().players[3].life,
        life_p3_before - 3,
        "B2 dealt its damage"
    );
    assert!(
        runner.state().stack_resolution_session.is_some(),
        "reach: live session"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "reach: the cascade stops at P2, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P1]));
    // The teammate's key decremented 2 -> 1; the overlay key skipped.
    assert!(
        matches!(
            runner.state().auto_pass.get(&P1),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                ..
            })
        ),
        "P1's baseline must decrement to 1, got {:?}",
        runner.state().auto_pass.get(&P1)
    );
    assert!(
        matches!(
            runner.state().auto_pass.get(&P0),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 2,
                ..
            })
        ),
        "reach: P0's overlay key stays at 2, got {:?}",
        runner.state().auto_pass.get(&P0)
    );
}

/// VM-C1 (F3/D2.5): a teammate's cancel removes only its own preference
/// (live map + baseline) while the representative's session runs on. CR
/// 805.5b: cancel revokes the acting seat's preference; teardown is
/// team-level, by self-membership.
#[test]
fn teammate_cancel_removes_only_own_key_session_survives() {
    let (mut runner, ids) = bolt_setup();
    // P0 clear-casts Bolt 2 at P2: passes {}, len 2, window P0.
    let _committed = runner.cast(ids.p0_bolt).target_player(P2).commit();
    assert!(
        runner.state().priority_passes.is_empty(),
        "reach: the cast clears passes"
    );
    assert_eq!(runner.state().stack.len(), 2);
    // P0 installs: passes {P0}, session {P0}, window rotates to P1, who owes.
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P0 install must be accepted");
    assert_eq!(passes_set(&runner), BTreeSet::from([P0]));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "reach: pre-P1-install window P1, got {:?}",
        runner.state().waiting_for
    );
    // P1 installs its turn boundary. P1 holds its own window, so the install
    // passes immediately for P1 through the session (no separate manual pass:
    // a boundary preference breaks over another seat's spell, which is why
    // the install's own immediate pass — not the runner — records it).
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("P1 install must be accepted");
    // Reach pre-cancel: session + P1 + window P2 + passes {P0,P1}.
    assert!(
        runner.state().stack_resolution_session.is_some(),
        "reach: session live pre-cancel"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "reach: P1's key live pre-cancel"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "reach: window P2 pre-cancel, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P1]));

    // Beat: P1 cancels its own preference.
    game_engine::apply(runner.state_mut(), P1, GameAction::CancelAutoPass)
        .expect("P1 cancel must be accepted");
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("the session survives P1's cancel");
    assert_eq!(session.representatives, BTreeSet::from([P0]));
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "P1's live key must be removed"
    );
    assert!(
        !session.auto_pass_overlay.baseline.contains_key(&P1),
        "P1's baseline key must be removed"
    );
    // Post: passes preserved, window P2.
    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P1]));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "post: window P2, got {:?}",
        runner.state().waiting_for
    );
}

/// VM-C2 (F3/D2.5+D2.7): a pending-consent cancel mirrors the actor's own
/// key, and the decline rollback restores every seat but that one.
#[test]
fn pending_consent_cancel_and_decline_restore_only_other_seats() {
    let (mut runner, _) = bolt_setup();
    // Direct inserts: installing through apply would self-record passes.
    runner.state_mut().auto_pass.insert(
        P0,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    runner.state_mut().auto_pass.insert(
        P1,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );
    // P0 opens Shared Resolve All: the baseline snapshots {P0, P1} and P2
    // is queued for consent.
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        },
    )
    .expect("P0 opens Shared consent");
    // Reach pre: consent queued at P2 with the full baseline.
    let epoch = match runner.state().waiting_for.clone() {
        WaitingFor::ResolveAllConsent {
            epoch,
            representative,
        } => {
            assert_eq!(representative, P2, "reach: P2 queued for consent");
            epoch
        }
        other => panic!("reach: ResolveAllConsent{{P2}}, got {other:?}"),
    };
    {
        let run = runner
            .state()
            .resolve_all_consent_run
            .as_ref()
            .expect("reach: run live");
        let baseline = run
            .auto_pass_baseline
            .as_ref()
            .expect("reach: baseline snapshotted");
        assert_eq!(baseline.len(), 2, "reach: baseline holds both seats");
        assert!(baseline.contains_key(&P0) && baseline.contains_key(&P1));
    }
    // P1 cancels its own preference mid-consent.
    game_engine::apply(runner.state_mut(), P1, GameAction::CancelAutoPass)
        .expect("P1 cancels mid-consent");
    // P2 declines: rollback restores the baseline minus P1.
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Decline,
        },
    )
    .expect("P2 declines");
    // Only P0's preference survives, exactly.
    assert_eq!(
        runner.state().auto_pass.len(),
        1,
        "only one preference survives the rollback, got {:?}",
        runner.state().auto_pass
    );
    assert_eq!(
        runner.state().auto_pass.get(&P0),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        })
    );
    // Reach post: the priority snapshot restored the helper window.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "post: window P0, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3]));
}

/// VM-D1 (F3/D2.5): a teammate's deliberate cast revokes only its own
/// preference; the representative's survives. No session live. CR 805.5b.
#[test]
fn teammate_deliberate_cast_revokes_only_own_preference() {
    let (mut runner, ids) = bolt_setup();
    // Direct inserts: P0-EOC + P1-MNTS.
    runner.state_mut().auto_pass.insert(
        P0,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    runner.state_mut().auto_pass.insert(
        P1,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );
    // Reach pre: both keys live on the helper window.
    assert!(runner.state().auto_pass.contains_key(&P0));
    assert!(runner.state().auto_pass.contains_key(&P1));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "reach: window P0, got {:?}",
        runner.state().waiting_for
    );

    // Beat: P1 casts Counterspell at the Bolt.
    teammate_cast(
        &mut runner,
        P1,
        ids.p1_counterspell,
        TargetRef::Object(ids.bolt),
    );
    // Post: [Bolt, Counterspell], Priority{P1}, passes cleared.
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Counterspell"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "post: the caster holds the window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "post: passes cleared"
    );
    // Only P0's preference survives the deliberate cast.
    assert_eq!(
        runner.state().auto_pass.get(&P0),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "P0's preference must survive P1's cast"
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "P1's own preference must be revoked by its cast"
    );
}

/// VM-D1b (F3/D2.5 + mirror): a teammate's deliberate cast with a live
/// session mirror-scrubs only the teammate's key instead of tearing the
/// session down — so when the new top fence-teardowns the cohort, the
/// restore resurrects nothing. (Deviation from the plan's tap beat:
/// teammate mana taps are rejected by the engine's mana custody rule and
/// PlayLand needs an empty stack, so the cast is the only viable deliberate
/// beat; the mirror seam under test is unchanged.)
#[test]
fn teammate_deliberate_cast_with_live_session_mirror_scrubs() {
    let (mut runner, ids) = bolt_setup();
    runner.state_mut().auto_pass.insert(
        P1,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P0 install must be accepted");
    // Reach pre: session {P0}, both keys live, P1 merged into the baseline.
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("reach: P0 install opens the session");
    assert_eq!(session.representatives, BTreeSet::from([P0]));
    assert!(runner.state().auto_pass.contains_key(&P0));
    assert!(runner.state().auto_pass.contains_key(&P1));
    assert!(session.auto_pass_overlay.baseline.contains_key(&P1));

    // Beat: P1 deliberately casts Bolt 2 at P3.
    teammate_cast_begin(&mut runner, P1, ids.p1_bolt);
    // Mid (discriminating): the cast parked on P1's targeting step with the
    // session live and P1 mirror-scrubbed — the targeting apply below would
    // remove P1's key in both versions, so the seam is observed here.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == P1
        ),
        "mid: the cast parks on P1 targeting, got {:?}",
        runner.state().waiting_for
    );
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("mid: no deliberate teardown — the session lives");
    assert_eq!(session.representatives, BTreeSet::from([P0]));
    assert_eq!(
        runner.state().auto_pass.len(),
        1,
        "mid: only P0's overlay survives the mirror scrub, got {:?}",
        runner.state().auto_pass
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "mid: P1's live key is mirror-scrubbed"
    );
    assert!(
        session.auto_pass_overlay.baseline.is_empty(),
        "mid: P1's baseline key is mirror-scrubbed"
    );
    teammate_cast_finish(&mut runner, P1, TargetRef::Player(P3));
    // Post: [B1, B2], Priority{P1}, passes cleared.
    assert_eq!(runner.stack_names(), ["Lightning Bolt", "Lightning Bolt"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "post: the caster holds the window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "post: passes cleared"
    );
    // The new top fence-tore the cohort down (reach: the restore ran, so the
    // emptiness below is non-vacuous) and resurrected nothing: P1's key was
    // mirror-scrubbed from both representations instead of restored.
    assert!(
        runner.state().stack_resolution_session.is_none(),
        "reach: the fence teardown ran"
    );
    assert!(
        runner.state().auto_pass.is_empty(),
        "no preference may survive the mirror-scrubbed restore, got {:?}",
        runner.state().auto_pass
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "P1's revoked key must not be resurrected"
    );
}

/// VM-B1 (F3/D2.6): a teammate's unlimited Own Resolve All is exactly their
/// own UntilStackEmpty install — no consent run, no session. CR 805.5b.
#[test]
fn teammate_unlimited_own_begin_is_own_until_stack_empty() {
    let (mut runner, _) = bolt_setup();
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P1 begins Own");
    assert!(
        matches!(
            runner.state().auto_pass.get(&P1),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                ..
            })
        ),
        "P1's Begin must install P1's own USE, got {:?}",
        runner.state().auto_pass.get(&P1)
    );
    assert!(
        runner.state().priority_passes.contains(&P1),
        "P1's Begin must pass for P1"
    );
    assert!(
        runner.state().resolve_all_consent_run.is_none(),
        "no consent run for a teammate Own entry"
    );
    assert!(
        runner.state().stack_resolution_session.is_none(),
        "no session for a teammate Own entry"
    );
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P0 must stay unpassed"
    );
    // Reach: the Bolt still awaits, window retained on P0.
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "reach: window P0, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 805.5b + CR 117.1 + CR 805.5a: a Full Control teammate's Resolve All is
/// a seat-local request, not the team's stack-resolution run, and Full
/// Control ends it at once. P0 (Standard) holds the team window over the
/// Bolt; P1 sets Full Control and begins Resolve All. Neither seat has a run
/// or is published a run pause: each gets the ordinary Resolve, and their two
/// passes resolve the Bolt.
#[test]
fn full_control_teammate_resolve_all_publishes_no_run_pause() {
    use engine::game::derived_views::{derive_filtered_views, PassDestination};
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::game_state::PriorityPassingMode;

    let (mut runner, _) = bolt_setup();
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P1 may choose Full Control");
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P1 begins Own");
    assert!(
        runner.state().stack_resolution_session.is_none(),
        "reach guard: a teammate's Own entry installs no team run"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    let snapshot = |runner: &GameRunner, seat: PlayerId| {
        let filtered = filter_state_for_viewer(runner.state(), seat);
        derive_filtered_views(runner.state(), &filtered, Some(seat))
    };
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "Full Control ends P1's own request"
    );
    for seat in [P0, P1] {
        let views = snapshot(&runner, seat);
        assert_eq!(views.stack_run_pause, None);
        assert_eq!(views.pass_destination, Some(PassDestination::Resolve));
    }

    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("P0 passes the team window");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    let teammate = snapshot(&runner, P1);
    assert_eq!(teammate.stack_run_pause, None);
    assert_eq!(teammate.pass_destination, Some(PassDestination::Resolve));
    game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(
        runner.stack_names().is_empty(),
        "the Bolt resolves once both teammates have passed"
    );
}

/// CR 805.5b + CR 117.1 + CR 117.4: the team's representative owns the run. P0
/// (the representative, on Full Control) begins Own Resolve All over the Bolt
/// and is published the pause with the Resolve offered. Its teammate and both
/// opponents are published none. The wire carries `stack_run_pause` as the bare
/// string "FullControl" for P0 and omits the key for another viewer. Passing
/// through resolves the Bolt and clears the field and the overlay.
#[test]
fn full_control_representative_run_publishes_the_pause_to_its_seat_only() {
    use engine::game::derived_views::{
        derive_filtered_views, ClientGameStateRef, PassDestination, StackRunPause,
    };
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::game_state::{AutoPassMode, PriorityPassingMode};

    let (mut runner, _) = bolt_setup();
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 may choose Full Control");
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("the representative begins Own");
    assert!(
        runner.state().stack_resolution_session.is_some(),
        "reach guard: the representative's run is installed"
    );
    assert!(
        matches!(
            runner.state().auto_pass.get(&P0),
            Some(AutoPassMode::UntilStackEmpty { .. })
        ),
        "reach guard: P0 carries the run's overlay"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));

    let snapshot = |runner: &GameRunner, seat: PlayerId| {
        let filtered = filter_state_for_viewer(runner.state(), seat);
        let views = derive_filtered_views(runner.state(), &filtered, Some(seat));
        let wire = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            runner.state(),
            &filtered,
            Some(seat),
        ))
        .expect("the client envelope serializes");
        (views, wire)
    };
    let (own, own_wire) = snapshot(&runner, P0);
    assert_eq!(own.stack_run_pause, Some(StackRunPause::FullControl));
    assert_eq!(own.pass_destination, Some(PassDestination::Resolve));
    assert_eq!(
        own_wire["derived"]["stack_run_pause"],
        serde_json::json!("FullControl")
    );
    for seat in [P1, P2, P3] {
        let (views, wire) = snapshot(&runner, seat);
        assert_eq!(views.stack_run_pause, None, "seat {seat:?} gets no pause");
        assert!(
            wire["derived"].get("stack_run_pause").is_none(),
            "seat {seat:?}: the key is absent on the wire"
        );
    }

    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    for seat in [P1, P2, P3] {
        assert_eq!(snapshot(&runner, seat).0.stack_run_pause, None);
    }
    if !runner.stack_names().is_empty() {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P1
            ),
            "the team's window moved to P1, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            snapshot(&runner, P0).0.stack_run_pause,
            None,
            "P1 answers its own window, so P0 gets no pause"
        );
        game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
            .expect("the teammate passes");
    }
    assert!(
        runner.stack_names().is_empty(),
        "the Bolt resolves once the team has passed"
    );
    let (after, after_wire) = snapshot(&runner, P0);
    assert_eq!(after.stack_run_pause, None, "the pause ends with the stack");
    assert!(after_wire["derived"].get("stack_run_pause").is_none());
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "the overlay ends with the stack"
    );
    assert!(runner.state().stack_resolution_session.is_none());
}

/// CR 805.5b + CR 117.1: the representative P0's own Full Control run, with
/// its teammate P1 on Full Control too. After P0's pass the run stops at P1's
/// window on P1's own Full Control. P1 answers that window itself, so P0, who
/// owns the run, gets no pause there, and P1, who owns no run, gets none
/// either. P1's pass resolves the Bolt and the run ends.
#[test]
fn full_control_representative_run_parked_at_a_full_control_teammate_publishes_no_pause() {
    use engine::game::derived_views::{derive_filtered_views, StackRunPause};
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::game_state::{AutoPassMode, PriorityPassingMode};

    let (mut runner, _) = bolt_setup();
    for seat in [P0, P1] {
        game_engine::apply(
            runner.state_mut(),
            seat,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::FullControl,
                boundary: None,
            },
        )
        .expect("a seat may choose Full Control");
    }
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("the representative begins Own");
    let pause = |runner: &GameRunner, seat: PlayerId| {
        let filtered = filter_state_for_viewer(runner.state(), seat);
        derive_filtered_views(runner.state(), &filtered, Some(seat)).stack_run_pause
    };
    assert_eq!(
        pause(&runner, P0),
        Some(StackRunPause::FullControl),
        "reach guard: P0's run pauses at P0's own window"
    );

    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "reach guard: the run stops at P1's window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            runner.state().auto_pass.get(&P0),
            Some(AutoPassMode::UntilStackEmpty { .. })
        ),
        "reach guard: P0's run is still up"
    );
    assert_eq!(pause(&runner, P0), None, "P1 answers its own window");
    assert_eq!(pause(&runner, P1), None, "P1 owns no run");

    game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
    assert!(
        runner.stack_names().is_empty(),
        "the Bolt resolves once the team has passed"
    );
    assert!(runner.state().stack_resolution_session.is_none());
    assert_eq!(pause(&runner, P0), None);
}

/// CR 117.1 + CR 805.5b: a standing teammate passes while the representative's
/// own Full Control run keeps the window. At rest the session's Pause arm,
/// rather than the scan's paused-representative skip, supplies the held seat.
#[test]
fn full_control_representative_run_stays_paused_after_a_standing_teammate_passes() {
    use engine::game::derived_views::{derive_filtered_views, StackRunPause};
    use engine::game::visibility::filter_state_for_viewer;

    let (mut runner, _) = bolt_setup();
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 chooses Full Control");
    select_auto_pass_mode(&mut runner, P1);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P0 begins its own run");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_window(&runner, P0);
    assert_eq!(passes_set(&runner), BTreeSet::from([P1, P2, P3]));
    assert!(runner.state().stack_resolution_session.is_some());
    for seat in [P0, P1] {
        let filtered = filter_state_for_viewer(runner.state(), seat);
        let views = derive_filtered_views(runner.state(), &filtered, Some(seat));
        assert_eq!(
            views.stack_run_pause,
            (seat == P0).then_some(StackRunPause::FullControl),
            "only the Full Control run owner sees the pause"
        );
    }
}

/// CR 117.1 + CR 805.5b: a standing teammate's phase stop scrubs its request
/// without recording its pass. Replanning the settled window then drives that
/// unarmed standing seat, so the projection must retain the representative's
/// Full Control pause through the Drive fallback.
#[test]
fn full_control_representative_run_pause_survives_a_standing_teammates_phase_stop() {
    use engine::game::derived_views::{derive_filtered_views, StackRunPause};
    use engine::game::visibility::filter_state_for_viewer;

    let (mut runner, _) = bolt_setup();
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 chooses Full Control");
    let phase = runner.state().phase;
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P1 sets a stop at this window");
    // Arm before selecting standing Auto-pass: P0 holds this window and the
    // request must survive until the representative's run consults the scan.
    arm_auto_pass(
        &mut runner,
        P1,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::Unconditional,
        },
    );
    assert!(
        matches!(
            runner.state().auto_pass.get(&P1),
            Some(AutoPassMode::UntilTurnBoundary { .. })
        ),
        "reach guard: P1's request is armed before the session starts"
    );
    select_auto_pass_mode(&mut runner, P1);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P0 begins its own run");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_window(&runner, P0);
    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3]));
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "reach guard: the stopped-standing tail scrubbed P1 without passing it"
    );
    assert_eq!(
        runner.state().priority_passing_mode(P1),
        PriorityPassingMode::AutoPass
    );
    assert!(runner.state().stack_resolution_session.is_some());
    assert!(
        matches!(
            runner.state().auto_pass.get(&P0),
            Some(AutoPassMode::UntilStackEmpty {
                policy: StackResolutionPolicy::Committed,
                ..
            })
        ),
        "reach guard: P0's committed run remains installed"
    );
    for seat in [P0, P1] {
        let filtered = filter_state_for_viewer(runner.state(), seat);
        let views = derive_filtered_views(runner.state(), &filtered, Some(seat));
        assert_eq!(
            views.stack_run_pause,
            (seat == P0).then_some(StackRunPause::FullControl),
            "the stopped teammate cannot hide the representative's pause"
        );
    }
}

/// VM-B2/B3 (F3/D2.6): a teammate's Shared or limited Resolve All is refused
/// before any mutation; the window is left healthy enough to finish the
/// round. CR 805.5b: one seat never binds another's passes.
#[test]
fn teammate_shared_or_limited_begin_refused_without_mutation() {
    for (scope, max_resolutions) in [
        (ResolveAllScope::Shared, 0u32),
        (ResolveAllScope::Own, 3u32),
    ] {
        let (mut runner, _) = bolt_setup();
        game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
        assert_eq!(
            passes_set(&runner),
            BTreeSet::from([P2, P3, P0]),
            "reach: {scope:?}/{max_resolutions}"
        );
        let err = game_engine::apply(
            runner.state_mut(),
            P1,
            GameAction::BeginResolveAll {
                max_resolutions,
                scope,
            },
        )
        .expect_err("teammate Shared/limited Begin must be refused");
        assert!(
            format!("{err:?}").contains("ActionNotAllowed"),
            "unexpected refusal (want ActionNotAllowed): {err:?}"
        );
        // Refused pre-mutation: pass state, preferences, run, window.
        assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3, P0]));
        assert!(
            runner.state().auto_pass.is_empty(),
            "no preference may be stored by a refused Begin"
        );
        assert!(runner.state().resolve_all_consent_run.is_none());
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P1
            ),
            "window P1, got {:?}",
            runner.state().waiting_for
        );
        // Tail: P1's manual pass completes the round; the Bolt resolves.
        let life_p0_before = runner.state().players[0].life;
        game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
        assert!(
            runner.state().stack.is_empty(),
            "the Bolt must resolve, stack: {:?}",
            runner.stack_names()
        );
        assert_eq!(
            runner.state().players[0].life,
            life_p0_before - 3,
            "Bolt deals 3 to P0"
        );
    }
}

/// VM-A1 (F3/D2.7): a Declare prompt's auto-pass stores under the prompt
/// seat — the non-representative blocker's key, never the representative's.
/// The representative's attacker prompt stores under itself, unchanged.
#[test]
fn declare_prompts_store_under_prompt_seat() {
    let mut sc = team_turn_board();
    let raider = sc.add_creature(P2, "P2 Raider", 2, 2).id();
    let guardian = sc.add_creature(P1, "P1 Guardian", 1, 3).id();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    // Stops keep both imperative prompts parked: a turn boundary would
    // otherwise auto-submit the attacker declaration, and an attacker-less
    // board would auto-submit the blockers.
    runner.state_mut().phase_stops.insert(
        P1,
        vec![PhaseStop {
            phase: Phase::DeclareBlockers,
            scope: PhaseStopScope::AllTurns,
        }],
    );
    runner.state_mut().phase_stops.insert(
        P0,
        vec![PhaseStop {
            phase: Phase::DeclareAttackers,
            scope: PhaseStopScope::AllTurns,
        }],
    );

    // Blockers half: imperative DeclareBlockers{P1}.
    runner.state_mut().phase = Phase::DeclareBlockers;
    runner.state_mut().waiting_for = WaitingFor::DeclareBlockers {
        player: P1,
        valid_blocker_ids: vec![guardian],
        valid_block_targets: Default::default(),
        block_requirements: Default::default(),
        blocker_constraints: Default::default(),
        must_be_blocked_targets: Default::default(),
        block_capacities: Default::default(),
        block_draft_rooms: Default::default(),
    };
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("blocker auto-pass must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P1
        ),
        "reach: the blocker prompt stands, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().auto_pass.get(&P1),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "the blocker prompt must store under P1"
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "the blocker prompt must not store under P0"
    );
    let err = game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect_err("UntilStackEmpty must be refused while declaring blockers");
    assert!(
        format!("{err:?}").contains("ActionNotAllowed"),
        "unexpected refusal (want ActionNotAllowed): {err:?}"
    );

    // Attackers half: imperative DeclareAttackers{P0} (representative path).
    runner.state_mut().phase = Phase::DeclareAttackers;
    runner.state_mut().waiting_for = WaitingFor::DeclareAttackers {
        player: P0,
        valid_attacker_ids: vec![raider],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("attacker auto-pass must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "reach: the attacker prompt stands, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().auto_pass.get(&P0),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "the attacker prompt must store under P0"
    );
    let err = game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect_err("UntilStackEmpty must be refused while declaring attackers");
    assert!(
        format!("{err:?}").contains("ActionNotAllowed"),
        "unexpected refusal (want ActionNotAllowed): {err:?}"
    );
}

/// VM-M1: printed Mindslaver → controlled team turn → the authority pairs
/// each owner with the controller, and the derived view publishes the same
/// pairs on the wire shape (CR 724.1/724.5/805.8/117.4).
#[test]
fn mindslaver_controlled_team_pairs_each_owner_with_controller() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    let mindslaver = sc.add_real_card(P2, "Mindslaver", Zone::Battlefield, db);
    sc.with_mana_pool(
        P2,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = sc.build();
    park_p0(&mut runner);
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "P2 must hold priority to activate, got {:?}",
        runner.state().waiting_for
    );

    // Activate Mindslaver targeting P1 through the production pipeline. The
    // sacrifice is declared via `pay_with` (E0a): the self-sacrifice cost
    // surfaces as a `PayCost` window the driver answers from it.
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();

    // The activation resolved: P1's team is scheduled under P2, anchored to
    // the team's representative (CR 805.8).
    assert_eq!(
        runner.state().scheduled_turn_controls.len(),
        1,
        "reach: the activation resolved and scheduled control"
    );
    assert_eq!(
        runner.state().scheduled_turn_controls[0].target_player,
        P0,
        "CR 805.8: controlling P1 anchors to the P0/P1 team representative"
    );
    assert_eq!(
        runner.state().scheduled_turn_controls[0].controller,
        P2,
        "reach: P2 is the scheduled controller"
    );

    // Advance two turns: the P0-team turn ends, the P2-team turn passes, and
    // the P0-team turn begins under P2's control (CR 724.1).
    let mut events = Vec::new();
    start_next_turn(runner.state_mut(), &mut events);
    assert_eq!(
        runner.state().active_player,
        P2,
        "reach: the first advance reaches the P2-team turn"
    );
    start_next_turn(runner.state_mut(), &mut events);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach: the second advance returns to the P0-team turn"
    );
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P2),
        "CR 724.1: the scheduled control is active on the controlled turn"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the controlled turn parks priority on P0, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "reach: the stack is empty on the controlled window"
    );

    // The authority pairs each owner with the controller.
    let expected = vec![
        DecisionBinding {
            semantic_owner: P0,
            authorized_actor: P2,
        },
        DecisionBinding {
            semantic_owner: P1,
            authorized_actor: P2,
        },
    ];
    assert_eq!(pending_decision_bindings(runner.state()), expected);
    // The derived view publishes the same pairs.
    assert_eq!(
        derive_views(runner.state(), None).priority_decision_bindings,
        expected
    );
    // Serde keys pin the TS contract.
    assert_eq!(
        serde_json::to_value(pending_decision_bindings(runner.state())[0])
            .expect("a binding serializes"),
        serde_json::json!({"semantic_owner": 0, "authorized_actor": 2})
    );

    // Completion tail: P2's pass is the team's pass (CR 805.8) — the whole
    // team records, the window advances to P2, and the opposing window is
    // uncontrolled.
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority)
        .expect("the controller's pass must apply");
    assert_eq!(
        passes_set(&runner),
        BTreeSet::from([P0, P1]),
        "CR 805.8: the controller's pass records the whole team"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "the window must advance to P2, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        pending_decision_bindings(runner.state()),
        vec![
            DecisionBinding {
                semantic_owner: P2,
                authorized_actor: P2,
            },
            DecisionBinding {
                semantic_owner: P3,
                authorized_actor: P3,
            },
        ],
        "control is released for the opposing window"
    );
}

/// CR 805.5b: P1's direct UntilStackEmpty install on the Bolt window records
/// P1 alone and preserves P0's Counterspell decision — and the runner keeps
/// honoring P1's preference afterwards without repeatedly passing the
/// holder. Regression (maintainer Review-2 F3): P1's install was proven to
/// record P1 alone, but nothing proved P0's Counterspell decision survived
/// on the Bolt window with P0 holding Counterspell + {U}{U}.
#[test]
fn teammate_until_stack_empty_preserves_representative_counterspell_on_bolt_window() {
    // The bolt_setup window, plus P0 holding Counterspell + {U}{U}.
    // bolt_setup builds internally, so stage pre-build through the same
    // public builders it uses (staged_bolt_scenario + :625's Counterspell
    // staging on P0), then drive identically.
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let (mut sc, ids) = staged_bolt_scenario();
    let p0_counterspell = sc.add_real_card(P0, "Counterspell", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = sc.build();
    park_p0(&mut runner);
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2
        ),
        "P2 must hold priority to cast, got {:?}",
        runner.state().waiting_for
    );
    let _committed = runner.cast(ids.bolt).target_player(P0).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    runner
        .pass_holding_team()
        .expect("opposing team passes back");
    // Reach-guard: Priority{P0}, stack [Bolt], passes {P2,P3}, and P0 holds
    // Counterspell + UU.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "reach: window P0, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3]));
    assert_eq!(
        runner.state().objects[&p0_counterspell].zone,
        Zone::Hand,
        "reach: P0 holds Counterspell"
    );
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        2,
        "reach: P0 holds {{U}}{{U}}"
    );

    // P1 installs its own UntilStackEmpty through the authenticated boundary
    // (mirror VM-S1's apply).
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    )
    .expect("P1 install must be accepted");

    // The install records P1 alone: passes gain exactly P1, the preference
    // stores under P1's own key, and P0 stays unpassed on the parked window.
    assert_eq!(
        passes_set(&runner),
        BTreeSet::from([P2, P3, P1]),
        "P1's install must add exactly P1's pass"
    );
    assert!(
        matches!(
            runner.state().auto_pass.get(&P1),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                ..
            })
        ),
        "P1's install must store under P1, got {:?}",
        runner.state().auto_pass.get(&P1)
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "P1's install must not store under P0"
    );
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P1's install must not pass for P0"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the window must stay parked on P0, got {:?}",
        runner.state().waiting_for
    );

    // P0's Counterspell decision survives: Counterspell over the Bolt is
    // still offered to P0 (mirror :625's offer assertion).
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P0);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == p0_counterspell
        )),
        "P0 must still be offered Counterspell in response, got {actions:?}"
    );

    // Honor P1's preference: P1 re-submits its pass through the authenticated
    // boundary. The re-pass is idempotent (P1 already passed) but re-runs the
    // boundary runner — the second scan must again decline to pass P0 from
    // P1's preference. (Not pass_holding_team: the helper always submits the
    // holder's own pass, which would complete the round and resolve the Bolt,
    // making Counterspell legally unofferable on the empty stack.)
    game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("P1's re-pass must be accepted on the shared window");
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P0 must stay unpassed"
    );
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P0);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == p0_counterspell
        )),
        "P0 must still be offered Counterspell after the drive, got {actions:?}"
    );
    assert_eq!(
        passes_set(&runner),
        BTreeSet::from([P2, P3, P1]),
        "P0's pass must never be recorded"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the window must stay parked on P0, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        runner.state().priority_passes.contains(&P1),
        "P1's preference must stay honored"
    );
}

// Review-3 (F1, F2) regression imports.
use engine::game::companion::can_activate_companion;
use engine::game::deck_loading::DeckEntry;
use engine::game::players::team_life_total;
use engine::types::card::CardFace;
use engine::types::display_only::DisplayOnly;
use engine::types::game_state::PriorityPassingMode;
use engine::types::player::CompanionInfo;

/// Parks P0 with two Soul Warden triggers on the stack ("Whenever another
/// creature enters, you gain 1 life.") from P0's Raise the Alarm ("Create two
/// 1/1 white Soldier creature tokens."), installs P0's Own Resolve All
/// (Committed) session, and drives one unanimous pass cycle: the session
/// auto-drives P0's own pass, then P1/P2/P3 pass explicitly. Returns the
/// runner with the batch consumed, plus P1's Stifle ("Counter target activated
/// or triggered ability. (Mana abilities can't be targeted.)").
fn committed_warden_pass_cycle(full_control_p1: bool) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    sc.add_real_card(P0, "Soul Warden", Zone::Battlefield, db);
    let alarm = sc.add_real_card(P0, "Raise the Alarm", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
        ],
    );
    let stifle = sc.add_real_card(P1, "Stifle", Zone::Hand, db);
    sc.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    park_p0(&mut runner);
    if full_control_p1 {
        game_engine::apply(
            runner.state_mut(),
            P1,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::FullControl,
                boundary: None,
            },
        )
        .expect("P1 enables Full Control");
    }

    // P0 casts Raise the Alarm; both teams pass so it resolves.
    let _committed = runner.cast(alarm).commit();
    assert_eq!(runner.stack_names(), ["Raise the Alarm"]);
    runner
        .pass_holding_team()
        .expect("active team passes over the Alarm");
    runner
        .pass_holding_team()
        .expect("opposing team passes; the Alarm resolves");
    // The Alarm resolved into two Soldier tokens and two identical Warden
    // triggers, which queue without an ordering prompt (nothing to order).
    assert_eq!(runner.stack_names(), ["Soul Warden", "Soul Warden"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "priority must return to P0, got {:?}",
        runner.state().waiting_for
    );

    // P0 chooses resolve-until-stack-empty; the session auto-drives P0's own
    // pass, then P1/P2/P3 pass explicitly: one unanimous pass cycle.
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P0 begins Own Resolve All");
    assert!(
        runner.state().priority_passes.contains(&P0),
        "the session must auto-drive P0's own pass"
    );
    for (seat, name) in [(P1, "P1"), (P2, "P2"), (P3, "P3")] {
        game_engine::apply(runner.state_mut(), seat, GameAction::PassPriority)
            .unwrap_or_else(|err| panic!("{name} passes explicitly: {err:?}"));
    }
    (runner, stifle)
}

/// CR 733.2b + CR 805.5b: a Committed batch checks Full Control for every
/// living member of each participant's team, not just the representatives.
/// With P1's Full Control on, one unanimous pass cycle resolves exactly one
/// Warden trigger and leaves the second pending with Stifle castable.
/// Regression (maintainer Review-3 F1): the authorization read only P0 and
/// P2, so both triggers resolved and P1 never got the window after the first.
#[test]
fn committed_batch_stops_for_teammate_full_control_window() {
    let (mut runner, stifle) = committed_warden_pass_cycle(true);

    assert_eq!(
        runner.stack_names(),
        ["Soul Warden"],
        "exactly one trigger must resolve under the unanimous cycle"
    );
    assert_eq!(
        team_life_total(runner.state(), P0),
        31,
        "one resolved trigger gains exactly 1 team life"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "priority must reach P1's Full Control window with the second trigger pending, got {:?}",
        runner.state().waiting_for
    );

    // P1 Stifles the pending trigger through the public boundary.
    let pending = runner
        .state()
        .stack
        .back()
        .expect("the second trigger stays pending")
        .id;
    teammate_cast(&mut runner, P1, stifle, TargetRef::Object(pending));
    assert_eq!(runner.stack_names(), ["Soul Warden", "Stifle"]);
    runner
        .pass_holding_team()
        .expect("first pass round over Stifle");
    runner
        .pass_holding_team()
        .expect("second pass round; Stifle resolves");
    assert!(
        runner.state().stack.is_empty(),
        "Stifle must counter the pending trigger"
    );
    assert_eq!(
        team_life_total(runner.state(), P0),
        31,
        "the countered trigger gains no life"
    );
    assert_eq!(
        runner.state().objects[&stifle].zone,
        Zone::Graveyard,
        "Stifle must have been cast"
    );
}

/// Control for `committed_batch_stops_for_teammate_full_control_window`: with
/// no Full Control anywhere, the same unanimous cycle batches both triggers.
/// Without this row the main test could pass vacuously (a session that never
/// batches also leaves "one pending" false — the limit must demonstrably be
/// the Full Control check, not a session that resolves one at a time anyway).
#[test]
fn committed_batch_without_full_control_resolves_both_triggers() {
    let (runner, _) = committed_warden_pass_cycle(false);

    assert!(
        runner.state().stack.is_empty(),
        "both triggers must resolve without Full Control, got {:?}",
        runner.stack_names()
    );
    assert_eq!(
        team_life_total(runner.state(), P0),
        32,
        "both resolved triggers gain exactly 2 team life"
    );
}

/// Declares Kaheera, the Orphanguard as `player`'s companion (fixture setup:
/// the deckbuilding condition is not under test). Kaheera's Oracle text
/// (client/public/card-data.json): "Companion — Each creature card in your
/// starting deck is a Cat, Elemental, Nightmare, Dinosaur, or Beast card. (If
/// this card is your chosen companion, you may put it into your hand from
/// outside the game for {3} as a sorcery.)"
fn set_declared_kaheera(runner: &mut GameRunner, player: PlayerId) {
    runner.state_mut().players[player.0 as usize].companion = Some(CompanionInfo {
        card: DeckEntry {
            card: CardFace {
                name: "Kaheera, the Orphanguard".to_string(),
                ..Default::default()
            },
            count: 1,
        },
        used: false,
        printing: DisplayOnly::default(),
    });
}

/// Stages a team main-phase window with an empty stack, priority parked on
/// P0, and `player` holding 3 green in pool for the {3} companion cost.
fn kaheera_board(player: PlayerId) -> GameRunner {
    let mut sc = team_turn_board();
    sc.with_mana_pool(
        player,
        vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = sc.build();
    park_p0(&mut runner);
    set_declared_kaheera(&mut runner, player);
    assert!(
        runner.state().stack.is_empty(),
        "the companion window needs an empty stack"
    );
    runner
}

/// CR 116.2g + CR 702.139a + CR 805.5a: P1's companion special action is
/// offered and accepted on the team's main phase while priority is parked on
/// P0. Regression (maintainer Review-3 F2): the timing check required the
/// exact active player, so the teammate was never offered the action and a
/// direct submission failed because the active seat is P0.
#[test]
fn teammate_companion_offered_and_accepted_on_team_main_phase() {
    let mut runner = kaheera_board(P1);

    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, GameAction::CompanionToHand)),
        "P1 must be offered the companion action on the team's turn, got {actions:?}"
    );
    let result = game_engine::apply(runner.state_mut(), P1, GameAction::CompanionToHand)
        .expect("teammate companion action must be accepted on team priority");
    assert!(
        runner.state().players[P1.0 as usize]
            .companion
            .as_ref()
            .is_some_and(|companion| companion.used),
        "the companion must be marked used"
    );
    assert!(
        runner.state().objects.values().any(|object| {
            object.owner == P1
                && object.zone == Zone::Hand
                && object.name == "Kaheera, the Orphanguard"
        }),
        "Kaheera must move to P1's hand"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].mana_pool.total(),
        0,
        "the {{3}} companion cost must be paid"
    );
    assert!(
        result.events.iter().any(|event| matches!(
            event,
            GameEvent::CompanionMovedToHand { player, card_name }
                if *player == P1 && card_name == "Kaheera, the Orphanguard"
        )),
        "the companion move must emit its event"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "post: the actor holds the window, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 116.2g + CR 805.5a: the teammate's companion action stays refused on
/// the opposing team's turn. P2's own offer on the same window is the reach
/// guard: the window supports companion offers, only the team scoping
/// excludes P1.
#[test]
fn teammate_companion_refused_on_opposing_team_turn() {
    let mut runner = kaheera_board(P1);
    runner.state_mut().players[P2.0 as usize]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    runner.state_mut().players[P2.0 as usize]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    runner.state_mut().players[P2.0 as usize]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    set_declared_kaheera(&mut runner, P2);
    // The opposing team's main-phase window, empty stack.
    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P2;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P2 };

    let (p2_actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P2);
    assert!(
        p2_actions
            .iter()
            .any(|action| matches!(action, GameAction::CompanionToHand)),
        "reach guard: P2 must be offered the companion action on its own turn, got {p2_actions:?}"
    );
    assert!(
        !can_activate_companion(runner.state(), P1),
        "P1's companion timing must fail on the opposing team's turn"
    );
    let (p1_actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        !p1_actions
            .iter()
            .any(|action| matches!(action, GameAction::CompanionToHand)),
        "P1 must not be offered the companion action on the opposing turn"
    );
    assert!(
        game_engine::apply(runner.state_mut(), P1, GameAction::CompanionToHand).is_err(),
        "the public boundary must refuse P1's companion action on the opposing turn"
    );
    assert!(
        runner.state().players[P1.0 as usize]
            .companion
            .as_ref()
            .is_some_and(|companion| !companion.used),
        "the refused action must not mark the companion used"
    );
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|object| object.name != "Kaheera, the Orphanguard"
                || object.zone != Zone::Hand
                || object.owner != P1),
        "the refused action must not move Kaheera to P1's hand"
    );
}

/// CR 116.2g + CR 805.5a: the teammate's companion action stays refused
/// outside main phases, even on the team's own turn with team priority. P1 is
/// an authorized submitter on this window, so the refusal error proves the
/// attempt reached the sorcery-speed timing check.
#[test]
fn teammate_companion_refused_outside_main_phase() {
    let mut runner = kaheera_board(P1);
    runner.state_mut().phase = Phase::Upkeep;
    // Reach guards: the companion is declared, unused and funded; the stack
    // is empty; P0's team holds its own turn and priority.
    assert!(
        runner.state().players[P1.0 as usize]
            .companion
            .as_ref()
            .is_some_and(|companion| !companion.used),
        "reach guard: P1's companion is declared and unused"
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].mana_pool.total(),
        3,
        "reach guard: P1 can pay {{3}}"
    );
    assert!(runner.state().stack.is_empty(), "reach guard: empty stack");
    assert_eq!(runner.state().active_player, P0, "reach guard: own turn");

    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, GameAction::CompanionToHand)),
        "P1 must not be offered the companion action outside main phases"
    );
    let err = game_engine::apply(runner.state_mut(), P1, GameAction::CompanionToHand)
        .expect_err("the public boundary must refuse the companion action outside main phases");
    assert!(
        matches!(err, game_engine::EngineError::InvalidAction(ref msg) if msg.contains("sorcery speed")),
        "the refusal must come from the timing check, got {err:?}"
    );
}

/// CR 805.5b: after the representative passes, the window moves to the
/// teammate who still owes a decision — it must not park back on the
/// already-passed representative.
///
/// Regression: the window parked on the representative, so single-seat
/// consumers (human clients key their prompt and auto-pass beat off
/// `waiting_for.player`) re-passed the recorded pass forever while the
/// teammate was never prompted — a 2HG Commander game looped priority to
/// player 1 with `priority_pass_count` climbing (160 in the report) and
/// could not proceed.
#[test]
fn representative_pass_moves_window_to_unpassed_teammate() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // The representative passes: the TEAM retains priority, but the window
    // names the teammate who still owes a decision.
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("representative pass accepted");
    assert_eq!(passes_set(&runner), BTreeSet::from([P0]));
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "the window must move to the unpassed teammate, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().priority_player, P1);

    // The prompted teammate is offered its pass ...
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, GameAction::PassPriority)),
        "P1 must be offered its pass while holding the window, got {actions:?}"
    );

    // ... while a duplicate pass from the already-passed representative
    // (a client's auto-pass beat firing before it sees the new window)
    // leaves the window on the teammate.
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("duplicate representative pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "a duplicate pass must not move the window off the teammate, got {:?}",
        runner.state().waiting_for
    );

    // The teammate passes: the team is complete, so the opposing team
    // receives priority.
    game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("teammate pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P2 || player == P3
        ),
        "opposing team must receive priority after both teammates pass, got {:?}",
        runner.state().waiting_for
    );
}

/// The reported stuck in-memory window heals on the next pass: `Priority { P0 }`
/// with `{P0, P2, P3}` recorded and P1 owing must hand the window to P1 —
/// the seat whose pass can still advance the team — instead of re-parking
/// on the already-passed P0.
#[test]
fn stuck_parked_window_advances_to_teammate_who_owes() {
    let sc = team_turn_board();
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.state_mut().priority_passes.insert(P0);
    runner.state_mut().priority_passes.insert(P2);
    runner.state_mut().priority_passes.insert(P3);

    // The already-passed representative passes again (the client's
    // auto-pass beat): the window must move to P1, who still owes.
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("representative pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "the stuck window must advance to the teammate who owes, got {:?}",
        runner.state().waiting_for
    );

    // P1's pass completes every living player: the all-passed event fires
    // (records reset) and the step advances with an empty stack.
    game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority)
        .expect("teammate pass accepted");
    assert!(
        runner.state().priority_passes.is_empty(),
        "all four passes must reset the pass records, got {:?}",
        runner.state().priority_passes
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the game must hold a fresh priority window, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 805.4a + CR 810.2: on a shared Two-Headed Giant team turn the rotated
/// window evaluates phase-stop scope and SkipLowUse against the window seat's
/// team turn, not the seat's identity. CR 805.5b: each pass hands the window
/// to the teammate who still owes. CR 120.3a: Lightning Bolt's 3 damage is
/// the meaningful action SkipLowUse must skip (Phase C reach reasoning only).
#[test]
fn rotated_window_evaluates_phase_stops_and_low_use_on_team_turn() {
    use engine::types::game_state::PriorityPassingMode;
    use engine::types::phase::{PhaseStop, PhaseStopScope};

    // Phase A: upkeep, P0 passes, the window rotates to P1, and P1's OwnTurn
    // upkeep stop holds the rotated window. The Mountain is staged as setup,
    // not a play (land play is already covered by
    // `teammate_land_play_accepted_on_team_priority`); with P1's hand empty
    // the stop is the only hold source.
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::Upkeep);
    sc.add_basic_land(P1, ManaColor::Red);
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.state_mut().phase_stops.insert(
        P1,
        vec![PhaseStop {
            phase: Phase::Upkeep,
            scope: PhaseStopScope::OwnTurn,
        }],
    );
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("representative pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "rotation must hand the window to P1, got {:?}",
        runner.state().waiting_for
    );
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        !ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
        "P1's OwnTurn upkeep stop must hold the rotated window on the team turn"
    );
    // Reach-guard: with the stop removed the empty window recommends
    // auto-pass (post-fix via the G2 fast path, at BASE via the tail).
    runner.state_mut().phase_stops.remove(&P1);
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
        "reach: with no stop the empty rotated window must recommend auto-pass"
    );

    // Phase B, own team turn: on the same window P1's OpponentsTurns stop
    // must NOT fire — the window sits on P1's own team turn.
    runner.state_mut().phase_stops.insert(
        P1,
        vec![PhaseStop {
            phase: Phase::Upkeep,
            scope: PhaseStopScope::OpponentsTurns,
        }],
    );
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
        "P1's OpponentsTurns stop must not fire on the own team turn"
    );

    // Phase B, opposing team turn: active P2 with the window driven
    // P2 -> P3 -> P0 -> P1, so P1 holds a window on the opposing team's
    // turn and the same OpponentsTurns stop fires.
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::Upkeep);
    sc.add_basic_land(P1, ManaColor::Red);
    let mut runner = sc.build();
    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P2;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P2 };
    runner.state_mut().phase_stops.insert(
        P1,
        vec![PhaseStop {
            phase: Phase::Upkeep,
            scope: PhaseStopScope::OpponentsTurns,
        }],
    );
    for (seat, name, next) in [(P2, "P2", P3), (P3, "P3", P0), (P0, "P0", P1)] {
        game_engine::apply(runner.state_mut(), seat, GameAction::PassPriority)
            .unwrap_or_else(|err| panic!("{name} passes: {err:?}"));
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == next
            ),
            "after {name} passes the window must name {next:?}, got {:?}",
            runner.state().waiting_for
        );
    }
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        !ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
        "P1's OpponentsTurns stop must fire on the opposing team's turn"
    );

    // Phase C: the End step defeats the G2 fast path (Upkeep/Draw only), so a
    // window with a feasibly castable Bolt isolates SkipLowUse: the mode
    // skips the meaningful-action window on the own team turn. Why End, not
    // Upkeep: G2 fast-passes Upkeep/Draw under both modes, which would hide
    // the rung under test.
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    sc.add_basic_land(P1, ManaColor::Red);
    sc.add_spell_to_hand_from_oracle(
        P1,
        "Lightning Bolt",
        true,
        "Lightning Bolt deals 3 damage to any target.",
    );
    sc.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner
        .state_mut()
        .priority_passing_modes
        .insert(P1, PriorityPassingMode::SkipLowUseWindows);
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("representative pass accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "rotation must hand the window to P1, got {:?}",
        runner.state().waiting_for
    );
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
        "SkipLowUse must skip the End-step window on the own team turn"
    );
    // Reach-guard: the same window in Standard mode holds (post-fix via
    // own-castability, at BASE via #4388), proving the Bolt window is meaningful.
    runner.state_mut().priority_passing_modes.remove(&P1);
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        !ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
        "reach: Standard mode must hold the Bolt window"
    );
}

// ===========================================================================
// A teammate on standing Auto-pass behind a holder that keeps its window.
// ===========================================================================

fn select_auto_pass_mode(runner: &mut GameRunner, seat: PlayerId) {
    engine::game::engine::select_priority_passing_mode(
        runner.state_mut(),
        seat,
        PriorityPassingMode::AutoPass,
    )
    .expect("a seat may always set its own mode");
}

fn arm_auto_pass(runner: &mut GameRunner, seat: PlayerId, mode: AutoPassRequest) {
    game_engine::apply(runner.state_mut(), seat, GameAction::SetAutoPass { mode })
        .expect("a seat may arm a request on its team's window");
}

fn assert_window(runner: &GameRunner, seat: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == seat
        ),
        "expected the window on {seat:?}, got {:?}",
        runner.state().waiting_for
    );
}

fn offers_cast(runner: &GameRunner, viewer: PlayerId, spell: ObjectId) -> bool {
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), viewer);
    actions.iter().any(|action| {
        matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == spell
        )
    })
}

/// CR 805.5b + CR 117.3d: the holder's Pass turn request stops at an opposing
/// spell and keeps the holder's window. The teammate on standing Auto-pass still
/// passes from its own setting, at both turn boundaries.
#[test]
fn a_stopped_pass_turn_request_does_not_stop_an_auto_pass_teammate() {
    for until in [
        TurnBoundary::EndOfCurrentTurn,
        TurnBoundary::MyNextTurnStart,
    ] {
        let (sc, ids) = staged_bolt_scenario();
        let mut runner = sc.build();
        park_p0(&mut runner);
        select_auto_pass_mode(&mut runner, P1);
        arm_auto_pass(
            &mut runner,
            P0,
            AutoPassRequest::UntilTurnBoundary {
                until,
                first_pass: Default::default(),
            },
        );
        assert_window(&runner, P2);
        let _committed = runner.cast(ids.bolt).target_player(P0).commit();
        assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

        runner
            .pass_holding_team()
            .expect("opposing team passes back");

        assert_eq!(
            passes_set(&runner),
            BTreeSet::from([P2, P3, P1]),
            "{until:?}"
        );
        assert_window(&runner, P0);
        assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
        assert_eq!(
            runner.state().auto_pass.get(&P0),
            Some(&AutoPassMode::UntilTurnBoundary { until }),
            "the holder's request stays stored"
        );
        assert!(offers_cast(&runner, P0, ids.p0_bolt), "{until:?}");
        let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
        assert!(
            !ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions),
            "P1 has already passed"
        );
    }
}

/// CR 805.5b + CR 117.3d: a holder on Auto-pass whose window carries a legacy
/// latch keeps it, and the teammate on standing Auto-pass still passes.
#[test]
fn a_legacy_latched_holder_does_not_stop_an_auto_pass_teammate() {
    let (sc, ids) = staged_bolt_scenario();
    let mut runner = sc.build();
    park_p0(&mut runner);
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert_window(&runner, P2);
    let _committed = runner.cast(ids.bolt).target_player(P0).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    select_auto_pass_mode(&mut runner, P0);
    select_auto_pass_mode(&mut runner, P1);
    // Only a save or record from the previous reading carries the latch.
    runner.state_mut().priority_passing_interrupted.insert(P0);

    runner
        .pass_holding_team()
        .expect("opposing team passes back");

    assert!(
        runner.state().priority_passing_interrupted.contains(&P0),
        "reach: P0's latch is live"
    );
    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3, P1]));
    assert_window(&runner, P0);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(offers_cast(&runner, P0, ids.p0_bolt));
}

/// CR 507.2 + CR 805.5b + CR 117.3d: the holder's phase stop ends its Pass turn
/// request at beginning of combat. The request is dropped, the window stays the
/// holder's, and the teammate on standing Auto-pass still passes.
#[test]
fn a_phase_stop_ending_the_holders_request_does_not_stop_an_auto_pass_teammate() {
    let (sc, _) = staged_bolt_scenario();
    let mut runner = sc.build();
    park_p0(&mut runner);
    select_auto_pass_mode(&mut runner, P1);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::BeginCombat,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P0 sets a stop at beginning of combat");
    arm_auto_pass(
        &mut runner,
        P0,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    );
    assert_window(&runner, P2);

    runner.pass_holding_team().expect("opposing team passes");

    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(passes_set(&runner), BTreeSet::from([P1]));
    assert_window(&runner, P0);
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "the finished request is dropped"
    );
}

/// CR 507.2 + CR 508.1a + CR 805.5b: both teammates stand on Auto-pass and the
/// holder's phase stop ends its Pass turn request at beginning of combat. The
/// teammate's pass is recorded in the same action, and after the holder passes the
/// active player is still asked to declare attackers.
#[test]
fn a_holders_phase_stop_does_not_strand_an_auto_pass_teammate() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    let goblin = sc.add_real_card(P0, "Raging Goblin", Zone::Battlefield, db);
    let mut runner = sc.build();
    park_p0(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::BeginCombat,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P0 sets a stop at beginning of combat");
    select_auto_pass_mode(&mut runner, P1);
    select_auto_pass_mode(&mut runner, P0);
    arm_auto_pass(
        &mut runner,
        P0,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    );
    assert_window(&runner, P2);

    runner.pass_holding_team().expect("opposing team passes");

    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(passes_set(&runner), BTreeSet::from([P1]));
    assert_window(&runner, P0);
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "the finished request is dropped"
    );

    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    runner.pass_holding_team().expect("opposing team passes");

    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DeclareAttackers {
                player,
                valid_attacker_ids,
                ..
            } if *player == P0 && valid_attacker_ids.contains(&goblin)
        ),
        "P0 is asked to declare attackers, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 805.5b + CR 117.3d: behind a Full control holder, a teammate's Pass turn
/// request that stops at an opposing spell leaves the teammate the ordinary
/// recommendation, the same as before it was armed.
#[test]
fn a_stopped_request_behind_a_full_control_holder_is_recommended_like_an_unarmed_seat() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = team_turn_board();
    let bolt = sc.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    park_p0(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 selects Full control");
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert_window(&runner, P2);
    let _committed = runner.cast(bolt).target_player(P0).commit();
    runner
        .pass_holding_team()
        .expect("opposing team passes back");
    assert_window(&runner, P0);
    let recommended = |runner: &GameRunner| {
        let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
        ai_support::auto_pass_recommended_for_viewer(runner.state(), P1, &actions)
    };
    assert!(recommended(&runner), "reach: P1 unarmed is recommended");

    arm_auto_pass(
        &mut runner,
        P1,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    );

    assert_window(&runner, P0);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(runner.state().auto_pass.contains_key(&P1));
    assert!(!passes_set(&runner).contains(&P1));
    assert!(recommended(&runner));
}

/// CR 805.5b + CR 117.3d: P1's own standing Auto-pass is still driven under P0's
/// Full control. P3's pass hands priority to P0's team over an opposing Lightning
/// Bolt: that action records P1's pass, and P0 keeps its decision.
#[test]
fn a_teammates_own_auto_pass_is_driven_while_full_control_keeps_the_window() {
    let (sc, ids) = staged_bolt_scenario();
    let mut runner = sc.build();
    park_p0(&mut runner);
    runner
        .pass_holding_team()
        .expect("active team passes to P2");
    assert_window(&runner, P2);
    let _committed = runner.cast(ids.bolt).target_player(P0).commit();
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 selects Full control");
    select_auto_pass_mode(&mut runner, P1);
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes");

    // Reach guard: P1 has not passed before the handoff.
    assert_window(&runner, P3);
    assert_eq!(passes_set(&runner), BTreeSet::from([P2]));
    let phase = runner.state().phase;
    let life: Vec<i32> = runner.state().players.iter().map(|p| p.life).collect();

    game_engine::apply(runner.state_mut(), P3, GameAction::PassPriority).expect("P3 passes");

    assert_eq!(passes_set(&runner), BTreeSet::from([P2, P3, P1]));
    assert_window(&runner, P0);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.state().phase, phase);
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .map(|p| p.life)
            .collect::<Vec<_>>(),
        life
    );
}

/// CR 102.3 + CR 805.5b + CR 117.3d: the pass recommendation published to P1
/// follows P1's own settings, never its teammate's. On a quiet window P1 holds a
/// Pass turn request, and over an opposing Lightning Bolt a Resolve the stack
/// request, while only P0's preferences change. P1's own pass then leaves the Full
/// control holder's decision open.
#[test]
fn a_teammates_preference_never_changes_this_seats_pass_recommendation() {
    use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::game_state::GameState;
    use engine::types::interaction::InteractionSessionId;

    let recommended = |state: &GameState, seat: PlayerId| {
        let (actions, _, _) = ai_support::legal_actions_for_viewer(state, seat);
        ai_support::auto_pass_recommended_for_viewer(state, seat, &actions)
    };
    let stack_ids =
        |state: &GameState| -> Vec<ObjectId> { state.stack.iter().map(|entry| entry.id).collect() };
    let life_totals = |state: &GameState| -> Vec<i32> {
        state.players.iter().map(|player| player.life).collect()
    };

    let mut quiet = team_turn_board().build();
    park_p0(&mut quiet);
    let (over_bolt, _) = bolt_setup();

    for (mut runner, request, stack) in [
        (
            quiet,
            AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
            Vec::<&str>::new(),
        ),
        (
            over_bolt,
            AutoPassRequest::UntilStackEmpty,
            vec!["Lightning Bolt"],
        ),
    ] {
        bind_interaction_authority(
            runner.state_mut(),
            InteractionSessionId("teammate-preference-independence".to_string()),
        )
        .expect("valid interaction authority binding");
        game_engine::apply(
            runner.state_mut(),
            P0,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::FullControl,
                boundary: None,
            },
        )
        .expect("P0 selects Full control");
        arm_auto_pass(&mut runner, P1, request);

        assert_window(&runner, P0);
        assert_eq!(runner.stack_names(), stack);
        assert!(runner.state().stack_resolution_session.is_none());
        let passes = passes_set(&runner);
        assert!(!passes.contains(&P1) && !passes.contains(&P0), "{stack:?}");
        let armed = runner.state().auto_pass.get(&P1).copied();
        if stack.is_empty() {
            assert!(
                matches!(armed, Some(AutoPassMode::UntilTurnBoundary { .. })),
                "got {armed:?}"
            );
        } else {
            assert!(
                matches!(
                    armed,
                    Some(AutoPassMode::UntilStackEmpty {
                        initial_stack_len: 1,
                        ..
                    })
                ),
                "got {armed:?}"
            );
        }
        let phase = runner.state().phase;

        for mode in [
            PriorityPassingMode::FullControl,
            PriorityPassingMode::Standard,
            PriorityPassingMode::SkipLowUseWindows,
            PriorityPassingMode::AutoPass,
        ] {
            for stops in [
                Vec::new(),
                vec![PhaseStop {
                    phase,
                    scope: PhaseStopScope::AllTurns,
                }],
            ] {
                let row = format!("{stack:?}, P0 {mode:?}, stops {stops:?}");
                let mut state = runner.state().clone();
                engine::game::engine::select_priority_passing_mode(&mut state, P0, mode)
                    .expect("P0 sets its own mode");
                game_engine::apply(&mut state, P0, GameAction::SetPhaseStops { stops })
                    .expect("P0 sets its own stops");

                // Positive control: the switch reaches P0's own published bit.
                assert_eq!(state.priority_passing_mode(P0), mode, "{row}");
                if mode == PriorityPassingMode::FullControl {
                    assert!(!recommended(&state, P0), "{row}");
                }
                if mode == PriorityPassingMode::AutoPass {
                    assert!(recommended(&state, P0), "{row}");
                }

                let filtered = filter_state_for_viewer(&state, P1);
                assert!(!filtered.priority_passing_modes.contains_key(&P0), "{row}");
                assert!(recommended(&state, P1), "{row}");
                assert!(
                    derive_viewer_interaction(&state, &filtered, P1).auto_pass_recommended,
                    "{row}"
                );

                assert!(
                    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
                    "{row}"
                );
                assert_eq!(
                    state.priority_passes,
                    runner.state().priority_passes,
                    "{row}"
                );
                assert_eq!(stack_ids(&state), stack_ids(runner.state()), "{row}");
                assert_eq!(state.auto_pass.get(&P1).copied(), armed, "{row}");
            }
        }

        // CR 805.5b: P1's pass is recorded, the team does not pass, and P0 keeps
        // its decision.
        let life = life_totals(runner.state());
        game_engine::apply(runner.state_mut(), P1, GameAction::PassPriority).expect("P1 passes");
        let mut expected = passes;
        expected.insert(P1);
        assert_eq!(passes_set(&runner), expected);
        assert_window(&runner, P0);
        assert_eq!(runner.state().phase, phase);
        assert_eq!(runner.stack_names(), stack);
        assert_eq!(life_totals(runner.state()), life);
        assert_eq!(
            runner.state().priority_passing_mode(P0),
            PriorityPassingMode::FullControl
        );
    }
}

/// CR 805.5b + CR 117.3d: on a shared side of three (Archenemy's heroes) the
/// holder's Pass turn request stops at an opposing spell. The member on standing
/// Auto-pass passes; the bounded request between them waits.
#[test]
fn a_bounded_request_behind_a_stopped_holder_waits_on_a_side_of_three() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    let bolt = sc.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    // The heroes' turn, parked on P1.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    arm_auto_pass(
        &mut runner,
        P1,
        AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    );
    runner.pass_holding_team().expect("P2 and P3 pass");
    assert_window(&runner, P0);
    let _committed = runner.cast(bolt).target_player(P1).commit();
    game_engine::apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert_window(&runner, P1);
    assert_eq!(passes_set(&runner), BTreeSet::from([P0]));

    select_auto_pass_mode(&mut runner, P3);
    arm_auto_pass(&mut runner, P2, AutoPassRequest::UntilStackEmpty);

    assert_eq!(passes_set(&runner), BTreeSet::from([P0, P3]));
    assert!(
        matches!(
            runner.state().auto_pass.get(&P2),
            Some(AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                ..
            })
        ),
        "P2's request stays stored, got {:?}",
        runner.state().auto_pass.get(&P2)
    );
    assert!(runner.state().auto_pass.contains_key(&P1));
    assert_window(&runner, P1);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
}

#[test]
fn archenemy_on_team_controller_passes_each_hero_seat_once() {
    use engine::game::turn_control::decision_owners;

    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().turn_decision_controller = Some(P2);
    engine::game::public_state::sync_waiting_for(
        runner.state_mut(),
        &WaitingFor::Priority { player: P1 },
    );
    assert_window(&runner, P1);
    assert!(passes_set(&runner).is_empty());
    let heroes: BTreeSet<_> = decision_owners(runner.state()).into_iter().collect();
    assert_eq!(heroes.len(), 3, "reach guard: a three-seat shared turn");
    assert!(heroes.contains(&P1) && heroes.contains(&P2));
    assert_eq!(
        pending_decision_bindings(runner.state()),
        heroes
            .iter()
            .copied()
            .map(|semantic_owner| DecisionBinding {
                semantic_owner,
                authorized_actor: P2,
            })
            .collect::<Vec<_>>()
    );

    game_engine::apply_interaction(runner.state_mut(), P2, P2, GameAction::PassPriority)
        .expect("P2 explicitly passes its own slot");
    assert_eq!(passes_set(&runner), BTreeSet::from([P2]));
    assert_window(&runner, P1);

    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority)
        .expect("the first bare pass answers the holder");
    assert_eq!(passes_set(&runner), BTreeSet::from([P1, P2]));
    let last_hero = *heroes.difference(&BTreeSet::from([P1, P2])).next().unwrap();
    assert_window(&runner, last_hero);

    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority)
        .expect("the second bare pass answers the remaining hero");
    assert_eq!(passes_set(&runner), heroes);
    assert_window(&runner, P0);
}
