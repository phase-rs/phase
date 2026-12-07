//! The order the engine reports combat damage to a player in, which the client's animation
//! normalizer pairs by: CR 120.3a damage to a player causes that player to lose that much life,
//! and each source's `LifeChanged` is reported just BEFORE that source's `DamageDealt`.
//! `client/src/components/animation/__tests__/lifeAmountOnce.test.tsx` replays these sequences.
//! Also pinned here: the order of a non-combat hit aimed at its own controller, and of a toxic
//! hit whose poison result is replaced (CR 120.4c).

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::zones::Zone;

/// Flying Men and Wind Drake, verbatim Oracle text.
const FLYING: &str = "Flying";
/// Glistener Elf, verbatim Oracle text.
const INFECT: &str = "Infect (This creature deals damage to creatures in the form of -1/-1 \
                      counters and to players in the form of poison counters.)";
/// Bilious Skulldweller, verbatim Oracle text.
const SKULLDWELLER: &str = "Deathtouch\nToxic 1 (Players dealt combat damage by this creature \
                            also get a poison counter.)";

#[derive(Debug, PartialEq)]
enum Seen {
    Life(i32, Option<i32>),
    Damage(u32),
    Replacement {
        source: ObjectId,
        event_type: String,
    },
    PlayerCounter {
        kind: PlayerCounterKind,
        delta: i32,
    },
}

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn attack_unblocked(runner: &mut GameRunner, attackers: &[ObjectId]) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).expect("attack is legal");
    runner.combat_damage().events().to_vec()
}

/// `player`'s life, damage and counter results, plus every replacement applied by anyone.
fn seen(events: &[GameEvent], player: PlayerId) -> Vec<Seen> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                new_total,
                ..
            } if *player_id == player => Some(Seen::Life(*amount, new_total.total())),
            GameEvent::DamageDealt {
                target: TargetRef::Player(damaged),
                amount,
                ..
            } if *damaged == player => Some(Seen::Damage(*amount)),
            GameEvent::PlayerCounterChanged {
                player: counted,
                counter_kind,
                delta,
            } if *counted == player => Some(Seen::PlayerCounter {
                kind: *counter_kind,
                delta: *delta,
            }),
            GameEvent::ReplacementApplied {
                source_id,
                event_type,
            } => Some(Seen::Replacement {
                source: *source_id,
                event_type: event_type.clone(),
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn each_attackers_life_loss_is_reported_before_its_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let flying_men = scenario
        .add_creature_from_oracle(P0, "Flying Men", 1, 1, FLYING)
        .id();
    let wind_drake = scenario
        .add_creature_from_oracle(P0, "Wind Drake", 2, 2, FLYING)
        .id();
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[flying_men, wind_drake]);

    assert_eq!(
        seen(&events, P1),
        vec![
            Seen::Life(-1, Some(19)),
            Seen::Damage(1),
            Seen::Life(-2, Some(17)),
            Seen::Damage(2),
        ]
    );
}

#[test]
fn an_infect_attacker_adds_damage_but_no_life_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Eleven textless 1/1 Warrior bodies (the tokens of Secure the Wastes) and Glistener Elf.
    let mut attackers: Vec<ObjectId> = (0..11)
        .map(|_| scenario.add_creature(P0, "Warrior", 1, 1).id())
        .collect();
    attackers.push(
        scenario
            .add_creature(P0, "Glistener Elf", 1, 1)
            .from_oracle_text_with_keywords(&["Infect"], INFECT)
            .id(),
    );
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &attackers);

    let seen = seen(&events, P1);
    let damage: u32 = seen
        .iter()
        .filter_map(|event| match event {
            Seen::Damage(amount) => Some(*amount),
            Seen::Life(..) | Seen::Replacement { .. } | Seen::PlayerCounter { .. } => None,
        })
        .sum();
    let lost: i32 = seen
        .iter()
        .filter_map(|event| match event {
            Seen::Life(amount, _) => Some(*amount),
            Seen::Damage(_) | Seen::Replacement { .. } | Seen::PlayerCounter { .. } => None,
        })
        .sum();
    assert_eq!((damage, lost), (12, -11));
    // CR 120.3b: the Elf's damage is a poison counter, not life loss.
    assert_eq!(runner.state().players[1].life, 9);
    assert_eq!(runner.state().players[1].poison_counters, 1);
}

/// Archangel of Wrath: "Kicker {B} and/or {R} (You may pay an additional {B} and/or {R} as you
/// cast this spell.)\nFlying, lifelink\nWhen this creature enters, if it was kicked, it deals 2
/// damage to any target.\nWhen this creature enters, if it was kicked twice, it deals 2 damage
/// to any target." Kicked once and aimed at its own controller: CR 120.3a loses the life, then
/// CR 120.3f + CR 702.15b lifelink gains it back.
#[test]
fn a_self_aimed_lifelink_hit_reports_loss_damage_then_gain() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let angel = scenario.add_real_card(P0, "Archangel of Wrath", Zone::Hand, db);
    // Enough for both kickers, so both are offered.
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::White,
            ManaType::White,
            ManaType::White,
            ManaType::White,
            ManaType::Black,
            ManaType::Red,
        ]),
    );
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&angel].card_id;
    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: angel,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts the Angel")
        .events;
    // Index 0 pays the {B} kicker; index 1 declines the {R} kicker.
    for index in [0, 1] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalCostChoice { .. }
            ),
            "expected a kicker prompt, got {:?}",
            runner.state().waiting_for
        );
        let decided = runner
            .act(GameAction::DecideOptionalCost { index })
            .expect("P0 decides the kicker");
        events.extend(decided.events);
    }

    let mut target_prompts = 0;
    let mut settled = false;
    for _ in 0..16 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => {
                target_prompts += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P0)),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => {
                settled = true;
                break;
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        events.extend(runner.act(action).expect("legal answer").events);
    }
    assert!(
        settled,
        "the cast never settled: {:?}",
        runner.state().waiting_for
    );

    assert_eq!(
        seen(&events, P0),
        vec![
            Seen::Life(-2, Some(18)),
            Seen::Damage(2),
            Seen::Life(2, Some(20)),
        ]
    );
    // CR 603.4: kicked once, so only the first intervening-if trigger asks for a target.
    assert_eq!(target_prompts, 1);
    assert_eq!(runner.state().objects[&angel].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Lightning Helix: "Lightning Helix deals 3 damage to any target and you gain 3 life." Aimed
/// at its own controller; CR 608.2c follows the instructions in the order written.
#[test]
fn a_self_aimed_lightning_helix_reports_loss_damage_then_gain() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let helix = scenario.add_real_card(P0, "Lightning Helix", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&[ManaType::Red, ManaType::White]));
    let mut runner = scenario.build();

    let outcome = runner.cast(helix).target_player(P0).resolve();

    assert_eq!(
        seen(outcome.events(), P0),
        vec![
            Seen::Life(-3, Some(17)),
            Seen::Damage(3),
            Seen::Life(3, Some(20)),
        ]
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 120.3g + CR 702.164c: a toxic hit loses life and also gives poison. Vorinclex, Monstrous
/// Raider doubles the counters its controller puts (CR 614.1a), and the replacement and the
/// counters are reported between that hit's life loss and its damage.
#[test]
fn a_toxic_hit_with_a_doubled_poison_result_reports_it_before_its_damage() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Eleven textless 1/1 Warrior bodies, then Bilious Skulldweller declared last.
    let mut attackers: Vec<ObjectId> = (0..11)
        .map(|_| scenario.add_creature(P0, "Warrior", 1, 1).id())
        .collect();
    let skulldweller = scenario
        .add_creature(P0, "Bilious Skulldweller", 1, 1)
        .from_oracle_text_with_keywords(&["Deathtouch", "Toxic"], SKULLDWELLER)
        .id();
    attackers.push(skulldweller);
    let vorinclex =
        scenario.add_real_card(P0, "Vorinclex, Monstrous Raider", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let keywords = &runner.state().objects[&skulldweller].keywords;
    assert!(keywords.contains(&Keyword::Toxic(1)), "{keywords:?}");

    let events = attack_unblocked(&mut runner, &attackers);

    let mut expected: Vec<Seen> = (0..11)
        .flat_map(|hit| [Seen::Life(-1, Some(19 - hit)), Seen::Damage(1)])
        .collect();
    expected.extend([
        Seen::Life(-1, Some(8)),
        Seen::Replacement {
            source: vorinclex,
            event_type: "AddCounter".to_string(),
        },
        Seen::PlayerCounter {
            kind: PlayerCounterKind::Poison,
            delta: 2,
        },
        Seen::Damage(1),
    ]);
    assert_eq!(seen(&events, P1), expected);
    assert!(matches!(
        runner.state().phase,
        Phase::EndCombat | Phase::PostCombatMain
    ));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().players[1].life, 8);
    assert_eq!(runner.state().players[1].poison_counters, 2);
}
