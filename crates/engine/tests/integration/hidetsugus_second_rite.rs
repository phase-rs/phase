//! Hidetsugu's Second Rite, loaded as the printed card.
//!
//! Oracle text (verbatim): "If target player has exactly 10 life, Hidetsugu's Second Rite
//! deals 10 damage to that player."
//!
//!   - CR 115.1a: "target player" makes the spell targeted, and "that player" is the target.
//!   - CR 608.2c: Check the chosen player's life total as the spell resolves. A player's life
//!     total does not affect whether they can be chosen as a target.
//!   - CR 608.2b: an illegal target keeps the spell from resolving.
//!
//! Every spell is cast from hand and paid for with printed lands. The one exception is the copy
//! that Spellbinder makes.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{
    advance_until_stack_empty_and_collect_events, assert_damage_dealt, assert_no_damage_to,
    shared_card_db,
};

const P2: PlayerId = PlayerId(2);
const SECOND_RITE: &str = "Hidetsugu's Second Rite";

/// P0's main phase with the players at `life`, Second Rite in P0's hand and four Mountains.
fn board(life: &[i32]) -> (GameScenario, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new_n_player(life.len() as u8, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, &total) in life.iter().enumerate() {
        scenario.with_life(PlayerId(seat as u8), total);
    }
    add_lands(&mut scenario, P0, "Mountain", 4);
    let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Hand, db);
    (scenario, rite)
}

fn add_lands(scenario: &mut GameScenario, player: PlayerId, name: &str, count: usize) {
    let db = shared_card_db().expect("the integration card database");
    for _ in 0..count {
        scenario.add_real_card(player, name, Zone::Battlefield, db);
    }
}

fn add_to_hand(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    let db = shared_card_db().expect("the integration card database");
    scenario.add_real_card(player, name, Zone::Hand, db)
}

fn untapped_lands(runner: &GameRunner, player: PlayerId) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].controller == player && !state.objects[id].tapped)
        .count()
}

/// The targets Second Rite has on the stack.
fn declared_targets(runner: &GameRunner, rite: ObjectId) -> Vec<TargetRef> {
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == rite)
        .expect("Second Rite is on the stack");
    entry.ability().expect("a spell ability").targets.clone()
}

#[test]
fn deals_ten_damage_only_at_exactly_ten_life() {
    for (life, dealt) in [(9, false), (10, true), (11, false)] {
        let (scenario, rite) = board(&[20, life]);
        let mut runner = scenario.build();
        runner.cast(rite).target_player(P1).commit();
        assert_eq!(untapped_lands(&runner, P0), 0, "{{3}}{{R}} was paid");
        assert_eq!(
            declared_targets(&runner, rite),
            [TargetRef::Player(P1)],
            "{life} life: the target's life total does not restrict targeting"
        );

        let events = advance_until_stack_empty_and_collect_events(&mut runner);

        assert_eq!(runner.state().objects[&rite].zone, Zone::Graveyard);
        if dealt {
            assert_damage_dealt(&events, rite, TargetRef::Player(P1), 10, false);
            assert_eq!(runner.life(P1), 0);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::GameOver { winner: Some(P0) }
            ));
        } else {
            assert_no_damage_to(&events, TargetRef::Player(P1));
            assert_eq!(runner.life(P1), life);
        }
        assert_eq!(runner.life(P0), 20);
    }
}

/// The spell reads its target's life, not its controller's, and its controller may target
/// themselves.
#[test]
fn reads_the_life_of_the_targeted_player() {
    let (scenario, rite) = board(&[10, 20]);
    let mut runner = scenario.build();
    runner.cast(rite).target_player(P1).commit();
    advance_until_stack_empty_and_collect_events(&mut runner);
    assert_eq!((runner.life(P0), runner.life(P1)), (10, 20));

    let (scenario, rite) = board(&[10, 20]);
    let mut runner = scenario.build();
    runner.cast(rite).target_player(P0).commit();
    let events = advance_until_stack_empty_and_collect_events(&mut runner);
    assert_damage_dealt(&events, rite, TargetRef::Player(P0), 10, false);
    assert_eq!((runner.life(P0), runner.life(P1)), (0, 20));
}

#[test]
fn three_players_at_ten_life_only_the_target_is_dealt_damage() {
    let (scenario, rite) = board(&[10, 10, 10]);
    let mut runner = scenario.build();
    runner.cast(rite).target_player(P2).commit();
    let events = advance_until_stack_empty_and_collect_events(&mut runner);
    assert_damage_dealt(&events, rite, TargetRef::Player(P2), 10, false);
    assert_no_damage_to(&events, TargetRef::Player(P0));
    assert_no_damage_to(&events, TargetRef::Player(P1));
    assert_eq!((runner.life(P0), runner.life(P1)), (10, 10));
    assert!(runner.state().players[2].is_eliminated);
}

/// CR 608.2c: Lightning Bolt ("Lightning Bolt deals 3 damage to any target.") resolves first,
/// so the total Second Rite reads is the one after it.
#[test]
fn a_response_that_reaches_or_leaves_ten_life_decides() {
    for (life, after_bolt, end) in [(13, 10, 0), (10, 7, 7)] {
        let (mut scenario, rite) = board(&[20, life]);
        add_lands(&mut scenario, P0, "Mountain", 1);
        let bolt = add_to_hand(&mut scenario, P0, "Lightning Bolt");
        let mut runner = scenario.build();
        runner.cast(rite).target_player(P1).commit();
        runner.cast(bolt).target_player(P1).commit();
        runner.resolve_top();
        assert_eq!(runner.life(P1), after_bolt);
        assert_eq!(runner.state().stack.len(), 1, "Second Rite waits below");
        advance_until_stack_empty_and_collect_events(&mut runner);
        assert_eq!(runner.life(P1), end, "from {life} life");
    }
}

/// Blossoming Calm ("You gain hexproof until your next turn. You gain 2 life. …") makes P1 an
/// illegal target and brings them to exactly 10 life. Second Rite does not resolve.
#[test]
fn an_illegal_target_at_ten_life_is_dealt_no_damage() {
    let (mut scenario, rite) = board(&[20, 8]);
    add_lands(&mut scenario, P1, "Plains", 1);
    let calm = add_to_hand(&mut scenario, P1, "Blossoming Calm");
    let mut runner = scenario.build();
    runner.cast(rite).target_player(P1).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(calm).commit();
    runner.resolve_top();
    assert_eq!(runner.life(P1), 10);
    assert_eq!(runner.state().stack.len(), 1, "Second Rite waits below");

    let events = advance_until_stack_empty_and_collect_events(&mut runner);

    assert_no_damage_to(&events, TargetRef::Player(P1));
    assert_eq!([runner.life(P0), runner.life(P1)], [20, 10]);
    assert_eq!(runner.state().objects[&rite].zone, Zone::Graveyard);
}

/// Aegis of the Gods ("You have hexproof.") leaves P0 as the only legal target.
#[test]
fn a_hexproof_opponent_is_not_a_legal_target() {
    let db = shared_card_db().expect("the integration card database");
    let (mut scenario, rite) = board(&[20, 10]);
    scenario.add_real_card(P1, "Aegis of the Gods", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&rite].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: rite,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("P0 is a legal target");
    assert_eq!(declared_targets(&runner, rite), [TargetRef::Player(P0)]);
    advance_until_stack_empty_and_collect_events(&mut runner);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 10));
}

/// Redirect ("You may choose new targets for target spell."): the life total read is that of
/// the new target.
#[test]
fn a_new_target_is_the_player_whose_life_is_read() {
    let (mut scenario, rite) = board(&[10, 20]);
    add_lands(&mut scenario, P1, "Island", 2);
    let redirect = add_to_hand(&mut scenario, P1, "Redirect");
    let mut runner = scenario.build();
    runner.cast(rite).target_player(P1).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner
        .cast(redirect)
        .target_object(rite)
        .commit()
        .accept_optional()
        .resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RetargetChoice { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Player(P0))],
        })
        .expect("P0 is a legal new target");
    assert_eq!(declared_targets(&runner, rite), [TargetRef::Player(P0)]);

    let events: Vec<GameEvent> = advance_until_stack_empty_and_collect_events(&mut runner);

    assert_damage_dealt(&events, rite, TargetRef::Player(P0), 10, false);
    assert_eq!((runner.life(P0), runner.life(P1)), (0, 20));
}

/// Spellbinder ("Imprint — When this Equipment enters, you may exile an instant card from your
/// hand. Whenever equipped creature deals combat damage to a player, you may copy the exiled
/// card. If you do, you may cast the copy without paying its mana cost.") is cast and imprints
/// Second Rite, Grizzly Bears is equipped and connects. Returns the game where P0 is asked to
/// copy the card, with P1 at 10 life.
fn spellbinder_connects(shrouded: &[PlayerId]) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let (mut scenario, rite) = board(&[20, 12]);
    // {3} for Spellbinder and {4} to equip.
    add_lands(&mut scenario, P0, "Mountain", 3);
    // True Believer: "You have shroud."
    for player in shrouded {
        scenario.add_real_card(*player, "True Believer", Zone::Battlefield, db);
    }
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let spellbinder = add_to_hand(&mut scenario, P0, "Spellbinder");
    let mut runner = scenario.build();
    runner.cast(spellbinder).commit();
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("imprint Second Rite");
    assert_eq!(runner.state().objects[&rite].zone, Zone::Exile);
    runner
        .activate(spellbinder, 0)
        .target_object(bears)
        .resolve();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("Grizzly Bears attacks");
    runner.combat_damage();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).expect("P1 doesn't block");
        runner.combat_damage();
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 10);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    (runner, rite)
}

/// The objects named Second Rite, other than the exiled card.
fn copies(runner: &GameRunner, rite: ObjectId) -> Vec<ObjectId> {
    let objects = runner.state().objects.values();
    objects
        .filter(|object| object.name == SECOND_RITE && object.id != rite)
        .map(|object| object.id)
        .collect()
}

fn is_cast(events: &[GameEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { .. }))
}

/// CR 707.12 + CR 601.2c + CR 704.5e: with True Believer on both sides no player is a legal
/// target, so the copy can't be cast. It was never on the stack, and ceases to exist.
#[test]
fn a_copy_without_a_legal_target_is_not_cast_and_ceases_to_exist() {
    let (mut runner, rite) = spellbinder_connects(&[P0, P1]);
    let copied = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("copy the exiled card");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "no copy is on the stack");
    assert_eq!(runner.state().objects[&rite].zone, Zone::Exile);
    assert_eq!(copies(&runner, rite), []);
    assert!(!is_cast(&copied.events), "{:?}", copied.events);
    assert!(
        !copied.events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCopied { .. } | GameEvent::StackPushed { .. }
        )),
        "{:?}",
        copied.events
    );
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 10));
}

/// The two decisions stay separate: P0 copies the card, and is then asked to cast the copy, which
/// waits in exile. Declining leaves nothing behind.
#[test]
fn a_copy_that_is_not_cast_ceases_to_exist() {
    let (mut runner, rite) = spellbinder_connects(&[]);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("copy the exiled card");
    let [copy] = copies(&runner, rite)[..] else {
        panic!("one copy was made");
    };
    assert_eq!(runner.state().objects[&copy].zone, Zone::Exile);
    assert!(runner.state().stack.is_empty(), "the copy is not cast yet");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, decision_subject_id: Some(subject), .. }
                if subject == copy
        ),
        "{:?}",
        runner.state().waiting_for
    );

    let declined = runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline to cast the copy");
    assert!(!is_cast(&declined.events));
    assert!(runner.state().stack.is_empty());
    assert_eq!(copies(&runner, rite), []);
    assert_eq!(runner.state().objects[&rite].zone, Zone::Exile);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 10));
}

/// A copy that is cast targets a player and reads that player's life total.
#[test]
fn a_cast_copy_targets_the_player_whose_life_is_read() {
    for (target, life) in [(P1, (20, 0)), (P0, (20, 10))] {
        let (mut runner, rite) = spellbinder_connects(&[]);
        for step in ["copy the exiled card", "cast the copy"] {
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect(step);
        }
        let [copy] = copies(&runner, rite)[..] else {
            panic!("one copy was made");
        };
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::TargetSelection { player: P0, pending_cast, .. }
                    if pending_cast.object_id == copy
            ),
            "{:?}",
            runner.state().waiting_for
        );
        let cast = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(target)),
            })
            .expect("a legal target");
        assert!(is_cast(&cast.events));
        assert_eq!(declared_targets(&runner, copy), [TargetRef::Player(target)]);
        advance_until_stack_empty_and_collect_events(&mut runner);
        assert_eq!((runner.life(P0), runner.life(P1)), life);
        assert_eq!(runner.state().objects[&rite].zone, Zone::Exile);
        // P1 losing ends the game before the copy ceases to exist.
        if target == P0 {
            assert_eq!(copies(&runner, rite), []);
        }
    }
}
