//! `DamagePrevented.hits` / `is_combat`: the display-only account of who would
//! have dealt the damage a prevention stopped (CR 615.13), through the real
//! combat and resolution pipelines.

use engine::game::combat::AttackTarget;
use engine::game::morph::manifest_card;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::{FaceDownProfile, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::display_only::rules_projection;
use engine::types::events::{GameEvent, PreventedHit};
use engine::types::game_state::{CombatDamageAssignmentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;

// Verbatim Oracle text from data/mtgjson/AtomicCards.json.
const FOG: &str = "Prevent all combat damage that would be dealt this turn.";
const MENDING_HANDS: &str =
    "Prevent the next 4 damage that would be dealt to any target this turn.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SAFE_PASSAGE: &str =
    "Prevent all damage that would be dealt to you and creatures you control this turn.";
const COMEUPPANCE: &str =
    "Prevent all damage that would be dealt to you and planeswalkers you control this turn by sources you don't control. If damage from a creature source is prevented this way, Comeuppance deals that much damage to that creature. If damage from a noncreature source is prevented this way, Comeuppance deals that much damage to the source's controller.";

/// One prevention event, flattened: recipient, amount, `(source, share)` sorted
/// by source, and the combat flag.
type Prevented = (TargetRef, u32, Vec<(ObjectId, u32)>, Option<bool>);

fn prevented(events: &[GameEvent]) -> Vec<Prevented> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                target,
                amount,
                hits,
                is_combat,
                ..
            } => {
                let mut shares: Vec<_> = hits
                    .get()
                    .iter()
                    .map(|PreventedHit { source_id, amount }| (*source_id, *amount))
                    .collect();
                shares.sort();
                Some((target.clone(), *amount, shares, *is_combat.get()))
            }
            _ => None,
        })
        .collect()
}

fn damage_dealt(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
        .count()
}

/// Attack with `attackers` into P1, block as given, and play out combat,
/// returning every event from the attack declaration on. A trampler assigns
/// lethal damage to its blockers and the rest to P1.
fn fight(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocks: &[(ObjectId, ObjectId)],
) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    let mut events = runner
        .declare_attackers(&attacks)
        .expect("attack declaration")
        .events;
    for _ in 0..64 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: blocks.to_vec(),
            },
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                ..
            } => {
                let assignments: Vec<_> = blockers
                    .iter()
                    .map(|slot| (slot.blocker_id, slot.lethal_minimum))
                    .collect();
                let lethal: u32 = assignments.iter().map(|(_, damage)| damage).sum();
                GameAction::AssignCombatDamage {
                    mode: CombatDamageAssignmentMode::Normal,
                    assignments,
                    trample_damage: total_damage - lethal,
                    controller_damage: 0,
                }
            }
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            other => panic!("unexpected prompt in combat: {other:?}"),
        };
        events.extend(runner.act(action).expect("combat action").events);
    }
    assert!(
        matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ),
        "combat must finish"
    );
    events
}

#[test]
fn fog_names_every_attacker_and_blocker_that_would_have_dealt_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let open = scenario.add_creature(P0, "Open", 2, 2).id();
    let other_open = scenario.add_creature(P0, "Other Open", 3, 3).id();
    let blocked = scenario.add_creature(P0, "Blocked", 4, 4).id();
    let blocker = scenario.add_creature(P1, "Blocker", 1, 5).id();
    let fog = scenario
        .add_spell_to_hand_from_oracle(P0, "Fog", true, FOG)
        .id();
    let mut runner = scenario.build();
    runner.cast(fog).resolve();

    let events = fight(
        &mut runner,
        &[open, other_open, blocked],
        &[(blocker, blocked)],
    );

    assert_eq!(damage_dealt(&events), 0);
    let mut got = prevented(&events);
    got.sort_by_key(|row| row.1);
    let mut open_shares = vec![(open, 2), (other_open, 3)];
    open_shares.sort();
    assert_eq!(
        got,
        vec![
            (
                TargetRef::Object(blocked),
                1,
                vec![(blocker, 1)],
                Some(true)
            ),
            (
                TargetRef::Object(blocker),
                4,
                vec![(blocked, 4)],
                Some(true)
            ),
            (TargetRef::Player(P1), 5, open_shares, Some(true)),
        ]
    );
}

/// A wide attack under Fog lists every attacker with its own share, by source id
/// whatever the order of the attack.
#[test]
fn a_wide_attack_under_fog_lists_every_attacker_with_its_share() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let powers = (0..150).map(|i| 1 + i % 7);
    let expected: Vec<(ObjectId, u32)> = powers
        .map(|power| {
            let id = scenario.add_creature(P0, "Attacker", power, 1).id();
            (id, power as u32)
        })
        .collect();
    let fog = scenario
        .add_spell_to_hand_from_oracle(P0, "Fog", true, FOG)
        .id();
    let mut runner = scenario.build();
    runner.cast(fog).resolve();
    let attackers: Vec<_> = expected.iter().rev().map(|(id, _)| *id).collect();

    let events = fight(&mut runner, &attackers, &[]);

    let listed: Vec<Vec<(ObjectId, u32)>> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { amount, hits, .. } => {
                assert_eq!(
                    *amount,
                    expected.iter().map(|(_, power)| power).sum::<u32>()
                );
                Some(hits.get().iter().map(|h| (h.source_id, h.amount)).collect())
            }
            _ => None,
        })
        .collect();
    assert_eq!(listed, vec![expected]);
}

#[test]
fn a_partly_prevented_hit_lists_only_the_prevented_part() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Big", 6, 6).id();
    let hands = scenario
        .add_spell_to_hand_from_oracle(P0, "Mending Hands", true, MENDING_HANDS)
        .id();
    let mut runner = scenario.build();
    runner.cast(hands).target_player(P1).resolve();

    let events = fight(&mut runner, &[attacker], &[]);

    assert_eq!(
        prevented(&events),
        vec![(TargetRef::Player(P1), 4, vec![(attacker, 4)], Some(true))]
    );
    assert_eq!(damage_dealt(&events), 1);
}

/// CR 615.7: two attackers share one shield; the shares add up to what it stopped.
#[test]
fn attackers_sharing_one_shield_add_up_to_its_amount() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let one = scenario.add_creature(P0, "One", 3, 3).id();
    let two = scenario.add_creature(P0, "Two", 3, 3).id();
    let hands = scenario
        .add_spell_to_hand_from_oracle(P0, "Mending Hands", true, MENDING_HANDS)
        .id();
    let mut runner = scenario.build();
    runner.cast(hands).target_player(P1).resolve();

    let events = fight(&mut runner, &[one, two], &[]);

    let got = prevented(&events);
    assert_eq!(got.len(), 1, "one prevention for one shield and recipient");
    let (target, amount, shares, is_combat) = &got[0];
    assert_eq!(
        (target, *amount, *is_combat),
        (&TargetRef::Player(P1), 4, Some(true))
    );
    assert_eq!(shares.iter().map(|share| share.1).sum::<u32>(), 4);
    let sources: Vec<_> = shares.iter().map(|share| share.0).collect();
    assert_eq!(sources, vec![one.min(two), one.max(two)]);
    // Each attacker's 3 is its prevented share plus what it still dealt.
    for (source, share) in shares {
        let dealt: u32 = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id, amount, ..
                } if source_id == source => Some(*amount),
                _ => None,
            })
            .sum();
        assert_eq!(share + dealt, 3, "attacker {source:?}");
    }
}

/// CR 122.1c: a shield counter prevents combat damage and names the attacker too.
#[test]
fn a_shield_counter_names_the_creature_it_stopped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let blocker = scenario.add_creature(P1, "Blocker", 0, 4).id();
    scenario.with_counter(blocker, CounterType::Shield, 1);
    let mut runner = scenario.build();

    let events = fight(&mut runner, &[attacker], &[(blocker, attacker)]);

    assert_eq!(
        prevented(&events),
        vec![(
            TargetRef::Object(blocker),
            2,
            vec![(attacker, 2)],
            Some(true)
        )]
    );
}

#[test]
fn two_shields_each_report_their_own_share() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Huge", 10, 10).id();
    let first = scenario
        .add_spell_to_hand_from_oracle(P0, "Mending Hands", true, MENDING_HANDS)
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P0, "Mending Hands", true, MENDING_HANDS)
        .id();
    let mut runner = scenario.build();
    runner.cast(first).target_player(P1).resolve();
    runner.cast(second).target_player(P1).resolve();

    let events = fight(&mut runner, &[attacker], &[]);

    assert_eq!(
        prevented(&events),
        vec![
            (TargetRef::Player(P1), 4, vec![(attacker, 4)], Some(true)),
            (TargetRef::Player(P1), 4, vec![(attacker, 4)], Some(true)),
        ]
    );
}

#[test]
fn each_combat_damage_step_reports_only_its_own_hits() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let striker = scenario
        .add_creature(P0, "Fencing Ace", 1, 1)
        .with_keyword(Keyword::DoubleStrike)
        .id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let fog = scenario
        .add_spell_to_hand_from_oracle(P0, "Fog", true, FOG)
        .id();
    let mut runner = scenario.build();
    runner.cast(fog).resolve();

    let events = fight(&mut runner, &[striker, giant], &[]);

    // CR 510.4: only the double striker deals damage in the first step.
    let step = |amount, hits| (TargetRef::Player(P1), amount, hits, Some(true));
    assert_eq!(
        prevented(&events),
        vec![
            step(1, vec![(striker, 1)]),
            step(4, vec![(striker, 1), (giant, 3)]),
        ]
    );
}

/// CR 615.5: Comeuppance deals its damage back during the same combat damage
/// step, and one shield stops it together with the blocker's combat damage. The
/// event covers both kinds, so it names neither.
#[test]
fn a_shield_that_stops_combat_and_reflected_damage_names_both_and_no_kind() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let companion = scenario
        .add_creature(P0, "Garruk's Companion", 3, 2)
        .with_keyword(Keyword::Trample)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let passage = scenario
        .add_spell_to_hand_from_oracle(P0, "Safe Passage", true, SAFE_PASSAGE)
        .id();
    let comeuppance = scenario
        .add_spell_to_hand_from_oracle(P1, "Comeuppance", true, COMEUPPANCE)
        .id();
    let mut runner = scenario.build();
    runner.cast(passage).resolve();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(comeuppance).resolve();

    let events = fight(&mut runner, &[companion], &[(bears, companion)]);

    let mut got = prevented(&events);
    got.sort_by_key(|row| row.1);
    let mut shares = vec![(bears, 2), (comeuppance, 1)];
    shares.sort();
    assert_eq!(
        got,
        vec![
            (TargetRef::Player(P1), 1, vec![(companion, 1)], Some(true)),
            (TargetRef::Object(companion), 3, shares, None),
        ]
    );
}

/// CR 122.1c: the same counter outside combat, where nothing is batched.
#[test]
fn a_shield_counter_names_the_spell_it_stopped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    scenario.with_counter(creature, CounterType::Shield, 1);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(bolt).target_objects(&[creature]).resolve();

    assert_eq!(
        prevented(outcome.events()),
        vec![(TargetRef::Object(creature), 3, vec![(bolt, 3)], Some(false))]
    );
}

#[test]
fn a_prevented_spell_reports_the_spell_and_no_combat() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hands = scenario
        .add_spell_to_hand_from_oracle(P0, "Mending Hands", true, MENDING_HANDS)
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .id();
    let mut runner = scenario.build();
    runner.cast(hands).target_player(P1).resolve();
    let outcome = runner.cast(bolt).target_player(P1).resolve();

    assert_eq!(
        prevented(outcome.events()),
        vec![(TargetRef::Player(P1), 3, vec![(bolt, 3)], Some(false))]
    );
}

#[test]
fn the_display_fields_make_no_difference_to_rules_and_load_when_absent() {
    let event = |hits, is_combat| GameEvent::DamagePrevented {
        source_id: ObjectId(1),
        target: TargetRef::Player(P1),
        amount: 3,
        hits,
        is_combat,
    };
    let bare = event(Default::default(), Default::default());
    let mut json = serde_json::to_value(&bare).unwrap();
    assert!(json["data"].get("hits").is_none() && json["data"].get("is_combat").is_none());
    let old: GameEvent = serde_json::from_value(json.clone()).expect("an older event loads");
    assert_eq!(
        prevented(&[old]),
        vec![(TargetRef::Player(P1), 3, vec![], None)]
    );
    json["data"]["hits"] = serde_json::json!([{ "source_id": 1, "amount": 3 }]);
    json["data"]["is_combat"] = serde_json::json!(true);
    let full: GameEvent = serde_json::from_value(json.clone()).unwrap();

    assert_eq!(full, bare);
    assert_eq!(
        rules_projection(&full).unwrap(),
        rules_projection(&bare).unwrap()
    );
    assert_eq!(serde_json::to_value(&full).unwrap(), json);
}

/// CR 708.5: only its controller may look at a face-down attacker. A hit names it
/// by id alone, and the opponent's state does not say which card that is.
#[test]
fn a_face_down_attacker_is_named_by_id_and_stays_hidden() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_card_to_library_top(P0, "Secret Attacker");
    let fog = scenario
        .add_spell_to_hand_from_oracle(P0, "Fog", true, FOG)
        .id();
    let mut runner = scenario.build();
    manifest_card(
        runner.state_mut(),
        P0,
        attacker,
        attacker,
        FaceDownProfile::vanilla_2_2(),
        None,
        &mut Vec::new(),
    )
    .expect("manifest");
    runner
        .state_mut()
        .objects
        .get_mut(&attacker)
        .unwrap()
        .summoning_sick = false;
    runner.cast(fog).resolve();
    let events = fight(&mut runner, &[attacker], &[]);

    let expected = vec![(TargetRef::Player(P1), 2, vec![(attacker, 2)], Some(true))];
    let card_as_seen_by = |viewer| {
        let seen = filter_state_for_viewer(runner.state(), viewer);
        serde_json::to_string(&seen.objects[&attacker]).unwrap()
    };
    for viewer in [P0, P1] {
        let seen = filter_events_for_viewer(&events, runner.state(), viewer);
        assert_eq!(prevented(&seen), expected);
    }
    assert!(card_as_seen_by(P0).contains("Secret Attacker"));
    assert!(!card_as_seen_by(P1).contains("Secret Attacker"));
}
