//! Runtime regression for the CR 611.2a CONTINUOUS chosen-permanent damage
//! redirection created by a resolving spell (Heroic Sacrifice, Gideon's
//! Sacrifice, and the Saving Grace attachment-host sibling).
//!
//! Heroic Sacrifice was, in sequence: (a) silently misparsed into a card-level
//! `ShieldKind::Prevention { All }` that DELETED the damage, dropped the
//! "creatures you control" victim leg and swallowed its CR 603.7a delayed
//! trigger; then (b) an honest `Effect::Unimplemented` gap. Both left the card a
//! complete no-op — casting it protected nothing.
//!
//! These tests drive the real cast pipeline (`GameRunner::cast(..).resolve()`)
//! followed by the real damage pipeline, so they exercise parser + targeting +
//! resolver + `damage_done_applier` end to end. Every Oracle text here is
//! verbatim Scryfall text.
//!
//! SCOPE: Heroic Sacrifice's third sentence — "When that creature dies this
//! turn, put its counters on up to one target creature you control and draw a
//! card." — nests the draw inside the CR 603.7a delayed payload (the chunker
//! keeps when/whenever-headed bodies whole), so the draw and the counter move
//! both wait for death. `heroic_sacrifice_draw_and_counters_wait_for_death`
//! pins that placement end to end; the stocked libraries below feed that real
//! draw.

use super::rules::damage_ability;
use engine::game::effects::deal_damage;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Verbatim Heroic Sacrifice (Scryfall-verified).
const HEROIC_SACRIFICE_TEXT: &str = "Choose target creature you control. Until end of turn, all damage that would be dealt to you and creatures you control is dealt to the chosen creature instead (if it's still on the battlefield). When that creature dies this turn, put its counters on up to one target creature you control and draw a card.";

/// Verbatim Gideon's Sacrifice (Scryfall-verified) — the inline "this turn"
/// duration spelling with an untyped permanent leg.
const GIDEONS_SACRIFICE_TEXT: &str = "Choose a creature or planeswalker you control. All damage that would be dealt this turn to you and permanents you control is dealt to the chosen permanent instead (if it's still on the battlefield).";

fn hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.hand.len())
        .unwrap_or(0)
}

fn counters(runner: &GameRunner, id: engine::types::identifiers::ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|o| {
            o.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
        })
        .unwrap_or(0)
}

/// CR 603.7a + CR 608.2c: the "and draw a card" conjunct belongs to the
/// delayed payload. Resolving Heroic Sacrifice draws nothing and moves no
/// counters; when the chosen creature dies, the delayed trigger moves its
/// counters onto the chosen recipient and draws a card.
///
/// Revert guards: with the draw back as a payload sibling, the post-resolution
/// hand count reads 2 instead of 1; with the counter move detached from the
/// trigger, the recipient stays at 0.
#[test]
fn heroic_sacrifice_draw_and_counters_wait_for_death() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Filler A", "Filler B"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Heroic Sacrifice", true, HEROIC_SACRIFICE_TEXT)
        .id();
    let protector = scenario
        .add_creature(P0, "Chosen Creature", 2, 2)
        .with_plus_counters(2)
        .id();
    let recipient = scenario.add_creature(P0, "Recipient", 2, 2).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(spell).target_objects(&[protector]).resolve();
    assert_eq!(
        hand_count(&runner, P0),
        1,
        "resolving the spell draws nothing (only Murder remains)"
    );
    assert_eq!(
        counters(&runner, recipient),
        0,
        "no counters move on resolution"
    );

    // The second declared object feeds the delayed trigger's own target slot
    // (CR 603.3d intent pool); the protector is dead by then, so the trigger
    // takes the recipient.
    runner
        .cast(murder)
        .target_objects(&[protector, recipient])
        .resolve();

    assert_eq!(
        runner.state().objects[&protector].zone,
        Zone::Graveyard,
        "the chosen creature died"
    );
    assert_eq!(
        counters(&runner, recipient),
        2,
        "the dead creature's counters moved on death"
    );
    assert_eq!(
        hand_count(&runner, P0),
        1,
        "exactly one card drawn on death"
    );
}

/// CR 115.6 + CR 603.7a + CR 608.2c: "up to one target creature you
/// control" announces a zero-inclusive recipient slot. When the chosen
/// creature dies with no other creature on the battlefield, the delayed
/// trigger still resolves: the counter move no-ops for lack of a recipient
/// and the chained draw happens.
///
/// Revert guard: without the zero-minimum slot the trigger demands a
/// recipient, and with no legal target the whole trigger (draw included)
/// never resolves — the hand count stays 0 instead of 1.
#[test]
fn heroic_sacrifice_draws_with_no_recipient_for_the_counters() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Filler A", "Filler B"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Heroic Sacrifice", true, HEROIC_SACRIFICE_TEXT)
        .id();
    let protector = scenario
        .add_creature(P0, "Chosen Creature", 2, 2)
        .with_plus_counters(2)
        .id();
    // NOTE: no second creature — when the protector dies, "target creature
    // you control" has zero legal targets.
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(spell).target_objects(&[protector]).resolve();
    assert_eq!(
        hand_count(&runner, P0),
        1,
        "resolving the spell draws nothing (only Murder remains)"
    );
    runner.cast(murder).target_objects(&[protector]).resolve();

    assert_eq!(
        runner.state().objects[&protector].zone,
        Zone::Graveyard,
        "the chosen creature died"
    );
    assert_eq!(
        hand_count(&runner, P0),
        1,
        "the trigger resolved with zero recipients and drew exactly one card"
    );
    assert!(
        runner.state().stack.is_empty(),
        "nothing stranded on the stack"
    );
}

/// CR 115.6 + CR 603.3d: "up to one target" with a legal recipient present
/// offers an explicit decline. The trigger resolves with zero targets: no
/// counters move and the chained draw still happens.
///
/// Revert guard: without the zero-minimum slot the prompt demands a
/// recipient (or the trigger never reaches the stack), so the decline path
/// cannot resolve and the hand count stays 0.
#[test]
fn heroic_sacrifice_draws_when_recipient_declined() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Filler A", "Filler B"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Heroic Sacrifice", true, HEROIC_SACRIFICE_TEXT)
        .id();
    let protector = scenario
        .add_creature(P0, "Chosen Creature", 2, 2)
        .with_plus_counters(2)
        .id();
    let recipient = scenario.add_creature(P0, "Recipient", 2, 2).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(spell).target_objects(&[protector]).resolve();
    assert_eq!(
        hand_count(&runner, P0),
        1,
        "resolving the spell draws nothing (only Murder remains)"
    );
    runner.cast(murder).target_objects(&[protector]).commit();

    // Hand-drive: the delayed trigger must OFFER the recipient, then accept
    // an explicit decline.
    let mut saw_offer = false;
    for _ in 0..40 {
        if runner.state().stack.is_empty() {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                ..
            } if player == P0 => {
                assert!(
                    target_slots[0]
                        .legal_targets
                        .contains(&TargetRef::Object(recipient)),
                    "the legal recipient must be offered; got {:?}",
                    target_slots[0].legal_targets
                );
                saw_offer = true;
                runner
                    .act(GameAction::ChooseTarget { target: None })
                    .expect("declining the recipient is legal");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while declining: {other:?}"),
        }
    }

    assert!(saw_offer, "the trigger must offer its recipient");
    assert!(
        runner.state().stack.is_empty(),
        "nothing stranded on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "back to priority after resolution"
    );
    assert_eq!(
        runner.state().objects[&protector].zone,
        Zone::Graveyard,
        "the chosen creature died"
    );
    assert_eq!(
        hand_count(&runner, P0),
        1,
        "the declined trigger still draws exactly one card"
    );
    assert_eq!(
        counters(&runner, recipient),
        0,
        "a declined recipient gains no counters"
    );
}

/// CR 611.2a + CR 614.9 + CR 614.1a: the whole card, through the production
/// cast pipeline.
///
/// REVERT GUARDS — each assertion names the axis it pins:
/// * `protector.damage_marked == 3` after event 1 → the parser production and
///   the `ChosenTarget` recipient reading the parent's bound target. With
///   the clause back to `Effect::Unimplemented`, no shield exists at all and P0
///   simply loses 3 life.
/// * `bystander.damage_marked == 0` / `protector == 7` after event 2 → BOTH the
///   `PlayerOrPermanentsControlledBy` victim conjunct (without it only "you" is
///   protected) AND `RedirectionLifetime::Continuous` (without it the shield was
///   consumed by event 1).
#[test]
fn heroic_sacrifice_redirects_every_event_to_the_chosen_creature_until_end_of_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Filler A", "Filler B"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Heroic Sacrifice", true, HEROIC_SACRIFICE_TEXT)
        .id();
    let protector = scenario.add_creature(P0, "Chosen Creature", 2, 20).id();
    let bystander = scenario.add_creature(P0, "Bystander", 2, 20).id();
    let enemy = scenario.add_creature(P1, "Enemy Creature", 2, 20).id();
    let source = scenario.add_creature(P1, "Damage Source", 3, 3).id();
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_objects(&[protector]).resolve();
    assert_eq!(
        outcome.life_delta(P0),
        0,
        "resolving the spell itself changes no life total"
    );

    let life_before = runner.life(P0);

    // Event 1 — the "to you" victim leg.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("damage to the protected controller resolves");
    assert_eq!(
        runner.life(P0),
        life_before,
        "damage aimed at you must be redirected, not dealt"
    );
    assert_eq!(
        runner.state().objects[&protector].damage_marked(Reader::Outside),
        3,
        "the chosen creature takes it instead"
    );

    // Event 2 — the "creatures you control" victim leg, on a shield a
    // one-opportunity lifetime would already have spent.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, TargetRef::Object(bystander), 4),
        &mut events,
    )
    .expect("damage to another creature you control resolves");
    assert_eq!(
        runner.state().objects[&bystander].damage_marked(Reader::Outside),
        0,
        "the \"and creatures you control\" leg must be protected too"
    );
    assert_eq!(
        runner.state().objects[&protector].damage_marked(Reader::Outside),
        7,
        "a continuous redirection re-fires for every damage event this turn"
    );

    // Negative: a creature you do NOT control is outside the victim scope.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, TargetRef::Object(enemy), 5),
        &mut events,
    )
    .expect("damage to an opponent's creature resolves");
    assert_eq!(
        runner.state().objects[&enemy].damage_marked(Reader::Outside),
        5
    );
    assert_eq!(
        runner.state().objects[&protector].damage_marked(Reader::Outside),
        7,
        "an opponent's creature must not be redirected onto the chosen creature"
    );
}

/// CR 514.2 + CR 611.2a: "Until end of turn" — the shield must be gone next
/// turn. A continuous redirection that outlived its window would silently
/// protect its controller forever.
///
/// Revert guard: `turns::execute_cleanup` prunes on the typed `expiry` field
/// alone — `shield_kind` classifies what a replacement does and carries no
/// lifetime meaning (CR 604.2 makes a printed static's shield durable while
/// holding the same `ShieldKind` value). This shield's `expiry ==
/// Some(RestrictionExpiry::EndOfTurn)` is stamped by
/// `ReplacementDefinition::redirection_shield`; drop that stamp and the
/// next-turn event would still redirect and the life total would be untouched.
#[test]
fn heroic_sacrifice_redirect_expires_at_end_of_turn() {
    let mut scenario = GameScenario::new();
    // Cast in the END step (CR 513) so advancing to the next turn's upkeep never
    // passes through the declare-attackers turn-based action, which would halt
    // the scenario driver's priority-passing loop before cleanup.
    scenario.at_phase(Phase::End);
    scenario.with_library_top(P0, &["Filler A", "Filler B"]);
    scenario.with_library_top(P1, &["Filler C", "Filler D"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Heroic Sacrifice", true, HEROIC_SACRIFICE_TEXT)
        .id();
    let protector = scenario.add_creature(P0, "Chosen Creature", 2, 20).id();
    let source = scenario.add_creature(P1, "Damage Source", 3, 3).id();
    let mut runner = scenario.build();

    runner.cast(spell).target_objects(&[protector]).resolve();

    // Reach guard: it really does redirect while the window is open.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("this-turn damage resolves");
    assert_eq!(
        runner.state().objects[&protector].damage_marked(Reader::Outside),
        3
    );

    // CR 514.2: cleanup prunes the shield; the next turn is unprotected.
    runner.advance_to_phase(Phase::Upkeep);
    let life_before = runner.life(P0);
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("next-turn damage resolves");
    assert_eq!(
        runner.life(P0),
        life_before - 3,
        "the \"until end of turn\" redirection must not survive cleanup"
    );
    // CR 514.2 also removes all damage from permanents during that cleanup step,
    // so the chosen creature is back to 0 — and must stay there, proving the
    // next-turn event was NOT redirected onto it.
    assert_eq!(
        runner.state().objects[&protector].damage_marked(Reader::Outside),
        0,
        "the chosen creature takes nothing more after the window closes"
    );
}

/// CR 611.2a: the sibling spelling. Gideon's Sacrifice carries its duration
/// INLINE ("dealt this turn to …") and its chosen permanent may be a
/// planeswalker, so its victim leg is untyped ("permanents you control"). Same
/// class, same runtime behavior — this is the "build for the class, not the
/// card" guard.
#[test]
fn gideons_sacrifice_untyped_permanent_leg_redirects_onto_the_chosen_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Gideon's Sacrifice", true, GIDEONS_SACRIFICE_TEXT)
        .id();
    let protector = scenario.add_creature(P0, "Chosen Creature", 2, 20).id();
    let artifact = scenario
        .add_creature(P0, "Bystanding Artifact", 0, 0)
        .as_artifact()
        .id();
    let source = scenario.add_creature(P1, "Damage Source", 3, 3).id();
    let mut runner = scenario.build();

    runner.cast(spell).target_objects(&[protector]).resolve();

    // The UNTYPED permanent leg: a noncreature permanent you control is covered
    // here, where Heroic Sacrifice's "creatures you control" would not cover it.
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(source, TargetRef::Object(artifact), 3),
        &mut events,
    )
    .expect("damage to a noncreature permanent you control resolves");
    assert_eq!(
        runner.state().objects[&artifact].damage_marked(Reader::Outside),
        0,
        "an untyped permanent leg must cover noncreature permanents"
    );
    assert_eq!(
        runner.state().objects[&protector].damage_marked(Reader::Outside),
        3
    );
}
